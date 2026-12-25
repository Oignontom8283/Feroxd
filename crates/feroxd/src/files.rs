//! The files of a share, for the file explorer of the interface.
//!
//! Every path is taken from the folder of the share and opened with `openat2(RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS)`:
//! the kernel itself refuses to leave the folder, whatever the path says (`..`, an absolute path, a symbolic link,
//! even one made while the operation runs). Nothing here follows a symbolic link; links are shown, and can be deleted
//! or renamed, but not opened. What is created is given to the account of the person (and keeps the group of its
//! folder), as Samba would do.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};

use rustix::fs::{AtFlags, Mode, OFlags, ResolveFlags};
use serde::Serialize;

const BENEATH: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_MAGICLINKS);

/// Why an operation on the files did not happen.
#[derive(Debug, PartialEq, Eq)]
pub enum FileError {
    /// The name or path is not acceptable.
    Invalid(String),
    /// Nothing is there.
    NotFound(String),
    /// Something is already there.
    Exists(String),
    /// The file system will not rename it there: its folders have different size limits (project quotas). Copying it
    /// and deleting the original works.
    Apart(String),
    /// Something else went wrong (the system said what).
    Failed(String),
}

impl std::fmt::Display for FileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(m)
            | Self::NotFound(m)
            | Self::Exists(m)
            | Self::Apart(m)
            | Self::Failed(m) => f.write_str(m),
        }
    }
}

fn from_io(what: &str, e: &io::Error) -> FileError {
    match e.kind() {
        io::ErrorKind::NotFound => FileError::NotFound(format!("{what}: there is nothing there")),
        io::ErrorKind::AlreadyExists => {
            FileError::Exists(format!("{what}: something with this name is already there"))
        }
        _ if e.raw_os_error() == Some(rustix::io::Errno::XDEV.raw_os_error())
            || e.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) =>
        {
            FileError::Invalid(format!(
                "{what}: a symbolic link or a path out of the share cannot be followed"
            ))
        }
        // what a person can cause by asking for something that does not fit is an answer, not a fault of the service
        _ if e.raw_os_error() == Some(rustix::io::Errno::NOTDIR.raw_os_error()) => {
            FileError::NotFound(format!("{what}: a folder of this path is a file"))
        }
        _ if e.raw_os_error() == Some(rustix::io::Errno::ISDIR.raw_os_error()) => {
            FileError::Invalid(format!("{what}: it is a folder"))
        }
        _ if e.raw_os_error() == Some(rustix::io::Errno::NOTEMPTY.raw_os_error()) => {
            FileError::Exists(format!("{what}: the folder is not empty"))
        }
        _ if e.raw_os_error() == Some(rustix::io::Errno::NAMETOOLONG.raw_os_error()) => {
            FileError::Invalid(format!("{what}: the name is too long"))
        }
        _ if matches!(e.kind(), io::ErrorKind::PermissionDenied) => {
            FileError::Invalid(format!("{what}: permission denied"))
        }
        _ => FileError::Failed(format!("{what}: {e}")),
    }
}

fn from_errno(what: &str, e: rustix::io::Errno) -> FileError {
    from_io(what, &io::Error::from(e))
}

/// The error of a rename: a refusal to cross two size limits is told apart from a path that leaves the share.
fn from_rename(what: &str, e: rustix::io::Errno) -> FileError {
    if e == rustix::io::Errno::XDEV {
        FileError::Apart(format!(
            "{what}: the disk will not move it there (the folders have different size limits): copy it instead"
        ))
    } else {
        from_errno(what, e)
    }
}

/// Checks one name of a file or folder: not empty, not `.` or `..`, no `/` and no NUL, at most 255 bytes.
///
/// # Errors
/// What is wrong with it.
pub fn check_name(name: &str) -> Result<(), FileError> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\0')
        || name.len() > 255
    {
        Err(FileError::Invalid(format!(
            "{name:?} is not a name of a file or folder"
        )))
    } else {
        Ok(())
    }
}

/// Checks a path inside a share (`photos/2024`, empty for the folder of the share itself) and gives its names.
///
/// # Errors
/// If a name of it is not acceptable.
pub fn split(path: &str) -> Result<Vec<&str>, FileError> {
    let path = path.trim_matches('/');
    if path.is_empty() {
        return Ok(Vec::new());
    }
    let names: Vec<&str> = path.split('/').collect();
    for n in &names {
        check_name(n)?;
    }
    Ok(names)
}

/// Who gets what is created: the account of the person, when they have one on the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owner {
    /// The number of the account.
    pub uid: Option<u32>,
}

/// One entry of a folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry {
    /// Its name.
    pub name: String,
    /// `dir`, `file` or `link` (or `other`: a device, a pipe...).
    pub kind: &'static str,
    /// Its size in bytes (files).
    pub size: u64,
    /// When it was last changed, in seconds since 1970.
    pub modified: i64,
    /// When its entry last changed (renamed, moved: in a recycle bin, when it was deleted), in seconds since 1970.
    pub changed: i64,
}

/// What a file or a folder is, with its date to the nanosecond.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    pub dir: bool,
    pub file: bool,
    pub size: u64,
    /// Last change: seconds since 1970, and nanoseconds.
    pub modified: (i64, u32),
    pub inode: u64,
}

impl Stat {
    #[allow(clippy::useless_conversion, clippy::unnecessary_fallible_conversions)] // the types differ by processor
    fn of(st: &rustix::fs::Stat) -> Self {
        let kind = rustix::fs::FileType::from_raw_mode(st.st_mode);
        Self {
            dir: kind == rustix::fs::FileType::Directory,
            file: kind == rustix::fs::FileType::RegularFile,
            size: u64::try_from(st.st_size).unwrap_or(0),
            modified: (
                i64::try_from(st.st_mtime).unwrap_or(0),
                u32::try_from(st.st_mtime_nsec).unwrap_or(0),
            ),
            inode: u64::try_from(st.st_ino).unwrap_or(0),
        }
    }

    /// What an open file is.
    ///
    /// # Errors
    /// If it cannot be read.
    pub fn of_file(file: &File) -> io::Result<Self> {
        Ok(Self::of(&rustix::fs::fstat(file)?))
    }
}

/// The folder of a share, opened once; every path is taken from it.
pub struct Share {
    /// Opened for one account: of the recycle bins (`.recycle/NAME`), only its own may be reached.
    bin_of: Option<String>,
    root: OwnedFd,
}

impl Share {
    /// Opens the folder of a share.
    ///
    /// # Errors
    /// If it cannot be opened as a folder.
    pub fn open(folder: &str) -> Result<Self, FileError> {
        let root = rustix::fs::open(
            folder,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| from_errno(folder, e))?;
        Ok(Self { root, bin_of: None })
    }

    /// The share for one account: the recycle bins of the others cannot be reached through it.
    ///
    /// # Errors
    /// As [`Share::open`].
    pub fn open_as(folder: &str, account: &str) -> Result<Self, FileError> {
        let mut share = Self::open(folder)?;
        share.bin_of = Some(account.to_owned());
        Ok(share)
    }

    /// The same folder, with the recycle bins `other` may reach.
    #[must_use]
    pub fn limited_as(mut self, other: &Self) -> Self {
        self.bin_of.clone_from(&other.bin_of);
        self
    }

    /// The names of a path, checked; a path into the recycle bin of another account is refused.
    ///
    /// # Errors
    /// If a name of it is not acceptable, or it is in the recycle bin of another account.
    pub fn names<'p>(&self, path: &'p str) -> Result<Vec<&'p str>, FileError> {
        let names = split(path)?;
        if let (Some(me), Some(first)) = (&self.bin_of, names.first())
            && *first == crate::shares::RECYCLE_DIR
            && names.get(1) != Some(&me.as_str())
        {
            return Err(FileError::NotFound(format!(
                "{path}: only your own recycle bin can be opened"
            )));
        }
        Ok(names)
    }

    /// A share that is a folder of this one: nothing outside it can be reached through the new one.
    ///
    /// # Errors
    /// If the folder is not there, or is not a plain folder.
    pub fn inside(&self, path: &str) -> Result<Self, FileError> {
        let names = self.names(path)?;
        Ok(Self {
            bin_of: self.bin_of.clone(),
            root: self.dir(&names)?,
        })
    }

    /// Opens a folder inside the share (`[]` is the share itself).
    fn dir(&self, names: &[&str]) -> Result<OwnedFd, FileError> {
        let path = if names.is_empty() {
            ".".to_owned()
        } else {
            names.join("/")
        };
        rustix::fs::openat2(
            self.root.as_fd(),
            path.as_str(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            BENEATH,
        )
        .map_err(|e| from_errno(&path, e))
    }

    /// The folder that holds the last name of `path`, and that name.
    fn parent<'p>(&self, path: &'p str) -> Result<(OwnedFd, &'p str), FileError> {
        let names = self.names(path)?;
        let Some((last, parents)) = names.split_last() else {
            return Err(FileError::Invalid(
                "the folder of the share itself cannot be changed".to_owned(),
            ));
        };
        Ok((self.dir(parents)?, last))
    }

    /// What a folder holds, folders first, then by name.
    ///
    /// # Errors
    /// If the folder cannot be opened or read.
    pub fn list(&self, path: &str) -> Result<Vec<Entry>, FileError> {
        let dir = self.dir(&self.names(path)?)?;
        // reading through the descriptor keeps the folder that was opened, wherever its path leads now
        let read = std::fs::read_dir(format!("/proc/self/fd/{}", rustix_fd_number(&dir)))
            .map_err(|e| from_io(path, &e))?;
        let mut out = Vec::new();
        for entry in read.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            let times = times_at(&dir, &entry.file_name());
            let ft = meta.file_type();
            let kind = if ft.is_dir() {
                "dir"
            } else if ft.is_file() {
                "file"
            } else if ft.is_symlink() {
                "link"
            } else {
                "other"
            };
            out.push(Entry {
                name: entry.file_name().to_string_lossy().into_owned(),
                kind,
                size: if ft.is_file() { meta.len() } else { 0 },
                modified: times.0,
                changed: times.1,
            });
        }
        out.sort_by(|a, b| {
            (b.kind == "dir")
                .cmp(&(a.kind == "dir"))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(out)
    }

    /// What one path is (`""`: the folder of the share), without following a link.
    ///
    /// # Errors
    /// If it is not there or cannot be read.
    pub fn entry(&self, path: &str) -> Result<Entry, FileError> {
        let names = self.names(path)?;
        let st = match names.split_last() {
            None => rustix::fs::fstat(&self.root),
            Some((last, parents)) => {
                rustix::fs::statat(self.dir(parents)?, *last, AtFlags::SYMLINK_NOFOLLOW)
            }
        }
        .map_err(|e| from_errno(path, e))?;
        let kind = match rustix::fs::FileType::from_raw_mode(st.st_mode) {
            rustix::fs::FileType::Directory => "dir",
            rustix::fs::FileType::RegularFile => "file",
            rustix::fs::FileType::Symlink => "link",
            _ => "other",
        };
        Ok(Entry {
            name: names.last().map_or_else(String::new, |n| (*n).to_owned()),
            kind,
            size: if kind == "file" {
                u64::try_from(st.st_size).unwrap_or(0)
            } else {
                0
            },
            modified: st.st_mtime,
            changed: st.st_ctime,
        })
    }

    /// What one path is, with the date to the nanosecond, without following a link.
    ///
    /// # Errors
    /// If it is not there or cannot be read.
    pub fn stat(&self, path: &str) -> Result<Stat, FileError> {
        let names = self.names(path)?;
        match names.split_last() {
            None => rustix::fs::fstat(&self.root),
            Some((last, parents)) => {
                rustix::fs::statat(self.dir(parents)?, *last, AtFlags::SYMLINK_NOFOLLOW)
            }
        }
        .map(|st| Stat::of(&st))
        .map_err(|e| from_errno(path, e))
    }

    /// The files and folders of a folder (their names, and whether each is a folder), in no order. Links and names
    /// that are not UTF-8 are left out. Quicker than [`Share::list`]: nothing is asked of each file.
    ///
    /// # Errors
    /// If the folder cannot be opened or read.
    pub fn plain_names(&self, path: &str) -> Result<Vec<(String, bool)>, FileError> {
        let dir = self.dir(&self.names(path)?)?;
        let read = std::fs::read_dir(format!("/proc/self/fd/{}", rustix_fd_number(&dir)))
            .map_err(|e| from_io(path, &e))?;
        Ok(read
            .flatten()
            .filter_map(|e| {
                let kind = e.file_type().ok()?;
                let name = e.file_name().into_string().ok()?;
                (kind.is_dir() || kind.is_file()).then_some((name, kind.is_dir()))
            })
            .collect())
    }

    /// Deletes a folder that holds nothing.
    ///
    /// # Errors
    /// If it is not there, is not a folder, or holds something.
    pub fn remove_empty_dir(&self, path: &str) -> Result<(), FileError> {
        let (dir, name) = self.parent(path)?;
        rustix::fs::unlinkat(dir.as_fd(), name, AtFlags::REMOVEDIR)
            .map_err(|e| from_errno(path, e))
    }

    /// Opens a file to read it.
    ///
    /// # Errors
    /// If it is not a file, or cannot be opened.
    pub fn open_file(&self, path: &str) -> Result<File, FileError> {
        let names = self.names(path)?;
        if names.is_empty() {
            return Err(FileError::Invalid(
                "the share itself is a folder".to_owned(),
            ));
        }
        let fd = rustix::fs::openat2(
            self.root.as_fd(),
            names.join("/").as_str(),
            // NONBLOCK: opening a pipe waits for the other end for ever, a file does not mind
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
            BENEATH,
        )
        .map_err(|e| from_errno(path, e))?;
        let file = File::from(fd);
        let meta = file.metadata().map_err(|e| from_io(path, &e))?;
        if meta.is_file() {
            Ok(file)
        } else {
            Err(FileError::Invalid(format!("{path} is not a file")))
        }
    }

    /// Creates a file to write it (`replace`: an existing file is emptied first). It is given to `owner`.
    ///
    /// # Errors
    /// If the name is not acceptable, a file is there and `replace` is false, or it cannot be created.
    pub fn create_file(&self, path: &str, replace: bool, owner: Owner) -> Result<File, FileError> {
        let (dir, name) = self.parent(path)?;
        let mut flags = OFlags::WRONLY | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        flags |= if replace { OFlags::TRUNC } else { OFlags::EXCL };
        let fd = rustix::fs::openat2(
            dir.as_fd(),
            name,
            flags,
            Mode::from_raw_mode(0o664),
            BENEATH,
        )
        .map_err(|e| from_errno(path, e))?;
        if !replace {
            // as Samba makes them in a share (create mask 0664), whatever the umask of the service
            let _ = rustix::fs::fchmod(&fd, Mode::from_raw_mode(0o664));
        }
        give(&fd, &dir, owner);
        Ok(File::from(fd))
    }

    /// Opens a file that is there to write into it, without emptying it (an upload goes on where it stopped).
    ///
    /// # Errors
    /// If it is not a file, or cannot be opened.
    pub fn open_write(&self, path: &str) -> Result<File, FileError> {
        let names = self.names(path)?;
        let fd = rustix::fs::openat2(
            self.root.as_fd(),
            names.join("/").as_str(),
            OFlags::WRONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
            BENEATH,
        )
        .map_err(|e| from_errno(path, e))?;
        let file = File::from(fd);
        let meta = file.metadata().map_err(|e| from_io(path, &e))?;
        if meta.is_file() {
            Ok(file)
        } else {
            Err(FileError::Invalid(format!("{path} is not a file")))
        }
    }

    /// Makes a folder.
    ///
    /// # Errors
    /// If the name is not acceptable, something is there, or it cannot be made.
    pub fn make_dir(&self, path: &str, owner: Owner) -> Result<(), FileError> {
        let (dir, name) = self.parent(path)?;
        rustix::fs::mkdirat(dir.as_fd(), name, Mode::from_raw_mode(0o2775))
            .map_err(|e| from_errno(path, e))?;
        if let Ok(made) = rustix::fs::openat2(
            dir.as_fd(),
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            BENEATH,
        ) {
            // as Samba makes them in a share (directory mask 2775), whatever the umask of the service
            let _ = rustix::fs::fchmod(&made, Mode::from_raw_mode(0o2775));
            give(&made, &dir, owner);
        }
        Ok(())
    }

    /// Renames or moves something inside the share (`to` is its new path; nothing is replaced).
    ///
    /// # Errors
    /// If a path is not acceptable, nothing is at `from`, something is at `to`, or it cannot be moved.
    pub fn rename(&self, from: &str, to: &str) -> Result<(), FileError> {
        let (from_dir, from_name) = self.parent(from)?;
        let (to_dir, to_name) = self.parent(to)?;
        if rustix::fs::statat(to_dir.as_fd(), to_name, AtFlags::SYMLINK_NOFOLLOW).is_ok() {
            return Err(FileError::Exists(format!(
                "{to}: something with this name is already there"
            )));
        }
        rustix::fs::renameat(from_dir.as_fd(), from_name, to_dir.as_fd(), to_name)
            .map_err(|e| from_rename(from, e))
    }

    /// Deletes a file, a link or a folder with everything in it. A link is deleted, never followed.
    ///
    /// # Errors
    /// If the path is not acceptable, nothing is there, or something cannot be deleted.
    pub fn delete(&self, path: &str) -> Result<(), FileError> {
        let (dir, name) = self.parent(path)?;
        delete_in(&dir, OsStr::new(name)).map_err(|e| from_errno(path, e))
    }

    /// What kind of thing is at a path (a link is not followed), or None when nothing is there.
    fn kind_at(&self, path: &str) -> Result<Option<rustix::fs::FileType>, FileError> {
        let names = self.names(path)?;
        // the folders above are opened without following a link: only the last name may be one
        let (dir, last) = match names.split_last() {
            Some((last, parents)) => match self.dir(parents) {
                Ok(dir) => (dir, *last),
                Err(FileError::NotFound(_)) => return Ok(None),
                Err(e) => return Err(e),
            },
            None => (self.dir(&[])?, "."),
        };
        match rustix::fs::statat(&dir, last, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => Ok(Some(rustix::fs::FileType::from_raw_mode(st.st_mode))),
            Err(rustix::io::Errno::NOENT) => Ok(None),
            Err(e) => Err(from_errno(path, e)),
        }
    }

    /// Is this path a folder reached without any link on the way (the share itself with an empty path)?
    #[must_use]
    pub fn is_plain_dir(&self, path: &str) -> bool {
        self.names(path).is_ok_and(|n| self.dir(&n).is_ok())
    }

    /// Moves something inside the share to `to`. With `replace`, what is there is replaced: a file by a file (at
    /// once, nothing in between is ever seen), a folder by a folder is merged (each thing moved in, the same rule
    /// inside). Without it, nothing is replaced.
    ///
    /// # Errors
    /// If a path is not acceptable, something is at `to` and `replace` is false, a folder and a file would replace
    /// each other, or something cannot be moved.
    pub fn move_to(&self, from: &str, to: &str, replace: bool) -> Result<(), FileError> {
        let there = self.kind_at(to)?;
        if there.is_none() {
            return self.rename(from, to);
        }
        if !replace {
            return Err(FileError::Exists(format!(
                "{to}: something with this name is already there"
            )));
        }
        let here = self
            .kind_at(from)?
            .ok_or_else(|| FileError::NotFound(format!("{from}: nothing is there")))?;
        let dir = rustix::fs::FileType::Directory;
        match (here == dir, there == Some(dir)) {
            (false, false) => {
                let (from_dir, from_name) = self.parent(from)?;
                let (to_dir, to_name) = self.parent(to)?;
                rustix::fs::renameat(from_dir.as_fd(), from_name, to_dir.as_fd(), to_name)
                    .map_err(|e| from_rename(from, e))
            }
            (true, true) => {
                if to
                    .trim_matches('/')
                    .starts_with(&format!("{}/", from.trim_matches('/')))
                {
                    return Err(FileError::Invalid(
                        "a folder cannot be moved into itself".to_owned(),
                    ));
                }
                for entry in self.list(from)? {
                    self.move_to(
                        &format!("{from}/{}", entry.name),
                        &format!("{to}/{}", entry.name),
                        true,
                    )?;
                }
                let (dir_fd, name) = self.parent(from)?;
                rustix::fs::unlinkat(dir_fd.as_fd(), name, AtFlags::REMOVEDIR)
                    .map_err(|e| from_errno(from, e))
            }
            _ => Err(FileError::Exists(format!(
                "{to}: a folder and a file cannot replace each other"
            ))),
        }
    }

    /// Copies a file or a folder (with what it holds) to `to` in `target` (this share or another). Links are copied
    /// as nothing: they are skipped. What is made is given to `owner`. Without `replace`, nothing is replaced; with
    /// it, a file replaces a file (written beside it, then put in its place at once) and a folder is merged into a
    /// folder (the same rule inside).
    ///
    /// # Errors
    /// If a path is not acceptable, something is in the way and `replace` is false, a folder and a file would replace
    /// each other, or something cannot be read or written.
    pub fn copy_replacing(
        &self,
        from: &str,
        target: &Share,
        to: &str,
        owner: Owner,
        replace: bool,
    ) -> Result<(), FileError> {
        self.copy_watched(from, target, to, owner, replace, &mut |_| true)
    }

    /// How many bytes the files at `path` hold (what a copy of it has to move).
    ///
    /// # Errors
    /// If the path is not acceptable, or it cannot be read.
    pub fn bytes_of(&self, path: &str) -> Result<u64, FileError> {
        match self.kind_at(path)? {
            Some(rustix::fs::FileType::RegularFile) => Ok(self
                .open_file(path)?
                .metadata()
                .map_err(|e| from_io(path, &e))?
                .len()),
            Some(rustix::fs::FileType::Directory) => {
                let mut total = 0;
                for entry in self.list(path)? {
                    if entry.kind == "dir" || entry.kind == "file" {
                        total += self.bytes_of(&format!("{path}/{}", entry.name))?;
                    }
                }
                Ok(total)
            }
            _ => Ok(0),
        }
    }

    /// As [`Self::copy_replacing`], telling `watch` how many more bytes were written; the copy stops when it answers
    /// false. A file takes its name only once whole.
    ///
    /// # Errors
    /// As [`Self::copy_replacing`], or when `watch` stopped it.
    pub fn copy_watched(
        &self,
        from: &str,
        target: &Share,
        to: &str,
        owner: Owner,
        replace: bool,
        watch: &mut dyn FnMut(u64) -> bool,
    ) -> Result<(), FileError> {
        let names = self.names(from)?;
        let joined = names.join("/");
        let meta = rustix::fs::statat(
            self.root.as_fd(),
            if joined.is_empty() {
                "."
            } else {
                joined.as_str()
            },
            AtFlags::SYMLINK_NOFOLLOW,
        )
        .map_err(|e| from_errno(from, e))?;
        let kind = rustix::fs::FileType::from_raw_mode(meta.st_mode);
        if kind == rustix::fs::FileType::Directory {
            if !self.names(to)?.is_empty()
                && to
                    .trim_matches('/')
                    .starts_with(&format!("{}/", from.trim_matches('/')))
                && std::ptr::eq(self, target)
            {
                return Err(FileError::Invalid(
                    "a folder cannot be copied into itself".to_owned(),
                ));
            }
            match target.kind_at(to)? {
                None => target.make_dir(to, owner)?,
                Some(rustix::fs::FileType::Directory) if replace => {}
                Some(rustix::fs::FileType::Directory) => {
                    return Err(FileError::Exists(format!(
                        "{to}: something with this name is already there"
                    )));
                }
                Some(_) => {
                    return Err(FileError::Exists(format!(
                        "{to}: a folder and a file cannot replace each other"
                    )));
                }
            }
            for entry in self.list(from)? {
                if entry.kind == "dir" || entry.kind == "file" {
                    self.copy_watched(
                        &format!("{from}/{}", entry.name),
                        target,
                        &format!("{to}/{}", entry.name),
                        owner,
                        replace,
                        watch,
                    )?;
                }
            }
            Ok(())
        } else if kind == rustix::fs::FileType::RegularFile {
            let mut src = self.open_file(from)?;
            match target.kind_at(to)? {
                None => {}
                Some(rustix::fs::FileType::RegularFile) if replace => {}
                Some(rustix::fs::FileType::RegularFile) => {
                    return Err(FileError::Exists(format!(
                        "{to}: something with this name is already there"
                    )));
                }
                Some(_) => {
                    return Err(FileError::Exists(format!(
                        "{to}: a folder and a file cannot replace each other"
                    )));
                }
            }
            // written under a hidden name beside it, then put in its place: nobody sees half a file, and what it
            // replaces stays whole until then
            static COPIES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = COPIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let (dir, name) = target.parent(to)?;
            let short: String = name.chars().take(60).collect();
            let temp = format!(".{short}.feroxd-{}-{n}", std::process::id());
            let temp_path = match to.trim_matches('/').rsplit_once('/') {
                Some((d, _)) => format!("{d}/{temp}"),
                None => temp.clone(),
            };
            let written = (|| {
                let mut dst = target.create_file(&temp_path, true, owner)?;
                loop {
                    // a piece at a time (the kernel copies it itself), so that it can be followed and stopped
                    let got = io::copy(&mut io::Read::take(&mut src, 4 << 20), &mut dst)
                        .map_err(|e| from_io(to, &e))?;
                    if !watch(got) {
                        return Err(FileError::Invalid("cancelled".to_owned()));
                    }
                    if got == 0 {
                        break;
                    }
                }
                if !replace && target.kind_at(to)?.is_some() {
                    return Err(FileError::Exists(format!(
                        "{to}: something with this name is already there"
                    )));
                }
                rustix::fs::renameat(dir.as_fd(), temp.as_str(), dir.as_fd(), name)
                    .map_err(|e| from_errno(to, e))
            })();
            if written.is_err() {
                let _ = rustix::fs::unlinkat(dir.as_fd(), temp.as_str(), AtFlags::empty());
            }
            written
        } else {
            Ok(())
        }
    }

    /// Makes the folders of `path` that are missing (each given to `owner`).
    ///
    /// # Errors
    /// If the path is not acceptable, a part of it is a file, or a folder cannot be made.
    pub fn make_dirs(&self, path: &str, owner: Owner) -> Result<(), FileError> {
        let names = self.names(path)?;
        // the path as a whole was checked; its first steps (`.recycle` alone) are made without the check
        let open = Self {
            root: self.root.try_clone().map_err(|e| from_io(path, &e))?,
            bin_of: None,
        };
        for i in 1..=names.len() {
            let part = names[..i].join("/");
            match open.kind_at(&part)? {
                None => open.make_dir(&part, owner)?,
                Some(rustix::fs::FileType::Directory) => {}
                Some(_) => return Err(FileError::Exists(format!("{part} is not a folder"))),
            }
        }
        Ok(())
    }

    /// Puts something in the recycle bin of `account`, where it was in the share (`.recycle/NAME/its/path`), as
    /// Samba's `vfs_recycle` does with `keeptree`: a second thing of the same name becomes "Copy #1 of …". Returns
    /// where it went.
    ///
    /// # Errors
    /// If the path is not acceptable, nothing is there, or it cannot be moved (another file system: nothing moves).
    pub fn to_bin(&self, path: &str, account: &str, owner: Owner) -> Result<String, FileError> {
        let rel = self.names(path)?.join("/");
        let bin = format!("{}/{account}", crate::shares::RECYCLE_DIR);
        let (dir, leaf) = match rel.rsplit_once('/') {
            Some((d, l)) => (format!("{bin}/{d}"), l.to_owned()),
            None => (bin, rel.clone()),
        };
        self.make_dirs(&dir, owner)?;
        let mut target = format!("{dir}/{leaf}");
        let mut n = 1;
        while self.exists_at(&target) {
            target = format!("{dir}/Copy #{n} of {leaf}");
            n += 1;
        }
        self.rename(&rel, &target)?;
        Ok(target)
    }

    /// Puts back something of the recycle bin of `account` where it was; if something is there now, under a free
    /// name ("name (2)"). Returns where it went.
    ///
    /// # Errors
    /// If the path is not in that bin, or it cannot be moved.
    pub fn restore(&self, path: &str, account: &str, owner: Owner) -> Result<String, FileError> {
        let names = self.names(path)?;
        if names.len() < 3 || names[0] != crate::shares::RECYCLE_DIR || names[1] != account {
            return Err(FileError::Invalid(format!(
                "{path} is not in your recycle bin"
            )));
        }
        let original = names[2..].join("/");
        let (dir, leaf) = match original.rsplit_once('/') {
            Some((d, l)) => (d.to_owned(), l.to_owned()),
            None => (String::new(), original.clone()),
        };
        if !dir.is_empty() {
            self.make_dirs(&dir, owner)?;
        }
        let at = |name: &str| {
            if dir.is_empty() {
                name.to_owned()
            } else {
                format!("{dir}/{name}")
            }
        };
        let mut target = at(&leaf);
        let (stem, ext) = match leaf.rfind('.') {
            Some(i) if i > 0 => (&leaf[..i], &leaf[i..]),
            _ => (leaf.as_str(), ""),
        };
        let mut n = 2;
        while self.exists_at(&target) {
            target = at(&format!("{stem} ({n}){ext}"));
            n += 1;
        }
        self.rename(&names.join("/"), &target)?;
        Ok(target)
    }

    /// Deletes what has been in the recycle bins (all accounts) since before `before` (seconds since 1970: the moment
    /// a thing went to the bin is when its entry last changed), then the folders left empty. Returns how many files
    /// went and how many bytes.
    ///
    /// # Errors
    /// If the bins cannot be read.
    pub fn purge_bins(&self, before: i64) -> Result<(u64, u64), FileError> {
        if self.kind_at(crate::shares::RECYCLE_DIR)? != Some(rustix::fs::FileType::Directory) {
            return Ok((0, 0));
        }
        let mut done = (0, 0);
        self.purge_in(crate::shares::RECYCLE_DIR, before, &mut done)?;
        Ok(done)
    }

    fn purge_in(
        &self,
        folder: &str,
        before: i64,
        done: &mut (u64, u64),
    ) -> Result<bool, FileError> {
        let mut left = false;
        for e in self.list(folder)? {
            let path = format!("{folder}/{}", e.name);
            if e.kind == "dir" {
                if self.purge_in(&path, before, done)? {
                    left = true;
                } else if e.changed < before || folder != crate::shares::RECYCLE_DIR {
                    // an empty folder goes (the bin of an account too: Samba makes it again)
                    let (d, n) = self.parent(&path)?;
                    let _ = rustix::fs::unlinkat(d.as_fd(), n, AtFlags::REMOVEDIR);
                }
            } else if e.changed < before {
                self.delete(&path)?;
                done.0 += 1;
                done.1 += e.size;
            } else {
                left = true;
            }
        }
        Ok(left)
    }

    /// Lets the group write what is at `path` and inside it, as Samba makes things in a share (folders 2775, files
    /// 0664 plus the execution bits they had): what a program made with its own umask is opened to the others who may
    /// write. Links are left alone.
    pub fn open_to_group(&self, path: &str) {
        let Ok(names) = self.names(path) else { return };
        let joined = names.join("/");
        let Ok(fd) = rustix::fs::openat2(
            self.root.as_fd(),
            if joined.is_empty() {
                "."
            } else {
                joined.as_str()
            },
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
            BENEATH,
        ) else {
            return;
        };
        let Ok(st) = rustix::fs::fstat(&fd) else {
            return;
        };
        match rustix::fs::FileType::from_raw_mode(st.st_mode) {
            rustix::fs::FileType::Directory => {
                let _ = rustix::fs::fchmod(&fd, Mode::from_raw_mode(0o2775));
                for e in self.list(path).unwrap_or_default() {
                    if e.kind == "dir" || e.kind == "file" {
                        self.open_to_group(&format!("{}/{}", joined, e.name));
                    }
                }
            }
            rustix::fs::FileType::RegularFile => {
                let exec = st.st_mode & 0o111;
                let _ = rustix::fs::fchmod(&fd, Mode::from_raw_mode(0o664 | exec));
            }
            _ => {}
        }
    }

    /// Walks the tree under `path` (links are not followed), calling `seen(path, entry)` for each thing, until it
    /// returns false or `deadline` passes. Returns false when it stopped before the end.
    pub fn walk(
        &self,
        path: &str,
        deadline: std::time::Instant,
        seen: &mut dyn FnMut(&str, &Entry) -> bool,
    ) -> bool {
        let Ok(list) = self.list(path) else {
            return true;
        };
        for e in &list {
            if std::time::Instant::now() > deadline || !seen(path, e) {
                return false;
            }
            if e.kind == "dir" {
                let inner = if path.trim_matches('/').is_empty() {
                    e.name.clone()
                } else {
                    format!("{}/{}", path.trim_matches('/'), e.name)
                };
                if !self.walk(&inner, deadline, seen) {
                    return false;
                }
            }
        }
        true
    }

    /// Is something at this path (a link counts, and is not followed)? A path that is not acceptable is nothing.
    #[must_use]
    pub fn exists_at(&self, path: &str) -> bool {
        matches!(self.kind_at(path), Ok(Some(_)))
    }

    /// Is something at this path (a link counts, and is not followed)?
    #[cfg(test)]
    #[must_use]
    pub fn exists(&self, path: &str) -> bool {
        let Ok(names) = split(path) else { return false };
        if names.is_empty() {
            return true;
        }
        self.parent(path).is_ok_and(|(dir, name)| {
            rustix::fs::statat(dir.as_fd(), name, AtFlags::SYMLINK_NOFOLLOW).is_ok()
        })
    }
}

fn rustix_fd_number(fd: &OwnedFd) -> i32 {
    use std::os::fd::AsRawFd;
    fd.as_raw_fd()
}

/// When a thing of a folder was last changed, and when its entry was, in seconds since 1970. Read with rustix
/// (`statx`), because the standard library of Rust reads them as a 32-bit `time_t` on 32-bit musl targets, wrong after
/// January 2038.
fn times_at(dir: &OwnedFd, name: &std::ffi::OsStr) -> (i64, i64) {
    rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)
        .map_or((0, 0), |s| (s.st_mtime, s.st_ctime))
}

/// Gives what was made to the account of the person, in the group of the folder it was made in (as the shares
/// prepared by Feroxd do with their setgid folders, and as Samba does with `force group`).
fn give(fd: &OwnedFd, parent: &OwnedFd, owner: Owner) {
    if let Some(uid) = owner.uid {
        let gid = rustix::fs::fstat(parent)
            .ok()
            .map(|st| rustix::fs::Gid::from_raw(st.st_gid));
        let _ = rustix::fs::fchown(fd, Some(rustix::fs::Uid::from_raw(uid)), gid);
    }
}

/// Deletes `name` in the folder `dir`, a folder with everything it holds, never following a link.
fn delete_in(dir: &OwnedFd, name: &OsStr) -> Result<(), rustix::io::Errno> {
    let st = rustix::fs::statat(dir.as_fd(), name, AtFlags::SYMLINK_NOFOLLOW)?;
    if rustix::fs::FileType::from_raw_mode(st.st_mode) != rustix::fs::FileType::Directory {
        return rustix::fs::unlinkat(dir.as_fd(), name, AtFlags::empty());
    }
    let inner = rustix::fs::openat(
        dir.as_fd(),
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let names: Vec<std::ffi::OsString> = {
        let mut list = Vec::new();
        let mut reader = rustix::fs::Dir::read_from(inner.as_fd())?;
        while let Some(entry) = reader.read() {
            let entry = entry?;
            let n = entry.file_name().to_bytes();
            if n != b"." && n != b".." {
                use std::os::unix::ffi::OsStrExt;
                list.push(OsStr::from_bytes(n).to_owned());
            }
        }
        list
    };
    for n in &names {
        delete_in(&inner, n)?;
    }
    rustix::fs::unlinkat(dir.as_fd(), name, AtFlags::REMOVEDIR)
}

/// The number of the main group of an account, from the text of `/etc/passwd`.
#[must_use]
pub fn gid_of(passwd: &str, user: &str) -> Option<u32> {
    passwd.lines().find_map(|l| {
        let mut f = l.split(':');
        (f.next()? == user).then_some(())?;
        f.nth(2)?.parse().ok()
    })
}

/// The number of an account, from the text of `/etc/passwd`.
#[must_use]
pub fn uid_of(passwd: &str, user: &str) -> Option<u32> {
    passwd.lines().find_map(|l| {
        let mut f = l.split(':');
        (f.next()? == user).then_some(())?;
        f.nth(1)?.parse().ok()
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;

/// Gives a file the date it was last changed (seconds since 1970; rustix, right after 2038 on 32-bit too).
///
/// # Errors
/// If the date cannot be set.
pub fn set_modified(file: &File, seconds: i64) -> io::Result<()> {
    set_modified_at(file, seconds, 0)
}

/// As [`set_modified`], to the nanosecond.
///
/// # Errors
/// If the date cannot be set.
pub fn set_modified_at(file: &File, seconds: i64, nanoseconds: u32) -> io::Result<()> {
    let when = rustix::fs::Timespec {
        tv_sec: seconds,
        tv_nsec: nanoseconds.into(),
    };
    rustix::fs::futimens(
        file,
        &rustix::fs::Timestamps {
            last_access: when,
            last_modification: when,
        },
    )
    .map_err(io::Error::from)
}

/// Reads an extended attribute of a file (at most 4 KiB).
#[must_use]
pub fn get_attribute(file: &File, name: &str) -> Option<Vec<u8>> {
    let mut buf = vec![0_u8; 4096];
    let n = rustix::fs::fgetxattr(file, name, &mut buf[..]).ok()?;
    buf.truncate(n);
    Some(buf)
}

/// Writes an extended attribute of a file, or takes it away.
///
/// # Errors
/// If the file system has none, or no room for it.
pub fn set_attribute(file: &File, name: &str, value: Option<&[u8]>) -> io::Result<()> {
    match value {
        Some(v) => rustix::fs::fsetxattr(file, name, v, rustix::fs::XattrFlags::empty())?,
        None => match rustix::fs::fremovexattr(file, name) {
            Ok(()) | Err(rustix::io::Errno::NODATA | rustix::io::Errno::OPNOTSUPP) => {}
            Err(e) => return Err(e.into()),
        },
    }
    Ok(())
}

/// Does a name match what was typed to search: the words of it anywhere in the name, ignoring case; `*` and `?` are
/// the usual wildcards (then the whole name must match).
#[must_use]
pub fn matches(name: &str, query: &str) -> bool {
    let name = name.to_lowercase();
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return false;
    }
    if !query.contains(['*', '?']) {
        return query.split_whitespace().all(|w| name.contains(w));
    }
    // two pointers, going back to the last `*` only: never more than the length of the name times that of the query
    fn glob(n: &[char], q: &[char]) -> bool {
        let (mut i, mut j) = (0, 0);
        let mut star: Option<(usize, usize)> = None;
        while i < n.len() {
            if j < q.len() && (q[j] == '?' || q[j] == n[i]) {
                i += 1;
                j += 1;
            } else if j < q.len() && q[j] == '*' {
                star = Some((i, j));
                j += 1;
            } else if let Some((si, sj)) = star {
                star = Some((si + 1, sj));
                i = si + 1;
                j = sj + 1;
            } else {
                return false;
            }
        }
        q[j..].iter().all(|c| *c == '*')
    }
    let n: Vec<char> = name.chars().collect();
    let q: Vec<char> = query.chars().collect();
    glob(&n, &q)
}
