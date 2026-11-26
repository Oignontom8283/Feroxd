//! Disks and partitions as the kernel describes them in `/sys/block`.

use crate::source::Source;
use std::io;

/// What kind of block device it is, from its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A physical or virtual disk (`sda`, `vda`, `nvme0n1`, `mmcblk0`).
    Disk,
    /// A software RAID array (`md0`).
    Raid,
    /// Anything virtual that is not storage Feroxd manages (`loop`, `ram`, `zram`, device-mapper).
    Virtual,
}

/// A device number (`major:minor`), which identifies a block device whatever name it is mounted under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DevNum {
    /// Major number.
    pub major: u32,
    /// Minor number.
    pub minor: u32,
}

impl DevNum {
    /// Parses the `8:17` form used by `/sys/.../dev` and `/proc/self/mountinfo`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (major, minor) = text.trim().split_once(':')?;
        Some(Self {
            major: major.parse().ok()?,
            minor: minor.parse().ok()?,
        })
    }
}

/// One partition of a disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partition {
    /// Kernel name (`sda1`).
    pub name: String,
    /// Partition number in the table.
    pub number: u32,
    /// First sector (512-byte sectors, as the kernel reports).
    pub start_sector: u64,
    /// Size in 512-byte sectors.
    pub size_sectors: u64,
    /// Device number, when the kernel exposes it.
    pub dev: Option<DevNum>,
    /// Devices built on top of this partition (a RAID array, a device-mapper volume): it is in use.
    pub holders: Vec<String>,
}

/// A block device and its partitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockDevice {
    /// Kernel name (`sda`).
    pub name: String,
    /// What it is.
    pub kind: Kind,
    /// Device number, when the kernel exposes it.
    pub dev: Option<DevNum>,
    /// Size in 512-byte sectors.
    pub size_sectors: u64,
    /// Removable media (USB stick, card reader).
    pub removable: bool,
    /// `Some(true)` for a spinning disk, `Some(false)` for flash, `None` if unknown.
    pub rotational: Option<bool>,
    /// Model string, trimmed, when the kernel exposes one.
    pub model: Option<String>,
    /// Devices built directly on top of the whole disk (RAID, device-mapper...).
    pub holders: Vec<String>,
    /// Partitions, ordered by number.
    pub partitions: Vec<Partition>,
}

impl BlockDevice {
    /// Size in bytes.
    #[must_use]
    pub fn size_bytes(&self) -> u64 {
        self.size_sectors.saturating_mul(512)
    }
}

/// Classifies a device by its kernel name.
#[must_use]
pub fn kind_of(name: &str) -> Kind {
    let digits_after = |prefix: &str| {
        name.strip_prefix(prefix)
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
    };
    if digits_after("md") {
        Kind::Raid
    } else if ["loop", "ram", "zram", "dm-", "nbd", "sr", "fd"]
        .iter()
        .any(|p| name.starts_with(p))
    {
        Kind::Virtual
    } else {
        Kind::Disk
    }
}

fn read_u64(src: &(impl Source + ?Sized), path: &str) -> Option<u64> {
    src.read(path).ok()?.trim().parse().ok()
}

fn read_dev(src: &(impl Source + ?Sized), path: &str) -> Option<DevNum> {
    DevNum::parse(&src.read(path).ok()?)
}

fn read_trimmed(src: &(impl Source + ?Sized), path: &str) -> Option<String> {
    let text = src.read(path).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// Reads one device from `/sys/block/<name>`. Returns `None` when its size cannot be read:
/// a device Feroxd cannot measure is not listed rather than listed with invented numbers.
pub fn read_device(src: &(impl Source + ?Sized), name: &str) -> Option<BlockDevice> {
    let base = format!("/sys/block/{name}");
    let size_sectors = read_u64(src, &format!("{base}/size"))?;
    let removable = read_u64(src, &format!("{base}/removable")) == Some(1);
    let rotational = read_u64(src, &format!("{base}/queue/rotational")).map(|v| v == 1);
    let model = read_trimmed(src, &format!("{base}/device/model"));

    let mut partitions = Vec::new();
    if let Ok(children) = src.list(&base) {
        for child in children.iter().filter(|c| c.starts_with(name)) {
            let part = format!("{base}/{child}");
            let (Some(number), Some(start), Some(size)) = (
                read_u64(src, &format!("{part}/partition")),
                read_u64(src, &format!("{part}/start")),
                read_u64(src, &format!("{part}/size")),
            ) else {
                continue;
            };
            partitions.push(Partition {
                name: child.clone(),
                number: u32::try_from(number).unwrap_or(u32::MAX),
                start_sector: start,
                size_sectors: size,
                dev: read_dev(src, &format!("{part}/dev")),
                holders: src.list(&format!("{part}/holders")).unwrap_or_default(),
            });
        }
    }
    partitions.sort_by_key(|p| p.number);

    Some(BlockDevice {
        name: name.to_owned(),
        kind: kind_of(name),
        dev: read_dev(src, &format!("{base}/dev")),
        holders: src.list(&format!("{base}/holders")).unwrap_or_default(),
        size_sectors,
        removable,
        rotational,
        model,
        partitions,
    })
}

/// Lists every block device in `/sys/block`.
///
/// # Errors
/// When `/sys/block` itself cannot be read.
pub fn list_devices(src: &(impl Source + ?Sized)) -> io::Result<Vec<BlockDevice>> {
    Ok(src
        .list("/sys/block")?
        .iter()
        .filter_map(|name| read_device(src, name))
        .collect())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::source::FakeFs;

    /// Two 500 GB disks laid out like the reference NAS (model strings are examples), a RAID array and a loop device.
    fn reference_nas() -> FakeFs {
        let mut fs = FakeFs::new();
        for (disk, model) in [("sda", "WDC WD5000AAKX-0"), ("sdb", "WDC WD5000AAKX-0")] {
            let b = format!("/sys/block/{disk}");
            fs = fs
                .with(&format!("{b}/size"), "976773168\n")
                .with(
                    &format!("{b}/dev"),
                    if disk == "sda" { "8:0\n" } else { "8:16\n" },
                )
                .with(&format!("{b}/removable"), "0\n")
                .with(&format!("{b}/queue/rotational"), "1\n")
                .with(&format!("{b}/device/model"), &format!("{model}   \n"));
            for (n, start, size) in [
                (1, 2048, 33_554_432_u64),
                (2, 33_556_480, 262_144),
                (3, 33_818_624, 942_954_544),
            ] {
                let p = format!("{b}/{disk}{n}");
                fs = fs
                    .with(&format!("{p}/partition"), &format!("{n}\n"))
                    .with(
                        &format!("{p}/dev"),
                        &format!("8:{}\n", if disk == "sda" { n } else { 16 + n }),
                    )
                    .with(&format!("{p}/start"), &format!("{start}\n"))
                    .with(&format!("{p}/size"), &format!("{size}\n"));
                if n == 3 {
                    // the third partition of each disk is a member of the RAID array md0
                    fs = fs.with(&format!("{p}/holders/md0"), "");
                }
            }
        }
        fs.with("/sys/block/md0/size", "33554432\n")
            .with("/sys/block/md0/removable", "0\n")
            .with("/sys/block/loop0/size", "0\n")
    }

    #[test]
    fn reads_the_disks_with_their_partitions() {
        let devs = list_devices(&reference_nas()).unwrap();
        let names: Vec<&str> = devs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["loop0", "md0", "sda", "sdb"]);
        let sda = devs.iter().find(|d| d.name == "sda").unwrap();
        assert_eq!(sda.kind, Kind::Disk);
        assert_eq!(sda.size_sectors, 976_773_168);
        assert_eq!(sda.size_bytes(), 500_107_862_016);
        assert_eq!(sda.rotational, Some(true));
        assert!(!sda.removable);
        assert_eq!(sda.model.as_deref(), Some("WDC WD5000AAKX-0"));
        assert_eq!(sda.partitions.len(), 3);
        assert_eq!(sda.partitions[1].name, "sda2");
        assert_eq!(sda.partitions[1].start_sector, 33_556_480);
        assert_eq!(sda.partitions[2].size_sectors, 942_954_544);
        assert!(sda.holders.is_empty());
        assert!(sda.partitions[0].holders.is_empty());
        assert_eq!(sda.partitions[2].holders, ["md0"]);
        assert_eq!(sda.dev, Some(DevNum { major: 8, minor: 0 }));
        assert_eq!(sda.partitions[1].dev, Some(DevNum { major: 8, minor: 2 }));
    }

    #[test]
    fn classifies_by_name() {
        assert_eq!(kind_of("sda"), Kind::Disk);
        assert_eq!(kind_of("nvme0n1"), Kind::Disk);
        assert_eq!(kind_of("mmcblk0"), Kind::Disk);
        assert_eq!(kind_of("md0"), Kind::Raid);
        assert_eq!(kind_of("md127"), Kind::Raid);
        assert_eq!(kind_of("mdx"), Kind::Disk);
        assert_eq!(kind_of("loop3"), Kind::Virtual);
        assert_eq!(kind_of("dm-0"), Kind::Virtual);
        assert_eq!(kind_of("zram0"), Kind::Virtual);
    }

    #[test]
    fn a_device_that_cannot_be_measured_is_not_listed() {
        let fs = FakeFs::new().with("/sys/block/sdc/removable", "0\n");
        assert!(list_devices(&fs).unwrap().is_empty());
        let fs = FakeFs::new().with("/sys/block/sdc/size", "not a number\n");
        assert!(list_devices(&fs).unwrap().is_empty());
    }

    #[test]
    fn a_partition_with_missing_fields_is_skipped_not_guessed() {
        let fs = FakeFs::new()
            .with("/sys/block/sda/size", "1000\n")
            .with("/sys/block/sda/sda1/partition", "1\n")
            .with("/sys/block/sda/sda1/start", "2048\n");
        let sda = list_devices(&fs).unwrap().remove(0);
        assert!(sda.partitions.is_empty());
    }

    #[test]
    fn device_numbers_parse_strictly() {
        assert_eq!(
            DevNum::parse(
                "9:127
"
            ),
            Some(DevNum {
                major: 9,
                minor: 127
            })
        );
        assert_eq!(DevNum::parse("9"), None);
        assert_eq!(DevNum::parse("a:b"), None);
        assert_eq!(DevNum::parse(""), None);
    }

    #[test]
    fn removable_media_is_flagged() {
        let fs = FakeFs::new()
            .with("/sys/block/sdc/size", "15728640\n")
            .with("/sys/block/sdc/removable", "1\n");
        assert!(list_devices(&fs).unwrap()[0].removable);
    }
}
