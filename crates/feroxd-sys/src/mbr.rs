//! The classic (MBR) partition table, read from the first 512 bytes of a disk.
//!
//! The format is old, fixed and documented, so Feroxd reads it itself. Anything unusual is reported as
//! such: a table Feroxd does not fully understand is a table it will not modify.

use crate::source::{ParseError, bad};

/// A primary partition entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MbrPartition {
    /// Slot in the table, 1 to 4.
    pub index: u8,
    /// Boot flag (`0x80`).
    pub bootable: bool,
    /// Partition type byte (`0x83` Linux, `0xfd` RAID autodetect, `0xee` protective GPT...).
    pub kind: u8,
    /// First sector.
    pub start_lba: u32,
    /// Number of sectors.
    pub sectors: u32,
}

impl MbrPartition {
    /// The sector after the last one.
    #[must_use]
    pub fn end_lba(&self) -> u64 {
        u64::from(self.start_lba) + u64::from(self.sectors)
    }
}

/// What the first sector of a disk says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartitionTable {
    /// No valid signature: the disk has no partition table (or something else is on it).
    None,
    /// A classic table with these partitions (empty slots are left out).
    Mbr(Vec<MbrPartition>),
    /// A protective entry (`0xee`): the disk uses GPT, which this version does not read, so the disk
    /// must be treated as fully in use.
    ProtectiveGpt,
}

/// Parses the 512-byte boot sector.
///
/// # Errors
/// When the sector looks like a partition table but is inconsistent (unknown boot flag, overlapping or
/// zero-length entries): Feroxd must stop rather than interpret it.
pub fn parse_mbr(sector: &[u8]) -> Result<PartitionTable, ParseError> {
    if sector.len() < 512 {
        return Err(bad("mbr: fewer than 512 bytes"));
    }
    if sector[510] != 0x55 || sector[511] != 0xAA {
        return Ok(PartitionTable::None);
    }
    let mut parts = Vec::new();
    for slot in 0..4_u8 {
        let off = 446 + usize::from(slot) * 16;
        let e = &sector[off..off + 16];
        let boot = e[0];
        let kind = e[4];
        let start = u32::from_le_bytes([e[8], e[9], e[10], e[11]]);
        let sectors = u32::from_le_bytes([e[12], e[13], e[14], e[15]]);
        if kind == 0 {
            if start != 0 || sectors != 0 {
                return Err(bad(format!(
                    "mbr: entry {} has no type but is not empty",
                    slot + 1
                )));
            }
            continue;
        }
        if kind == 0xEE {
            return Ok(PartitionTable::ProtectiveGpt);
        }
        if boot != 0x00 && boot != 0x80 {
            return Err(bad(format!(
                "mbr: entry {} has an unknown boot flag {boot:#04x}",
                slot + 1
            )));
        }
        if sectors == 0 {
            return Err(bad(format!("mbr: entry {} has zero length", slot + 1)));
        }
        parts.push(MbrPartition {
            index: slot + 1,
            bootable: boot == 0x80,
            kind,
            start_lba: start,
            sectors,
        });
    }
    let mut by_start = parts.clone();
    by_start.sort_by_key(|p| p.start_lba);
    for pair in by_start.windows(2) {
        if pair[0].end_lba() > u64::from(pair[1].start_lba) {
            return Err(bad(format!(
                "mbr: entries {} and {} overlap",
                pair[0].index, pair[1].index
            )));
        }
    }
    Ok(PartitionTable::Mbr(parts))
}

/// First sector of the largest gap on a disk of `disk_sectors` sectors, aligned up to `align` sectors,
/// as `(start, length)`. Used to offer free space for new partitions. Returns `None` when no gap of at
/// least `min_sectors` exists.
#[must_use]
pub fn largest_free_gap(
    parts: &[MbrPartition],
    disk_sectors: u64,
    align: u64,
    min_sectors: u64,
) -> Option<(u64, u64)> {
    let align = align.max(1);
    let round_up = |v: u64| v.div_ceil(align) * align;
    // The first megabyte stays reserved for the table and boot loaders.
    let mut cursor = round_up(2048.max(align));
    let mut sorted = parts.to_vec();
    sorted.sort_by_key(|p| p.start_lba);
    let mut best: Option<(u64, u64)> = None;
    let mut consider = |start: u64, end: u64| {
        if end > start
            && end - start >= min_sectors
            && best.is_none_or(|(_, len)| end - start > len)
        {
            best = Some((start, end - start));
        }
    };
    for p in &sorted {
        consider(cursor, u64::from(p.start_lba));
        cursor = cursor.max(round_up(p.end_lba()));
    }
    consider(cursor, disk_sectors);
    best
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn sector(entries: &[(u8, u8, u32, u32)]) -> [u8; 512] {
        let mut s = [0_u8; 512];
        for (i, (boot, kind, start, len)) in entries.iter().enumerate() {
            let off = 446 + i * 16;
            s[off] = *boot;
            s[off + 4] = *kind;
            s[off + 8..off + 12].copy_from_slice(&start.to_le_bytes());
            s[off + 12..off + 16].copy_from_slice(&len.to_le_bytes());
        }
        s[510] = 0x55;
        s[511] = 0xAA;
        s
    }

    /// The layout of the 500 GB disks of the reference NAS after a clean install.
    fn reference_layout() -> [u8; 512] {
        sector(&[
            (0, 0x83, 2048, 33_554_432),
            (0, 0xda, 33_556_480, 262_144),
            (0, 0x83, 33_818_624, 942_954_544),
        ])
    }

    #[test]
    fn reads_the_reference_layout() {
        let PartitionTable::Mbr(p) = parse_mbr(&reference_layout()).unwrap() else {
            panic!("expected an MBR table");
        };
        assert_eq!(p.len(), 3);
        assert_eq!(p[0].index, 1);
        assert_eq!(p[1].kind, 0xda);
        assert_eq!(p[1].start_lba, 33_556_480);
        assert_eq!(p[2].end_lba(), 976_773_168);
        assert!(!p[0].bootable);
    }

    #[test]
    fn no_signature_means_no_table() {
        assert_eq!(parse_mbr(&[0_u8; 512]).unwrap(), PartitionTable::None);
        assert!(parse_mbr(&[0_u8; 100]).is_err());
    }

    #[test]
    fn a_gpt_disk_is_reported_as_such() {
        let s = sector(&[(0, 0xEE, 1, 976_773_167)]);
        assert_eq!(parse_mbr(&s).unwrap(), PartitionTable::ProtectiveGpt);
    }

    #[test]
    fn inconsistent_tables_are_refused() {
        // unknown boot flag
        assert!(parse_mbr(&sector(&[(0x42, 0x83, 2048, 1000)])).is_err());
        // zero length
        assert!(parse_mbr(&sector(&[(0, 0x83, 2048, 0)])).is_err());
        // overlap
        assert!(parse_mbr(&sector(&[(0, 0x83, 2048, 5000), (0, 0x83, 4000, 5000)])).is_err());
        // an entry without a type that still has numbers in it
        assert!(parse_mbr(&sector(&[(0, 0x00, 2048, 1000)])).is_err());
    }

    #[test]
    fn free_space_is_found_after_and_between_partitions() {
        let disk = 976_773_168;
        // fresh disk: everything after the first megabyte
        assert_eq!(
            largest_free_gap(&[], disk, 2048, 1),
            Some((2048, disk - 2048))
        );
        // the reference layout fills the disk
        let PartitionTable::Mbr(p) = parse_mbr(&reference_layout()).unwrap() else {
            panic!("expected an MBR table");
        };
        assert_eq!(largest_free_gap(&p, disk, 2048, 2048), None);
        // two partitions with a hole between them and a bigger tail
        let parts = [
            MbrPartition {
                index: 1,
                bootable: false,
                kind: 0x83,
                start_lba: 2048,
                sectors: 10_000,
            },
            MbrPartition {
                index: 2,
                bootable: false,
                kind: 0x83,
                start_lba: 50_000,
                sectors: 10_000,
            },
        ];
        assert_eq!(
            largest_free_gap(&parts, 1_000_000, 2048, 1),
            Some((61_440, 938_560))
        );
        assert_eq!(largest_free_gap(&parts, 1_000_000, 2048, 2_000_000), None);
    }
}
