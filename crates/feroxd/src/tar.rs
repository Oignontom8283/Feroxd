//! Writing a tar archive as a stream (POSIX pax), to download a folder or several things at once: what is written goes
//! out at once, nothing is kept in memory. A name longer than the old format allows, a file of 8 GiB or more, or a date
//! the old fields cannot hold gets a pax header, which every tar of the last twenty years reads.

use std::io::{self, Read, Write};

const BLOCK: usize = 512;

fn octal(field: &mut [u8], value: u64) {
    let width = field.len() - 1;
    let text = format!("{value:0width$o}");
    let bytes = text.as_bytes();
    let start = bytes.len().saturating_sub(width);
    field[..width].copy_from_slice(&bytes[start..]);
    field[width] = 0;
}

fn header(name: &str, size: u64, mtime: u64, kind: u8, mode: u32) -> [u8; BLOCK] {
    let mut h = [0u8; BLOCK];
    let name_bytes = name.as_bytes();
    let n = name_bytes.len().min(100);
    h[..n].copy_from_slice(&name_bytes[..n]);
    octal(&mut h[100..108], u64::from(mode));
    octal(&mut h[108..116], 0);
    octal(&mut h[116..124], 0);
    octal(&mut h[124..136], size.min(0o777_7777_7777));
    octal(&mut h[136..148], mtime.min(0o777_7777_7777));
    h[148..156].copy_from_slice(b"        ");
    h[156] = kind;
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    let sum: u32 = h.iter().map(|b| u32::from(*b)).sum();
    let text = format!("{sum:06o}\0 ");
    h[148..156].copy_from_slice(text.as_bytes());
    h
}

/// One `key=value` line of a pax header, with its own length in front.
fn pax_record(key: &str, value: &str) -> String {
    let body = format!(" {key}={value}\n");
    let mut len = body.len() + 1;
    loop {
        let total = len.to_string().len() + body.len();
        if total == len {
            return format!("{len}{body}");
        }
        len = total;
    }
}

fn pad<W: Write>(out: &mut W, written: u64) -> io::Result<()> {
    let rest = (BLOCK as u64 - written % BLOCK as u64) % BLOCK as u64;
    out.write_all(&vec![0u8; usize::try_from(rest).unwrap_or(0)])
}

/// A tar archive being written to `out`.
pub struct TarWriter<W: Write> {
    out: W,
}

impl<W: Write> TarWriter<W> {
    /// An archive written to `out`.
    pub fn new(out: W) -> Self {
        Self { out }
    }

    fn entry_header(
        &mut self,
        name: &str,
        size: u64,
        mtime: u64,
        kind: u8,
        mode: u32,
    ) -> io::Result<()> {
        let needs_pax = name.len() > 100
            || size > 0o777_7777_7777
            || mtime > 0o777_7777_7777
            || !name.is_ascii();
        if needs_pax {
            let mut records = pax_record("path", name);
            if size > 0o777_7777_7777 {
                records.push_str(&pax_record("size", &size.to_string()));
            }
            if mtime > 0o777_7777_7777 {
                records.push_str(&pax_record("mtime", &mtime.to_string()));
            }
            let short: String = name.chars().filter(char::is_ascii).take(90).collect();
            self.out.write_all(&header(
                &format!("PaxHeaders/{short}"),
                records.len() as u64,
                mtime,
                b'x',
                0o644,
            ))?;
            self.out.write_all(records.as_bytes())?;
            pad(&mut self.out, records.len() as u64)?;
        }
        self.out.write_all(&header(name, size, mtime, kind, mode))
    }

    /// Adds a folder (its name ends with `/` in the archive).
    ///
    /// # Errors
    /// If writing fails.
    pub fn add_dir(&mut self, name: &str, mtime: u64) -> io::Result<()> {
        let name = format!("{}/", name.trim_end_matches('/'));
        self.entry_header(&name, 0, mtime, b'5', 0o775)
    }

    /// Adds a file of `size` bytes read from `content`.
    ///
    /// # Errors
    /// If reading or writing fails, or the file is not `size` bytes long any more.
    pub fn add_file<R: Read>(
        &mut self,
        name: &str,
        size: u64,
        mtime: u64,
        content: R,
    ) -> io::Result<()> {
        self.entry_header(name, size, mtime, b'0', 0o664)?;
        let copied = io::copy(&mut content.take(size), &mut self.out)?;
        if copied != size {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("{name} became shorter while it was read"),
            ));
        }
        pad(&mut self.out, size)
    }

    /// Ends the archive.
    ///
    /// # Errors
    /// If writing fails.
    pub fn finish(mut self) -> io::Result<W> {
        self.out.write_all(&[0u8; BLOCK * 2])?;
        self.out.flush()?;
        Ok(self.out)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_archive_is_read_back_by_tar() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.tar");
        let mut t = TarWriter::new(std::fs::File::create(&path).unwrap());
        t.add_dir("photos", 1_700_000_000).unwrap();
        t.add_file("photos/a.txt", 5, 1_700_000_000, &b"hello"[..])
            .unwrap();
        let long = format!("photos/{}é.txt", "x".repeat(150));
        t.add_file(&long, 3, 4_200_000_000, &b"abc"[..]).unwrap();
        t.finish().unwrap();
        let out = std::process::Command::new("tar")
            .args([
                "-xf",
                path.to_str().unwrap(),
                "-C",
                dir.path().to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("photos/a.txt")).unwrap(),
            "hello"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join(&long)).unwrap(),
            "abc"
        );
        let mtime = std::fs::metadata(dir.path().join(&long))
            .unwrap()
            .modified()
            .unwrap();
        assert!(
            mtime > std::time::UNIX_EPOCH + std::time::Duration::from_secs(4_100_000_000),
            "a date after 2038 survives"
        );
    }

    #[test]
    fn a_pax_record_counts_its_own_length() {
        let r = pax_record("path", "abc");
        assert_eq!(r, "12 path=abc\n");
        assert_eq!(r.len(), 12);
        let r = pax_record("path", &"y".repeat(95));
        assert_eq!(r.len().to_string(), r.split(' ').next().unwrap());
    }
}
