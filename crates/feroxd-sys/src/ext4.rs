//! The ext4 superblock, read from a partition or a RAID array.
//!
//! Feroxd only touches a file system whose every feature it knows. A superblock with a feature bit this
//! version does not recognise, or that was not unmounted cleanly, is described as such and left alone.

use crate::source::{ParseError, bad};

/// Offset of the superblock from the start of the device.
pub const SUPERBLOCK_OFFSET: usize = 1024;
/// Size of the superblock.
pub const SUPERBLOCK_SIZE: usize = 1024;

const MAGIC: u16 = 0xEF53;

/// Incompatible features known to this version (an old kernel must not mount a file system using any
/// other bit).
const KNOWN_INCOMPAT: u32 = 0x0001 // compression
    | 0x0002 // filetype
    | 0x0004 // needs recovery
    | 0x0008 // journal device
    | 0x0010 // meta block groups
    | 0x0040 // extents
    | 0x0080 // 64-bit
    | 0x0100 // multi-mount protection
    | 0x0200 // flexible block groups
    | 0x0400 // extended attribute inodes
    | 0x1000 // directory data
    | 0x2000 // checksum seed
    | 0x4000 // large directories
    | 0x8000 // inline data
    | 0x1_0000 // encryption
    | 0x2_0000; // case folding

/// Read-only-compatible features known to this version.
const KNOWN_RO_COMPAT: u32 = 0x0001 // sparse superblocks
    | 0x0002 // large files
    | 0x0004 // btree directories
    | 0x0008 // huge files
    | 0x0010 // group descriptor checksums
    | 0x0020 // directory nlink
    | 0x0040 // extra inode size
    | 0x0080 // snapshots
    | 0x0100 // quota
    | 0x0200 // bigalloc
    | 0x0400 // metadata checksums
    | 0x0800 // replica
    | 0x1000 // read-only
    | 0x2000 // project quota
    | 0x4000 // shared blocks
    | 0x8000; // verity

const INCOMPAT_RECOVER: u32 = 0x0004;
const INCOMPAT_64BIT: u32 = 0x0080;
const RO_COMPAT_QUOTA: u32 = 0x0100;
const RO_COMPAT_PROJECT: u32 = 0x2000;
const STATE_CLEAN: u16 = 0x0001;
const STATE_ERRORS: u16 = 0x0002;

/// What the superblock says about a file system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ext4Info {
    /// UUID in the usual `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx` form.
    pub uuid: String,
    /// Volume label (empty when none).
    pub label: String,
    /// Block size in bytes.
    pub block_size: u32,
    /// Size in blocks.
    pub blocks: u64,
    /// Free blocks.
    pub free_blocks: u64,
    /// Compatible features bit set.
    pub compat: u32,
    /// Incompatible features bit set.
    pub incompat: u32,
    /// Read-only-compatible features bit set.
    pub ro_compat: u32,
    /// Raw state field.
    pub state: u16,
}

/// Why Feroxd would not touch a file system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Concern {
    /// The journal has not been replayed: the file system was not cleanly unmounted or is mounted.
    NeedsRecovery,
    /// The kernel recorded errors on this file system.
    ErrorsRecorded,
    /// A feature bit this version of Feroxd does not know.
    UnknownFeatures {
        /// Unknown incompatible bits.
        incompat: u32,
        /// Unknown read-only-compatible bits.
        ro_compat: u32,
    },
}

impl Ext4Info {
    /// Size in bytes.
    #[must_use]
    pub fn size_bytes(&self) -> u64 {
        self.blocks.saturating_mul(u64::from(self.block_size))
    }

    /// Free space in bytes.
    #[must_use]
    pub fn free_bytes(&self) -> u64 {
        self.free_blocks.saturating_mul(u64::from(self.block_size))
    }

    /// Are the project quota structures present (needed for per-folder limits)?
    #[must_use]
    pub fn has_project_quota(&self) -> bool {
        self.ro_compat & RO_COMPAT_QUOTA != 0 && self.ro_compat & RO_COMPAT_PROJECT != 0
    }

    /// Everything that makes Feroxd refuse to modify this file system. Empty means it is fine.
    #[must_use]
    pub fn concerns(&self) -> Vec<Concern> {
        let mut found = Vec::new();
        if self.incompat & INCOMPAT_RECOVER != 0 {
            found.push(Concern::NeedsRecovery);
        }
        if self.state & STATE_ERRORS != 0 {
            found.push(Concern::ErrorsRecorded);
        }
        let incompat = self.incompat & !KNOWN_INCOMPAT;
        let ro_compat = self.ro_compat & !KNOWN_RO_COMPAT;
        if incompat != 0 || ro_compat != 0 {
            found.push(Concern::UnknownFeatures {
                incompat,
                ro_compat,
            });
        }
        found
    }

    /// Was it unmounted cleanly (state flag), ignoring a mounted file system's journal flag?
    #[must_use]
    pub fn marked_clean(&self) -> bool {
        self.state & STATE_CLEAN != 0
    }
}

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn format_uuid(b: &[u8]) -> String {
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Parses a 1024-byte superblock (the bytes at offset 1024 of the device).
///
/// # Errors
/// When the buffer is too short or the magic number is absent: this is not an ext2/3/4 file system.
pub fn parse_superblock(sb: &[u8]) -> Result<Ext4Info, ParseError> {
    if sb.len() < SUPERBLOCK_SIZE {
        return Err(bad("ext4: superblock shorter than 1024 bytes"));
    }
    if le16(sb, 0x38) != MAGIC {
        return Err(bad("ext4: bad magic number"));
    }
    let log_block = le32(sb, 0x18);
    if log_block > 6 {
        return Err(bad(format!(
            "ext4: implausible block size shift {log_block}"
        )));
    }
    let incompat = le32(sb, 0x60);
    let (blocks_hi, free_hi) = if incompat & INCOMPAT_64BIT != 0 {
        (u64::from(le32(sb, 0x150)), u64::from(le32(sb, 0x158)))
    } else {
        (0, 0)
    };
    let label_bytes = &sb[0x78..0x88];
    let label_end = label_bytes.iter().position(|&c| c == 0).unwrap_or(16);
    Ok(Ext4Info {
        uuid: format_uuid(&sb[0x68..0x78]),
        label: String::from_utf8_lossy(&label_bytes[..label_end]).into_owned(),
        block_size: 1024_u32 << log_block,
        blocks: u64::from(le32(sb, 0x04)) | (blocks_hi << 32),
        free_blocks: u64::from(le32(sb, 0x0C)) | (free_hi << 32),
        compat: le32(sb, 0x5C),
        incompat,
        ro_compat: le32(sb, 0x64),
        state: le16(sb, 0x3A),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Features of the ext4 volume QTS created on the reference NAS:
    /// has_journal ext_attr resize_inode dir_index filetype extent flex_bg sparse_super large_file huge_file
    /// uninit_bg dir_nlink extra_isize.
    fn qts_superblock() -> Vec<u8> {
        let mut sb = vec![0_u8; 1024];
        sb[0x04..0x08].copy_from_slice(&121_704_400_u32.to_le_bytes()); // blocks (4 KiB)
        sb[0x0C..0x10].copy_from_slice(&118_000_000_u32.to_le_bytes()); // free blocks
        sb[0x18..0x1C].copy_from_slice(&2_u32.to_le_bytes()); // 4096-byte blocks
        sb[0x38..0x3A].copy_from_slice(&MAGIC.to_le_bytes());
        sb[0x3A..0x3C].copy_from_slice(&1_u16.to_le_bytes()); // clean
        sb[0x5C..0x60].copy_from_slice(&(0x4 | 0x8 | 0x10 | 0x20_u32).to_le_bytes());
        sb[0x60..0x64].copy_from_slice(&(0x2 | 0x40 | 0x200_u32).to_le_bytes());
        sb[0x64..0x68].copy_from_slice(&(0x1 | 0x2 | 0x8 | 0x10 | 0x20 | 0x40_u32).to_le_bytes());
        let uuid = [
            0x91, 0x04, 0x1b, 0xf5, 0x86, 0x61, 0x48, 0xce, 0xb9, 0xd0, 0x1f, 0x7f, 0x4c, 0x7c,
            0x82, 0xd1,
        ];
        sb[0x68..0x78].copy_from_slice(&uuid);
        sb[0x78..0x7E].copy_from_slice(b"nasdat");
        sb
    }

    #[test]
    fn reads_a_normal_volume() {
        let info = parse_superblock(&qts_superblock()).unwrap();
        assert_eq!(info.uuid, "91041bf5-8661-48ce-b9d0-1f7f4c7c82d1");
        assert_eq!(info.label, "nasdat");
        assert_eq!(info.block_size, 4096);
        assert_eq!(info.blocks, 121_704_400);
        assert_eq!(info.size_bytes(), 121_704_400 * 4096);
        assert_eq!(info.free_bytes(), 118_000_000 * 4096);
        assert!(info.marked_clean());
        assert!(info.concerns().is_empty());
        assert!(!info.has_project_quota());
    }

    #[test]
    fn a_volume_that_needs_journal_recovery_is_flagged() {
        let mut sb = qts_superblock();
        let inc = le32(&sb, 0x60) | INCOMPAT_RECOVER;
        sb[0x60..0x64].copy_from_slice(&inc.to_le_bytes());
        let info = parse_superblock(&sb).unwrap();
        assert_eq!(info.concerns(), vec![Concern::NeedsRecovery]);
    }

    #[test]
    fn recorded_errors_are_flagged() {
        let mut sb = qts_superblock();
        sb[0x3A..0x3C].copy_from_slice(&(STATE_ERRORS).to_le_bytes());
        assert_eq!(
            parse_superblock(&sb).unwrap().concerns(),
            vec![Concern::ErrorsRecorded]
        );
    }

    #[test]
    fn an_unknown_feature_bit_means_hands_off() {
        let mut sb = qts_superblock();
        sb[0x60..0x64].copy_from_slice(&(0x2 | 0x40 | 0x10_0000_u32).to_le_bytes());
        sb[0x64..0x68].copy_from_slice(&(0x1 | 0x10_0000_u32).to_le_bytes());
        assert_eq!(
            parse_superblock(&sb).unwrap().concerns(),
            vec![Concern::UnknownFeatures {
                incompat: 0x10_0000,
                ro_compat: 0x10_0000
            }]
        );
    }

    #[test]
    fn project_quota_needs_both_feature_bits() {
        let mut sb = qts_superblock();
        sb[0x64..0x68].copy_from_slice(&(0x1 | RO_COMPAT_QUOTA | RO_COMPAT_PROJECT).to_le_bytes());
        assert!(parse_superblock(&sb).unwrap().has_project_quota());
        sb[0x64..0x68].copy_from_slice(&(0x1 | RO_COMPAT_QUOTA).to_le_bytes());
        assert!(!parse_superblock(&sb).unwrap().has_project_quota());
    }

    #[test]
    fn sixty_four_bit_sizes_use_the_high_words() {
        let mut sb = qts_superblock();
        let inc = le32(&sb, 0x60) | INCOMPAT_64BIT;
        sb[0x60..0x64].copy_from_slice(&inc.to_le_bytes());
        sb[0x150..0x154].copy_from_slice(&1_u32.to_le_bytes());
        let info = parse_superblock(&sb).unwrap();
        assert_eq!(info.blocks, (1_u64 << 32) | 121_704_400);
    }

    #[test]
    fn something_that_is_not_ext4_is_rejected() {
        assert!(parse_superblock(&[0_u8; 1024]).is_err());
        assert!(parse_superblock(&[0_u8; 10]).is_err());
        let mut sb = qts_superblock();
        sb[0x18..0x1C].copy_from_slice(&40_u32.to_le_bytes());
        assert!(parse_superblock(&sb).is_err());
    }
}
