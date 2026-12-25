//! The previous versions of what a share holds, taken from the snapshots of the backups (see `backup`).
//!
//! A snapshot is a complete copy of the folder a backup copies, so a path of the share is found in it by its place
//! in that folder. The folder of the share may be the one copied, one inside it, or one that holds it. Snapshots are
//! read as shares are: `openat2` keeps every path inside them and no symbolic link is followed. Nothing is ever
//! written in a snapshot.

use crate::backup::{self, Job};
use crate::files::{Entry, FileError, Owner, Share};
use crate::shares::RECYCLE_DIR;
use feroxd_core::time::days_from_civil;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// What a path was in one snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Version {
    /// Names the version: `JOB@SNAPSHOT`.
    pub id: String,
    pub job: String,
    pub snapshot: String,
    /// When the snapshot was made, in seconds since 1970.
    pub time: i64,
    /// `dir`, `file`, `link`..., or nothing when the snapshot does not have it.
    pub kind: Option<&'static str>,
    pub size: u64,
    pub modified: i64,
    /// A file with the size and the date of the current one.
    pub same: bool,
    /// Where it is on the disk.
    #[serde(skip)]
    pub real: PathBuf,
}

/// A version opened to be read.
pub struct Opened {
    /// What the snapshot holds of the share.
    pub share: Share,
    /// The path asked for, in `share`.
    pub path: String,
    pub snapshot: String,
}

/// The share whose versions are looked for.
pub struct Versions<'a> {
    /// The folder of the volumes: snapshots outside it are not looked at.
    pub volumes: &'a Path,
    pub jobs: &'a [Job],
    /// The folder of the share.
    pub folder: &'a str,
}

/// Where a path of the share is in the snapshots of a job.
#[derive(Debug, PartialEq, Eq)]
struct Place {
    /// The folder of the snapshot everything is taken from.
    base: String,
    /// The path in it.
    path: String,
    /// `base` is the whole share (and so may hold its recycle bins).
    whole: bool,
}

/// The snapshots of a job, opened.
struct Snapshots {
    dir: Share,
    real: PathBuf,
    names: Vec<String>,
}

fn real(path: &str) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path))
}

fn text(path: &Path) -> Option<String> {
    path.to_str().map(str::to_owned)
}

fn join(dir: &str, name: &str) -> String {
    match (dir.is_empty(), name.is_empty()) {
        (true, _) => name.to_owned(),
        (_, true) => dir.to_owned(),
        _ => format!("{dir}/{name}"),
    }
}

/// Finds `path` (of the share in `folder`) in the snapshots of `source`; nothing when it is not copied by it.
fn locate(source: &Path, folder: &Path, path: &str) -> Option<Place> {
    if let Ok(base) = folder.strip_prefix(source) {
        return Some(Place { base: text(base)?, path: path.to_owned(), whole: true });
    }
    let inside = source.strip_prefix(folder).ok()?;
    let path = text(Path::new(path).strip_prefix(inside).ok()?)?;
    Some(Place { base: String::new(), path, whole: false })
}

fn snapshots_of(volumes: &Path, job: &Job) -> Option<Snapshots> {
    let volumes = std::fs::canonicalize(volumes).ok()?;
    let dest = std::fs::canonicalize(&job.dest).ok()?;
    let inside = text(dest.strip_prefix(&volumes).ok()?)?;
    if inside.is_empty() || !backup::holds(&dest, job) {
        return None;
    }
    let names = backup::snapshots(&Job { dest: text(&dest)?, ..job.clone() });
    if names.is_empty() {
        return None;
    }
    let dir = Share::open(volumes.to_str()?).ok()?.inside(&inside).ok()?;
    Some(Snapshots { dir, real: dest, names })
}

/// The moment in the name of a snapshot (`2026-12-25_031500`, UTC), in seconds since 1970.
fn time_of(snapshot: &str) -> i64 {
    let n = |range: std::ops::Range<usize>| snapshot.get(range).and_then(|t| t.parse::<i64>().ok()).unwrap_or(0);
    let small = |range| u8::try_from(n(range)).unwrap_or(1);
    days_from_civil(n(0..4), small(5..7), small(8..10)) * 86_400 + n(11..13) * 3600 + n(13..15) * 60 + n(15..17)
}

/// What is at a path, or nothing.
fn entry_at(share: &Share, path: &str) -> Result<Option<Entry>, FileError> {
    match share.entry(path) {
        Ok(e) => Ok(Some(e)),
        Err(FileError::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

fn is_same(now: &Entry, then: &Entry) -> bool {
    now.kind == "file" && then.kind == "file" && now.size == then.size && now.modified == then.modified
}

impl Versions<'_> {
    /// The paths of the share that have snapshots, with all they hold (`""`: the whole share).
    #[must_use]
    pub fn covered(&self) -> Vec<String> {
        let folder = real(self.folder);
        let mut out: Vec<String> = self
            .jobs
            .iter()
            .filter_map(|job| {
                let source = real(&job.source);
                let path = if folder.starts_with(&source) {
                    String::new()
                } else {
                    text(source.strip_prefix(&folder).ok()?)?
                };
                let shown = path.split('/').next() != Some(RECYCLE_DIR);
                (shown && snapshots_of(self.volumes, job).is_some()).then_some(path)
            })
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// The share as a snapshot holds it, with the limits of `live` (the recycle bins of the others stay closed).
    fn open_in(snapshots: &Snapshots, name: &str, place: &Place, live: &Share) -> Result<Share, FileError> {
        let share = snapshots.dir.inside(&join(name, &place.base))?;
        Ok(if place.whole { share.limited_as(live) } else { share })
    }

    /// Every snapshot that covers `path`, newest first, with what the path was in it.
    ///
    /// # Errors
    /// If the path is not acceptable, or the current one cannot be read.
    pub fn list(&self, live: &Share, path: &str) -> Result<Vec<Version>, FileError> {
        let path = live.names(path)?.join("/");
        let now = entry_at(live, &path)?;
        let folder = real(self.folder);
        let mut out = Vec::new();
        for job in self.jobs {
            let Some(place) = locate(&real(&job.source), &folder, &path) else { continue };
            let Some(found) = snapshots_of(self.volumes, job) else { continue };
            for name in &found.names {
                // a link in the way, or a folder that was not there yet: the snapshot does not have it
                let then = Self::open_in(&found, name, &place, live)
                    .and_then(|s| s.entry(&place.path))
                    .ok();
                out.push(Version {
                    id: format!("{}@{name}", job.name),
                    job: job.name.clone(),
                    snapshot: name.clone(),
                    time: time_of(name),
                    same: now.as_ref().zip(then.as_ref()).is_some_and(|(n, t)| is_same(n, t)),
                    kind: then.as_ref().map(|e| e.kind),
                    size: then.as_ref().map_or(0, |e| e.size),
                    modified: then.as_ref().map_or(0, |e| e.modified),
                    real: found.real.join(name).join(&place.base).join(&place.path),
                });
            }
        }
        out.sort_by(|a, b| b.snapshot.cmp(&a.snapshot).then_with(|| a.job.cmp(&b.job)));
        Ok(out)
    }

    /// Opens one version of `path`. `id` is `JOB@SNAPSHOT`, or `SNAPSHOT` alone (the first backup that has it).
    ///
    /// # Errors
    /// If the path is not acceptable, or no backup of it has that snapshot.
    pub fn open(&self, live: &Share, path: &str, id: &str) -> Result<Opened, FileError> {
        let path = live.names(path)?.join("/");
        let (job_name, snapshot) = match id.split_once('@') {
            Some((job, name)) => (Some(job), name),
            None => (None, id),
        };
        let folder = real(self.folder);
        for job in self.jobs.iter().filter(|j| job_name.is_none_or(|n| n == j.name)) {
            let Some(place) = locate(&real(&job.source), &folder, &path) else { continue };
            let Some(found) = snapshots_of(self.volumes, job) else { continue };
            // only a name of the list is opened: nothing else of the folder of the backups is reached
            if found.names.iter().any(|n| n == snapshot) {
                return Ok(Opened {
                    share: Self::open_in(&found, snapshot, &place, live)?,
                    path: place.path,
                    snapshot: snapshot.to_owned(),
                });
            }
        }
        Err(FileError::NotFound(format!("{id}: no such snapshot of {path:?}")))
    }
}

/// What a restoration did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Done {
    /// Files put back.
    pub restored: u64,
    /// Files that were already the same.
    pub same: u64,
    /// What could not be put back, and why.
    pub left: Vec<String>,
}

impl Done {
    /// What was left out, in words, if anything was.
    #[must_use]
    pub fn problem(&self) -> Option<String> {
        let first = self.left.first()?;
        let more = match self.left.len() {
            1 => String::new(),
            n => format!(" (and {} more)", n - 1),
        };
        Some(format!("{} file(s) restored, but not {first}{more}", self.restored))
    }
}

/// `report (restored 2026-12-25 03.00).pdf`, for a version of `report.pdf`.
fn beside_name(name: &str, folder: bool, snapshot: &str, copy: u32) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && !folder => name.split_at(i),
        _ => (name, ""),
    };
    let part = |range| snapshot.get(range).unwrap_or("");
    let again = if copy > 1 { format!(" ({copy})") } else { String::new() };
    let tail = format!(" (restored {} {}.{}){again}{ext}", part(0..10), part(11..13), part(13..15));
    let mut end = stem.len().min(255_usize.saturating_sub(tail.len()));
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{tail}", &stem[..end])
}

/// Where a version of `path` goes: its own place, or beside it under a free name.
///
/// # Errors
/// If the path is not acceptable, is the share itself (nothing is beside it), or is in a recycle bin.
pub fn target(live: &Share, path: &str, version: &Opened, beside: bool) -> Result<String, FileError> {
    let names = live.names(path)?;
    if names.first() == Some(&RECYCLE_DIR) {
        return Err(FileError::Invalid("nothing is restored into a recycle bin".to_owned()));
    }
    if !beside {
        return Ok(names.join("/"));
    }
    let Some((last, parents)) = names.split_last() else {
        return Err(FileError::Invalid("the share itself cannot be restored beside itself".to_owned()));
    };
    let folder = version.share.entry(&version.path)?.kind == "dir";
    let mut copy = 1;
    loop {
        let to = join(&parents.join("/"), &beside_name(last, folder, &version.snapshot, copy));
        if !live.exists_at(&to) {
            return Ok(to);
        }
        copy += 1;
    }
}

/// A restoration: from a version to the share.
pub struct Restore<'a> {
    pub live: &'a Share,
    pub owner: Owner,
    /// The account whose recycle bin gets what is replaced; without one, it is replaced for good.
    pub bin: Option<&'a str>,
    /// Told how many more bytes were written; answers false to stop.
    pub watch: &'a mut dyn FnMut(u64) -> bool,
}

impl Restore<'_> {
    /// Puts `version` at `to`. A folder is merged into the one that is there: what the snapshot does not have stays,
    /// what is already the same is not touched. Links are left out.
    ///
    /// # Errors
    /// If the snapshot does not have it, a folder and a file would replace each other, it was stopped, or something
    /// cannot be written. Inside a folder, what cannot replace what is there is told in [`Done::left`].
    pub fn run(&mut self, version: &Opened, to: &str) -> Result<Done, FileError> {
        let mut done = Done::default();
        let what = version.share.entry(&version.path)?;
        if let Some((parent, _)) = to.rsplit_once('/') {
            self.live.make_dirs(parent, self.owner)?;
        }
        match what.kind {
            "dir" => self.folder(&version.share, &version.path, to, &mut done)?,
            "file" => self.file(&version.share, &version.path, to, &mut done)?,
            _ => return Err(FileError::Invalid(format!("{to}: only files and folders are restored"))),
        }
        Ok(done)
    }

    fn folder(&mut self, from_share: &Share, from: &str, to: &str, done: &mut Done) -> Result<(), FileError> {
        match entry_at(self.live, to)? {
            None => self.live.make_dir(to, self.owner)?,
            Some(e) if e.kind == "dir" => {}
            Some(_) => return Err(conflict(to)),
        }
        for e in from_share.list(from)? {
            // the recycle bins are not a part of what the share holds
            if to.is_empty() && e.name == RECYCLE_DIR {
                continue;
            }
            let (source, dest) = (join(from, &e.name), join(to, &e.name));
            let result = match e.kind {
                "dir" => self.folder(from_share, &source, &dest, done),
                "file" => self.file(from_share, &source, &dest, done),
                _ => Ok(()),
            };
            match result {
                // one name that does not fit does not stop the rest
                Err(FileError::Exists(m) | FileError::NotFound(m)) => done.left.push(m),
                other => other?,
            }
        }
        Ok(())
    }

    fn file(&mut self, from_share: &Share, from: &str, to: &str, done: &mut Done) -> Result<(), FileError> {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let then = from_share.entry(from)?;
        let now = entry_at(self.live, to)?;
        if now.as_ref().is_some_and(|n| n.kind != "file") {
            return Err(conflict(to));
        }
        if now.as_ref().is_some_and(|n| is_same(n, &then)) {
            done.same += 1;
            return Ok(());
        }
        // copied whole under a hidden name first: what is there stays until the version is ready to take its place
        let hidden = format!(".feroxd-restore-{}-{}", std::process::id(), NUMBER.fetch_add(1, Ordering::Relaxed));
        let temp = join(to.rsplit_once('/').map_or("", |(dir, _)| dir), &hidden);
        let result = from_share
            .copy_watched(from, self.live, &temp, self.owner, false, &mut *self.watch)
            .and_then(|()| {
                let file = self.live.open_write(&temp)?;
                crate::files::set_modified(&file, then.modified)
                    .map_err(|e| FileError::Failed(format!("{to}: {e}")))?;
                if let (Some(account), true) = (self.bin, now.is_some()) {
                    self.live.to_bin(to, account, self.owner)?;
                }
                self.live.move_to(&temp, to, now.is_some())
            });
        if result.is_err() {
            let _ = self.live.delete(&temp);
        } else {
            done.restored += 1;
        }
        result
    }
}

fn conflict(path: &str) -> FileError {
    FileError::Exists(format!("{path}: a folder and a file cannot replace each other"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use feroxd_core::journal::Journal;
    use feroxd_core::tasks::TaskRegistry;
    use std::fs;

    const DAY: i64 = 86_400;
    const FIRST: i64 = 1_800_000_000;
    const NOBODY: Owner = Owner { uid: None };

    struct Nas {
        _dir: tempfile::TempDir,
        root: PathBuf,
        jobs: Vec<Job>,
    }

    impl Nas {
        /// `data/docs` with a file, a folder and two recycle bins.
        fn new(source: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = fs::canonicalize(dir.path()).unwrap();
            fs::create_dir_all(root.join("data/docs/sub/deep")).unwrap();
            fs::create_dir_all(root.join("data/docs/.recycle/anna")).unwrap();
            fs::create_dir_all(root.join("data/docs/.recycle/bob")).unwrap();
            fs::write(root.join("data/docs/a.txt"), "one").unwrap();
            fs::write(root.join("data/docs/sub/b.txt"), "bee").unwrap();
            fs::write(root.join("data/docs/sub/deep/c.txt"), "sea").unwrap();
            fs::write(root.join("data/docs/.recycle/bob/secret"), "s").unwrap();
            fs::write(root.join("data/secret.txt"), "s").unwrap();
            let job = Job {
                name: "docs".to_owned(),
                source: root.join(source).display().to_string(),
                dest: root.join("backup/docs").display().to_string(),
                days: 1,
                hour: 3,
                keep: 9,
                enabled: true,
            };
            Self { _dir: dir, root, jobs: vec![job] }
        }

        fn snapshot(&self, day: i64) -> String {
            let task = TaskRegistry::new(Journal::memory_only()).start("test");
            backup::run_in(&self.root, &self.jobs[0], &task, FIRST + day * DAY).unwrap();
            format!("docs@{}", backup::snapshots(&self.jobs[0]).last().unwrap())
        }

        fn docs(&self, path: &str) -> PathBuf {
            self.root.join("data/docs").join(path)
        }

        fn with<T>(&self, work: impl FnOnce(&Versions, &Share) -> T) -> T {
            let folder = self.docs("").display().to_string();
            let live = Share::open_as(&folder, "anna").unwrap();
            work(&Versions { volumes: &self.root, jobs: &self.jobs, folder: &folder }, &live)
        }

        fn restore(&self, path: &str, id: &str, beside: bool, bin: Option<&str>) -> Result<(String, Done), FileError> {
            self.with(|v, live| {
                let version = v.open(live, path, id)?;
                let to = target(live, path, &version, beside)?;
                let done = Restore { live, owner: NOBODY, bin, watch: &mut |_| true }.run(&version, &to)?;
                Ok((to, done))
            })
        }

        fn read(&self, path: &str) -> String {
            fs::read_to_string(self.docs(path)).unwrap()
        }
    }

    #[test]
    fn a_path_is_found_whichever_folder_holds_the_other() {
        let place = |source: &str, path: &str| locate(Path::new(source), Path::new("/v/data/docs"), path);
        let at = |base: &str, path: &str, whole| Some(Place { base: base.into(), path: path.into(), whole });
        assert_eq!(place("/v/data/docs", "a/b"), at("", "a/b", true));
        assert_eq!(place("/v/data", "a/b"), at("docs", "a/b", true));
        assert_eq!(place("/v/data/docs/a", "a/b"), at("", "b", false));
        assert_eq!(place("/v/data/docs/a", "a"), at("", "", false));
        assert_eq!(place("/v/data/docs/a", "ab"), None, "a name that only begins the same");
        assert_eq!(place("/v/data/docs/a", ""), None);
        assert_eq!(place("/v/data/doc", "a"), None);
        assert_eq!(place("/v/other", "a"), None);
    }

    #[test]
    fn versions_are_listed_newest_first_with_what_changed() {
        for source in ["data/docs", "data"] {
            let nas = Nas::new(source);
            nas.snapshot(0);
            fs::write(nas.docs("a.txt"), "second").unwrap();
            fs::write(nas.docs("new.txt"), "new").unwrap();
            nas.snapshot(1);
            nas.with(|v, live| {
                assert_eq!(v.covered(), [""]);
                let list = v.list(live, "a.txt").unwrap();
                assert_eq!(list.iter().map(|x| (x.size, x.same)).collect::<Vec<_>>(), [(6, true), (3, false)]);
                assert_eq!(list[1].time, FIRST);
                let new = v.list(live, "/new.txt").unwrap();
                assert_eq!(new.iter().map(|x| x.kind).collect::<Vec<_>>(), [Some("file"), None]);
                assert_eq!(v.list(live, "").unwrap()[0].kind, Some("dir"));
                assert!(v.open(live, "new.txt", &new[1].id).unwrap().share.entry("new.txt").is_err());
            });
        }
    }

    #[test]
    fn a_backup_of_a_folder_of_the_share_covers_that_folder_only() {
        let nas = Nas::new("data/docs/sub");
        nas.with(|v, _| assert!(v.covered().is_empty(), "no snapshot yet"));
        let id = nas.snapshot(0);
        nas.with(|v, live| {
            assert_eq!(v.covered(), ["sub"]);
            assert!(v.list(live, "a.txt").unwrap().is_empty());
            assert_eq!(v.list(live, "sub/b.txt").unwrap().len(), 1);
            assert!(v.open(live, "a.txt", &id).is_err());
        });
        fs::write(nas.docs("sub/b.txt"), "changed").unwrap();
        nas.restore("sub", &id, false, None).unwrap();
        assert_eq!(nas.read("sub/b.txt"), "bee");
    }

    #[test]
    fn nothing_outside_the_share_or_its_snapshot_is_reached() {
        let nas = Nas::new("data");
        std::os::unix::fs::symlink("../secret.txt", nas.docs("link")).unwrap();
        std::os::unix::fs::symlink("..", nas.docs("up")).unwrap();
        let id = nas.snapshot(0);
        nas.with(|v, live| {
            for bad in ["..", "../secret.txt", "sub/../../secret.txt", "./a.txt", ".recycle/bob/secret", ".recycle"] {
                assert!(v.list(live, bad).is_err(), "{bad}");
                assert!(v.open(live, bad, &id).is_err(), "{bad}");
            }
            for link in ["link", "up/secret.txt"] {
                let opened = v.open(live, link, &id).unwrap();
                assert!(opened.share.open_file(&opened.path).is_err(), "{link}");
            }
            let whole = v.open(live, "", &id).unwrap().share;
            assert!(whole.open_file("../secret.txt").is_err());
            assert!(whole.list(".recycle/bob").is_err());
            for bad in ["docs@..", "docs@.", "docs@", "..", "other@2027-01-15_080000", "docs@2027-01-15_080000/x"] {
                assert!(v.open(live, "a.txt", bad).is_err(), "{bad}");
            }
        });
        assert!(nas.restore("link", &id, true, None).is_err());
    }

    #[test]
    fn a_folder_that_is_not_the_backups_of_the_job_is_not_looked_at() {
        let mut nas = Nas::new("data/docs");
        nas.snapshot(0);
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir_all(outside.path().join("2026-12-25_030000")).unwrap();
        fs::write(outside.path().join(".feroxd-backup-docs"), "").unwrap();
        fs::remove_dir_all(nas.root.join("backup/docs")).unwrap();
        std::os::unix::fs::symlink(outside.path(), nas.root.join("backup/docs")).unwrap();
        nas.with(|v, _| assert!(v.covered().is_empty(), "a link out of the volumes"));
        fs::create_dir_all(nas.root.join("backup/other/2026-12-25_030000")).unwrap();
        nas.jobs[0].dest = nas.root.join("backup/other").display().to_string();
        nas.with(|v, _| assert!(v.covered().is_empty(), "no mark of the job"));
    }

    #[test]
    fn a_file_replaced_goes_to_the_recycle_bin_and_gets_its_date_back() {
        let nas = Nas::new("data/docs");
        let id = nas.snapshot(0);
        let before = fs::metadata(nas.docs("a.txt")).unwrap().modified().unwrap();
        fs::write(nas.docs("a.txt"), "changed").unwrap();
        let (to, done) = nas.restore("a.txt", &id, false, Some("anna")).unwrap();
        assert_eq!((to.as_str(), done.restored), ("a.txt", 1));
        assert_eq!(nas.read("a.txt"), "one");
        assert_eq!(nas.read(".recycle/anna/a.txt"), "changed");
        let secs = |t: std::time::SystemTime| t.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(secs(fs::metadata(nas.docs("a.txt")).unwrap().modified().unwrap()), secs(before));
        nas.with(|v, live| assert!(v.list(live, "a.txt").unwrap()[0].same));
        // again: nothing to do, nothing more in the bin
        let (_, again) = nas.restore("a.txt", &id, false, Some("anna")).unwrap();
        assert_eq!((again.restored, again.same), (0, 1));
        assert!(!nas.docs(".recycle/anna/Copy #1 of a.txt").exists());
        // the snapshot is a copy apart: writing the file does not change it
        fs::write(nas.docs("a.txt"), "again").unwrap();
        nas.restore("a.txt", &id, false, None).unwrap();
        assert_eq!(nas.read("a.txt"), "one");
    }

    #[test]
    fn a_folder_is_merged_and_loses_nothing() {
        let nas = Nas::new("data/docs");
        std::os::unix::fs::symlink("b.txt", nas.docs("sub/link")).unwrap();
        let id = nas.snapshot(0);
        fs::write(nas.docs("sub/b.txt"), "changed").unwrap();
        fs::write(nas.docs("sub/extra.txt"), "extra").unwrap();
        fs::remove_file(nas.docs("sub/link")).unwrap();
        fs::remove_dir_all(nas.docs("sub/deep")).unwrap();
        fs::write(nas.docs("sub/deep"), "a file now").unwrap();
        let (_, done) = nas.restore("sub", &id, false, Some("anna")).unwrap();
        assert_eq!((done.restored, done.left.len()), (1, 1), "{done:?}");
        assert!(done.problem().unwrap().contains("sub/deep"));
        assert_eq!(nas.read("sub/b.txt"), "bee");
        assert_eq!(nas.read("sub/extra.txt"), "extra");
        assert_eq!(nas.read("sub/deep"), "a file now");
        assert!(!nas.docs("sub/link").exists());
        // a folder that is gone comes back, with the ones above it
        fs::remove_dir_all(nas.docs("sub")).unwrap();
        nas.restore("sub/deep/c.txt", &id, false, None).unwrap();
        assert_eq!(nas.read("sub/deep/c.txt"), "sea");
        // the whole share, without the bins of the snapshot
        fs::remove_dir_all(nas.docs(".recycle/bob")).unwrap();
        nas.restore("", &id, false, None).unwrap();
        assert_eq!(nas.read("sub/b.txt"), "bee");
        assert!(!nas.docs(".recycle/bob").exists());
        let hidden = fs::read_dir(nas.docs("")).unwrap().flatten().any(|e| e.file_name().to_string_lossy().contains("feroxd"));
        assert!(!hidden, "nothing is left behind");
    }

    #[test]
    fn a_version_beside_takes_a_free_name() {
        let nas = Nas::new("data/docs");
        let id = nas.snapshot(0);
        fs::write(nas.docs("a.txt"), "now").unwrap();
        let (first, _) = nas.restore("a.txt", &id, true, Some("anna")).unwrap();
        let (second, _) = nas.restore("a.txt", &id, true, Some("anna")).unwrap();
        assert_eq!(first, "a (restored 2027-01-15 08.00).txt");
        assert_eq!(second, "a (restored 2027-01-15 08.00) (2).txt");
        assert_eq!((nas.read("a.txt"), nas.read(&first)), ("now".to_owned(), "one".to_owned()));
        let (folder, _) = nas.restore("sub", &id, true, None).unwrap();
        assert_eq!(nas.read(&format!("{folder}/deep/c.txt")), "sea");
        assert!(nas.restore("", &id, true, None).is_err());
        let long = beside_name(&"é".repeat(127), false, "2026-12-25_030000", 1);
        assert!(long.len() <= 255 && long.ends_with(" (restored 2026-12-25 03.00)"));
        assert_eq!(beside_name("v1.2", true, "2026-12-25_030000", 1), "v1.2 (restored 2026-12-25 03.00)");
    }

    #[test]
    fn a_restoration_that_is_stopped_changes_nothing() {
        let nas = Nas::new("data/docs");
        let id = nas.snapshot(0);
        fs::write(nas.docs("a.txt"), "changed").unwrap();
        nas.with(|v, live| {
            let version = v.open(live, "a.txt", &id).unwrap();
            let mut restore = Restore { live, owner: NOBODY, bin: Some("anna"), watch: &mut |_| false };
            assert!(restore.run(&version, "a.txt").is_err());
        });
        assert_eq!(nas.read("a.txt"), "changed");
        assert_eq!(fs::read_dir(nas.docs("")).unwrap().count(), 3);
    }
}
