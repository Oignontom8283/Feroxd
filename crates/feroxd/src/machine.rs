//! What Feroxd reads of the machine: its disks, memory, load and the places it protects.
//!
//! The web interface and the command line both show this, so it lives here and not in either of them.
//! What cannot be read is reported in a `warnings` list instead of being invented.

use crate::config::Config;
use feroxd_sys::blockdev::{self, Kind};
use feroxd_sys::guard::{Anchor, Guard, PathAuthorization};
use feroxd_sys::mounts;
use feroxd_sys::procfs;
use feroxd_sys::source::Source;
use serde::Serialize;
use std::path::Path;
use std::time::Duration;

#[derive(Serialize, Debug, PartialEq)]
pub struct MemoryDto {
    pub total_kib: u64,
    pub used_kib: u64,
    pub swap_total_kib: u64,
    pub swap_used_kib: u64,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct PartitionDto {
    /// A name that stays when the kernel names it otherwise (`partuuid:...`), to remember things about it.
    pub id: String,
    pub name: String,
    pub number: u32,
    pub start_sector: u64,
    pub size_sectors: u64,
    pub mounted_at: Vec<String>,
    /// Devices built on this partition (a RAID array...): it is in use even if it is not mounted itself.
    pub held_by: Vec<String>,
    /// True when Feroxd refuses to alter this partition.
    pub protected: bool,
    /// Why it is protected (empty when it is free).
    pub protected_reasons: Vec<String>,
    /// What it holds that nothing here uses (`raid:md9`, `fs:ext2/3/4`, `swap`, `lvm`, `luks`).
    pub holds: Option<String>,
}

/// A stretch of a disk that no partition covers.
#[derive(Serialize, Debug, PartialEq, Eq, Clone, Copy)]
pub struct RegionDto {
    /// First sector (512 bytes), aligned to 1 MiB.
    pub start_sector: u64,
    /// Size in sectors, a whole number of MiB.
    pub size_sectors: u64,
}

/// Sectors in a MiB: partitions start and end on this boundary.
pub const ALIGN_SECTORS: u64 = 2048;

/// The room left on a disk between its partitions (and after the last one), as `(start, size)` pairs aligned to
/// 1 MiB. The first MiB and the end of the disk (where a GPT keeps its copy of the table) are never offered.
///
/// # Errors
/// What makes the layout unsafe to reason about: a partition smaller than 1 MiB (an extended partition of an MBR
/// disk, whose logical partitions sit inside it) or partitions that overlap.
pub fn free_regions(
    total_sectors: u64,
    partitions: &[(u64, u64)],
) -> Result<Vec<RegionDto>, String> {
    if partitions.iter().any(|&(_, size)| size < ALIGN_SECTORS) {
        return Err(
            "it has a partition smaller than 1 MiB (an extended partition?), which Feroxd does not reason about"
                .to_owned(),
        );
    }
    let mut sorted = partitions.to_vec();
    sorted.sort_unstable();
    let up = |n: u64| n.div_ceil(ALIGN_SECTORS) * ALIGN_SECTORS;
    let down = |n: u64| n / ALIGN_SECTORS * ALIGN_SECTORS;
    let end_limit = down(total_sectors.saturating_sub(ALIGN_SECTORS));
    let mut regions = Vec::new();
    let mut cursor = ALIGN_SECTORS;
    let mut push = |from: u64, to: u64| {
        let (a, b) = (up(from), down(to));
        if b >= a + ALIGN_SECTORS {
            regions.push(RegionDto {
                start_sector: a,
                size_sectors: b - a,
            });
        }
    };
    let mut previous_end = 0;
    for &(start, size) in &sorted {
        if start < previous_end {
            return Err("two partitions overlap".to_owned());
        }
        push(cursor, start);
        previous_end = start.saturating_add(size);
        cursor = cursor.max(previous_end);
    }
    push(cursor, end_limit);
    Ok(regions)
}

#[derive(Serialize, Debug, PartialEq)]
pub struct DiskDto {
    /// A name that stays when the kernel names it otherwise (`md:<uuid>`, `serial:...`).
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub size_bytes: u64,
    pub removable: bool,
    pub rotational: Option<bool>,
    pub model: Option<String>,
    /// True when Feroxd refuses to wipe or repartition this device: the system or Feroxd live on it,
    /// something is mounted from it, or it is used by a RAID array.
    pub protected: bool,
    /// Why it is protected (empty when it is free).
    pub protected_reasons: Vec<String>,
    pub mounted_at: Vec<String>,
    pub held_by: Vec<String>,
    pub partitions: Vec<PartitionDto>,
    /// The room between and after the partitions, where a partition can be added without touching the others.
    pub free_regions: Vec<RegionDto>,
    /// Why no partition can be added to this disk (`None`: one can, when there is room).
    pub add_partition_blocked: Option<String>,
}

/// A mounted file system and the room it has.
#[derive(Serialize, Debug, PartialEq)]
pub struct VolumeDto {
    /// Where it is mounted.
    pub mount_point: String,
    /// What was mounted (`/dev/md0`).
    pub source: String,
    /// File system type (`ext4`).
    pub fs_type: String,
    /// Size of the file system.
    pub total_bytes: u64,
    /// What files take.
    pub used_bytes: u64,
    /// What can still be written.
    pub available_bytes: u64,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct PlaceDto {
    pub path: String,
    pub reason: String,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Summary {
    pub version: &'static str,
    pub daemon_uptime_seconds: u64,
    pub hostname: Option<String>,
    pub uptime_seconds: Option<u64>,
    pub load: Option<[f64; 3]>,
    pub memory: Option<MemoryDto>,
    /// The mounted file systems that hold files, with their room.
    pub volumes: Vec<VolumeDto>,
    /// The RAID arrays, with what they are doing now.
    pub raids: Vec<feroxd_sys::raid::Array>,
    /// The places Feroxd will never delete, replace or share.
    pub protected_places: Vec<PlaceDto>,
    pub disks: Vec<DiskDto>,
    pub warnings: Vec<String>,
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Disk => "disk",
        Kind::Raid => "raid",
        Kind::Virtual => "virtual",
    }
}

/// Reads the machine and builds the summary. Whatever cannot be read becomes a warning.
pub fn collect_summary(
    src: &(dyn Source + Send + Sync),
    daemon_uptime: Duration,
    anchors: &[Anchor],
) -> Summary {
    // Protecting the running system is not optional, whatever the caller declared.
    let mut anchors = anchors.to_vec();
    if !anchors.iter().any(|a| a.path == "/") {
        anchors.insert(0, Anchor::system("/", "the running system"));
    }
    let mut warnings = Vec::new();
    let mut note = |what: &str, err: &dyn std::fmt::Display| {
        warnings.push(format!("{what}: {err}"));
    };

    let hostname = match src.read("/proc/sys/kernel/hostname") {
        Ok(t) => Some(t.trim().to_owned()).filter(|t| !t.is_empty()),
        Err(e) => {
            note("hostname", &e);
            None
        }
    };
    let uptime_seconds = match src.read("/proc/uptime").map_err(|e| e.to_string()) {
        Ok(t) => procfs::parse_uptime(&t)
            .map_err(|e| note("uptime", &e))
            .ok()
            .map(|s| s as u64),
        Err(e) => {
            note("uptime", &e);
            None
        }
    };
    let load = match src.read("/proc/loadavg").map_err(|e| e.to_string()) {
        Ok(t) => procfs::parse_loadavg(&t)
            .map_err(|e| note("load", &e))
            .ok()
            .map(|l| [l.one, l.five, l.fifteen]),
        Err(e) => {
            note("load", &e);
            None
        }
    };
    let memory = match src.read("/proc/meminfo").map_err(|e| e.to_string()) {
        Ok(t) => procfs::parse_meminfo(&t)
            .map_err(|e| note("memory", &e))
            .ok()
            .map(|m| MemoryDto {
                total_kib: m.total_kib,
                used_kib: m.used_kib(),
                swap_total_kib: m.swap_total_kib,
                swap_used_kib: m.swap_total_kib.saturating_sub(m.swap_free_kib),
            }),
        Err(e) => {
            note("memory", &e);
            None
        }
    };

    let mount_table = match src.read("/proc/self/mountinfo").map_err(|e| e.to_string()) {
        Ok(t) => match mounts::parse_mountinfo(&t) {
            Ok(m) => Some(m),
            Err(e) => {
                note("mounts", &e);
                None
            }
        },
        Err(e) => {
            note("mounts", &e);
            None
        }
    };
    let mounts_known = mount_table.is_some();
    let mount_table = mount_table.unwrap_or_default();
    let (volumes, problems) = collect_volumes(src, &mount_table);
    for problem in &problems {
        note("volumes", problem);
    }

    // devices used as swap space: nothing mounted shows it, and wiping one under a running system is a disaster
    let swap: Vec<String> = src
        .read("/proc/swaps")
        .map(|t| {
            t.lines()
                .skip(1)
                .filter_map(|l| l.split_whitespace().next())
                .filter_map(|d| d.strip_prefix("/dev/"))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    // stable names of the partitions: /dev/disk/by-partuuid/<id> -> ../../sda1
    let partuuids: std::collections::HashMap<String, String> = src
        .list("/dev/disk/by-partuuid")
        .unwrap_or_default()
        .into_iter()
        .filter_map(|id| {
            let target = src.link(&format!("/dev/disk/by-partuuid/{id}")).ok()?;
            let name = target.rsplit('/').next()?.to_owned();
            Some((name, id))
        })
        .collect();
    let disk_id = |name: &str, kind: Kind| -> String {
        let read = |p: String| {
            src.read(&p)
                .ok()
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty())
        };
        if kind == Kind::Raid {
            if let Some(uuid) = read(format!("/sys/block/{name}/md/uuid")) {
                return format!("md:{uuid}");
            }
        }
        if let Some(serial) = read(format!("/sys/block/{name}/device/serial"))
            .or_else(|| read(format!("/sys/block/{name}/device/wwid")))
        {
            return format!("serial:{serial}");
        }
        format!("name:{name}")
    };
    let mut disks = Vec::new();
    match blockdev::list_devices(src) {
        Ok(devices) => {
            let guard = if mounts_known {
                Guard::new(&mount_table, &devices, &anchors)
            } else {
                Guard::default()
            };
            let mounted = |dev: Option<blockdev::DevNum>| -> Vec<String> {
                dev.map(|n| {
                    mounts::mounts_of(&mount_table, n)
                        .iter()
                        .map(|m| m.mount_point.clone())
                        .collect()
                })
                .unwrap_or_default()
            };
            // Without a readable mount table nothing can be called free: everything stays protected.
            let unreadable =
                "the list of mounted file systems could not be read, so nothing can be called free";
            for d in devices.iter().filter(|d| d.kind != Kind::Virtual) {
                let own = mounted(d.dev);
                let mut disk_reasons = guard.reasons_for(&d.name);
                let mut partitions = Vec::new();
                for p in &d.partitions {
                    let at = mounted(p.dev);
                    let mut reasons = guard.reasons_for(&p.name);
                    reasons.extend(p.holders.iter().map(|h| format!("used by {h}")));
                    if swap.contains(&p.name) {
                        reasons.push("used as swap space".to_owned());
                    }
                    if !mounts_known {
                        reasons.push(unreadable.to_owned());
                    }
                    // nothing uses it here, but it holds something. A member of the arrays of another system, an
                    // LVM or an encrypted volume may be what makes something else work (the boot zones of an old
                    // system live in such arrays): never free. A file system or swap space that nothing mounts
                    // is only data: it can be changed, the confirmation by its name says what is erased.
                    let mut holds = None;
                    if reasons.is_empty()
                        && let Some(sig) = feroxd_sys::signature::probe(
                            src,
                            &format!("/dev/{}", p.name),
                            p.size_sectors.saturating_mul(512),
                        )
                    {
                        if !matches!(
                            sig,
                            feroxd_sys::signature::Signature::FileSystem(_)
                                | feroxd_sys::signature::Signature::Swap
                        ) {
                            reasons.push(format!("it holds {sig}, which this system does not use"));
                        }
                        holds = Some(sig.code());
                    }
                    dedup(&mut reasons);
                    if !reasons.is_empty() {
                        disk_reasons.push(format!("{} is in use", p.name));
                    }
                    partitions.push(PartitionDto {
                        id: partuuids.get(&p.name).map_or_else(
                            || format!("name:{}", p.name),
                            |u| format!("partuuid:{u}"),
                        ),
                        name: p.name.clone(),
                        number: p.number,
                        start_sector: p.start_sector,
                        size_sectors: p.size_sectors,
                        mounted_at: at,
                        held_by: p.holders.clone(),
                        protected: !reasons.is_empty(),
                        protected_reasons: reasons,
                        holds,
                    });
                }
                disk_reasons.extend(d.holders.iter().map(|h| format!("used by {h}")));
                if swap.contains(&d.name) {
                    disk_reasons.push("used as swap space".to_owned());
                }
                if !mounts_known {
                    disk_reasons.push(unreadable.to_owned());
                }
                dedup(&mut disk_reasons);
                let spans: Vec<(u64, u64)> = d
                    .partitions
                    .iter()
                    .map(|p| (p.start_sector, p.size_sectors))
                    .collect();
                let (free_regions, add_partition_blocked) = if !mounts_known {
                    (Vec::new(), Some(unreadable.to_owned()))
                } else if !own.is_empty() || !d.holders.is_empty() {
                    (
                        Vec::new(),
                        Some("the disk itself is in use (mounted or part of an array)".to_owned()),
                    )
                } else if d.partitions.is_empty() {
                    (
                        Vec::new(),
                        Some("it has no partitions: prepare the whole disk instead".to_owned()),
                    )
                } else {
                    match free_regions(d.size_sectors, &spans) {
                        Ok(regions) => (regions, None),
                        Err(why) => (Vec::new(), Some(why)),
                    }
                };
                disks.push(DiskDto {
                    id: disk_id(&d.name, d.kind),
                    name: d.name.clone(),
                    kind: kind_name(d.kind),
                    size_bytes: d.size_sectors.saturating_mul(512),
                    removable: d.removable,
                    rotational: d.rotational,
                    model: d.model.clone(),
                    protected: !disk_reasons.is_empty(),
                    protected_reasons: disk_reasons,
                    mounted_at: own,
                    held_by: d.holders.clone(),
                    partitions,
                    free_regions,
                    add_partition_blocked,
                });
            }
        }
        Err(e) => note("disks", &e),
    }

    Summary {
        version: env!("CARGO_PKG_VERSION"),
        daemon_uptime_seconds: daemon_uptime.as_secs(),
        hostname,
        uptime_seconds,
        load,
        memory,
        volumes,
        raids: feroxd_sys::raid::read_arrays(src),
        protected_places: anchors
            .iter()
            .map(|a| PlaceDto {
                path: a.path.clone(),
                reason: a.reason.clone(),
            })
            .collect(),
        disks,
        warnings,
    }
}

/// The file systems that hold the user's files, not the ones the kernel makes up (`proc`, `tmpfs`...).
const REAL_FILE_SYSTEMS: [&str; 12] = [
    "ext2", "ext3", "ext4", "xfs", "btrfs", "f2fs", "jfs", "reiserfs", "vfat", "exfat", "ntfs",
    "ntfs3",
];

/// One entry per file system (a volume mounted twice, or a folder of it bind-mounted, counts once), with its room.
fn collect_volumes(
    src: &(dyn Source + Send + Sync),
    table: &[mounts::MountEntry],
) -> (Vec<VolumeDto>, Vec<String>) {
    let mut chosen: Vec<&mounts::MountEntry> = Vec::new();
    for entry in table
        .iter()
        .filter(|m| REAL_FILE_SYSTEMS.contains(&m.fs_type.as_str()))
    {
        match chosen.iter().position(|c| c.dev == entry.dev) {
            None => chosen.push(entry),
            Some(i) => {
                // prefer the mount of the whole file system, then the shortest path
                let better = (
                    entry.root == "/",
                    std::cmp::Reverse(entry.mount_point.len()),
                ) > (
                    chosen[i].root == "/",
                    std::cmp::Reverse(chosen[i].mount_point.len()),
                );
                if better {
                    chosen[i] = entry;
                }
            }
        }
    }
    let mut volumes = Vec::new();
    let mut problems = Vec::new();
    for entry in chosen {
        match src.usage(&entry.mount_point) {
            Ok(u) if u.total_bytes > 0 => volumes.push(VolumeDto {
                mount_point: entry.mount_point.clone(),
                source: entry.source.clone(),
                fs_type: entry.fs_type.clone(),
                total_bytes: u.total_bytes,
                used_bytes: u.used_bytes,
                available_bytes: u.available_bytes,
            }),
            Ok(_) => {}
            Err(e) => problems.push(format!("room on {}: {e}", entry.mount_point)),
        }
    }
    volumes.sort_by(|a, b| a.mount_point.cmp(&b.mount_point));
    (volumes, problems)
}

/// Removes repeated entries, keeping the first occurrence of each.
fn dedup(list: &mut Vec<String>) {
    let mut seen = std::collections::HashSet::new();
    list.retain(|item| seen.insert(item.clone()));
}

/// The places Feroxd must never delete, replace or share: the running system and its own files.
#[must_use]
pub fn anchors_for(config: &Config, config_path: &Path) -> Vec<Anchor> {
    let resolve = |p: &Path| {
        std::fs::canonicalize(p)
            .unwrap_or_else(|_| p.to_owned())
            .to_string_lossy()
            .into_owned()
    };
    let mut anchors = vec![Anchor::system("/", "the running system")];
    if let Ok(exe) = std::env::current_exe() {
        anchors.push(Anchor::new(resolve(&exe), "the Feroxd program"));
    }
    anchors.push(Anchor::new(
        resolve(&config.log_dir),
        "the journal of Feroxd",
    ));
    anchors.push(Anchor::new(
        resolve(&config.state_dir),
        "the state of Feroxd",
    ));
    anchors.push(Anchor::new(
        resolve(config_path),
        "the configuration of Feroxd",
    ));
    for file in config.own_files() {
        anchors.push(Anchor::new(resolve(file), "the certificate of Feroxd"));
    }
    anchors
}

/// Why a place was not accepted.
#[derive(Debug, PartialEq, Eq)]
pub enum PlaceError {
    /// The state of the machine could not be read, so nothing can be said.
    Unreadable(String),
    /// It is not a directory that exists.
    NotADirectory(String),
    /// A protected place is, contains or lies inside it.
    Refused {
        /// The place, with symbolic links resolved.
        path: String,
        /// Why it is refused.
        reasons: Vec<String>,
    },
}

impl std::fmt::Display for PlaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreadable(why) => f.write_str(why),
            Self::NotADirectory(path) => write!(f, "{path} is not an existing directory"),
            Self::Refused { path, reasons } => {
                write!(f, "{path} is protected: {}", reasons.join("; "))
            }
        }
    }
}

/// Resolves symbolic links first, so a link cannot hide a protected place.
fn resolve(target: &str) -> String {
    std::fs::canonicalize(target)
        .map_or_else(|_| target.to_owned(), |p| p.to_string_lossy().into_owned())
}

/// Asks the guard whether a place may be deleted, replaced or shared.
///
/// # Errors
/// [`PlaceError::Unreadable`] when the mounts or the disks cannot be read, [`PlaceError::Refused`] when the guard
/// says no.
pub fn authorize_place(
    src: &(dyn Source + Send + Sync),
    anchors: &[Anchor],
    target: &str,
) -> Result<PathAuthorization, PlaceError> {
    let table = src
        .read("/proc/self/mountinfo")
        .map_err(|e| e.to_string())
        .and_then(|t| mounts::parse_mountinfo(&t).map_err(|e| e.to_string()))
        .map_err(|e| {
            PlaceError::Unreadable(format!("cannot read the mounted file systems: {e}"))
        })?;
    let devices = blockdev::list_devices(src)
        .map_err(|e| PlaceError::Unreadable(format!("cannot read the disks: {e}")))?;
    let guard = Guard::new(&table, &devices, anchors);
    let path = resolve(target);
    guard
        .authorize_path(&table, &path)
        .map_err(|refusal| PlaceError::Refused {
            path,
            reasons: refusal.reasons,
        })
}

/// Like [`authorize_place`], and the place must be an existing directory (what a share needs).
///
/// # Errors
/// As [`authorize_place`], and [`PlaceError::NotADirectory`].
pub fn authorize_share_directory(
    src: &(dyn Source + Send + Sync),
    anchors: &[Anchor],
    target: &str,
) -> Result<PathAuthorization, PlaceError> {
    let authorization = authorize_place(src, anchors, target)?;
    if src.list(authorization.path()).is_err() {
        return Err(PlaceError::NotADirectory(authorization.path().to_owned()));
    }
    Ok(authorization)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const MIB: u64 = ALIGN_SECTORS;

    fn region(start: u64, size: u64) -> RegionDto {
        RegionDto {
            start_sector: start,
            size_sectors: size,
        }
    }

    #[test]
    fn the_room_between_and_after_the_partitions_is_found() {
        // 100 MiB disk: a partition from 1 MiB to 11 MiB, a gap, another from 31 MiB to 51 MiB
        let regions = free_regions(100 * MIB, &[(MIB, 10 * MIB), (31 * MIB, 20 * MIB)]).unwrap();
        assert_eq!(
            regions,
            vec![
                region(11 * MIB, 20 * MIB),
                // the last MiB is kept for the copy of a GPT
                region(51 * MIB, 48 * MIB),
            ]
        );
    }

    #[test]
    fn what_is_not_aligned_or_too_small_is_not_offered() {
        // a gap of half a MiB is not a region; the start is rounded up to the next MiB
        let regions = free_regions(
            100 * MIB,
            &[(MIB, 10 * MIB + 100), (11 * MIB + 1024, 80 * MIB)],
        )
        .unwrap();
        assert!(
            regions.is_empty()
                || regions
                    .iter()
                    .all(|r| r.start_sector % MIB == 0 && r.size_sectors % MIB == 0)
        );
        assert!(
            free_regions(100 * MIB, &[(MIB, 99 * MIB - 1)])
                .unwrap()
                .is_empty()
        );
        // the whole disk but the first and the last MiB
        assert_eq!(
            free_regions(100 * MIB, &[(MIB, MIB)]).unwrap(),
            vec![region(2 * MIB, 97 * MIB)]
        );
    }

    #[test]
    fn an_unusual_layout_is_refused_instead_of_guessed() {
        assert!(
            free_regions(100 * MIB, &[(MIB, 10 * MIB), (2 * MIB, 5 * MIB)]).is_err(),
            "overlap"
        );
        assert!(
            free_regions(100 * MIB, &[(MIB, 10 * MIB), (11 * MIB, 2)]).is_err(),
            "an extended partition"
        );
    }
}
