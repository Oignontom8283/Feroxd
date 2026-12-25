//! Objects are the files of a share, and the `/` of a key are its folders: what a key may be, what is told of a file
//! (its ETag, its date, the metadata a client gave), and the lists.

use super::S3Error;
use crate::files::{FileError, Owner, Share, Stat};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;

/// Where what is being received is written, in the share itself (so that it takes its place at once, by a rename).
pub const WORK: &str = ".feroxd-s3";
/// The extended attribute of a file that keeps the metadata of its object.
const ATTRIBUTE: &str = "user.feroxd.s3";
/// The most the metadata of an object may weigh, as at AWS.
const MAX_METADATA: usize = 2048;

/// Does this key begin with a folder that S3 does not show (the recycle bins, the work in progress)?
fn reserved(key: &str) -> bool {
    let first = key.split('/').next().unwrap_or("");
    first == crate::shares::RECYCLE_DIR || first == WORK
}

/// Checks a key: a relative path of ordinary names (one `/` at the end makes it a folder).
///
/// # Errors
/// If it cannot be the path of a file.
pub fn check_key(key: &str) -> Result<(), S3Error> {
    if key.len() > 1024 {
        return Err(S3Error::new(
            StatusCode::BAD_REQUEST,
            "KeyTooLongError",
            "a key has at most 1024 bytes",
        ));
    }
    let path = key.strip_suffix('/').unwrap_or(key);
    if path.split('/').any(|n| crate::files::check_name(n).is_err()) || reserved(key) {
        return Err(S3Error::invalid(
            "this key cannot be the path of a file: no empty name, no . or .., at most 255 bytes a name, and not the folders the server keeps for itself",
        ));
    }
    Ok(())
}

/// The ETag of a file, without its quotes. It is made of its date, its size and its number on the disk, not of its
/// content (reading it all would take minutes on a small machine), and has the form of the ETag of a multipart upload
/// (`…-1`), which no client takes for the MD5 of the content.
#[must_use]
pub fn etag(s: &Stat) -> String {
    format!(
        "{:08x}{:08x}{:010x}{:06x}-1",
        s.modified.0 & 0xffff_ffff,
        s.modified.1,
        s.size & 0xff_ffff_ffff,
        s.inode & 0xff_ffff
    )
}

/// What a client says of an object besides its content.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct About {
    #[serde(default)]
    pub content_type: Option<String>,
    /// The `x-amz-meta-…` headers, without this beginning.
    #[serde(default)]
    pub meta: BTreeMap<String, String>,
}

/// What is kept beside a file. It only counts while the file is the one it was written for.
#[derive(Serialize, Deserialize)]
struct Kept {
    size: u64,
    modified: (i64, u32),
    about: About,
}

impl About {
    /// What the headers of a request say.
    ///
    /// # Errors
    /// If a value is not text, or there is too much of it.
    pub fn of(headers: &axum::http::HeaderMap) -> Result<Self, S3Error> {
        let mut out = Self::default();
        let mut weight = 0;
        for (name, value) in headers {
            let meta = name.as_str().strip_prefix("x-amz-meta-");
            if meta.is_none() && name != "content-type" {
                continue;
            }
            let value = value
                .to_str()
                .map_err(|_| S3Error::invalid("the metadata must be ASCII text"))?;
            weight += name.as_str().len() + value.len();
            match meta {
                Some(m) => {
                    out.meta.insert(m.to_owned(), value.to_owned());
                }
                None => out.content_type = Some(value.to_owned()),
            }
        }
        if weight > MAX_METADATA {
            return Err(S3Error::new(
                StatusCode::BAD_REQUEST,
                "MetadataTooLarge",
                "the metadata has at most 2 KB",
            ));
        }
        Ok(out)
    }

    /// The date of the file, when the client gives it (`mtime`, in seconds with a fraction, as rclone does).
    fn date(&self) -> Option<(i64, u32)> {
        let text = self.meta.get("mtime")?;
        let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
        let whole: i64 = whole.parse().ok().filter(|s| (0..1 << 40).contains(s))?;
        if !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let nine: String = fraction.chars().chain("000000000".chars()).take(9).collect();
        Some((whole, nine.parse().ok()?))
    }

    /// Gives a file just written its date and its metadata, and makes sure it is on the disk.
    ///
    /// # Errors
    /// If the disk refuses.
    pub fn dress(&self, file: &File) -> std::io::Result<Stat> {
        if let Some((s, n)) = self.date() {
            crate::files::set_modified_at(file, s, n)?;
        }
        let stat = Stat::of_file(file)?;
        let bare = self.content_type.is_none() && self.meta.keys().all(|k| k == "mtime");
        let text = serde_json::to_vec(&Kept {
            size: stat.size,
            modified: stat.modified,
            about: self.clone(),
        })?;
        // a file system without extended attributes keeps the content, not the metadata
        let _ = crate::files::set_attribute(file, ATTRIBUTE, (!bare).then_some(&text[..]));
        file.sync_all()?;
        Ok(stat)
    }

    /// What is kept of an open file. The date of the file is always in it.
    #[must_use]
    pub fn read(file: &File, stat: &Stat) -> Self {
        let mut about = crate::files::get_attribute(file, ATTRIBUTE)
            .and_then(|t| serde_json::from_slice::<Kept>(&t).ok())
            .filter(|k| k.size == stat.size && k.modified == stat.modified)
            .map(|k| k.about)
            .unwrap_or_default();
        about
            .meta
            .entry("mtime".to_owned())
            .or_insert_with(|| format!("{}.{:09}", stat.modified.0, stat.modified.1));
        about
    }
}

/// Makes the folders of a path, even when another request makes them at the same time.
///
/// # Errors
/// If one of them is a file, or cannot be made.
pub fn make_folders(share: &Share, path: &str, owner: Owner) -> Result<(), FileError> {
    let mut tries = 0;
    loop {
        match share.make_dirs(path, owner) {
            Err(FileError::Exists(_)) if tries < 20 => tries += 1,
            other => return other,
        }
    }
}

/// A new hidden file to write into: its path, and the file.
///
/// # Errors
/// If it cannot be made.
pub fn work_file(share: &Share, owner: Owner) -> Result<(String, File), S3Error> {
    let id = crate::uploads::Uploads::new_id().map_err(|e| S3Error::io(&e))?;
    let path = format!("{WORK}/t-{id}");
    let mut tries = 0;
    loop {
        make_folders(share, WORK, owner)?;
        match share.create_file(&path, false, owner) {
            Ok(f) => return Ok((path, f)),
            // the folder was empty and has just been cleaned away
            Err(FileError::NotFound(_)) if tries < 5 => tries += 1,
            Err(e) => return Err(e.into()),
        }
    }
}

/// Gives a finished work file its key (`replace`: an object of this key is replaced, at once).
///
/// # Errors
/// If something is in the way.
pub fn put_in_place(
    share: &Share,
    work: &str,
    key: &str,
    owner: Owner,
    about: &About,
    replace: bool,
) -> Result<Stat, S3Error> {
    if let Some((folder, _)) = key.rsplit_once('/') {
        make_folders(share, folder, owner)?;
    }
    match share.move_to(work, key, replace) {
        Ok(()) => {}
        Err(FileError::Exists(_)) if !replace => return Err(S3Error::precondition()),
        // a folder with a size limit of its own: the disk does not move a file into it
        Err(FileError::Apart(_)) => {
            share.copy_replacing(work, share, key, owner, replace)?;
            share.delete(work)?;
            about
                .dress(&share.open_write(key)?)
                .map_err(|e| S3Error::io(&e))?;
        }
        Err(e) => return Err(e.into()),
    }
    Ok(share.stat(key)?)
}

/// Deletes the object of a key: to the recycle bin of the account when the share has one. A folder (`…/`) goes when
/// it is empty. Nothing there is not an error.
///
/// # Errors
/// If the key is not acceptable, or the disk refuses.
pub fn delete(
    share: &Share,
    key: &str,
    recycle: bool,
    account: &str,
    owner: Owner,
) -> Result<(), S3Error> {
    check_key(key)?;
    if let Some(folder) = key.strip_suffix('/') {
        return match share.remove_empty_dir(folder) {
            Err(FileError::Failed(m)) => Err(FileError::Failed(m).into()),
            _ => Ok(()),
        };
    }
    match share.stat(key) {
        Ok(s) if s.file => {}
        Ok(_) | Err(FileError::NotFound(_)) => return Ok(()),
        Err(e) => return Err(e.into()),
    }
    let mut tries = 0;
    loop {
        let done = if recycle {
            share.to_bin(key, account, owner).map(|_| ())
        } else {
            share.delete(key)
        };
        match done {
            Ok(()) | Err(FileError::NotFound(_)) => return Ok(()),
            // another request made the same folder of the bin, or took the same name in it
            Err(FileError::Exists(_)) if tries < 20 => tries += 1,
            Err(e) => return Err(e.into()),
        }
    }
}

/// One line of a list.
#[derive(Debug, PartialEq, Eq)]
pub enum Item {
    Object(String, Stat),
    /// Everything that begins with this, up to the delimiter.
    Prefix(String),
}

/// What is asked of a list, and what was found.
#[derive(Debug, Default)]
pub struct List {
    pub prefix: String,
    pub delimiter: String,
    /// Only what comes after this.
    pub after: String,
    pub max: usize,
    pub items: Vec<Item>,
    /// There is more.
    pub truncated: bool,
}

impl List {
    /// The key or the prefix of the last line.
    #[must_use]
    pub fn last(&self) -> &str {
        match self.items.last() {
            Some(Item::Object(k, _) | Item::Prefix(k)) => k,
            None => "",
        }
    }

    /// Reads the share, folder by folder, in the order of the keys (that of their bytes), and stops once full.
    ///
    /// # Errors
    /// If the disk cannot be read.
    pub fn fill(&mut self, share: &Share) -> Result<(), S3Error> {
        if self.max == 0 {
            return Ok(());
        }
        let start = match self.prefix.rfind('/') {
            Some(i) => self.prefix[..=i].to_owned(),
            None => String::new(),
        };
        if !start.is_empty() && check_key(&start).is_err() {
            return Ok(());
        }
        self.walk(share, &start)?;
        Ok(())
    }

    /// Adds a line. False when the list is full: there is more.
    fn add(&mut self, item: Item) -> bool {
        if self.items.len() >= self.max {
            self.truncated = true;
            return false;
        }
        self.items.push(item);
        true
    }

    /// Lists a folder (`""`, or ending with `/`). False to stop.
    fn walk(&mut self, share: &Share, folder: &str) -> Result<bool, S3Error> {
        let names = match share.plain_names(folder) {
            Ok(n) => n,
            Err(FileError::Failed(m)) => return Err(FileError::Failed(m).into()),
            // it went away meanwhile, or is not a folder
            Err(_) => return Ok(true),
        };
        // a folder that holds nothing is shown as an object of its own, or no client would know of it
        if names.is_empty() && !folder.is_empty() {
            return Ok(match share.stat(folder) {
                Ok(s) if folder.starts_with(&self.prefix) && *folder > *self.after => {
                    self.add(Item::Object(folder.to_owned(), Stat { size: 0, ..s }))
                }
                _ => true,
            });
        }
        let mut keys: Vec<(String, bool)> = names
            .into_iter()
            .map(|(n, dir)| (format!("{folder}{n}{}", if dir { "/" } else { "" }), dir))
            .filter(|(k, dir)| {
                let wanted = k.starts_with(&self.prefix) || (*dir && self.prefix.starts_with(k));
                let later = *k > self.after || (*dir && self.after.starts_with(k));
                wanted && later && k.len() <= 1024 && !(folder.is_empty() && reserved(k)) && !unfinished(k)
            })
            .collect();
        keys.sort_unstable();
        for (key, dir) in keys {
            if let Some(rest) = key.strip_prefix(&self.prefix)
                && !self.delimiter.is_empty()
                && let Some(at) = rest.find(&self.delimiter)
            {
                let common = &key[..self.prefix.len() + at + self.delimiter.len()];
                let known = matches!(self.items.last(), Some(Item::Prefix(p)) if p == common);
                if !known && common != self.after && !self.add(Item::Prefix(common.to_owned())) {
                    return Ok(false);
                }
                continue;
            }
            if dir {
                if !self.walk(share, &key)? {
                    return Ok(false);
                }
            } else if let Ok(s) = share.stat(&key)
                && s.file
                && !self.add(Item::Object(key, s))
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// A file the explorer is still receiving (`.name.feroxd-….part`).
fn unfinished(key: &str) -> bool {
    let name = key.rsplit('/').next().unwrap_or(key);
    name.starts_with('.') && name.ends_with(".part") && name.contains(".feroxd-")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn share_with(files: &[&str]) -> (tempfile::TempDir, Share) {
        let dir = tempfile::tempdir().unwrap();
        for f in files {
            let path = dir.path().join(f);
            if f.ends_with('/') {
                std::fs::create_dir_all(path).unwrap();
            } else {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, f).unwrap();
            }
        }
        let share = Share::open(dir.path().to_str().unwrap()).unwrap();
        (dir, share)
    }

    fn list(share: &Share, prefix: &str, delimiter: &str, after: &str, max: usize) -> (Vec<String>, bool) {
        let mut l = List {
            prefix: prefix.to_owned(),
            delimiter: delimiter.to_owned(),
            after: after.to_owned(),
            max,
            ..List::default()
        };
        l.fill(share).ok().unwrap();
        let names = l
            .items
            .iter()
            .map(|i| match i {
                Item::Object(k, _) => k.clone(),
                Item::Prefix(p) => format!("[{p}]"),
            })
            .collect();
        (names, l.truncated)
    }

    const FILES: &[&str] = &[
        "a.txt", "a/1", "a/2", "a/b/3", "a-b", "empty/", "z", ".recycle/anna/x", ".feroxd-s3/t-1", ".hidden", "a/.v.feroxd-12345678.part",
    ];

    #[test]
    fn the_keys_come_in_the_order_of_their_bytes() {
        let (_d, s) = share_with(FILES);
        let all = [".hidden", "a-b", "a.txt", "a/1", "a/2", "a/b/3", "empty/", "z"];
        assert_eq!(list(&s, "", "", "", 1000).0, all);
        // page after page, the same list, whatever the size of the pages
        for size in 1..=all.len() {
            let (mut got, mut after) = (Vec::new(), String::new());
            loop {
                let (page, more) = list(&s, "", "", &after, size);
                after = page.last().unwrap().clone();
                got.extend(page);
                if !more {
                    break;
                }
            }
            assert_eq!(got, all, "{size}");
        }
    }

    #[test]
    fn a_delimiter_groups_and_a_prefix_selects() {
        let (_d, s) = share_with(FILES);
        let top = [".hidden", "a-b", "a.txt", "[a/]", "[empty/]", "z"];
        assert_eq!(list(&s, "", "/", "", 1000), (top.map(String::from).to_vec(), false));
        assert_eq!(list(&s, "", "/", "a.txt", 1), (vec!["[a/]".to_owned()], true));
        assert_eq!(list(&s, "", "/", "a/", 1), (vec!["[empty/]".to_owned()], true));
        assert_eq!(list(&s, "a/", "/", "", 10).0, ["a/1", "a/2", "[a/b/]"]);
        assert_eq!(list(&s, "a", "/", "", 10).0, ["a-b", "a.txt", "[a/]"]);
        assert_eq!(list(&s, "a/b", "", "", 10).0, ["a/b/3"]);
        assert_eq!(list(&s, "", "b", "", 10).0, [".hidden", "[a-b]", "a.txt", "a/1", "a/2", "[a/b]", "empty/", "z"]);
        for nothing in ["nope/", "../", "/", ".recycle/", ".recycle", "a//", ".feroxd-s3/t"] {
            assert!(list(&s, nothing, "", "", 10).0.is_empty(), "{nothing}");
        }
        assert_eq!(list(&s, "", "", "", 0), (Vec::new(), false));
    }

    #[test]
    fn a_key_is_a_path_inside_the_share() {
        for good in ["a", "a/b", "a b/é", "folder/", ".hidden", "a/.recycle/b"] {
            assert!(check_key(good).is_ok(), "{good}");
        }
        let long = "x".repeat(256);
        for bad in ["", "/", "/a", "a//b", "..", "a/../b", "./a", "a\0", ".recycle/x", ".recycle", ".feroxd-s3/", &long] {
            assert!(check_key(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_metadata_goes_with_the_content_it_was_given_for() {
        let (d, s) = share_with(&["f"]);
        let mut about = About {
            content_type: Some("text/x".to_owned()),
            ..About::default()
        };
        about.meta.insert("mtime".to_owned(), "1700000000.5".to_owned());
        about.meta.insert("k".to_owned(), "v".to_owned());
        let stat = about.dress(&s.open_write("f").unwrap()).unwrap();
        assert_eq!(stat.modified, (1_700_000_000, 500_000_000));
        let read = |s: &Share| {
            let f = s.open_file("f").unwrap();
            About::read(&f, &Stat::of_file(&f).unwrap())
        };
        // a file system without extended attributes keeps the date only
        if crate::files::get_attribute(&s.open_file("f").unwrap(), ATTRIBUTE).is_some() {
            assert_eq!(read(&s), about);
        }
        std::fs::write(d.path().join("f"), "changed elsewhere").unwrap();
        let now = read(&s);
        assert_eq!(now.content_type, None);
        assert!(!now.meta.contains_key("k"));
        assert_ne!(now.meta["mtime"], "1700000000.5");
    }

    #[test]
    fn an_etag_changes_with_the_file_and_is_not_an_md5() {
        let (_d, s) = share_with(&["f", "g"]);
        let (f, g) = (s.stat("f").unwrap(), s.stat("g").unwrap());
        assert_eq!(etag(&f), etag(&s.stat("f").unwrap()));
        assert_ne!(etag(&f), etag(&g));
        assert!(etag(&f).ends_with("-1") && etag(&f).len() == 34);
    }
}
