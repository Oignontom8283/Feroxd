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
}

/// An in-memory tree for tests.
#[cfg(any(test, feature = "testing"))]
#[derive(Debug, Default, Clone)]
pub struct FakeFs {
    files: std::collections::BTreeMap<String, String>,
}

#[cfg(any(test, feature = "testing"))]
impl FakeFs {
    /// Creates an empty tree.
    pub fn new() -> Self {
        Self::default()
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
