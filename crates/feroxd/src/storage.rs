//! Changing the disks: partition tables, file systems, RAID arrays and the volumes of Feroxd.
//!
//! Everything here destroys data, so every operation starts the same way: the device must be **free** (nothing is
//! mounted from it, no RAID array or other device is built on it, and it carries neither the running system nor
//! Feroxd), which the guard decides. Only then is a [`Free`] proof built, and the operations only accept that proof.
//! The tools (`sfdisk`, `mdadm`, `mkfs.ext4`...) are checked for a tested version first, and every operation is a
//! task, so what it does is written in the journal and shown in the interface.

use crate::machine::{DiskDto, Summary};
use crate::samba::ErrorKind;
use feroxd_core::tasks::TaskHandle;
use feroxd_core::tools::{TestedRange, ToolPolicy, Version};
use feroxd_sys::exec::Runner;
use std::fmt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Where the volumes of Feroxd are mounted.
pub const VOLUMES_DIR: &str = "/srv/volumes";
/// Where the file systems to mount at boot are listed.
pub const FSTAB: &str = "/etc/fstab";
const MARK: &str = "# feroxd:volume ";
const SHORT: Duration = Duration::from_secs(60);
const LONG: Duration = Duration::from_secs(30 * 60);

/// Why an operation did not happen.
#[derive(Debug)]
pub struct StorageError {
    /// The kind of problem (same kinds as for the shares).
    pub kind: ErrorKind,
    /// A message for the user.
    pub message: String,
}

impl StorageError {
    fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for StorageError {}

/// Proof that a disk or a partition is free to be changed: only [`free_device`] builds it.
#[derive(Debug)]
#[must_use]
pub struct Free {
    name: String,
    whole_disk: bool,
    size_bytes: u64,
}

impl Free {
    /// Its name (`sdc`, `sdc1`).
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    fn path(&self) -> String {
        format!("/dev/{}", self.name)
    }
}

fn valid_device_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Checks that a disk or partition exists and is free, from what the machine looks like now.
///
/// # Errors
/// If it does not exist, or anything protects it (the reasons are told).
pub fn free_device(summary: &Summary, name: &str) -> Result<Free, StorageError> {
    if !valid_device_name(name) {
        return Err(StorageError::new(
            ErrorKind::Invalid,
            format!("{name:?} is not a device name"),
        ));
    }
    let find = |disk: &DiskDto| -> Option<Result<Free, StorageError>> {
        if disk.name == name {
            return Some(refuse_or_free(
                &disk.protected_reasons,
                name,
                true,
                disk.size_bytes,
            ));
        }
        disk.partitions.iter().find(|p| p.name == name).map(|p| {
            refuse_or_free(
                &p.protected_reasons,
                name,
                false,
                p.size_sectors.saturating_mul(512),
            )
        })
    };
    summary.disks.iter().find_map(find).unwrap_or_else(|| {
        Err(StorageError::new(
            ErrorKind::NotFound,
            format!("there is no disk or partition named {name:?}"),
        ))
    })
}

fn refuse_or_free(
    reasons: &[String],
    name: &str,
    whole_disk: bool,
    size_bytes: u64,
) -> Result<Free, StorageError> {
    if reasons.is_empty() {
        Ok(Free {
            name: name.to_owned(),
            whole_disk,
            size_bytes,
        })
    } else {
        Err(StorageError::new(
            ErrorKind::Forbidden,
            format!("{name} is not free: {}", reasons.join("; ")),
        ))
    }
}

/// One partition to create.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartitionSpec {
    /// Size in MiB; `None` takes what is left of the disk.
    pub size_mib: Option<u64>,
}

/// The tested versions of the tools Feroxd drives to change disks.
fn policy(tool: &str) -> ToolPolicy {
    let range = |a: (u32, u32), b: (u32, u32)| {
        TestedRange::new(Version::new(a.0, a.1, 0), Version::new(b.0, b.1, 99))
    };
    match tool {
        "mdadm" => ToolPolicy::new("mdadm", vec![range((4, 0), (4, 9))]),
        "sfdisk" => ToolPolicy::new("sfdisk", vec![range((2, 30), (2, 99))]),
        _ => ToolPolicy::new("mke2fs", vec![range((1, 44), (1, 99))]),
    }
}

/// Is this a valid name for a volume or an array label?
fn valid_label(name: &str, max: usize) -> bool {
    !name.is_empty()
        && name.len() <= max
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Checks the label of a file system.
///
/// # Errors
/// If it is longer than 16 characters or uses anything but letters, digits, `-` and `_`.
pub fn check_label(label: &str) -> Result<(), StorageError> {
    if label.is_empty() || valid_label(label, 16) {
        Ok(())
    } else {
        Err(StorageError::new(
            ErrorKind::Invalid,
            "a label has at most 16 letters, digits, - and _",
        ))
    }
}

/// Checks the name of a volume.
///
/// # Errors
/// If it is empty, longer than 16 characters or uses anything but letters, digits, `-` and `_`.
pub fn check_volume_name(name: &str) -> Result<(), StorageError> {
    if valid_label(name, 16) {
        Ok(())
    } else {
        Err(StorageError::new(
            ErrorKind::Invalid,
            "a volume is called with at most 16 letters, digits, - and _",
        ))
    }
}

/// Checks what is asked for a new array before anything is touched.
///
/// # Errors
/// If the level or the name is wrong, or there are too few disks.
pub fn check_raid_request(array: &str, level: &str, disks: usize) -> Result<(), StorageError> {
    let minimum = match level {
        "0" | "1" => 2,
        "5" => 3,
        "6" | "10" => 4,
        _ => {
            return Err(StorageError::new(
                ErrorKind::Invalid,
                "the level must be 0, 1, 5, 6 or 10",
            ));
        }
    };
    if disks < minimum {
        return Err(StorageError::new(
            ErrorKind::Invalid,
            format!("RAID {level} needs at least {minimum} disks"),
        ));
    }
    if array.len() < 3
        || !array.starts_with("md")
        || !array[2..].chars().all(|c| c.is_ascii_digit())
    {
        return Err(StorageError::new(
            ErrorKind::Invalid,
            "an array is called md0, md1...",
        ));
    }
    Ok(())
}

/// What Feroxd can do to the disks.
pub struct Storage<'a> {
    runner: &'a dyn Runner,
    fstab: PathBuf,
    volumes_dir: PathBuf,
    /// How long to wait for the kernel to show what a tool just made.
    settle: Duration,
}

impl<'a> Storage<'a> {
    /// Storage with the usual places.
    #[must_use]
    pub fn standard(runner: &'a dyn Runner) -> Self {
        Self::new(
            runner,
            PathBuf::from(FSTAB),
            PathBuf::from(VOLUMES_DIR),
            Duration::from_secs(10),
        )
    }

    /// Storage with chosen places (for the tests).
    #[must_use]
    pub fn new(
        runner: &'a dyn Runner,
        fstab: PathBuf,
        volumes_dir: PathBuf,
        settle: Duration,
    ) -> Self {
        Self {
            runner,
            fstab,
            volumes_dir,
            settle,
        }
    }

    fn version_of(&self, program: &str, args: &[&str]) -> Result<Option<Version>, StorageError> {
        match self.runner.run(program, args, SHORT) {
            Ok(out) => Ok(Version::find_in(&format!("{}{}", out.stdout, out.stderr))),
            Err(e) => Err(StorageError::new(
                ErrorKind::Unavailable,
                format!("{program}: {e}"),
            )),
        }
    }

    /// Refuses unless the tool is installed and in a tested version.
    fn require_tool(&self, tool: &str, program: &str, args: &[&str]) -> Result<(), StorageError> {
        let version = self.version_of(program, args)?;
        let policy = policy(tool);
        if policy.check(version).allows_changes() {
            Ok(())
        } else {
            Err(StorageError::new(
                ErrorKind::Unavailable,
                policy.explain(version),
            ))
        }
    }

    fn run(
        &self,
        task: &TaskHandle,
        program: &str,
        args: &[&str],
        input: Option<&str>,
    ) -> Result<(), StorageError> {
        task.log(&format!("$ {program} {}", args.join(" ")));
        let out = self
            .runner
            .run_with_input(program, args, input, LONG)
            .map_err(|e| StorageError::new(ErrorKind::Failed, format!("{program}: {e}")))?;
        for line in format!("{}{}", out.stdout, out.stderr)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .take(20)
        {
            task.log(line);
        }
        if out.success() {
            Ok(())
        } else {
            Err(StorageError::new(
                ErrorKind::Failed,
                format!("{program} failed: {}", out.explanation()),
            ))
        }
    }

    /// Wipes a whole disk and gives it a new GPT partition table with the partitions asked for.
    ///
    /// # Errors
    /// If the device is a partition, the partitions do not fit, a tool is missing or not in a tested version, or a
    /// tool fails.
    pub fn partition(
        &self,
        disk: &Free,
        specs: &[PartitionSpec],
        task: &TaskHandle,
    ) -> Result<(), StorageError> {
        if !disk.whole_disk {
            return Err(StorageError::new(
                ErrorKind::Invalid,
                format!("{} is a partition: choose a whole disk", disk.name),
            ));
        }
        if specs.is_empty()
            || specs.len() > 128
            || specs.iter().rev().skip(1).any(|s| s.size_mib.is_none())
        {
            return Err(StorageError::new(
                ErrorKind::Invalid,
                "give between 1 and 128 partitions; only the last may take the rest of the disk",
            ));
        }
        let fixed: u64 = specs.iter().filter_map(|s| s.size_mib).sum();
        if specs.iter().any(|s| s.size_mib == Some(0))
            || fixed.saturating_mul(1024 * 1024) + 2 * 1024 * 1024 > disk.size_bytes
        {
            return Err(StorageError::new(
                ErrorKind::Invalid,
                format!("the partitions do not fit on {}", disk.name),
            ));
        }
        self.require_tool("sfdisk", "sfdisk", &["--version"])?;
        let mut script = String::from("label: gpt\n");
        for spec in specs {
            match spec.size_mib {
                Some(mib) => script.push_str(&format!("size={mib}MiB, type=L\n")),
                None => script.push_str("type=L\n"),
            }
        }
        task.log(&format!(
            "wiping {} and creating {} partitions",
            disk.name,
            specs.len()
        ));
        self.run(
            task,
            "sfdisk",
            &[
                "--wipe",
                "always",
                "--wipe-partitions",
                "always",
                &disk.path(),
            ],
            Some(&script),
        )?;
        let _ = self.runner.run("udevadm", &["settle"], SHORT);
        let wanted = specs.len();
        let name = disk.name.clone();
        let shown = self.wait_for(|| {
            (1..=wanted).all(|i| {
                std::path::Path::new(&format!("/sys/block/{name}/{name}{i}")).exists()
                    || std::path::Path::new(&format!("/sys/block/{name}/{name}p{i}")).exists()
            })
        });
        if !shown {
            task.log("the kernel has not shown the new partitions yet; they appear in a moment");
        }
        Ok(())
    }

    /// Makes a file system (ext4) on a free disk or partition, erasing what was there.
    ///
    /// # Errors
    /// If the label is not acceptable, a tool is missing or not in a tested version, or it fails.
    pub fn format(
        &self,
        device: &Free,
        label: &str,
        task: &TaskHandle,
    ) -> Result<(), StorageError> {
        if !label.is_empty() && !valid_label(label, 16) {
            return Err(StorageError::new(
                ErrorKind::Invalid,
                "a label has at most 16 letters, digits, - and _",
            ));
        }
        self.require_tool("mke2fs", "mkfs.ext4", &["-V"])?;
        let path = device.path();
        let mut args = vec!["-F", "-q"];
        if !label.is_empty() {
            args.extend(["-L", label]);
        }
        args.push(&path);
        self.run(task, "mkfs.ext4", &args, None)
    }

    /// Creates a RAID array from free disks or partitions.
    ///
    /// # Errors
    /// If the level or the number of disks is not acceptable, a tool is missing or not in a tested version, or it fails.
    pub fn raid_create(
        &self,
        array: &str,
        level: &str,
        members: &[Free],
        task: &TaskHandle,
    ) -> Result<(), StorageError> {
        check_raid_request(array, level, members.len())?;
        let mut sorted: Vec<&str> = members.iter().map(Free::name).collect();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.len() != members.len() {
            return Err(StorageError::new(
                ErrorKind::Invalid,
                "the same disk is given twice",
            ));
        }
        self.require_tool("mdadm", "mdadm", &["--version"])?;
        let device = format!("/dev/{array}");
        let count = members.len().to_string();
        let level_arg = format!("--level={level}");
        let paths: Vec<String> = members.iter().map(Free::path).collect();
        let mut args = vec![
            "--create",
            device.as_str(),
            "--run",
            level_arg.as_str(),
            "--raid-devices",
            count.as_str(),
            "--metadata=1.2",
        ];
        args.extend(paths.iter().map(String::as_str));
        self.run(task, "mdadm", &args, None)
    }

    /// Adds a free disk to an array (a spare, or the replacement of a failed disk). The array may carry the system.
    ///
    /// # Errors
    /// If the array name is wrong, a tool is missing or not in a tested version, or it fails.
    pub fn raid_add(
        &self,
        array: &str,
        device: &Free,
        task: &TaskHandle,
    ) -> Result<(), StorageError> {
        if !valid_device_name(array) || !array.starts_with("md") {
            return Err(StorageError::new(
                ErrorKind::Invalid,
                "an array is called md0, md1...",
            ));
        }
        self.require_tool("mdadm", "mdadm", &["--version"])?;
        self.run(
            task,
            "mdadm",
            &[&format!("/dev/{array}"), "--add", &device.path()],
            None,
        )
    }

    /// Stops an array that nothing uses. Its disks and their data stay as they are.
    ///
    /// # Errors
    /// If the array is in use, a tool is missing or not in a tested version, or it fails.
    pub fn raid_stop(&self, array: &Free, task: &TaskHandle) -> Result<(), StorageError> {
        if !array.name.starts_with("md") {
            return Err(StorageError::new(
                ErrorKind::Invalid,
                "an array is called md0, md1...",
            ));
        }
        self.require_tool("mdadm", "mdadm", &["--version"])?;
        self.run(task, "mdadm", &["--stop", &array.path()], None)
    }

    // ------------------------------------------------------------------------------------------ volumes

    /// The volumes of Feroxd, as the marks in the list of file systems say: (name, device, mount point).
    ///
    /// # Errors
    /// If the list cannot be read.
    pub fn volumes(&self) -> Result<Vec<(String, String, String)>, StorageError> {
        let text = std::fs::read_to_string(&self.fstab).map_err(|e| {
            StorageError::new(
                ErrorKind::Failed,
                format!("cannot read {}: {e}", self.fstab.display()),
            )
        })?;
        let lines: Vec<&str> = text.lines().collect();
        Ok(lines
            .iter()
            .enumerate()
            .filter_map(|(i, l)| l.strip_prefix(MARK).map(|name| (i, name.trim())))
            .filter_map(|(i, name)| {
                let entry = lines.get(i + 1)?;
                let mut fields = entry.split_whitespace();
                Some((
                    name.to_owned(),
                    fields.next()?.to_owned(),
                    fields.next()?.to_owned(),
                ))
            })
            .collect())
    }

    /// Makes a file system on a free disk or partition and mounts it, now and at every boot, in a folder of its own.
    ///
    /// # Errors
    /// If the name is not acceptable or already used, a tool is missing, or a step fails (what was done is undone).
    pub fn volume_create(
        &self,
        name: &str,
        device: &Free,
        task: &TaskHandle,
    ) -> Result<PathBuf, StorageError> {
        if !valid_label(name, 16) {
            return Err(StorageError::new(
                ErrorKind::Invalid,
                "a volume is called with at most 16 letters, digits, - and _",
            ));
        }
        if self
            .volumes()
            .is_ok_and(|v| v.iter().any(|(n, _, _)| n == name))
        {
            return Err(StorageError::new(
                ErrorKind::Conflict,
                format!("a volume named {name:?} already exists"),
            ));
        }
        let mount_point = self.volumes_dir.join(name);
        if mount_point.exists() {
            return Err(StorageError::new(
                ErrorKind::Conflict,
                format!("{} already exists", mount_point.display()),
            ));
        }
        self.format(device, name, task)?;
        let blkid = self
            .runner
            .run(
                "blkid",
                &["-s", "UUID", "-o", "value", &device.path()],
                SHORT,
            )
            .map_err(|e| StorageError::new(ErrorKind::Failed, format!("blkid: {e}")))?;
        let uuid = blkid.stdout.trim().to_owned();
        if !blkid.success()
            || uuid.is_empty()
            || !uuid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err(StorageError::new(
                ErrorKind::Failed,
                "the new file system has no identifier",
            ));
        }
        std::fs::create_dir_all(&mount_point).map_err(|e| {
            StorageError::new(
                ErrorKind::Failed,
                format!("cannot create {}: {e}", mount_point.display()),
            )
        })?;
        let undo = |this: &Self| {
            let _ = this
                .runner
                .run("umount", &[&mount_point.to_string_lossy()], SHORT);
            let _ = this.remove_fstab_entry(name);
            let _ = std::fs::remove_dir(&mount_point);
        };
        if let Err(e) = self.add_fstab_entry(name, &uuid, &mount_point) {
            undo(self);
            return Err(e);
        }
        let mounted = self.run(task, "mount", &[&mount_point.to_string_lossy()], None);
        if let Err(e) = mounted {
            undo(self);
            return Err(StorageError::new(
                e.kind,
                format!("nothing is left half done: {e}"),
            ));
        }
        task.log(&format!("mounted at {}", mount_point.display()));
        Ok(mount_point)
    }

    /// Unmounts a volume of Feroxd and forgets it. The data stays on the disk.
    ///
    /// # Errors
    /// If there is no such volume, it cannot be unmounted (it is in use), or the list cannot be changed.
    pub fn volume_remove(&self, name: &str, task: &TaskHandle) -> Result<(), StorageError> {
        let volumes = self.volumes()?;
        let Some((_, _, mount_point)) = volumes.iter().find(|(n, _, _)| n == name) else {
            return Err(StorageError::new(
                ErrorKind::NotFound,
                format!("there is no volume of Feroxd named {name:?}"),
            ));
        };
        self.run(task, "umount", &[mount_point], None)?;
        self.remove_fstab_entry(name)?;
        let _ = std::fs::remove_dir(mount_point);
        task.log("unmounted; the data is still on the disk");
        Ok(())
    }

    fn add_fstab_entry(
        &self,
        name: &str,
        uuid: &str,
        mount_point: &std::path::Path,
    ) -> Result<(), StorageError> {
        let mut text = std::fs::read_to_string(&self.fstab).unwrap_or_default();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&format!(
            "{MARK}{name}\nUUID={uuid} {} ext4 defaults,nofail 0 2\n",
            mount_point.display()
        ));
        crate::fsutil::write_atomic(&self.fstab, &text, 0o644).map_err(|e| {
            StorageError::new(
                ErrorKind::Failed,
                format!("cannot write {}: {e}", self.fstab.display()),
            )
        })
    }

    fn remove_fstab_entry(&self, name: &str) -> Result<(), StorageError> {
        let text = std::fs::read_to_string(&self.fstab).map_err(|e| {
            StorageError::new(
                ErrorKind::Failed,
                format!("cannot read {}: {e}", self.fstab.display()),
            )
        })?;
        let mark = format!("{MARK}{name}");
        let mut out = Vec::new();
        let mut skip = false;
        for line in text.lines() {
            if skip {
                skip = false;
                continue;
            }
            if line.trim_end() == mark {
                skip = true;
                continue;
            }
            out.push(line);
        }
        crate::fsutil::write_atomic(&self.fstab, &(out.join("\n") + "\n"), 0o644).map_err(|e| {
            StorageError::new(
                ErrorKind::Failed,
                format!("cannot write {}: {e}", self.fstab.display()),
            )
        })
    }

    /// Waits until `check` is true, for at most the settling time.
    pub fn wait_for(&self, mut check: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        loop {
            if check() {
                return true;
            }
            if start.elapsed() >= self.settle {
                return false;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
