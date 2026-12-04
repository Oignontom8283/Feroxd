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
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Where the volumes of Feroxd are mounted.
pub const VOLUMES_DIR: &str = "/srv/volumes";
/// Where the file systems to mount at boot are listed.
pub const FSTAB: &str = "/etc/fstab";

/// The list of arrays mdadm assembles at start. Debian's `AUTO -all` there means an array that is not in it stays
/// stopped after a restart, and so does what is mounted from it.
pub const MDADM_CONF: &str = "/etc/mdadm/mdadm.conf";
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
    /// Where it (or, for a disk, one of its partitions) is mounted: it is unmounted before anything is changed.
    mounted_at: Vec<String>,
}

impl Free {
    /// Its name (`sdc`, `sdc1`).
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Where it is mounted.
    #[must_use]
    pub fn mounted_at(&self) -> &[String] {
        &self.mounted_at
    }

    fn path(&self) -> String {
        format!("/dev/{}", self.name)
    }
}

/// Proof that a stretch of a disk is unallocated and that a partition can be added there: only [`free_room`] builds
/// it. Adding a partition touches nothing that exists, so the disk may carry the system.
#[derive(Debug)]
#[must_use]
pub struct Room {
    disk: String,
    start_sector: u64,
    size_sectors: u64,
}

/// Finds the unallocated stretch of `disk` that starts at `start_sector`.
///
/// # Errors
/// If the disk does not exist, no partition can be added to it (the reason is told), or no room starts there.
pub fn free_room(summary: &Summary, disk: &str, start_sector: u64) -> Result<Room, StorageError> {
    if !valid_device_name(disk) {
        return Err(StorageError::new(
            ErrorKind::Invalid,
            format!("{disk:?} is not a device name"),
        ));
    }
    let Some(found) = summary.disks.iter().find(|d| d.name == disk) else {
        return Err(StorageError::new(
            ErrorKind::NotFound,
            format!("there is no disk named {disk:?}"),
        ));
    };
    if let Some(why) = &found.add_partition_blocked {
        return Err(StorageError::new(
            ErrorKind::Forbidden,
            format!("no partition can be added to {disk}: {why}"),
        ));
    }
    found
        .free_regions
        .iter()
        .find(|r| r.start_sector == start_sector)
        .map(|r| Room {
            disk: disk.to_owned(),
            start_sector: r.start_sector,
            size_sectors: r.size_sectors,
        })
        .ok_or_else(|| {
            StorageError::new(
                ErrorKind::Conflict,
                format!("there is no unallocated space on {disk} starting at sector {start_sector}: the disk changed, look again"),
            )
        })
}

/// A partition to make bigger or smaller: where it is, and its new size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resized {
    pub disk: String,
    pub number: u32,
    pub node: String,
    pub start: u64,
    pub size: u64,
    pub new_size: u64,
}

/// A change of size, decided from what the machine is now: the partitions to change (the members of an array grow
/// together), the array, and the file system on top.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct ResizePlan {
    pub device: String,
    pub partitions: Vec<Resized>,
    /// The RAID array the partitions belong to (`md1`), grown to the size of its members.
    pub array: Option<String>,
    /// The ext4 file system on the device, and whether it is mounted (it is then only grown, online).
    pub ext4: Option<bool>,
    pub grow: bool,
}

/// The room right after a partition: from its end to the end of the unallocated stretch that follows it.
fn room_after(disk: &crate::machine::DiskDto, start: u64, size: u64) -> u64 {
    let end = start + size;
    disk.free_regions
        .iter()
        .find(|r| r.start_sector >= end && r.start_sector <= end + crate::machine::ALIGN_SECTORS)
        .map_or(0, |r| r.start_sector + r.size_sectors - end)
}

/// Decides how a partition or a RAID array becomes `new_mib` MiB: what grows into the room that follows it (even what
/// is protected: nothing is erased, the system grows online), or what shrinks (only a partition whose ext4 is not
/// mounted and that is not protected: an ext4 in use cannot shrink).
///
/// # Errors
/// What makes it impossible, said plainly.
pub fn plan_resize(
    summary: &Summary,
    device: &str,
    new_mib: u64,
) -> Result<ResizePlan, StorageError> {
    let no = |kind, why: String| Err(StorageError::new(kind, why));
    if !valid_device_name(device) {
        return no(
            ErrorKind::Invalid,
            format!("{device:?} is not a device name"),
        );
    }
    let fs_of = |dev: &str| -> Result<Option<bool>, StorageError> {
        let mounted = summary
            .volumes
            .iter()
            .find(|v| v.source == format!("/dev/{dev}"));
        match mounted {
            Some(v) if v.fs_type == "ext4" => Ok(Some(true)),
            Some(v) => Err(StorageError::new(
                ErrorKind::Forbidden,
                format!(
                    "{dev} holds a {} file system: only ext4 is resized here",
                    v.fs_type
                ),
            )),
            None => Ok(None),
        }
    };
    let new_size = new_mib.saturating_mul(crate::machine::ALIGN_SECTORS);
    // an array: its members grow together
    if let Some(array) = summary.raids.iter().find(|r| r.name == device) {
        let mut parts = Vec::new();
        for m in &array.members {
            let Some((disk, p)) = summary.disks.iter().find_map(|d| {
                d.partitions
                    .iter()
                    .find(|p| p.name == m.device)
                    .map(|p| (d, p))
            }) else {
                return no(
                    ErrorKind::Forbidden,
                    format!(
                        "{} is a whole disk: only arrays made of partitions are resized here",
                        m.device
                    ),
                );
            };
            parts.push((disk, p));
        }
        let now = summary
            .disks
            .iter()
            .find(|d| d.name == device)
            .map_or(0, |d| d.size_bytes / 512);
        if new_size <= now {
            return no(
                ErrorKind::Forbidden,
                format!(
                    "{device} can only grow here (it is {} MiB)",
                    now / crate::machine::ALIGN_SECTORS
                ),
            );
        }
        let more = new_size - now;
        let mut partitions = Vec::new();
        for (disk, p) in parts {
            let room = room_after(disk, p.start_sector, p.size_sectors);
            if room < more {
                return no(
                    ErrorKind::Invalid,
                    format!(
                        "{} has {} MiB free right after it: {} MiB more do not fit",
                        p.name,
                        room / crate::machine::ALIGN_SECTORS,
                        more / crate::machine::ALIGN_SECTORS
                    ),
                );
            }
            partitions.push(Resized {
                disk: disk.name.clone(),
                number: p.number,
                node: format!("/dev/{}", p.name),
                start: p.start_sector,
                size: p.size_sectors,
                new_size: p.size_sectors + more,
            });
        }
        let ext4 = fs_of(device)?;
        return Ok(ResizePlan {
            device: device.to_owned(),
            partitions,
            array: Some(device.to_owned()),
            ext4,
            grow: true,
        });
    }
    let Some((disk, p)) = summary.disks.iter().find_map(|d| {
        d.partitions
            .iter()
            .find(|p| p.name == device)
            .map(|p| (d, p))
    }) else {
        return no(
            ErrorKind::NotFound,
            format!("there is no partition or array named {device:?}"),
        );
    };
    if let Some(array) = p.held_by.first() {
        return no(
            ErrorKind::Forbidden,
            format!("{device} belongs to {array}: resize {array}, its members follow"),
        );
    }
    if new_size == p.size_sectors {
        return no(
            ErrorKind::Invalid,
            format!("{device} is already {new_mib} MiB"),
        );
    }
    let grow = new_size > p.size_sectors;
    let ext4 = fs_of(device)?;
    if ext4.is_none() && !p.mounted_at.is_empty() {
        return no(
            ErrorKind::Forbidden,
            format!(
                "{device} is mounted with a file system that is not ext4: only ext4 is resized here"
            ),
        );
    }
    if grow {
        let room = room_after(disk, p.start_sector, p.size_sectors);
        if new_size - p.size_sectors > room {
            return no(
                ErrorKind::Invalid,
                format!(
                    "{device} can grow by {} MiB at most (the room right after it)",
                    room / crate::machine::ALIGN_SECTORS
                ),
            );
        }
    } else {
        if p.protected {
            return no(
                ErrorKind::Forbidden,
                format!(
                    "{device} is in use ({}): it can grow, not shrink",
                    p.protected_reasons.join("; ")
                ),
            );
        }
        if ext4 == Some(true) {
            return no(
                ErrorKind::Forbidden,
                format!("{device} is mounted: ext4 cannot shrink while it is in use"),
            );
        }
        if new_size < 16 * crate::machine::ALIGN_SECTORS {
            return no(
                ErrorKind::Invalid,
                "a partition keeps 16 MiB at least".to_owned(),
            );
        }
    }
    Ok(ResizePlan {
        device: device.to_owned(),
        partitions: vec![Resized {
            disk: disk.name.clone(),
            number: p.number,
            node: format!("/dev/{}", p.name),
            start: p.start_sector,
            size: p.size_sectors,
            new_size,
        }],
        array: None,
        ext4,
        grow,
    })
}

/// A partition that is free to be deleted, with the disk it is on and its number in the table.
#[derive(Debug)]
#[must_use]
pub struct FreePartition {
    free: Free,
    disk: String,
    number: u32,
}

impl FreePartition {
    /// Its name (`sdc1`).
    #[must_use]
    pub fn name(&self) -> &str {
        self.free.name()
    }
}

/// Finds a partition and checks that nothing uses it.
///
/// # Errors
/// If it does not exist, is a whole disk, or anything protects it (the reasons are told).
pub fn free_partition(summary: &Summary, name: &str) -> Result<FreePartition, StorageError> {
    let free = free_device(summary, name)?;
    summary
        .disks
        .iter()
        .find_map(|d| {
            d.partitions
                .iter()
                .find(|p| p.name == name)
                .map(|p| (d.name.clone(), p.number))
        })
        .map(|(disk, number)| FreePartition { free, disk, number })
        .ok_or_else(|| {
            StorageError::new(
                ErrorKind::Invalid,
                format!("{name} is not a partition: only a partition can be deleted"),
            )
        })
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
            let mut mounts = disk.mounted_at.clone();
            mounts.extend(disk.partitions.iter().flat_map(|p| p.mounted_at.clone()));
            return Some(refuse_or_free(
                &disk.protected_reasons,
                name,
                true,
                disk.size_bytes,
                mounts,
            ));
        }
        disk.partitions.iter().find(|p| p.name == name).map(|p| {
            refuse_or_free(
                &p.protected_reasons,
                name,
                false,
                p.size_sectors.saturating_mul(512),
                p.mounted_at.clone(),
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
    mounted_at: Vec<String>,
) -> Result<Free, StorageError> {
    if reasons.is_empty() {
        Ok(Free {
            name: name.to_owned(),
            whole_disk,
            size_bytes,
            mounted_at,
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
    /// Where a copy of a partition table is kept before it is changed (none: no copy is made).
    backups: Option<PathBuf>,
    /// The list of arrays to assemble at start, where a new array is written (none: nothing is written).
    mdadm_conf: Option<PathBuf>,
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
        .with_mdadm_conf(PathBuf::from(MDADM_CONF))
    }

    /// The same, writing the arrays that are made in `file`, so that they are assembled again at the next start.
    #[must_use]
    pub fn with_mdadm_conf(mut self, file: PathBuf) -> Self {
        self.mdadm_conf = Some(file);
        self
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
            backups: None,
            mdadm_conf: None,
        }
    }

    /// The same, keeping a copy of every partition table in `dir` before changing it. A change that cannot be backed
    /// up is refused.
    #[must_use]
    pub fn with_backups(mut self, dir: PathBuf) -> Self {
        self.backups = Some(dir);
        self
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

    /// Unmounts what is mounted from a device that is about to be changed. A volume of Feroxd is forgotten (its line in
    /// the list of file systems goes); a mount somebody wrote by hand is only unmounted, and its line stays.
    fn release(&self, device: &Free, task: &TaskHandle) -> Result<(), StorageError> {
        for place in &device.mounted_at {
            let volumes = self.volumes().unwrap_or_default();
            if let Some((name, _, _)) = volumes.iter().find(|(_, _, mount)| mount == place) {
                task.log(&format!(
                    "{} is mounted at {place}: the volume {name} is removed first",
                    device.name
                ));
                self.volume_remove(name, task)?;
            } else {
                task.log(&format!(
                    "{} is mounted at {place}: it is unmounted first",
                    device.name
                ));
                self.run(task, "umount", &[place], None)?;
                if std::fs::read_to_string(&self.fstab).is_ok_and(|t| t.contains(place.as_str())) {
                    task.log(&format!(
                        "{place} is listed in {} by hand: that line is left as it is",
                        self.fstab.display()
                    ));
                }
            }
        }
        Ok(())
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
        self.release(disk, task)?;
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

    /// Reads the partition table with `sfdisk --json`: the kind of table and the partitions in it.
    fn read_table(&self, disk: &str) -> Result<Table, StorageError> {
        let path = format!("/dev/{disk}");
        let out = self
            .runner
            .run("sfdisk", &["--json", &path], SHORT)
            .map_err(|e| StorageError::new(ErrorKind::Failed, format!("sfdisk: {e}")))?;
        if !out.success() {
            return Err(StorageError::new(
                ErrorKind::Failed,
                format!(
                    "sfdisk cannot read the partition table of {disk}: {}",
                    out.explanation()
                ),
            ));
        }
        Table::parse(&out.stdout).ok_or_else(|| {
            StorageError::new(
                ErrorKind::Failed,
                format!("the partition table of {disk} is not in a form Feroxd understands: it is left alone"),
            )
        })
    }

    /// Keeps a copy of the partition table of `disk` that `sfdisk` can restore. Returns where it is.
    fn back_up_table(
        &self,
        disk: &str,
        task: &TaskHandle,
    ) -> Result<Option<PathBuf>, StorageError> {
        let Some(dir) = &self.backups else {
            return Ok(None);
        };
        let path = format!("/dev/{disk}");
        let out = self
            .runner
            .run("sfdisk", &["--dump", &path], SHORT)
            .map_err(|e| StorageError::new(ErrorKind::Failed, format!("sfdisk: {e}")))?;
        if !out.success() || out.stdout.trim().is_empty() {
            return Err(StorageError::new(
                ErrorKind::Failed,
                format!(
                    "cannot save a copy of the partition table of {disk}, so it is not changed"
                ),
            ));
        }
        let when = feroxd_core::time::now();
        let file = dir.join(format!("{disk}-{when}.sfdisk"));
        std::fs::create_dir_all(dir)
            .and_then(|()| std::fs::write(&file, &out.stdout))
            .map_err(|e| {
                StorageError::new(
                    ErrorKind::Failed,
                    format!(
                        "cannot save a copy of the partition table in {}: {e}",
                        dir.display()
                    ),
                )
            })?;
        prune_backups(dir, disk);
        task.log(&format!(
            "a copy of the partition table is in {} (restore it with: sfdisk /dev/{disk} < {})",
            file.display(),
            file.display()
        ));
        Ok(Some(file))
    }

    /// Changes the partition table of a disk that carries other partitions, and checks afterwards that every other
    /// partition is exactly as it was.
    fn change_table(
        &self,
        task: &TaskHandle,
        disk: &str,
        change: Change<'_>,
        run: impl FnOnce() -> Result<(), StorageError>,
    ) -> Result<Table, StorageError> {
        let before = self.read_table(disk)?;
        let backup = self.back_up_table(disk, task)?;
        let ran = run();
        // sfdisk may report that the kernel is still using the old table (the disk carries partitions in use) while
        // the table on the disk is right: the table decides, and the kernel is told partition by partition below
        let after = self.read_table(disk)?;
        if let Err(why) = before.check_after(&after, &change) {
            let restore = backup.map_or(String::new(), |b| {
                format!(
                    " (a copy of the old table is in {}: sfdisk /dev/{disk} < {})",
                    b.display(),
                    b.display()
                )
            });
            return Err(StorageError::new(
                ErrorKind::Failed,
                format!(
                    "the partition table of {disk} is not what was expected after the change: {why}{restore}"
                ),
            ));
        }
        if let Err(e) = ran {
            task.log(&format!(
                "sfdisk reported a problem, but the table is right: {e}"
            ));
        }
        Ok(after)
    }

    /// Adds a partition in unallocated space, **without touching the partitions that exist**. The partition table is
    /// copied first and compared afterwards. `size_mib` of `None` takes all of the room.
    ///
    /// # Errors
    /// If the size does not fit, a tool is missing or not in a tested version, the table cannot be backed up, a tool
    /// fails, or the table is not as expected afterwards.
    pub fn add_partition(
        &self,
        room: &Room,
        size_mib: Option<u64>,
        task: &TaskHandle,
    ) -> Result<(), StorageError> {
        let size = match size_mib {
            Some(0) => {
                return Err(StorageError::new(
                    ErrorKind::Invalid,
                    "a partition needs a size",
                ));
            }
            Some(mib) => mib.saturating_mul(crate::machine::ALIGN_SECTORS),
            None => room.size_sectors,
        };
        if size > room.size_sectors {
            return Err(StorageError::new(
                ErrorKind::Invalid,
                format!(
                    "the room is {} MiB: a partition of {} MiB does not fit",
                    room.size_sectors / crate::machine::ALIGN_SECTORS,
                    size / crate::machine::ALIGN_SECTORS
                ),
            ));
        }
        self.require_tool("sfdisk", "sfdisk", &["--version"])?;
        let disk = room.disk.clone();
        let path = format!("/dev/{disk}");
        // an MBR table holds four primary partitions: say so before anything is attempted
        let current = self.read_table(&disk)?;
        if current.label == "dos" && current.entries.len() >= 4 {
            return Err(StorageError::new(
                ErrorKind::Invalid,
                format!(
                    "the partition table of {disk} (MBR) already holds its four primary partitions: delete one, or use a disk with a GPT table"
                ),
            ));
        }
        let script = format!("start={}, size={}, type=L\n", room.start_sector, size);
        task.log(&format!(
            "adding a partition of {} MiB to {disk} at sector {}",
            size / crate::machine::ALIGN_SECTORS,
            room.start_sector
        ));
        let after = self.change_table(task, &disk, Change::Add, || {
            self.run(
                task,
                "sfdisk",
                &["--append", "--no-reread", &path],
                Some(&script),
            )
        })?;
        // the disk carries partitions in use, so the kernel keeps its old table: it is told about the new partition
        // alone, which touches none of the others
        let _ = self.runner.run("udevadm", &["settle"], SHORT);
        let created: Vec<(String, String)> = after
            .entries
            .iter()
            .filter(|e| e.start == room.start_sector)
            .filter_map(|e| {
                let name = e.node.strip_prefix("/dev/")?.to_owned();
                let number = trailing_number(&name)?;
                Some((name, number))
            })
            .collect();
        for (_, number) in &created {
            self.wait_for(|| {
                self.runner
                    .run("partx", &["--add", "--nr", number, &path], SHORT)
                    .is_ok_and(|o| o.success())
            });
        }
        let shown = self.wait_for(|| {
            created
                .iter()
                .all(|(n, _)| Path::new(&format!("/sys/block/{disk}/{n}")).exists())
        });
        if !shown {
            task.log("the kernel has not shown the new partition yet; it appears in a moment");
        }
        Ok(())
    }

    /// Changes the size of a partition, its start and its type kept; the other partitions are compared before and
    /// after. The kernel is told about this one alone (it may be in use).
    fn set_partition_size(&self, r: &Resized, task: &TaskHandle) -> Result<(), StorageError> {
        let path = format!("/dev/{}", r.disk);
        let number = r.number.to_string();
        task.log(&format!(
            "{}: {} MiB -> {} MiB",
            r.node,
            r.size / crate::machine::ALIGN_SECTORS,
            r.new_size / crate::machine::ALIGN_SECTORS
        ));
        self.change_table(task, &r.disk, Change::Resize(&r.node, r.new_size), || {
            self.run(
                task,
                "sfdisk",
                &["--no-reread", "-N", &number, &path],
                Some(&format!("{},{}\n", r.start, r.new_size)),
            )
        })?;
        let _ = self.runner.run("udevadm", &["settle"], SHORT);
        let told = self.wait_for(|| {
            self.runner
                .run("partx", &["--update", "--nr", &number, &path], SHORT)
                .is_ok_and(|o| o.success())
        });
        if !told {
            return Err(StorageError::new(
                ErrorKind::Failed,
                format!(
                    "the table of {} is right, but the kernel did not take the new size of {}: restart the machine",
                    r.disk, r.node
                ),
            ));
        }
        Ok(())
    }

    /// Resizes as planned: grows the partitions, the array and the file system (online when it is mounted), or
    /// shrinks the file system first, then the partition (never below what the file system needs).
    ///
    /// # Errors
    /// A tool missing or refusing; what was done before is said in the task.
    pub fn resize(&self, plan: &ResizePlan, task: &TaskHandle) -> Result<(), StorageError> {
        self.require_tool("sfdisk", "sfdisk", &["--version"])?;
        let dev = format!("/dev/{}", plan.device);
        if plan.ext4.is_some() || !plan.grow {
            self.require_tool("resize2fs", "resize2fs", &[])?;
        }
        if plan.grow {
            for r in &plan.partitions {
                self.set_partition_size(r, task)?;
            }
            if let Some(array) = &plan.array {
                self.run(
                    task,
                    "mdadm",
                    &["--grow", &format!("/dev/{array}"), "--size=max"],
                    None,
                )?;
            }
            match plan.ext4 {
                Some(true) => self.run(task, "resize2fs", &[&dev], None)?,
                _ => {
                    // a file system not mounted (or none): grown when it is an ext4
                    if self.is_ext4(&dev) {
                        self.run(task, "e2fsck", &["-f", "-y", &dev], None)?;
                        self.run(task, "resize2fs", &[&dev], None)?;
                    }
                }
            }
            return Ok(());
        }
        // shrink: the file system first, to a little less than the partition, then the partition, then the file
        // system fills it exactly
        let r = &plan.partitions[0];
        if self.is_ext4(&dev) {
            self.run(task, "e2fsck", &["-f", "-y", &dev], None)?;
            let kib = (r.new_size * 512 / 1024).saturating_sub(4096);
            self.run(task, "resize2fs", &[&dev, &format!("{kib}K")], None)?;
        }
        self.set_partition_size(r, task)?;
        if self.is_ext4(&dev) {
            self.run(task, "resize2fs", &[&dev], None)?;
        }
        Ok(())
    }

    fn is_ext4(&self, dev: &str) -> bool {
        self.runner
            .run("blkid", &["-p", "-s", "TYPE", "-o", "value", dev], SHORT)
            .is_ok_and(|o| o.success() && o.stdout.trim() == "ext4")
    }

    /// Deletes one partition and nothing else; the others are compared before and after.
    ///
    /// # Errors
    /// If a tool is missing or not in a tested version, the table cannot be backed up, a tool fails, or the table is
    /// not as expected afterwards.
    pub fn delete_partition(
        &self,
        partition: &FreePartition,
        task: &TaskHandle,
    ) -> Result<(), StorageError> {
        self.require_tool("sfdisk", "sfdisk", &["--version"])?;
        self.release(&partition.free, task)?;
        let disk = partition.disk.clone();
        let path = format!("/dev/{disk}");
        let number = partition.number.to_string();
        let node = partition.free.path();
        task.log(&format!("deleting {} from {disk}", partition.name()));
        self.change_table(task, &disk, Change::Remove(&node), || {
            self.run(
                task,
                "sfdisk",
                &["--delete", "--no-reread", &path, &number],
                None,
            )
        })?;
        // the kernel keeps its old table while the disk carries partitions in use: this one is dropped alone, once
        // nothing (udev, for a moment) holds it open
        let _ = self.runner.run("udevadm", &["settle"], SHORT);
        let name = partition.name().to_owned();
        self.wait_for(|| {
            self.runner
                .run("partx", &["--delete", "--nr", &number, &path], SHORT)
                .is_ok_and(|o| o.success())
                || !Path::new(&format!("/sys/block/{disk}/{name}")).exists()
        });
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
        self.format_with(device, label, false, task)
    }

    /// `format`, with the project quotas that give the shares of a volume a size when `quotas` is set.
    fn format_with(
        &self,
        device: &Free,
        label: &str,
        quotas: bool,
        task: &TaskHandle,
    ) -> Result<(), StorageError> {
        if !label.is_empty() && !valid_label(label, 16) {
            return Err(StorageError::new(
                ErrorKind::Invalid,
                "a label has at most 16 letters, digits, - and _",
            ));
        }
        self.require_tool("mke2fs", "mkfs.ext4", &["-V"])?;
        self.release(device, task)?;
        let path = device.path();
        let mut args = vec!["-F", "-q"];
        if !label.is_empty() {
            args.extend(["-L", label]);
        }
        if quotas {
            args.extend(["-O", "quota,project", "-E", "quotatype=prjquota"]);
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
        for member in members {
            self.release(member, task)?;
        }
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
        self.run(task, "mdadm", &args, None)?;
        self.remember_array(&device, task)
    }

    /// The line `mdadm.conf` needs for an array (`ARRAY /dev/md1 metadata=1.2 name=... UUID=...`).
    fn array_line(&self, device: &str, task: &TaskHandle) -> Result<String, StorageError> {
        task.log(&format!("$ mdadm --detail --brief {device}"));
        let out = self
            .runner
            .run("mdadm", &["--detail", "--brief", device], SHORT)
            .map_err(|e| StorageError::new(ErrorKind::Failed, format!("mdadm: {e}")))?;
        out.stdout
            .lines()
            .find(|l| l.starts_with("ARRAY ") && l.contains("UUID="))
            .map(str::to_owned)
            .ok_or_else(|| {
                StorageError::new(
                    ErrorKind::Failed,
                    format!(
                        "mdadm did not tell the identity of {device}: {}",
                        out.explanation()
                    ),
                )
            })
    }

    /// Writes a new array in the list that mdadm reads at start, unless it is there. Without it, `AUTO -all` leaves
    /// the array stopped after a restart, and what is mounted from it with it.
    fn remember_array(&self, device: &str, task: &TaskHandle) -> Result<(), StorageError> {
        let Some(file) = &self.mdadm_conf else {
            return Ok(());
        };
        let line = self.array_line(device, task)?;
        let uuid = line
            .split_whitespace()
            .find(|w| w.starts_with("UUID="))
            .unwrap_or_default();
        let mut text = std::fs::read_to_string(file).unwrap_or_default();
        if text.split_whitespace().any(|w| w == uuid) {
            return Ok(());
        }
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&line);
        text.push('\n');
        crate::fsutil::write_atomic(file, &text, 0o644).map_err(|e| {
            StorageError::new(
                ErrorKind::Failed,
                format!(
                    "the array {device} is made, but it could not be written in {} (it would not be assembled after a restart): {e}",
                    file.display()
                ),
            )
        })?;
        task.log(&format!("{device} written in {}", file.display()));
        Ok(())
    }

    /// Takes an array out of the list that mdadm reads at start (it is being dissolved).
    fn forget_array(&self, device: &str, task: &TaskHandle) {
        let Some(file) = &self.mdadm_conf else {
            return;
        };
        let Ok(line) = self.array_line(device, task) else {
            return;
        };
        let Some(uuid) = line.split_whitespace().find(|w| w.starts_with("UUID=")) else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(file) else {
            return;
        };
        let kept: Vec<&str> = text
            .lines()
            .filter(|l| !(l.starts_with("ARRAY ") && l.split_whitespace().any(|w| w == uuid)))
            .collect();
        if kept.len() != text.lines().count() {
            let _ = crate::fsutil::write_atomic(file, &(kept.join("\n") + "\n"), 0o644);
            task.log(&format!("{device} taken out of {}", file.display()));
        }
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
        self.release(device, task)?;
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
        self.release(array, task)?;
        self.run(task, "mdadm", &["--stop", &array.path()], None)
    }

    /// Takes an array apart: stops it and erases the RAID signature of every member, so that they are free again. What
    /// the array held is gone.
    ///
    /// # Errors
    /// If the array is in use, a member is not a plain device name, a tool is missing or not in a tested version, or a
    /// tool fails.
    pub fn raid_dissolve(
        &self,
        array: &Free,
        members: &[String],
        task: &TaskHandle,
    ) -> Result<(), StorageError> {
        if let Some(bad) = members.iter().find(|m| !valid_device_name(m)) {
            return Err(StorageError::new(
                ErrorKind::Invalid,
                format!("{bad:?} is not a device name"),
            ));
        }
        self.forget_array(&array.path(), task);
        self.raid_stop(array, task)?;
        for member in members {
            self.run(
                task,
                "mdadm",
                &["--zero-superblock", &format!("/dev/{member}")],
                None,
            )?;
        }
        Ok(())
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

    /// Unmounts what is mounted from a device, and nothing else: a volume of Feroxd keeps its line in the list of file
    /// systems (it is mounted again at the next start, or by [`Self::volume_mount`]). What the file system holds is
    /// not touched, which is what lets a partition shrink.
    ///
    /// # Errors
    /// If the file system is in use, or `umount` fails.
    pub fn unmount(&self, device: &Free, task: &TaskHandle) -> Result<(), StorageError> {
        if device.mounted_at.is_empty() {
            return Err(StorageError::new(
                ErrorKind::Invalid,
                format!("{} is not mounted", device.name),
            ));
        }
        for place in &device.mounted_at {
            self.run(task, "umount", &[place], None)?;
        }
        task.log("unmounted; nothing was changed on the disk");
        Ok(())
    }

    /// Unmounts a volume of Feroxd by its name, keeping it in the list (see [`Self::unmount`]).
    ///
    /// # Errors
    /// If there is no such volume, or it is in use.
    pub fn volume_unmount(&self, name: &str, task: &TaskHandle) -> Result<(), StorageError> {
        let volumes = self.volumes()?;
        let Some((_, _, mount_point)) = volumes.iter().find(|(n, _, _)| n == name) else {
            return Err(StorageError::new(
                ErrorKind::NotFound,
                format!("there is no volume of Feroxd named {name:?}"),
            ));
        };
        self.run(task, "umount", &[mount_point], None)?;
        task.log("unmounted; nothing was changed on the disk");
        Ok(())
    }

    /// Mounts a volume of Feroxd that was unmounted, where the list of file systems says.
    ///
    /// # Errors
    /// If there is no such volume, or it cannot be mounted.
    pub fn volume_mount(&self, name: &str, task: &TaskHandle) -> Result<(), StorageError> {
        let volumes = self.volumes()?;
        let Some((_, _, mount_point)) = volumes.iter().find(|(n, _, _)| n == name) else {
            return Err(StorageError::new(
                ErrorKind::NotFound,
                format!("there is no volume of Feroxd named {name:?}"),
            ));
        };
        std::fs::create_dir_all(mount_point).map_err(|e| {
            StorageError::new(ErrorKind::Failed, format!("cannot make {mount_point}: {e}"))
        })?;
        self.run(task, "mount", &[mount_point], None)?;
        task.log("mounted");
        Ok(())
    }

    /// Makes a file system on a free disk or partition and mounts it, now and at every boot, in a folder of its own.
    /// With `keep`, the ext4 (or ext2, ext3) file system it already holds is mounted as it is: nothing is erased (a
    /// volume removed before comes back with its files).
    ///
    /// # Errors
    /// If the name is not acceptable or already used, a tool is missing, `keep` finds no ext file system, or a step
    /// fails (what was done is undone).
    pub fn volume_create(
        &self,
        name: &str,
        device: &Free,
        keep: bool,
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
        if keep {
            let kind = self
                .runner
                .run(
                    "blkid",
                    &["-s", "TYPE", "-o", "value", &device.path()],
                    SHORT,
                )
                .map_err(|e| StorageError::new(ErrorKind::Failed, format!("blkid: {e}")))?;
            let kind = kind.stdout.trim().to_owned();
            if !matches!(kind.as_str(), "ext2" | "ext3" | "ext4") {
                return Err(StorageError::new(
                    ErrorKind::Invalid,
                    if kind.is_empty() {
                        format!("{} holds no file system to keep", device.name())
                    } else {
                        format!(
                            "{} holds a {kind} file system: only ext4 (or ext2, ext3) is kept as a volume",
                            device.name()
                        )
                    },
                ));
            }
            task.log(&format!(
                "{} keeps its {kind} file system and its files",
                device.name()
            ));
        } else {
            self.format_with(device, name, true, task)?;
        }
        let quotas = self.project_quotas(device, keep, task);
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
                "the file system has no identifier",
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
        if let Err(e) = self.add_fstab_entry(name, &uuid, &mount_point, quotas) {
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
        // a volume that was unmounted on purpose has nothing to unmount (only the real machine can tell)
        let mounted = !self.runner.is_real()
            || std::fs::read_to_string("/proc/self/mounts").is_ok_and(|t| {
                t.lines()
                    .any(|l| l.split_whitespace().nth(1) == Some(mount_point.as_str()))
            });
        if mounted {
            self.run(task, "umount", &[mount_point], None)?;
        }
        self.remove_fstab_entry(name)?;
        let _ = std::fs::remove_dir(mount_point);
        task.log("unmounted; the data is still on the disk");
        Ok(())
    }

    /// Has the file system the project quotas? One that was kept from before gets them when it can (it is not mounted
    /// yet); the mount option is only used when the file system has them, or the volume would not mount.
    fn project_quotas(&self, device: &Free, keep: bool, task: &TaskHandle) -> bool {
        let path = device.path();
        let has = |this: &Self| {
            this.runner
                .run("tune2fs", &["-l", &path], SHORT)
                .ok()
                .is_some_and(|o| {
                    o.stdout
                        .lines()
                        .filter(|l| l.starts_with("Filesystem features:"))
                        .any(|l| l.split_whitespace().any(|f| f == "project"))
                })
        };
        if has(self) {
            return true;
        }
        if keep {
            task.log("adding the project quotas to the file system (the size of the shares)");
            let _ = self.run(
                task,
                "tune2fs",
                &["-O", "project,quota", "-Q", "prjquota", &path],
                None,
            );
            return has(self);
        }
        false
    }

    fn add_fstab_entry(
        &self,
        name: &str,
        uuid: &str,
        mount_point: &std::path::Path,
        quotas: bool,
    ) -> Result<(), StorageError> {
        let mut text = std::fs::read_to_string(&self.fstab).unwrap_or_default();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&format!(
            "{MARK}{name}\nUUID={uuid} {} ext4 defaults,nofail{} 0 2\n",
            mount_point.display(),
            if quotas { ",prjquota" } else { "" }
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

/// What to expect of a partition table after a change.
enum Change<'a> {
    /// One partition more.
    Add,
    /// This one fewer (`/dev/sdc1`).
    Remove(&'a str),
    /// This one with a new size (same start, same type).
    Resize(&'a str, u64),
}

/// One partition as `sfdisk` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    node: String,
    start: u64,
    size: u64,
    kind: String,
}

/// A partition table as `sfdisk --json` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Table {
    label: String,
    entries: Vec<Entry>,
}

impl Table {
    fn parse(json: &str) -> Option<Self> {
        let doc: serde_json::Value = serde_json::from_str(json).ok()?;
        let table = doc.get("partitiontable")?;
        let label = table.get("label")?.as_str()?.to_owned();
        let mut entries = Vec::new();
        if let Some(list) = table.get("partitions") {
            for p in list.as_array()? {
                entries.push(Entry {
                    node: p.get("node")?.as_str()?.to_owned(),
                    start: p.get("start")?.as_u64()?,
                    size: p.get("size")?.as_u64()?,
                    kind: p
                        .get("type")
                        .and_then(|t| t.as_str())
                        .unwrap_or("")
                        .to_owned(),
                });
            }
        }
        Some(Self { label, entries })
    }

    /// Is `after` this table with the expected change and nothing else?
    fn check_after(&self, after: &Self, change: &Change<'_>) -> Result<(), String> {
        if self.label != after.label {
            return Err(format!(
                "the kind of table changed from {} to {}",
                self.label, after.label
            ));
        }
        let removed = match change {
            Change::Remove(node) | Change::Resize(node, _) => Some(*node),
            Change::Add => None,
        };
        if let Change::Resize(node, size) = change {
            let old = self.entries.iter().find(|e| e.node == *node);
            let now = after.entries.iter().find(|e| e.node == *node);
            match (old, now) {
                (Some(o), Some(n)) if n.start == o.start && n.kind == o.kind && n.size == *size => {
                }
                (Some(_), Some(n)) => {
                    return Err(format!(
                        "{node} is {} sectors from {}, not {size} from where it was",
                        n.size, n.start
                    ));
                }
                _ => return Err(format!("{node} has disappeared")),
            }
        }
        for old in self
            .entries
            .iter()
            .filter(|e| Some(e.node.as_str()) != removed)
        {
            match after.entries.iter().find(|e| e.node == old.node) {
                Some(now) if now == old => {}
                Some(_) => return Err(format!("{} was changed", old.node)),
                None => return Err(format!("{} has disappeared", old.node)),
            }
        }
        let expected = match change {
            Change::Add => self.entries.len() + 1,
            Change::Remove(_) => self.entries.len().saturating_sub(1),
            Change::Resize(..) => self.entries.len(),
        };
        if after.entries.len() != expected {
            return Err(format!(
                "{} partitions instead of {expected}",
                after.entries.len()
            ));
        }
        Ok(())
    }
}

/// The number a partition name ends with (`sdc2` is 2, `nvme0n1p3` is 3), as text.
fn trailing_number(name: &str) -> Option<String> {
    let digits: String = name
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    (!digits.is_empty()).then_some(digits)
}

/// Keeps the newest copies of the partition table of a disk, and removes the older ones.
fn prune_backups(dir: &Path, disk: &str) {
    const KEEP: usize = 10;
    let prefix = format!("{disk}-");
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = read
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(&prefix) && n.ends_with(".sfdisk"))
        })
        .collect();
    files.sort();
    let extra = files.len().saturating_sub(KEEP);
    for old in files.into_iter().take(extra) {
        let _ = std::fs::remove_file(old);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
