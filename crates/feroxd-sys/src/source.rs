//! Where state is read from.
//!
//! Every reader takes a [`Source`] instead of touching the disk directly, so the same code runs on
//! the real `/proc` and `/sys` and, in tests, on recorded copies of what a real machine showed.

use std::io;
use std::path::PathBuf;

/// Read-only access to a tree of files such as `/proc` and `/sys`.
pub trait Source {
    /// Reads a whole text file.
    ///
    /// # Errors
    /// Any I/O error, including "not found".
    fn read(&self, path: &str) -> io::Result<String>;

    /// Lists the names (not the paths) inside a directory, sorted.
    ///
    /// # Errors
    /// Any I/O error, including "not found".
    fn list(&self, path: &str) -> io::Result<Vec<String>>;

    /// Where a symbolic link points (`../../sda1`).
    ///
    /// # Errors
    /// Any I/O error, including "not a link"; sources that cannot tell answer "unsupported".
    fn link(&self, path: &str) -> io::Result<String> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("this source cannot read the link {path}"),
        ))
    }

    /// How much room a mounted file system has.
    ///
    /// # Errors
    /// Any I/O error; sources that cannot tell answer "unsupported".
    fn usage(&self, _path: &str) -> io::Result<FsUsage> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this source cannot tell the room left on a file system",
        ))
    }

    /// Reads `len` bytes at `offset` of a file or a device (what is past its end is not returned).
    ///
    /// # Errors
    /// Any I/O error; sources that cannot read bytes answer "unsupported".
    fn read_at(&self, _path: &str, _offset: u64, _len: usize) -> io::Result<Vec<u8>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this source cannot read bytes",
        ))
    }
}

/// The room on a file system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FsUsage {
    /// Size of the file system.
    pub total_bytes: u64,
    /// What files take, including what is reserved for the administrator.
    pub used_bytes: u64,
    /// What an ordinary user can still write.
    pub available_bytes: u64,
}

/// The real file system, optionally under another root (used to read a copied tree).
#[derive(Debug, Clone)]
pub struct RealFs {
    root: PathBuf,
}

impl RealFs {
    /// The machine's real file system.
    #[must_use]
    pub fn new() -> Self {
        Self {
            root: PathBuf::from("/"),
        }
    }

    /// A file system rooted at `root` (so `/sys/block` means `<root>/sys/block`).
    #[must_use]
    pub fn with_root(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn resolve(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }
}

impl Default for RealFs {
    fn default() -> Self {
        Self::new()
    }
}

impl Source for RealFs {
    fn read(&self, path: &str) -> io::Result<String> {
        std::fs::read_to_string(self.resolve(path))
    }

    fn list(&self, path: &str) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(self.resolve(path))? {
            if let Some(name) = entry?.file_name().to_str() {
                names.push(name.to_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    #[cfg(unix)]
    fn link(&self, path: &str) -> io::Result<String> {
        Ok(std::fs::read_link(self.resolve(path))?
            .to_string_lossy()
            .into_owned())
    }

    fn read_at(&self, path: &str, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(self.resolve(path))?;
        f.seek(SeekFrom::Start(offset))?;
        let mut out = Vec::with_capacity(len);
        f.take(len as u64).read_to_end(&mut out)?;
        Ok(out)
    }

    fn usage(&self, path: &str) -> io::Result<FsUsage> {
        let st = rustix::fs::statvfs(self.resolve(path))?;
        let unit = if st.f_frsize == 0 {
            st.f_bsize
        } else {
            st.f_frsize
        };
        Ok(FsUsage {
            total_bytes: st.f_blocks.saturating_mul(unit),
            used_bytes: st.f_blocks.saturating_sub(st.f_bfree).saturating_mul(unit),
            available_bytes: st.f_bavail.saturating_mul(unit),
        })
    }
}

/// An in-memory tree for tests.
#[cfg(any(test, feature = "testing"))]
#[derive(Debug, Default, Clone)]
pub struct FakeFs {
    files: std::collections::BTreeMap<String, String>,
    usages: std::collections::BTreeMap<String, FsUsage>,
    links: std::collections::BTreeMap<String, String>,
    bytes: std::collections::BTreeMap<(String, u64), Vec<u8>>,
}

#[cfg(any(test, feature = "testing"))]
impl FakeFs {
    /// Creates an empty tree.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a symbolic link at `path` pointing to `target` (it is listed in its directory too).
    pub fn with_link(mut self, path: &str, target: &str) -> Self {
        self.links.insert(path.to_owned(), target.to_owned());
        self.files.insert(path.to_owned(), String::new());
        self
    }

    /// Says how much room the file system mounted at `path` has.
    pub fn with_usage(mut self, path: &str, total: u64, used: u64, available: u64) -> Self {
        self.usages.insert(
            path.to_owned(),
            FsUsage {
                total_bytes: total,
                used_bytes: used,
                available_bytes: available,
            },
        );
        self
    }

    /// Bytes at an offset of a file or a device (what is not given reads as zeros).
    #[must_use]
    pub fn with_bytes(mut self, path: &str, offset: u64, bytes: &[u8]) -> Self {
        self.bytes.insert((path.to_owned(), offset), bytes.to_vec());
        self
    }

    /// Adds a file (its parent directories exist implicitly).
    pub fn with(mut self, path: &str, content: &str) -> Self {
        self.files.insert(path.to_owned(), content.to_owned());
        self
    }
}

#[cfg(any(test, feature = "testing"))]
impl Source for FakeFs {
    fn read(&self, path: &str) -> io::Result<String> {
        self.files
            .get(path)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, path.to_owned()))
    }

    fn list(&self, path: &str) -> io::Result<Vec<String>> {
        let prefix = format!("{}/", path.trim_end_matches('/'));
        let mut names: Vec<String> = self
            .files
            .keys()
            .filter_map(|k| k.strip_prefix(&prefix))
            .map(|rest| rest.split('/').next().unwrap_or(rest).to_owned())
            .collect();
        names.sort();
        names.dedup();
        if names.is_empty() {
            Err(io::Error::new(io::ErrorKind::NotFound, path.to_owned()))
        } else {
            Ok(names)
        }
    }

    fn link(&self, path: &str) -> io::Result<String> {
        self.links
            .get(path)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, path.to_owned()))
    }

    fn read_at(&self, path: &str, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let mut out = vec![0u8; len];
        for ((p, at), b) in &self.bytes {
            if p != path {
                continue;
            }
            for (i, byte) in b.iter().enumerate() {
                let pos = at + i as u64;
                if pos >= offset && pos < offset + len as u64 {
                    out[(pos - offset) as usize] = *byte;
                }
            }
        }
        Ok(out)
    }

    fn usage(&self, path: &str) -> io::Result<FsUsage> {
        self.usages
            .get(path)
            .copied()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, path.to_owned()))
    }
}

/// A line or a file that does not look like what the kernel documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(pub String);

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParseError {}

/// Shorthand for building a [`ParseError`].
pub(crate) fn bad(message: impl Into<String>) -> ParseError {
    ParseError(message.into())
}
