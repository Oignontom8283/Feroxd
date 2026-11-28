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
}

#[derive(Serialize, Debug, PartialEq)]
pub struct DiskDto {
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
                    reasons.extend(at.iter().map(|m| format!("mounted at {m}")));
                    reasons.extend(p.holders.iter().map(|h| format!("used by {h}")));
                    if !mounts_known {
                        reasons.push(unreadable.to_owned());
                    }
                    dedup(&mut reasons);
                    if !reasons.is_empty() {
                        disk_reasons.push(format!("{} is in use", p.name));
                    }
                    partitions.push(PartitionDto {
                        name: p.name.clone(),
                        number: p.number,
                        start_sector: p.start_sector,
                        size_sectors: p.size_sectors,
                        mounted_at: at,
                        held_by: p.holders.clone(),
                        protected: !reasons.is_empty(),
                        protected_reasons: reasons,
                    });
                }
                disk_reasons.extend(own.iter().map(|m| format!("mounted at {m}")));
                disk_reasons.extend(d.holders.iter().map(|h| format!("used by {h}")));
                if !mounts_known {
                    disk_reasons.push(unreadable.to_owned());
                }
                dedup(&mut disk_reasons);
                disks.push(DiskDto {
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
