//! The guard: what Feroxd must never delete, format, resize, unmount or otherwise alter.
//!
//! Two places are protected, whatever the user asks and whatever the interface shows:
//!
//! * the place where the running system lives (the file system mounted on `/`, and everything it is built on:
//!   a RAID array, its member partitions, device-mapper volumes);
//! * the places where Feroxd itself lives (its program, its data, its journal, its configuration).
//!
//! Protection works on *locations*, not on names: a path is resolved to the file system it is on and the place
//! inside it, so a system that lives in a directory of a data volume (`/debian` of `/dev/md0`) protects that
//! directory and everything above it, while leaving the rest of the volume free for shares.
//!
//! Every destructive operation must first obtain an authorization from the guard. The authorization types can
//! only be built here, so code that forgets to ask does not compile.

use crate::blockdev::{BlockDevice, DevNum};
use crate::mounts::MountEntry;
use std::collections::BTreeMap;
use std::fmt;

/// A path that has to be protected, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    /// Absolute path of something that is in use (`/`, the program, the data directory...).
    pub path: String,
    /// What it is, shown to the user.
    pub reason: String,
    /// True for the root of the running system. When the system owns its whole file system (an ordinary
    /// server), only its system directories are protected, not every folder that happens to be on the same disk.
    pub system: bool,
}

impl Anchor {
    /// Builds an anchor: this exact place and everything inside it is protected.
    #[must_use]
    pub fn new(path: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            reason: reason.into(),
            system: false,
        }
    }

    /// The root of the running system (`/`).
    #[must_use]
    pub fn system(path: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            reason: reason.into(),
            system: true,
        }
    }
}

/// The directories that make up a running Linux system. On an ordinary server the data of the users (`/home`,
/// `/srv`, `/mnt`, `/opt`, `/tmp`...) is on the same disk but is not the system.
pub const SYSTEM_DIRECTORIES: [&str; 15] = [
    "bin", "boot", "dev", "etc", "lib", "lib32", "lib64", "libx32", "proc", "root", "run", "sbin",
    "sys", "usr", "var",
];

/// The components of an absolute path, with `.` and `..` resolved lexically. `None` for a relative path.
///
/// Symbolic links are not resolved here: callers must canonicalize a path before asking about it.
#[must_use]
pub fn normalize(path: &str) -> Option<Vec<String>> {
    if !path.starts_with('/') {
        return None;
    }
    let mut out: Vec<String> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            p => out.push(p.to_owned()),
        }
    }
    Some(out)
}

/// Where a path really is: on which file system, and where inside that file system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    /// Device number of the file system.
    pub dev: DevNum,
    /// Components of the place inside the file system (`["debian", "usr"]` for `/usr` when the system is the
    /// `debian` directory of a volume).
    pub inside: Vec<String>,
}

/// Finds the file system a path is on. When several mounts cover the path, the most specific one wins,
/// and among mounts on the same place the last one (the visible one).
#[must_use]
pub fn locate(mounts: &[MountEntry], path: &[String]) -> Option<Location> {
    let mut best: Option<(usize, &MountEntry)> = None;
    for m in mounts {
        let Some(point) = normalize(&m.mount_point) else {
            continue;
        };
        if is_prefix(&point, path) && best.is_none_or(|(len, _)| point.len() >= len) {
            best = Some((point.len(), m));
        }
    }
    let (len, mount) = best?;
    let mut inside = normalize(&mount.root)?;
    inside.extend(path[len..].iter().cloned());
    Some(Location {
        dev: mount.dev,
        inside,
    })
}

fn is_prefix(prefix: &[String], whole: &[String]) -> bool {
    whole.len() >= prefix.len() && whole[..prefix.len()] == prefix[..]
}

#[derive(Debug)]
struct Tree {
    dev: DevNum,
    inside: Vec<String>,
    reason: String,
}

/// Why something was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// What the operation wanted to touch.
    pub subject: String,
    /// Every reason, in plain words.
    pub reasons: Vec<String>,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "refused to alter {}: {}",
            self.subject,
            self.reasons.join("; ")
        )
    }
}

impl std::error::Error for Refusal {}

/// Permission to alter a whole disk or any other block device. Only [`Guard::authorize_device`] builds it.
#[derive(Debug)]
#[must_use]
pub struct DeviceAuthorization {
    name: String,
}

impl DeviceAuthorization {
    /// The device that may be altered.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Permission to alter one partition. Only [`Guard::authorize_partition`] builds it.
#[derive(Debug)]
#[must_use]
pub struct PartitionAuthorization {
    name: String,
}

impl PartitionAuthorization {
    /// The partition that may be altered.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Permission to delete or replace files at a place. Only [`Guard::authorize_path`] builds it.
#[derive(Debug)]
#[must_use]
pub struct PathAuthorization {
    path: String,
}

impl PathAuthorization {
    /// The place that may be altered.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }
}

/// The protections computed from what is mounted and built on what.
#[derive(Debug, Default)]
pub struct Guard {
    trees: Vec<Tree>,
    /// Devices or partitions that carry something protected, with the reasons.
    carrying: BTreeMap<String, Vec<String>>,
    /// Whole disks that contain a protected partition.
    holding: BTreeMap<String, Vec<String>>,
}

impl Guard {
    /// Computes the protections for the given anchors, mounts and block devices.
    #[must_use]
    pub fn new(mounts: &[MountEntry], devices: &[BlockDevice], anchors: &[Anchor]) -> Self {
        let mut trees = Vec::new();
        for anchor in anchors {
            let Some(location) = normalize(&anchor.path).and_then(|p| locate(mounts, &p)) else {
                continue;
            };
            if anchor.system && location.inside.is_empty() {
                // the system owns this whole file system: protect what makes the system, not the user's data
                for dir in SYSTEM_DIRECTORIES {
                    trees.push(Tree {
                        dev: location.dev,
                        inside: vec![dir.to_owned()],
                        reason: anchor.reason.clone(),
                    });
                }
            } else {
                trees.push(Tree {
                    dev: location.dev,
                    inside: location.inside,
                    reason: anchor.reason.clone(),
                });
            }
        }

        // Every block device and partition, with its device number and what is built on it.
        let mut all: Vec<(&str, Option<DevNum>, &[String])> = Vec::new();
        for d in devices {
            all.push((&d.name, d.dev, &d.holders));
            for p in &d.partitions {
                all.push((&p.name, p.dev, &p.holders));
            }
        }

        let mut carrying: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for tree in &trees {
            for (name, dev, _) in &all {
                if *dev == Some(tree.dev) {
                    push_unique(
                        carrying.entry((*name).to_owned()).or_default(),
                        &tree.reason,
                    );
                }
            }
        }
        // What the protected devices are built on is protected too (a RAID's members, a volume's disks...).
        for _ in 0..16 {
            let mut changed = false;
            for (name, _, holders) in &all {
                for holder in *holders {
                    let Some(reasons) = carrying.get(holder).cloned() else {
                        continue;
                    };
                    let entry = carrying.entry((*name).to_owned()).or_default();
                    for reason in reasons {
                        let text = if reason.ends_with(&format!("(through {holder})")) {
                            reason
                        } else {
                            format!("{reason} (through {holder})")
                        };
                        changed |= push_unique(entry, &text);
                    }
                }
            }
            if !changed {
                break;
            }
        }

        let mut holding: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for d in devices {
            for p in &d.partitions {
                if carrying.contains_key(&p.name) {
                    push_unique(
                        holding.entry(d.name.clone()).or_default(),
                        &format!("it contains {}, which is protected", p.name),
                    );
                }
            }
        }

        Self {
            trees,
            carrying,
            holding,
        }
    }

    /// Why this device or partition carries something protected (empty: nothing).
    #[must_use]
    pub fn reasons_for(&self, name: &str) -> Vec<String> {
        let mut out = self.carrying.get(name).cloned().unwrap_or_default();
        if let Some(more) = self.holding.get(name) {
            out.extend(more.iter().cloned());
        }
        out
    }

    /// Permission to wipe, repartition, format or otherwise change a **whole** device.
    ///
    /// # Errors
    /// If the device, or one of its partitions, carries the running system or Feroxd.
    pub fn authorize_device(&self, name: &str) -> Result<DeviceAuthorization, Refusal> {
        let reasons = self.reasons_for(name);
        if reasons.is_empty() {
            Ok(DeviceAuthorization {
                name: name.to_owned(),
            })
        } else {
            Err(Refusal {
                subject: name.to_owned(),
                reasons,
            })
        }
    }

    /// Permission to change one partition (delete, format, resize, unmount).
    ///
    /// Other partitions of a disk that carries the system stay available: only the partitions that carry
    /// something protected are refused.
    ///
    /// # Errors
    /// If this partition carries the running system or Feroxd.
    pub fn authorize_partition(&self, name: &str) -> Result<PartitionAuthorization, Refusal> {
        match self.carrying.get(name) {
            None => Ok(PartitionAuthorization {
                name: name.to_owned(),
            }),
            Some(reasons) => Err(Refusal {
                subject: name.to_owned(),
                reasons: reasons.clone(),
            }),
        }
    }

    /// Why a path may not be deleted, replaced or shared (empty: it may).
    ///
    /// A path is protected when it is inside a protected place **or contains one** (deleting or sharing
    /// `/media/md0` would delete or expose the system that lives in `/media/md0/debian`).
    #[must_use]
    pub fn path_reasons(&self, mounts: &[MountEntry], path: &str) -> Vec<String> {
        let Some(components) = normalize(path) else {
            return vec!["the path is not absolute".to_owned()];
        };
        let Some(location) = locate(mounts, &components) else {
            return vec!["Feroxd cannot tell which file system this path is on".to_owned()];
        };
        let mut reasons = Vec::new();
        for tree in &self.trees {
            if tree.dev != location.dev {
                continue;
            }
            if is_prefix(&tree.inside, &location.inside) {
                push_unique(&mut reasons, &format!("it is part of {}", tree.reason));
            } else if is_prefix(&location.inside, &tree.inside) {
                push_unique(&mut reasons, &format!("it contains {}", tree.reason));
            }
        }
        reasons
    }

    /// Permission to delete, replace or share the content of a path.
    ///
    /// # Errors
    /// If the path is, is inside, or contains a protected place.
    pub fn authorize_path(
        &self,
        mounts: &[MountEntry],
        path: &str,
    ) -> Result<PathAuthorization, Refusal> {
        let reasons = self.path_reasons(mounts, path);
        if reasons.is_empty() {
            Ok(PathAuthorization {
                path: path.to_owned(),
            })
        } else {
            Err(Refusal {
                subject: path.to_owned(),
                reasons,
            })
        }
    }
}

/// Adds `text` unless it is already there; says whether it was added.
fn push_unique(list: &mut Vec<String>, text: &str) -> bool {
    if list.iter().any(|t| t == text) {
        false
    } else {
        list.push(text.to_owned());
        true
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::blockdev::list_devices;
    use crate::mounts::parse_mountinfo;
    use crate::source::FakeFs;

    /// The reference NAS: the system is the `debian` directory of the RAID volume `md0`, which is built on the
    /// third partition of both disks; a third disk is untouched.
    fn reference() -> (Vec<MountEntry>, Vec<BlockDevice>) {
        let mounts = parse_mountinfo(
            "22 1 9:0 /debian / rw - ext4 /dev/md0 rw\n35 22 9:0 / /media/md0 rw - ext4 /dev/md0 rw\n",
        )
        .unwrap();
        let mut fs = FakeFs::new()
            .with("/sys/block/md0/size", "33554432\n")
            .with("/sys/block/md0/dev", "9:0\n");
        for (disk, minor) in [("sda", 0_u32), ("sdb", 16)] {
            let b = format!("/sys/block/{disk}");
            fs = fs
                .with(&format!("{b}/size"), "976773168\n")
                .with(&format!("{b}/dev"), &format!("8:{minor}\n"));
            for (n, start) in [(1_u32, 2048_u64), (3, 33_818_624)] {
                let p = format!("{b}/{disk}{n}");
                fs = fs
                    .with(&format!("{p}/partition"), &format!("{n}\n"))
                    .with(&format!("{p}/dev"), &format!("8:{}\n", minor + n))
                    .with(&format!("{p}/start"), &format!("{start}\n"))
                    .with(&format!("{p}/size"), "1000000\n");
                if n == 3 {
                    fs = fs.with(&format!("{p}/holders/md0"), "");
                }
            }
        }
        fs = fs
            .with("/sys/block/sdc/size", "1953525168\n")
            .with("/sys/block/sdc/dev", "8:32\n")
            .with("/sys/block/sdc/sdc1/partition", "1\n")
            .with("/sys/block/sdc/sdc1/dev", "8:33\n")
            .with("/sys/block/sdc/sdc1/start", "2048\n")
            .with("/sys/block/sdc/sdc1/size", "1000000\n");
        (mounts, list_devices(&fs).unwrap())
    }

    fn anchors() -> Vec<Anchor> {
        vec![
            Anchor::system("/", "the running system"),
            Anchor::new("/usr/local/bin/feroxd", "the Feroxd program"),
            Anchor::new("/var/lib/feroxd", "the data of Feroxd"),
        ]
    }

    fn guard() -> (Guard, Vec<MountEntry>) {
        let (mounts, devices) = reference();
        (Guard::new(&mounts, &devices, &anchors()), mounts)
    }

    #[test]
    fn paths_are_normalized_lexically() {
        assert_eq!(normalize("/a/b/../c/./d//e").unwrap(), ["a", "c", "d", "e"]);
        assert_eq!(normalize("/").unwrap(), Vec::<String>::new());
        assert_eq!(normalize("/..").unwrap(), Vec::<String>::new());
        assert_eq!(normalize("relative/path"), None);
        assert_eq!(normalize(""), None);
    }

    #[test]
    fn a_path_is_located_by_the_most_specific_mount() {
        let (mounts, _) = reference();
        let at = |p: &str| locate(&mounts, &normalize(p).unwrap()).unwrap();
        assert_eq!(at("/usr/lib").inside, ["debian", "usr", "lib"]);
        assert_eq!(at("/media/md0").inside, Vec::<String>::new());
        assert_eq!(at("/media/md0/Public/file").inside, ["Public", "file"]);
        assert_eq!(at("/media/md0/debian/etc").inside, ["debian", "etc"]);
    }

    #[test]
    fn the_system_volume_its_members_and_their_disks_are_protected() {
        let (g, _) = guard();
        assert!(g.reasons_for("md0")[0].contains("the running system"));
        for member in ["sda3", "sdb3"] {
            let r = g.reasons_for(member);
            assert!(
                r.iter().any(|t| t.contains("(through md0)")),
                "{member}: {r:?}"
            );
        }
        for disk in ["sda", "sdb"] {
            let r = g.reasons_for(disk);
            assert!(
                r.iter()
                    .any(|t| t.contains("contains") && t.contains("protected")),
                "{disk}: {r:?}"
            );
        }
        assert!(g.reasons_for("sdc").is_empty());
        assert!(g.reasons_for("sdc1").is_empty());
        assert!(g.reasons_for("unknown-device").is_empty());
    }

    #[test]
    fn whole_disks_of_the_system_cannot_be_wiped_but_their_free_partitions_can_be_changed() {
        let (g, _) = guard();
        for name in ["md0", "sda", "sdb", "sda3", "sdb3"] {
            let refusal = g.authorize_device(name).unwrap_err();
            assert_eq!(refusal.subject, name);
            assert!(!refusal.reasons.is_empty());
        }
        assert!(g.authorize_device("sdc").is_ok());
        // sda1 is not part of the system: it may be changed even though its disk carries the system.
        assert!(g.authorize_partition("sda1").is_ok());
        assert!(g.authorize_partition("sda3").is_err());
        assert!(g.authorize_partition("md0").is_err());
        assert_eq!(g.authorize_device("sdc").unwrap().name(), "sdc");
    }

    #[test]
    fn the_system_directory_and_everything_above_it_are_protected_but_data_is_not() {
        let (g, mounts) = guard();
        let refused = |p: &str| g.authorize_path(&mounts, p).is_err();
        // the system, seen from inside and from the data volume
        assert!(refused("/"));
        assert!(refused("/usr/lib"));
        assert!(refused("/etc/passwd"));
        assert!(refused("/media/md0/debian"));
        assert!(refused("/media/md0/debian/usr/lib"));
        // the whole data volume contains the system: deleting or sharing it is refused
        assert!(refused("/media/md0"));
        // data next to the system is free
        assert!(!refused("/media/md0/Public"));
        assert!(!refused("/media/md0/Public/photos"));
        assert!(!refused("/media/md0/Maman"));
        // ".." cannot be used to hide a protected place...
        assert!(refused("/media/md0/Public/../debian/etc"));
        // ...nor to reach free data from a protected path.
        assert!(!refused("/media/md0/debian/../Public"));
    }

    #[test]
    fn on_a_classic_server_only_the_system_directories_are_protected() {
        // The system owns its whole file system, as on an ordinary server: /srv and /home are on the same disk
        // but are the user's data, so they stay available (for shares, for example).
        let mounts = parse_mountinfo("22 1 9:0 / / rw - ext4 /dev/md0 rw\n").unwrap();
        let g = Guard::new(
            &mounts,
            &[],
            &[
                Anchor::system("/", "the running system"),
                Anchor::new("/var/lib/feroxd", "the data of Feroxd"),
            ],
        );
        let refused = |p: &str| g.authorize_path(&mounts, p).is_err();
        for p in [
            "/",
            "/usr",
            "/usr/lib",
            "/etc",
            "/etc/samba",
            "/var",
            "/var/lib/feroxd",
            "/boot",
            "/root",
            "/bin",
            "/lib/modules",
            "/sbin",
            "/proc",
            "/dev",
            "/sys",
            "/run",
        ] {
            assert!(refused(p), "{p} must be refused");
        }
        for p in [
            "/srv",
            "/srv/share",
            "/home",
            "/home/maman",
            "/mnt/data",
            "/opt/tool",
            "/tmp",
        ] {
            assert!(!refused(p), "{p} must be allowed");
        }
        // the root itself is refused because it contains the system
        let r = g.path_reasons(&mounts, "/");
        assert!(
            r.iter().any(|t| t.contains("contains the running system")),
            "{r:?}"
        );
    }

    #[test]
    fn the_reasons_say_what_is_protected() {
        let (g, mounts) = guard();
        let r = g.path_reasons(&mounts, "/media/md0");
        assert!(
            r.iter().any(|t| t.contains("contains the running system")),
            "{r:?}"
        );
        let r = g.path_reasons(&mounts, "/media/md0/debian/var/lib/feroxd");
        assert!(
            r.iter().any(|t| t.contains("part of the data of Feroxd")),
            "{r:?}"
        );
        let text = g
            .authorize_path(&mounts, "/usr/bin")
            .unwrap_err()
            .to_string();
        assert!(text.starts_with("refused to alter /usr/bin: "), "{text}");
    }

    #[test]
    fn relative_and_unlocatable_paths_are_refused() {
        let (g, mounts) = guard();
        assert!(g.authorize_path(&mounts, "Public").is_err());
        assert!(g.authorize_path(&mounts, "").is_err());
        // no mount covers this path: Feroxd cannot know what it is, so it does not touch it
        let only_data = parse_mountinfo("35 22 9:0 / /media/md0 rw - ext4 /dev/md0 rw\n").unwrap();
        let g2 = Guard::new(&only_data, &[], &[]);
        let r = g2.authorize_path(&only_data, "/srv/elsewhere").unwrap_err();
        assert!(r.reasons[0].contains("cannot tell"));
    }

    #[test]
    fn feroxd_own_place_is_protected_on_a_separate_data_volume() {
        // New layout: the system has its own volume (9:1); data and Feroxd's files are on another one (9:0).
        let mounts = parse_mountinfo(
            "22 1 9:1 / / rw - ext4 /dev/md1 rw\n40 22 9:0 / /srv/data rw - ext4 /dev/md0 rw\n41 22 9:0 /feroxd /var/lib/feroxd rw - ext4 /dev/md0 rw\n",
        )
        .unwrap();
        let g = Guard::new(
            &mounts,
            &[],
            &[
                Anchor::new("/", "the running system"),
                Anchor::new("/var/lib/feroxd", "the data of Feroxd"),
            ],
        );
        let refused = |p: &str| g.authorize_path(&mounts, p).is_err();
        assert!(refused("/"));
        assert!(refused("/etc"));
        assert!(refused("/var/lib/feroxd/state"));
        assert!(
            refused("/srv/data/feroxd"),
            "the same directory seen from the data mount"
        );
        assert!(refused("/srv/data"), "it contains Feroxd's data");
        assert!(!refused("/srv/data/Public"));
        assert!(!refused("/srv/data/Maman/photos"));
    }

    #[test]
    fn a_stack_of_devices_is_followed_all_the_way_down() {
        // md0 sits on dm-0 which sits on sda3; the system is on md0.
        let mounts = parse_mountinfo("22 1 9:0 / / rw - ext4 /dev/md0 rw\n").unwrap();
        let fs = FakeFs::new()
            .with("/sys/block/md0/size", "100\n")
            .with("/sys/block/md0/dev", "9:0\n")
            .with("/sys/block/dm-0/size", "100\n")
            .with("/sys/block/dm-0/dev", "253:0\n")
            .with("/sys/block/dm-0/holders/md0", "")
            .with("/sys/block/sda/size", "1000\n")
            .with("/sys/block/sda/dev", "8:0\n")
            .with("/sys/block/sda/sda3/partition", "3\n")
            .with("/sys/block/sda/sda3/dev", "8:3\n")
            .with("/sys/block/sda/sda3/start", "10\n")
            .with("/sys/block/sda/sda3/size", "100\n")
            .with("/sys/block/sda/sda3/holders/dm-0", "");
        let devices = list_devices(&fs).unwrap();
        let g = Guard::new(&mounts, &devices, &[Anchor::new("/", "the running system")]);
        assert!(g.authorize_partition("sda3").is_err());
        assert!(g.authorize_device("dm-0").is_err());
        assert!(g.authorize_device("sda").is_err());
    }
}
