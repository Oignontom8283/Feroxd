//! The directory of a ZIP file (at its end): the names of its members, how each is stored, whether it is locked with a
//! password. Read without a library: the thumbnails take the picture an office document holds out of it, and the
//! extraction knows from it, before writing anything, whether a ZIP needs a password.

use std::io::{Read, Seek, SeekFrom};

/// A member of a ZIP file, as its directory describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: Vec<u8>,
    pub flags: u16,
    pub method: u16,
    pub packed: u32,
    pub size: u32,
    /// Where its local header is in the file.
    pub header: u32,
}

impl Entry {
    /// Locked with a password (ZipCrypto or AES).
    #[must_use]
    pub fn locked(&self) -> bool {
        self.flags & 1 != 0
    }

    /// A folder (its name ends with a slash).
    #[must_use]
    pub fn is_dir(&self) -> bool {
        self.name.ends_with(b"/")
    }
}

/// The members of a ZIP file, or None when it is not one (or its directory is damaged or too big).
pub fn entries<R: Read + Seek>(file: &mut R) -> Option<Vec<Entry>> {
    let u16_at =
        |b: &[u8], at: usize| Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?));
    let u32_at =
        |b: &[u8], at: usize| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?));
    let len = file.seek(SeekFrom::End(0)).ok()?;
    // the end record: 22 bytes, after a comment of at most 65 535
    let tail_len = len.min(22 + 65_535);
    file.seek(SeekFrom::Start(len - tail_len)).ok()?;
    let mut tail = vec![0; usize::try_from(tail_len).ok()?];
    file.read_exact(&mut tail).ok()?;
    let end = (0..tail.len().saturating_sub(21))
        .rev()
        .find(|&i| tail[i..].starts_with(&[0x50, 0x4b, 0x05, 0x06]))?;
    let dir_size = u32_at(&tail, end + 12)?;
    let dir_at = u32_at(&tail, end + 16)?;
    if dir_size > 16 * 1024 * 1024 || u64::from(dir_at) + u64::from(dir_size) > len {
        return None;
    }
    file.seek(SeekFrom::Start(u64::from(dir_at))).ok()?;
    let mut dir = vec![0; dir_size as usize];
    file.read_exact(&mut dir).ok()?;
    let mut members = Vec::new();
    let mut at = 0;
    while dir.get(at..at + 4) == Some(&[0x50, 0x4b, 0x01, 0x02]) {
        let name_len = usize::from(u16_at(&dir, at + 28)?);
        let next = at
            + 46
            + name_len
            + usize::from(u16_at(&dir, at + 30)?)
            + usize::from(u16_at(&dir, at + 32)?);
        members.push(Entry {
            name: dir.get(at + 46..at + 46 + name_len)?.to_vec(),
            flags: u16_at(&dir, at + 8)?,
            method: u16_at(&dir, at + 10)?,
            packed: u32_at(&dir, at + 20)?,
            size: u32_at(&dir, at + 24)?,
            header: u32_at(&dir, at + 42)?,
        });
        at = next;
    }
    Some(members)
}

/// The bytes of a member as they are stored (compressed, maybe locked).
pub fn raw_data<R: Read + Seek>(file: &mut R, m: &Entry) -> Option<Vec<u8>> {
    let mut local = [0u8; 30];
    file.seek(SeekFrom::Start(u64::from(m.header))).ok()?;
    file.read_exact(&mut local).ok()?;
    if !local.starts_with(&[0x50, 0x4b, 0x03, 0x04]) {
        return None;
    }
    let skip = i64::from(u16::from_le_bytes([local[26], local[27]]))
        + i64::from(u16::from_le_bytes([local[28], local[29]]));
    file.seek(SeekFrom::Current(skip)).ok()?;
    let mut data = vec![0; m.packed as usize];
    file.read_exact(&mut data).ok()?;
    Some(data)
}

/// The name of the first file locked with a password, if any (a ZIP may lock some of its files only).
pub fn first_locked<R: Read + Seek>(file: &mut R) -> Option<String> {
    entries(file)?
        .into_iter()
        .find(|e| e.locked() && !e.is_dir())
        .map(|e| String::from_utf8_lossy(&e.name).into_owned())
}

#[cfg(test)]
pub use tests::zip_of;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::cast_possible_truncation)]
mod tests {
    use super::*;

    /// A ZIP file holding `members` (name, bytes), deflated or stored, as LibreOffice or Word write them.
    pub fn zip_of(members: &[(&str, &[u8])], deflate: bool) -> Vec<u8> {
        zip_with(members, deflate, 0)
    }

    /// The same, with these flags on every member (1: locked).
    pub fn zip_with(members: &[(&str, &[u8])], deflate: bool, flags: u16) -> Vec<u8> {
        let mut out = Vec::new();
        let mut dir = Vec::new();
        for (name, data) in members {
            let packed = if deflate {
                miniz_oxide::deflate::compress_to_vec(data, 6)
            } else {
                data.to_vec()
            };
            let method: u16 = if deflate { 8 } else { 0 };
            let at = out.len() as u32;
            let head = |sig: &[u8], central: bool| {
                let mut h = sig.to_vec();
                if central {
                    h.extend(20u16.to_le_bytes());
                }
                h.extend(20u16.to_le_bytes());
                h.extend(flags.to_le_bytes());
                h.extend(method.to_le_bytes());
                h.extend([0; 8]); // time, date, crc (not checked here)
                h.extend((packed.len() as u32).to_le_bytes());
                h.extend((data.len() as u32).to_le_bytes());
                h.extend((name.len() as u16).to_le_bytes());
                h.extend(0u16.to_le_bytes());
                if central {
                    h.extend([0; 6]); // comment, disk, inner attributes
                    h.extend(0u32.to_le_bytes());
                    h.extend(at.to_le_bytes());
                }
                h.extend(name.as_bytes());
                h
            };
            out.extend(head(&[0x50, 0x4b, 0x03, 0x04], false));
            out.extend(&packed);
            dir.extend(head(&[0x50, 0x4b, 0x01, 0x02], true));
        }
        let dir_at = out.len() as u32;
        out.extend(&dir);
        out.extend([0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0]);
        out.extend((members.len() as u16).to_le_bytes());
        out.extend((members.len() as u16).to_le_bytes());
        out.extend((dir.len() as u32).to_le_bytes());
        out.extend(dir_at.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out
    }

    #[test]
    fn the_first_locked_file_is_found() {
        let open = zip_of(&[("a.txt", b"hello")], true);
        assert_eq!(first_locked(&mut std::io::Cursor::new(&open)), None);
        let locked = zip_with(&[("dir/", b""), ("dir/a.txt", b"hello")], false, 1);
        assert_eq!(
            first_locked(&mut std::io::Cursor::new(&locked)).as_deref(),
            Some("dir/a.txt")
        );
        let e = entries(&mut std::io::Cursor::new(&locked)).unwrap();
        assert_eq!(e.len(), 2);
        assert!(e[0].is_dir() && e[1].locked());
        assert_eq!(entries(&mut std::io::Cursor::new(b"not a zip")), None);
    }
}
