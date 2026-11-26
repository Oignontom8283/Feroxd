//! Mounted file systems, from `/proc/self/mountinfo`.
//!
//! Devices are matched by their device number, not by name: the same disk can be mounted as `/dev/md0`,
//! `/dev/root` or `/dev/disk/by-uuid/...`, and a directory of a volume can be mounted as `/` while the
//! whole volume is mounted elsewhere (this is how a system can live on the same disks as the data).

use crate::blockdev::DevNum;
use crate::source::{ParseError, bad};

/// One line of `mountinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountEntry {
    /// Mount identifier.
    pub id: u32,
    /// Identifier of the parent mount.
    pub parent: u32,
    /// Device number of the file system.
    pub dev: DevNum,
    /// Path inside the file system that is the root of this mount (not `/` for a bind mount of a directory).
    pub root: String,
    /// Where it is mounted.
    pub mount_point: String,
    /// Per-mount options (`rw,noatime`).
    pub options: String,
    /// File system type (`ext4`).
    pub fs_type: String,
    /// What was mounted (`/dev/md0`).
    pub source: String,
    /// Per-superblock options.
    pub super_options: String,
}

impl MountEntry {
    /// Is this mount only a part of its file system (a bind mount of a sub-directory)?
    #[must_use]
    pub fn is_subdirectory_mount(&self) -> bool {
        self.root != "/"
    }
}

/// Decodes the `\040`-style octal escapes the kernel uses for spaces, tabs, newlines and backslashes.
fn unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..=i + 3]
                .iter()
                .all(|b| (b'0'..=b'7').contains(b))
        {
            let value = (u32::from(bytes[i + 1] - b'0') << 6)
                | (u32::from(bytes[i + 2] - b'0') << 3)
                | u32::from(bytes[i + 3] - b'0');
            if let Ok(byte) = u8::try_from(value) {
                out.push(byte);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses the whole of `/proc/self/mountinfo`. A line that does not have the documented shape is an
/// error: Feroxd must not guess what is mounted.
///
/// # Errors
/// On the first malformed line.
pub fn parse_mountinfo(text: &str) -> Result<Vec<MountEntry>, ParseError> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(parse_line)
        .collect()
}

fn parse_line(line: &str) -> Result<MountEntry, ParseError> {
    let fields: Vec<&str> = line.split(' ').collect();
    let sep = fields
        .iter()
        .position(|f| *f == "-")
        .ok_or_else(|| bad(format!("mountinfo: no separator in {line:?}")))?;
    if sep < 6 || fields.len() < sep + 4 {
        return Err(bad(format!("mountinfo: too few fields in {line:?}")));
    }
    let num = |s: &str| -> Result<u32, ParseError> {
        s.parse()
            .map_err(|_| bad(format!("mountinfo: bad number {s:?}")))
    };
    Ok(MountEntry {
        id: num(fields[0])?,
        parent: num(fields[1])?,
        dev: DevNum::parse(fields[2])
            .ok_or_else(|| bad(format!("mountinfo: bad device number {:?}", fields[2])))?,
        root: unescape(fields[3]),
        mount_point: unescape(fields[4]),
        options: fields[5].to_owned(),
        fs_type: fields[sep + 1].to_owned(),
        source: unescape(fields[sep + 2]),
        super_options: fields[sep + 3].to_owned(),
    })
}

/// Every mount whose file system lives on the given device.
#[must_use]
pub fn mounts_of(mounts: &[MountEntry], dev: DevNum) -> Vec<&MountEntry> {
    mounts.iter().filter(|m| m.dev == dev).collect()
}

/// The device number of the file system mounted on `/` (the running system).
#[must_use]
pub fn root_device(mounts: &[MountEntry]) -> Option<DevNum> {
    // The last mount on "/" is the visible one.
    mounts
        .iter()
        .rev()
        .find(|m| m.mount_point == "/")
        .map(|m| m.dev)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    // The shape of the reference NAS: the system is the "debian" directory of the RAID volume (md0),
    // and the whole volume is also mounted under /media/md0.
    const MOUNTINFO: &str = "\
22 1 9:0 /debian / rw,noatime shared:1 - ext4 /dev/md0 rw
23 22 0:5 / /dev rw,nosuid shared:2 - devtmpfs devtmpfs rw,size=10240k
35 22 9:0 / /media/md0 rw,relatime shared:12 - ext4 /dev/md0 rw
36 35 8:17 / /media/my\\040usb rw,relatime - vfat /dev/sdb1 rw
";

    #[test]
    fn parses_the_reference_layout() {
        let m = parse_mountinfo(MOUNTINFO).unwrap();
        assert_eq!(m.len(), 4);
        assert_eq!(m[0].root, "/debian");
        assert!(m[0].is_subdirectory_mount());
        assert_eq!(m[0].fs_type, "ext4");
        assert_eq!(m[0].source, "/dev/md0");
        assert_eq!(m[2].mount_point, "/media/md0");
        assert!(!m[2].is_subdirectory_mount());
    }

    #[test]
    fn the_system_volume_is_found_even_when_the_system_is_a_directory_of_it() {
        let m = parse_mountinfo(MOUNTINFO).unwrap();
        let md0 = DevNum { major: 9, minor: 0 };
        assert_eq!(root_device(&m), Some(md0));
        let on_md0: Vec<&str> = mounts_of(&m, md0)
            .iter()
            .map(|e| e.mount_point.as_str())
            .collect();
        assert_eq!(on_md0, ["/", "/media/md0"]);
    }

    #[test]
    fn octal_escapes_are_decoded() {
        let m = parse_mountinfo(MOUNTINFO).unwrap();
        assert_eq!(m[3].mount_point, "/media/my usb");
        assert_eq!(unescape("a\\134b"), "a\\b");
        assert_eq!(unescape("tab\\011x"), "tab\tx");
        assert_eq!(unescape("keep\\9 this"), "keep\\9 this");
        assert_eq!(unescape("trailing\\0"), "trailing\\0");
    }

    #[test]
    fn a_malformed_line_makes_the_whole_file_untrusted() {
        assert!(parse_mountinfo("1 2 3 / /x rw - ext4 /dev/x rw\n").is_err());
        assert!(parse_mountinfo("22 1 9:0 / / rw shared:1 ext4 /dev/md0 rw\n").is_err());
        assert!(parse_mountinfo("x 1 9:0 / / rw - ext4 /dev/md0 rw\n").is_err());
        assert!(parse_mountinfo("22 1 9:0 / / rw - ext4\n").is_err());
        assert_eq!(parse_mountinfo("").unwrap(), vec![]);
    }

    #[test]
    fn several_optional_fields_are_skipped() {
        let m = parse_mountinfo(
            "40 22 8:1 / /boot rw,relatime shared:5 master:2 propagate_from:1 - ext4 /dev/sda1 rw\n",
        )
        .unwrap();
        assert_eq!(m[0].fs_type, "ext4");
        assert_eq!(m[0].source, "/dev/sda1");
    }
}
