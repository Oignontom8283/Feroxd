//! WebDAV: the shares as a network drive (Windows "Map network drive", macOS Finder, Linux file managers, Office).
//!
//! The protocol (its XML, its methods, the habits of each client) is the work of the `dav-server` library; what is
//! reached and how is the work of Feroxd, with the same code as the file explorer: every path is opened under the
//! folder of the share (`openat2`, nothing outside it), what is made belongs to the person, what is deleted goes to
//! the recycle bin of the share, and the rights are those of `shares.toml`.
//!
//! `/dav/` lists the shares served by WebDAV that the person may use; `/dav/NAME/...` is the inside of one. A person
//! logs in with the name and the password of the shares (HTTP Basic: to be used over HTTPS only, which Windows asks for
//! anyway). A password checked once is remembered for a few minutes: a client sends it with every request, and
//! checking it each time would take the processor of a small NAS.

use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use bytes::{Buf, Bytes};
use dav_server::davpath::DavPath;
use dav_server::fs::{
    DavDirEntry, DavFile, DavFileSystem, DavMetaData, FsError, FsFuture, FsResult, FsStream,
    OpenOptions, ReadDirMeta,
};

use crate::files::{Entry, FileError, Owner, Share};
use crate::shares::{Right, ShareDef};

/// Where WebDAV is served.
pub const PREFIX: &str = "/dav";

/// A share as one person reaches it over WebDAV.
#[derive(Clone)]
pub struct Place {
    pub def: ShareDef,
    pub right: Right,
}

/// The shares of one person, as a file system for `dav-server`.
#[derive(Clone)]
pub struct PersonFs {
    places: Arc<Vec<Place>>,
    account: Arc<String>,
    owner: Owner,
    /// May reach every recycle bin (holds every permission).
    all_bins: bool,
    /// A port of its own for one share: the share is the root of the drive, not one folder among those of `/dav/`.
    rooted: bool,
}

impl PersonFs {
    #[must_use]
    pub fn new(places: Vec<Place>, account: &str, owner: Owner, all_bins: bool) -> Self {
        Self {
            places: Arc::new(places),
            account: Arc::new(account.to_owned()),
            owner,
            all_bins,
            rooted: false,
        }
    }

    /// The drive of one share: its content is at the root of the address.
    #[must_use]
    pub fn rooted(mut self) -> Self {
        self.rooted = true;
        self
    }

    /// The share and the path inside it (`None`: the list of the shares).
    fn split(&self, path: &DavPath) -> FsResult<Option<(&Place, String)>> {
        let raw = String::from_utf8(path.as_bytes().to_vec()).map_err(|_| FsError::NotFound)?;
        if self.rooted {
            let place = self.places.first().ok_or(FsError::NotFound)?;
            return Ok(Some((place, raw.trim_matches('/').to_owned())));
        }
        let mut parts = raw.trim_matches('/').splitn(2, '/');
        let first = parts.next().unwrap_or("");
        if first.is_empty() {
            return Ok(None);
        }
        let place = self
            .places
            .iter()
            .find(|p| p.def.name == first)
            .ok_or(FsError::NotFound)?;
        Ok(Some((
            place,
            parts.next().unwrap_or("").trim_end_matches('/').to_owned(),
        )))
    }

    fn open_share(&self, place: &Place) -> FsResult<Share> {
        if self.all_bins {
            Share::open(&place.def.path)
        } else {
            Share::open_as(&place.def.path, &self.account)
        }
        .map_err(fs_error)
    }

    /// The share and the path, for a change: refused where the person may only read, and on the share itself.
    fn writable(&self, path: &DavPath) -> FsResult<(&Place, String)> {
        match self.split(path)? {
            Some((place, inner)) if place.right == Right::Write && !inner.is_empty() => {
                Ok((place, inner))
            }
            _ => Err(FsError::Forbidden),
        }
    }
}

fn fs_error(e: FileError) -> FsError {
    match e {
        FileError::NotFound(_) => FsError::NotFound,
        FileError::Exists(_) => FsError::Exists,
        FileError::Invalid(_) | FileError::Apart(_) => FsError::Forbidden,
        FileError::Failed(_) => FsError::GeneralFailure,
    }
}

fn io_error(e: &std::io::Error) -> FsError {
    match e.kind() {
        std::io::ErrorKind::NotFound => FsError::NotFound,
        std::io::ErrorKind::PermissionDenied => FsError::Forbidden,
        std::io::ErrorKind::AlreadyExists => FsError::Exists,
        std::io::ErrorKind::StorageFull => FsError::InsufficientStorage,
        _ => FsError::GeneralFailure,
    }
}

/// Runs blocking work of the disk outside the loop that serves the requests.
async fn off_loop<T: Send + 'static>(
    work: impl FnOnce() -> FsResult<T> + Send + 'static,
) -> FsResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or(Err(FsError::GeneralFailure))
}

#[derive(Debug, Clone)]
struct Meta {
    dir: bool,
    size: u64,
    modified: i64,
}

impl Meta {
    fn of(e: &Entry) -> Self {
        Self {
            dir: e.kind == "dir",
            size: e.size,
            modified: e.modified,
        }
    }

    fn folder() -> Self {
        Self {
            dir: true,
            size: 0,
            modified: feroxd_core::time::now(),
        }
    }
}

impl DavMetaData for Meta {
    fn len(&self) -> u64 {
        self.size
    }

    fn modified(&self) -> FsResult<SystemTime> {
        Ok(SystemTime::UNIX_EPOCH + Duration::from_secs(u64::try_from(self.modified).unwrap_or(0)))
    }

    fn is_dir(&self) -> bool {
        self.dir
    }

    fn is_symlink(&self) -> bool {
        false
    }
}

struct DirEntry {
    name: String,
    meta: Meta,
}

impl DavDirEntry for DirEntry {
    fn name(&self) -> Vec<u8> {
        self.name.as_bytes().to_vec()
    }

    fn metadata(&self) -> FsFuture<'_, Box<dyn DavMetaData>> {
        let m: Box<dyn DavMetaData> = Box::new(self.meta.clone());
        Box::pin(async move { Ok(m) })
    }
}

/// An open file: reads and writes go to the disk outside the loop.
#[derive(Debug)]
struct OpenFile {
    file: Arc<Mutex<std::fs::File>>,
}

impl OpenFile {
    async fn with<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut std::fs::File) -> std::io::Result<T> + Send + 'static,
    ) -> FsResult<T> {
        let file = self.file.clone();
        off_loop(move || {
            let mut f = file.lock().map_err(|_| FsError::GeneralFailure)?;
            work(&mut f).map_err(|e| io_error(&e))
        })
        .await
    }
}

impl DavFile for OpenFile {
    fn metadata(&mut self) -> FsFuture<'_, Box<dyn DavMetaData>> {
        Box::pin(async move {
            let (size, modified) = self
                .with(|f| {
                    let st = rustix::fs::fstat(&*f)?;
                    Ok((u64::try_from(st.st_size).unwrap_or(0), st.st_mtime))
                })
                .await?;
            let m: Box<dyn DavMetaData> = Box::new(Meta {
                dir: false,
                size,
                modified,
            });
            Ok(m)
        })
    }

    fn write_buf(&mut self, mut buf: Box<dyn Buf + Send>) -> FsFuture<'_, ()> {
        let bytes = buf.copy_to_bytes(buf.remaining());
        self.write_bytes(bytes)
    }

    fn write_bytes(&mut self, buf: Bytes) -> FsFuture<'_, ()> {
        Box::pin(async move { self.with(move |f| f.write_all(&buf)).await })
    }

    fn read_bytes(&mut self, count: usize) -> FsFuture<'_, Bytes> {
        Box::pin(async move {
            self.with(move |f| {
                let mut out = vec![0; count];
                let mut got = 0;
                while got < count {
                    let n = f.read(&mut out[got..])?;
                    if n == 0 {
                        break;
                    }
                    got += n;
                }
                out.truncate(got);
                Ok(Bytes::from(out))
            })
            .await
        })
    }

    fn seek(&mut self, pos: SeekFrom) -> FsFuture<'_, u64> {
        Box::pin(async move { self.with(move |f| f.seek(pos)).await })
    }

    fn flush(&mut self) -> FsFuture<'_, ()> {
        Box::pin(async move { self.with(|f| f.flush()).await })
    }
}

impl DavFileSystem for PersonFs {
    fn open<'a>(
        &'a self,
        path: &'a DavPath,
        options: OpenOptions,
    ) -> FsFuture<'a, Box<dyn DavFile>> {
        Box::pin(async move {
            let writing = options.write
                || options.append
                || options.truncate
                || options.create
                || options.create_new;
            let (place, inner) = if writing {
                self.writable(path)?
            } else {
                self.split(path)?.ok_or(FsError::Forbidden)?
            };
            let share = self.open_share(place)?;
            let owner = self.owner;
            let file = off_loop(move || {
                if !writing {
                    return share.open_file(&inner).map_err(fs_error);
                }
                let exists = share.entry(&inner).is_ok();
                if exists && options.create_new {
                    return Err(FsError::Exists);
                }
                if !exists && !(options.create || options.create_new) {
                    return Err(FsError::NotFound);
                }
                let mut f = if exists && !options.truncate {
                    share.open_write(&inner).map_err(fs_error)?
                } else {
                    share.create_file(&inner, exists, owner).map_err(fs_error)?
                };
                if options.append {
                    f.seek(SeekFrom::End(0)).map_err(|e| io_error(&e))?;
                }
                Ok(f)
            })
            .await?;
            let f: Box<dyn DavFile> = Box::new(OpenFile {
                file: Arc::new(Mutex::new(file)),
            });
            Ok(f)
        })
    }

    fn read_dir<'a>(
        &'a self,
        path: &'a DavPath,
        _meta: ReadDirMeta,
    ) -> FsFuture<'a, FsStream<Box<dyn DavDirEntry>>> {
        Box::pin(async move {
            let entries: Vec<Box<dyn DavDirEntry>> = match self.split(path)? {
                None => self
                    .places
                    .iter()
                    .map(|p| {
                        let modified = Share::open(&p.def.path)
                            .and_then(|s| s.entry(""))
                            .map_or_else(|_| Meta::folder(), |e| Meta::of(&e));
                        Box::new(DirEntry {
                            name: p.def.name.clone(),
                            meta: Meta {
                                dir: true,
                                ..modified
                            },
                        }) as Box<dyn DavDirEntry>
                    })
                    .collect(),
                Some((place, inner)) => {
                    let share = self.open_share(place)?;
                    let at_top = inner.is_empty();
                    let all_bins = self.all_bins;
                    off_loop(move || share.list(&inner).map_err(fs_error))
                        .await?
                        .into_iter()
                        // the recycle bins are reached through the explorer, not the drive
                        .filter(|e| !(at_top && e.name == crate::shares::RECYCLE_DIR && !all_bins))
                        .filter(|e| e.kind == "dir" || e.kind == "file")
                        .map(|e| {
                            Box::new(DirEntry {
                                meta: Meta::of(&e),
                                name: e.name,
                            }) as Box<dyn DavDirEntry>
                        })
                        .collect()
                }
            };
            let stream: FsStream<Box<dyn DavDirEntry>> =
                Box::pin(futures_util::stream::iter(entries.into_iter().map(Ok)));
            Ok(stream)
        })
    }

    fn metadata<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, Box<dyn DavMetaData>> {
        Box::pin(async move {
            let m = match self.split(path)? {
                None => Meta::folder(),
                Some((place, inner)) => {
                    let share = self.open_share(place)?;
                    let e = off_loop(move || share.entry(&inner).map_err(fs_error)).await?;
                    if e.kind != "dir" && e.kind != "file" {
                        return Err(FsError::NotFound);
                    }
                    Meta::of(&e)
                }
            };
            let m: Box<dyn DavMetaData> = Box::new(m);
            Ok(m)
        })
    }

    fn symlink_metadata<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, Box<dyn DavMetaData>> {
        self.metadata(path)
    }

    fn create_dir<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, ()> {
        Box::pin(async move {
            let (place, inner) = self.writable(path)?;
            let share = self.open_share(place)?;
            let owner = self.owner;
            off_loop(move || share.make_dir(&inner, owner).map_err(fs_error)).await
        })
    }

    fn remove_dir<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, ()> {
        self.remove_file(path)
    }

    fn remove_file<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, ()> {
        Box::pin(async move {
            let (place, inner) = self.writable(path)?;
            let share = self.open_share(place)?;
            let (bin, account, owner) = (place.def.recycle, self.account.to_string(), self.owner);
            off_loop(move || {
                let in_bin = inner.starts_with(&format!("{}/", crate::shares::RECYCLE_DIR));
                if bin && !in_bin {
                    share.to_bin(&inner, &account, owner).map(|_| ())
                } else {
                    share.delete(&inner)
                }
                .map_err(fs_error)
            })
            .await
        })
    }

    fn rename<'a>(&'a self, from: &'a DavPath, to: &'a DavPath) -> FsFuture<'a, ()> {
        Box::pin(async move {
            let (a, from_inner) = self.writable(from)?;
            let (b, to_inner) = self.writable(to)?;
            if a.def.name != b.def.name {
                // across two shares: the client copies, then deletes
                return Err(FsError::IsRemote);
            }
            let share = self.open_share(a)?;
            off_loop(move || {
                share
                    .move_to(&from_inner, &to_inner, true)
                    .map_err(fs_error)
            })
            .await
        })
    }

    fn copy<'a>(&'a self, from: &'a DavPath, to: &'a DavPath) -> FsFuture<'a, ()> {
        Box::pin(async move {
            let (a, from_inner) = self.split(from)?.ok_or(FsError::Forbidden)?;
            let (b, to_inner) = self.writable(to)?;
            let source = self.open_share(a)?;
            let target = self.open_share(b)?;
            let owner = self.owner;
            off_loop(move || {
                source
                    .copy_replacing(&from_inner, &target, &to_inner, owner, true)
                    .map_err(fs_error)
            })
            .await
        })
    }

    fn get_quota(&self) -> FsFuture<'_, (u64, Option<u64>)> {
        // the room of the first share: a drive shows one bar
        Box::pin(async move {
            let place = self.places.first().ok_or(FsError::NotImplemented)?;
            let st = rustix::fs::statvfs(place.def.path.as_str())
                .map_err(|_| FsError::GeneralFailure)?;
            let unit = if st.f_frsize == 0 {
                st.f_bsize
            } else {
                st.f_frsize
            };
            let total = st.f_blocks.saturating_mul(unit);
            let free = st.f_bavail.saturating_mul(unit);
            Ok((total.saturating_sub(free), Some(total)))
        })
    }
}

// --------------------------------------------------------------------------------------------- the passwords

/// Passwords checked lately: (name, hash of the password with a salt of this run) → when. A client sends the
/// password with every request; checking it with Argon2 each time would take seconds on a small NAS.
pub struct Remembered {
    salt: [u8; 16],
    seen: Mutex<std::collections::HashMap<(String, [u8; 32]), std::time::Instant>>,
}

/// The passwords checked lately, for the whole service.
pub fn remembered() -> &'static Remembered {
    static R: std::sync::OnceLock<Remembered> = std::sync::OnceLock::new();
    R.get_or_init(Remembered::new)
}

/// How long a checked password is remembered.
pub const REMEMBER: Duration = Duration::from_secs(300);

impl Remembered {
    #[must_use]
    pub fn new() -> Self {
        let mut salt = [0u8; 16];
        let _ = getrandom::fill(&mut salt);
        Self {
            salt,
            seen: Mutex::new(std::collections::HashMap::new()),
        }
    }

    fn key(&self, name: &str, password: &str) -> (String, [u8; 32]) {
        use sha2::Digest;
        let mut h = sha2::Sha256::new();
        h.update(self.salt);
        h.update(password.as_bytes());
        (name.to_owned(), h.finalize().into())
    }

    /// Whether this name and password were found right lately.
    pub fn knows(&self, name: &str, password: &str) -> bool {
        let key = self.key(name, password);
        let mut seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        seen.retain(|_, at| at.elapsed() < REMEMBER);
        seen.contains_key(&key)
    }

    /// Remembers a name and a password found right.
    pub fn keep(&self, name: &str, password: &str) {
        let key = self.key(name, password);
        let mut seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if seen.len() > 1000 {
            seen.clear();
        }
        seen.insert(key, std::time::Instant::now());
    }

    /// Forgets every password (an account or a password changed: the next request checks again).
    pub fn forget_all(&self) {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

impl Default for Remembered {
    fn default() -> Self {
        Self::new()
    }
}

/// The name and the password of an `Authorization: Basic` header.
#[must_use]
pub fn basic(header: Option<&str>) -> Option<(String, String)> {
    let encoded = header?
        .strip_prefix("Basic ")
        .or_else(|| header?.strip_prefix("basic "))?;
    let text = String::from_utf8(crate::sftp::decode_base64(encoded.trim())?).ok()?;
    let (name, password) = text.split_once(':')?;
    Some((name.to_owned(), password.to_owned()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_name_and_password_are_read_from_basic() {
        // "anna:open sesame"
        assert_eq!(
            basic(Some("Basic YW5uYTpvcGVuIHNlc2FtZQ==")),
            Some(("anna".to_owned(), "open sesame".to_owned()))
        );
        assert_eq!(basic(Some("Bearer x")), None);
        assert_eq!(basic(None), None);
        assert_eq!(basic(Some("Basic !!!")), None);
    }

    #[test]
    fn a_checked_password_is_remembered_for_its_owner_only() {
        let r = Remembered::new();
        assert!(!r.knows("anna", "pw"));
        r.keep("anna", "pw");
        assert!(r.knows("anna", "pw"));
        assert!(!r.knows("anna", "other"));
        assert!(!r.knows("bob", "pw"));
        r.forget_all();
        assert!(!r.knows("anna", "pw"));
    }
}
