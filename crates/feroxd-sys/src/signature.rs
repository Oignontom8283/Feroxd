//! What a partition or a disk holds, read from its first and last bytes (read only): a member of a RAID array, a
//! file system, swap, LVM, encryption. A partition that holds something is never free, even when nothing on this
//! system uses it now (the RAID arrays of another system, a disk taken from another machine).

use crate::source::Source;

const MD_MAGIC: u32 = 0xa92b_4efc;

/// What was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signature {
    /// A member of a RAID array.
    RaidMember {
        /// Metadata 0.90: its number (`md9`); 1.x: its name (`host:data`).
        array: String,
    },
    /// A file system, of this kind.
    FileSystem(&'static str),
    /// Swap space.
    Swap,
    /// An LVM physical volume.
    Lvm,
    /// A LUKS encrypted volume.
    Encrypted,
}

impl Signature {
    /// A short code for the interface: `raid:md9`, `fs:ext2/3/4`, `swap`, `lvm`, `luks`.
    #[must_use]
    pub fn code(&self) -> String {
        match self {
            Self::RaidMember { array } => format!("raid:{array}"),
            Self::FileSystem(kind) => format!("fs:{kind}"),
            Self::Swap => "swap".to_owned(),
            Self::Lvm => "lvm".to_owned(),
            Self::Encrypted => "luks".to_owned(),
        }
    }
}

impl std::fmt::Display for Signature {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RaidMember { array } => write!(f, "a member of the RAID array {array}"),
            Self::FileSystem(kind) => write!(f, "a {kind} file system"),
            Self::Swap => f.write_str("swap space"),
            Self::Lvm => f.write_str("an LVM physical volume"),
            Self::Encrypted => f.write_str("an encrypted volume (LUKS)"),
        }
    }
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// What the device at `path` (of `size` bytes) holds, if anything known.
#[must_use]
pub fn probe(source: &dyn Source, path: &str, size: u64) -> Option<Signature> {
    let at = |offset: u64, len: usize| source.read_at(path, offset, len).ok();
    // RAID 0.90: 64 KiB from the end, on a 64 KiB boundary
    if size >= 128 * 1024 {
        let off = (size & !0xffff) - 0x10000;
        if let Some(b) = at(off, 64)
            && le32(&b, 0) == Some(MD_MAGIC)
        {
            return Some(Signature::RaidMember {
                array: format!("md{}", le32(&b, 44).unwrap_or(0)),
            });
        }
    }
    // RAID 1.1 (start), 1.2 (4 KiB), 1.0 (8 KiB from the end)
    let ends = size.saturating_sub(8192) & !0xfff;
    for off in [0, 4096, ends] {
        if let Some(b) = at(off, 64)
            && le32(&b, 0) == Some(MD_MAGIC)
        {
            let name = String::from_utf8_lossy(b.get(32..64).unwrap_or(&[]))
                .trim_end_matches('\0')
                .to_owned();
            return Some(Signature::RaidMember {
                array: if name.is_empty() {
                    "without a name".to_owned()
                } else {
                    name
                },
            });
        }
    }
    let head = at(0, 4096)?;
    if head.starts_with(b"LUKS\xba\xbe") {
        return Some(Signature::Encrypted);
    }
    if head.starts_with(b"XFSB") {
        return Some(Signature::FileSystem("XFS"));
    }
    if head.get(512..520) == Some(b"LABELONE") {
        return Some(Signature::Lvm);
    }
    if head.get(4086..4096) == Some(b"SWAPSPACE2") || head.get(4086..4096) == Some(b"SWAP-SPACE") {
        return Some(Signature::Swap);
    }
    if head.get(1080..1082) == Some(&[0x53, 0xef]) {
        return Some(Signature::FileSystem("ext2/3/4"));
    }
    if head.get(3..11) == Some(b"NTFS    ") {
        return Some(Signature::FileSystem("NTFS"));
    }
    if head.get(3..11) == Some(b"EXFAT   ") {
        return Some(Signature::FileSystem("exFAT"));
    }
    if head.get(510..512) == Some(&[0x55, 0xaa])
        && (head.get(54..57) == Some(b"FAT") || head.get(82..85) == Some(b"FAT"))
    {
        return Some(Signature::FileSystem("FAT"));
    }
    if let Some(b) = at(65536 + 64, 8)
        && b == b"_BHRfS_M"
    {
        return Some(Signature::FileSystem("Btrfs"));
    }
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::source::FakeFs;

    #[test]
    fn what_a_partition_holds_is_recognised() {
        let size = 517 * 1024 * 1024 + 12345;
        let mut sb = MD_MAGIC.to_le_bytes().to_vec();
        sb.resize(64, 0);
        sb[44..48].copy_from_slice(&9u32.to_le_bytes());
        let off = (size & !0xffff) - 0x10000;
        let fs = FakeFs::new().with_bytes("/dev/sda1", off, &sb);
        assert_eq!(
            probe(&fs, "/dev/sda1", size),
            Some(Signature::RaidMember {
                array: "md9".to_owned()
            })
        );
        let mut v12 = MD_MAGIC.to_le_bytes().to_vec();
        v12.resize(32, 0);
        v12.extend(b"nas:data");
        let fs = FakeFs::new().with_bytes("/dev/sdc1", 4096, &v12);
        assert_eq!(
            probe(&fs, "/dev/sdc1", size).unwrap().to_string(),
            "a member of the RAID array nas:data"
        );
        let fs = FakeFs::new().with_bytes("/dev/sdd1", 1080, &[0x53, 0xef]);
        assert_eq!(
            probe(&fs, "/dev/sdd1", size),
            Some(Signature::FileSystem("ext2/3/4"))
        );
        let fs = FakeFs::new().with_bytes("/dev/sde1", 4086, b"SWAPSPACE2");
        assert_eq!(probe(&fs, "/dev/sde1", size), Some(Signature::Swap));
        let fs = FakeFs::new().with_bytes("/dev/sdf1", 512, b"LABELONE");
        assert_eq!(probe(&fs, "/dev/sdf1", size), Some(Signature::Lvm));
        assert_eq!(
            probe(&FakeFs::new(), "/dev/sdg1", size),
            None,
            "zeros: nothing"
        );
    }
}
