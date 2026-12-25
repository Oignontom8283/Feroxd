//! Scheduled backups. A job copies a folder of a volume into snapshots: every run makes a complete, dated copy of
//! the folder, and a file that did not change since the last snapshot is a hard link to it, so it takes no room.
//! A snapshot is a plain folder: it is browsed and restored with the file explorer, or with any tool.

use feroxd_core::tasks::TaskHandle;
use feroxd_core::time::civil_from_days;
use std::fs;
use std::io;
use std::os::unix::fs::{chown, lchown, symlink, MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

/// Backups are made from and to the volumes of Feroxd only.
const ROOT: &str = "/srv/volumes";
/// Jobs one machine may have.
const MAX_JOBS: usize = 50;
/// Files that fail to copy before the run gives up.
const MAX_ERRORS: u64 = 100;
/// The file that tells a folder is the destination of this job (and so may be cleaned up by it).
const MARKER: &str = ".feroxd-backup";
const PARTIAL: &str = ".partial";

/// One scheduled backup.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Job {
    /// `a-z`, `0-9` and `-`.
    pub name: String,
    pub source: String,
    pub dest: String,
    /// Days between two backups.
    pub days: u32,
    /// The hour (UTC) it starts at.
    pub hour: u32,
    /// Snapshots kept.
    pub keep: u32,
    pub enabled: bool,
}

/// How the last run went.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Run {
    pub time: i64,
    pub ok: bool,
    pub summary: String,
}

/// The list of jobs and the record of their runs, in the state folder.
pub struct Store {
    jobs: PathBuf,
    runs: PathBuf,
}

fn clean_path(root: &Path, text: &str) -> Result<PathBuf, String> {
    let path = Path::new(text);
    let plain = path.is_absolute()
        && path
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
        && !text.contains(['\t', '\n', '\r', '\0']);
    if !plain {
        return Err(format!("{text}: an absolute path without `.` or `..` is needed"));
    }
    if !path.starts_with(root) || path == root {
        return Err(format!("{text}: it must be inside a volume ({}/NAME/...)", root.display()));
    }
    Ok(path.to_owned())
}

/// Checks a job.
///
/// # Errors
/// What is wrong with it, in words.
pub fn validate(job: &Job) -> Result<(), String> {
    validate_in(Path::new(ROOT), job)
}

fn validate_in(root: &Path, job: &Job) -> Result<(), String> {
    let name_ok = !job.name.is_empty()
        && job.name.len() <= 32
        && !job.name.starts_with('-')
        && job.name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !name_ok {
        return Err("the name is 1 to 32 characters: a-z, 0-9 and -".to_owned());
    }
    let (source, dest) = (clean_path(root, &job.source)?, clean_path(root, &job.dest)?);
    if dest.starts_with(&source) || source.starts_with(&dest) {
        return Err("the folder and its backups cannot be one inside the other".to_owned());
    }
    if !(1..=365).contains(&job.days) || job.hour > 23 || !(1..=365).contains(&job.keep) {
        return Err("days and keep are 1 to 365, the hour 0 to 23".to_owned());
    }
    Ok(())
}

impl Store {
    #[must_use]
    pub fn in_dir(state_dir: &Path) -> Self {
        Self {
            jobs: state_dir.join("backups"),
            runs: state_dir.join("backup-runs"),
        }
    }

    /// The jobs, by name.
    #[must_use]
    pub fn list(&self) -> Vec<Job> {
        let mut jobs: Vec<Job> = fs::read_to_string(&self.jobs)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let mut f = line.split('\t');
                Some(Job {
                    name: f.next()?.to_owned(),
                    source: f.next()?.to_owned(),
                    dest: f.next()?.to_owned(),
                    days: f.next()?.parse().ok()?,
                    hour: f.next()?.parse().ok()?,
                    keep: f.next()?.parse().ok()?,
                    enabled: f.next()? == "1",
                })
            })
            .collect();
        jobs.sort_by(|a, b| a.name.cmp(&b.name));
        jobs
    }

    /// One job.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Job> {
        self.list().into_iter().find(|j| j.name == name)
    }

    fn write(&self, jobs: &[Job]) -> Result<(), String> {
        let text: String = jobs
            .iter()
            .map(|j| {
                format!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                    j.name, j.source, j.dest, j.days, j.hour, j.keep, u8::from(j.enabled)
                )
            })
            .collect();
        crate::fsutil::write_private(&self.jobs, &text).map_err(|e| format!("cannot write the backups: {e}"))
    }

    /// Adds a job, or replaces the one of the same name.
    ///
    /// # Errors
    /// If it is not valid, there are too many, or the file cannot be written.
    pub fn save(&self, job: &Job) -> Result<(), String> {
        validate(job)?;
        let mut jobs = self.list();
        jobs.retain(|j| j.name != job.name);
        if jobs.len() >= MAX_JOBS {
            return Err(format!("{MAX_JOBS} backups at most"));
        }
        jobs.push(job.clone());
        self.write(&jobs)
    }

    /// Removes a job. Its snapshots stay where they are.
    ///
    /// # Errors
    /// If there is no such job, or the file cannot be written.
    pub fn remove(&self, name: &str) -> Result<(), String> {
        let mut jobs = self.list();
        let before = jobs.len();
        jobs.retain(|j| j.name != name);
        if jobs.len() == before {
            return Err(format!("no backup called {name}"));
        }
        self.write(&jobs)
    }

    /// How the last run of each job went.
    #[must_use]
    pub fn runs(&self) -> Vec<(String, Run)> {
        fs::read_to_string(&self.runs)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let mut f = line.splitn(4, '\t');
                Some((
                    f.next()?.to_owned(),
                    Run {
                        time: f.next()?.parse().ok()?,
                        ok: f.next()? == "1",
                        summary: f.next()?.to_owned(),
                    },
                ))
            })
            .collect()
    }

    fn record(&self, name: &str, run: &Run) -> Result<(), String> {
        let mut all = self.runs();
        all.retain(|(n, _)| n != name);
        all.push((name.to_owned(), run.clone()));
        let text: String = all
            .iter()
            .map(|(n, r)| format!("{n}\t{}\t{}\t{}\n", r.time, u8::from(r.ok), r.summary.replace(['\t', '\n'], " ")))
            .collect();
        crate::fsutil::write_private(&self.runs, &text).map_err(|e| e.to_string())
    }

    /// Is it time? Same rule as the updates: the days have passed and it is the hour (or a day late).
    #[must_use]
    pub fn due(&self, job: &Job, now: i64) -> bool {
        if !job.enabled {
            return false;
        }
        let hour = u32::try_from(now.rem_euclid(86_400) / 3600).unwrap_or(0);
        let interval = i64::from(job.days) * 86_400;
        match self.runs().into_iter().find(|(n, _)| *n == job.name) {
            None => hour == job.hour,
            Some((_, last)) => {
                let elapsed = now - last.time;
                elapsed >= interval && (hour == job.hour || elapsed >= interval + 86_400)
            }
        }
    }
}

/// `2026-12-25_031500`.
fn snapshot_name(now: i64) -> String {
    let (y, m, d) = civil_from_days(now.div_euclid(86_400));
    let s = now.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02}_{:02}{:02}{:02}", s / 3600, s % 3600 / 60, s % 60)
}

fn is_snapshot_name(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 17
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            10 => *c == b'_',
            _ => c.is_ascii_digit(),
        })
}

/// Is this folder marked as the one of the snapshots of the job?
#[must_use]
pub fn holds(dest: &Path, job: &Job) -> bool {
    dest.join(format!("{MARKER}-{}", job.name)).exists()
}

/// The snapshots of a job, oldest first.
#[must_use]
pub fn snapshots(job: &Job) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(&job.dest)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_snapshot_name(n))
        .collect();
    names.sort();
    names
}

#[derive(Default)]
struct Stats {
    files: u64,
    linked: u64,
    copied: u64,
    bytes: u64,
    skipped: u64,
    errors: u64,
}

struct Copier<'a> {
    task: &'a TaskHandle,
    stats: Stats,
}

impl Copier<'_> {
    fn fail(&mut self, path: &Path, e: &io::Error) {
        self.stats.errors += 1;
        if self.stats.errors <= 20 {
            self.task.log(&format!("{}: {e}", path.display()));
        }
    }

    fn walk(&mut self, from: &Path, to: &Path, prev: Option<&Path>) -> io::Result<()> {
        for entry in fs::read_dir(from)? {
            if self.task.cancel_asked() || self.stats.errors > MAX_ERRORS {
                return Err(io::Error::other("stopped"));
            }
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    self.fail(from, &e);
                    continue;
                }
            };
            let (src, dst) = (entry.path(), to.join(entry.file_name()));
            let before = prev.map(|p| p.join(entry.file_name()));
            let meta = match fs::symlink_metadata(&src) {
                Ok(m) => m,
                Err(e) => {
                    self.fail(&src, &e);
                    continue;
                }
            };
            let kind = meta.file_type();
            let done = if kind.is_dir() {
                self.directory(&src, &dst, &meta, before.as_deref())
            } else if kind.is_symlink() {
                fs::read_link(&src).and_then(|t| symlink(t, &dst)).and_then(|()| lchown(&dst, Some(meta.uid()), Some(meta.gid())))
            } else if kind.is_file() {
                self.file(&src, &dst, &meta, before.as_deref())
            } else {
                self.stats.skipped += 1;
                Ok(())
            };
            if let Err(e) = done {
                if e.to_string() == "stopped" {
                    return Err(e);
                }
                self.fail(&src, &e);
            }
        }
        Ok(())
    }

    fn directory(&mut self, src: &Path, dst: &Path, meta: &fs::Metadata, prev: Option<&Path>) -> io::Result<()> {
        fs::create_dir(dst)?;
        chown(dst, Some(meta.uid()), Some(meta.gid()))?;
        fs::set_permissions(dst, fs::Permissions::from_mode(meta.mode() & 0o7777))?;
        let prev = prev.filter(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()));
        self.walk(src, dst, prev)
    }

    fn file(&mut self, src: &Path, dst: &Path, meta: &fs::Metadata, prev: Option<&Path>) -> io::Result<()> {
        self.stats.files += 1;
        if let Some(old) = prev {
            if let Ok(m) = fs::symlink_metadata(old) {
                let same = m.is_file()
                    && m.len() == meta.len()
                    && m.mtime() == meta.mtime()
                    && m.uid() == meta.uid()
                    && m.gid() == meta.gid()
                    && m.mode() == meta.mode();
                if same && fs::hard_link(old, dst).is_ok() {
                    self.stats.linked += 1;
                    return Ok(());
                }
            }
        }
        let size = fs::copy(src, dst)?;
        chown(dst, Some(meta.uid()), Some(meta.gid()))?;
        fs::set_permissions(dst, fs::Permissions::from_mode(meta.mode() & 0o7777))?;
        crate::files::set_modified(&fs::File::open(dst)?, meta.mtime())?;
        self.stats.copied += 1;
        self.stats.bytes += size;
        Ok(())
    }
}

/// Makes a snapshot of a job, then deletes the oldest ones beyond `keep`. Returns what it did, in words.
///
/// # Errors
/// If it cannot be done at all, it was stopped, or some files could not be copied (the snapshot is kept anyway).
pub fn run(job: &Job, task: &TaskHandle, now: i64) -> Result<String, String> {
    run_in(Path::new(ROOT), job, task, now)
}

pub(crate) fn run_in(root: &Path, job: &Job, task: &TaskHandle, now: i64) -> Result<String, String> {
    validate_in(root, job)?;
    let source = fs::canonicalize(&job.source).map_err(|e| format!("{}: {e}", job.source))?;
    if !fs::metadata(&source).is_ok_and(|m| m.is_dir()) {
        return Err(format!("{}: not a folder", job.source));
    }
    let dest = Path::new(&job.dest);
    fs::create_dir_all(dest).map_err(|e| format!("{}: {e}", job.dest))?;
    let dest = fs::canonicalize(dest).map_err(|e| e.to_string())?;
    // a link in the path may have led out of the volumes, or into the folder that is being copied
    if !dest.starts_with(root) || dest.starts_with(&source) || source.starts_with(&dest) {
        return Err("the backups would not be outside the folder and inside the volumes".to_owned());
    }
    let marker = dest.join(format!("{MARKER}-{}", job.name));
    if !marker.exists() {
        let empty = fs::read_dir(&dest).map_err(|e| e.to_string())?.next().is_none();
        if !empty {
            return Err(format!("{}: the folder is not empty and is not the backups of {}", job.dest, job.name));
        }
        fs::write(&marker, "").map_err(|e| e.to_string())?;
    }
    task.set_cancellable();
    let partial = dest.join(PARTIAL);
    if partial.exists() {
        fs::remove_dir_all(&partial).map_err(|e| e.to_string())?;
    }
    let existing = snapshots(&Job { dest: dest.display().to_string(), ..job.clone() });
    let prev = existing.last().map(|n| dest.join(n));
    let meta = fs::metadata(&source).map_err(|e| e.to_string())?;
    let mut copier = Copier { task, stats: Stats::default() };
    task.log(&format!("{} -> {}", source.display(), dest.display()));
    let started = copier.directory(&source, &partial, &meta, prev.as_deref());
    if let Err(e) = started {
        let _ = fs::remove_dir_all(&partial);
        return Err(if e.to_string() == "stopped" { "stopped".to_owned() } else { e.to_string() });
    }
    // two runs within one second: the second takes the next name
    let name = (now..).map(snapshot_name).find(|n| !dest.join(n).exists()).unwrap_or_default();
    fs::rename(&partial, dest.join(&name)).map_err(|e| e.to_string())?;
    let mut all = snapshots(&Job { dest: dest.display().to_string(), ..job.clone() });
    while all.len() > job.keep as usize {
        let old = all.remove(0);
        if let Err(e) = fs::remove_dir_all(dest.join(&old)) {
            task.log(&format!("{old}: {e}"));
        }
    }
    let s = &copier.stats;
    let summary = format!(
        "{name}: {} files, {} copied ({} bytes), {} unchanged{}",
        s.files,
        s.copied,
        s.bytes,
        s.linked,
        if s.skipped > 0 { format!(", {} special files left out", s.skipped) } else { String::new() }
    );
    if s.errors > 0 {
        return Err(format!("{summary}; {} files could not be copied", s.errors));
    }
    Ok(summary)
}

/// Runs a job, records how it went and ends the task.
pub fn run_recorded(store: &Store, job: &Job, task: TaskHandle, now: i64) -> Run {
    let run = perform(store, job, &task, now);
    if run.ok {
        task.succeed();
    } else {
        task.fail(&run.summary);
    }
    run
}

/// Runs a job and records how it went.
pub fn perform(store: &Store, job: &Job, task: &TaskHandle, now: i64) -> Run {
    let result = run(job, task, now);
    let run = Run {
        time: now,
        ok: result.is_ok(),
        summary: match result {
            Ok(s) | Err(s) => s,
        },
    };
    if let Err(e) = store.record(&job.name, &run) {
        task.log(&format!("the result could not be written: {e}"));
    }
    run
}

/// What is told of a run: the event, its title and its text.
#[must_use]
pub fn news<'a>(job: &Job, run: &'a Run) -> (crate::notify::Event, String, &'a str) {
    use crate::notify::Event;
    if run.ok {
        (Event::BackupOk, format!("Backup {} done", job.name), &run.summary)
    } else {
        (Event::BackupFailed, format!("Backup {} failed", job.name), &run.summary)
    }
}

static RUNNING: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Is this job running now?
#[must_use]
pub fn is_running(name: &str) -> bool {
    RUNNING.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().any(|n| n == name)
}

/// A job that is running, until this is dropped.
pub struct Claim(String);

impl Drop for Claim {
    fn drop(&mut self) {
        RUNNING.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|n| *n != self.0);
    }
}

/// Marks a job as running.
///
/// # Errors
/// If it already is.
pub fn claim(name: &str) -> Result<Claim, String> {
    let mut running = RUNNING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if running.iter().any(|n| n == name) {
        return Err(format!("{name} is already running"));
    }
    running.push(name.to_owned());
    Ok(Claim(name.to_owned()))
}

/// Starts a job in a thread of its own: the interface never waits for it. A job that is already running is not
/// started twice. How it went is told, if the settings ask for it.
///
/// # Errors
/// If that job is already running.
pub fn launch(state: &crate::api::Shared, job: Job, owner: Option<&str>) -> Result<(), String> {
    let claim = claim(&job.name)?;
    let title = format!("Backup {}", job.name);
    let task = match owner {
        Some(user) => state.tasks.start_for(&title, user),
        None => state.tasks.start(&title),
    };
    let shared = state.clone();
    std::thread::spawn(move || {
        let store = Store::in_dir(&shared.state_dir);
        let run = run_recorded(&store, &job, task, feroxd_core::time::now());
        drop(claim);
        if run.ok {
            shared.journal.info("backups", &format!("{}: {}", job.name, run.summary));
        } else {
            shared.journal.error("backups", &format!("{}: {}", job.name, run.summary));
        }
        let (event, title, text) = news(&job, &run);
        crate::notify::event(&shared, event, &title, text);
    });
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use feroxd_core::journal::Journal;
    use feroxd_core::tasks::TaskRegistry;

    fn job(root: &Path) -> Job {
        Job {
            name: "docs".to_owned(),
            source: root.join("data/docs").display().to_string(),
            dest: root.join("backup/docs").display().to_string(),
            days: 1,
            hour: 3,
            keep: 2,
            enabled: true,
        }
    }

    fn task() -> TaskHandle {
        TaskRegistry::new(Journal::memory_only()).start("test")
    }

    #[test]
    fn names_and_places_are_checked() {
        let root = Path::new("/srv/volumes");
        let ok = job(root);
        assert!(validate_in(root, &ok).is_ok());
        for bad in [
            Job { name: "Docs".into(), ..ok.clone() },
            Job { source: "/etc".into(), ..ok.clone() },
            Job { source: "/srv/volumes/data/../../etc".into(), ..ok.clone() },
            Job { dest: "/srv/volumes/data/docs/b".into(), ..ok.clone() },
            Job { keep: 0, ..ok.clone() },
            Job { hour: 24, ..ok.clone() },
            Job { dest: "/srv/volumes".into(), ..ok.clone() },
        ] {
            assert!(validate_in(root, &bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_snapshot_links_what_did_not_change_and_old_ones_go() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let j = job(&root);
        fs::create_dir_all(root.join("data/docs/sub")).unwrap();
        fs::write(root.join("data/docs/a.txt"), "aaa").unwrap();
        fs::write(root.join("data/docs/sub/b.txt"), "bbb").unwrap();
        symlink("a.txt", root.join("data/docs/link")).unwrap();
        let first = run_in(&root, &j, &task(), 1_800_000_000).unwrap();
        assert!(first.contains("2 files, 2 copied"), "{first}");
        fs::write(root.join("data/docs/a.txt"), "changed!").unwrap();
        let second = run_in(&root, &j, &task(), 1_800_086_400).unwrap();
        assert!(second.contains("2 files, 1 copied") && second.contains("1 unchanged"), "{second}");
        let names = snapshots(&j);
        assert_eq!(names.len(), 2);
        let (one, two) = (root.join("backup/docs").join(&names[0]), root.join("backup/docs").join(&names[1]));
        assert_eq!(fs::read_to_string(one.join("a.txt")).unwrap(), "aaa");
        assert_eq!(fs::read_to_string(two.join("a.txt")).unwrap(), "changed!");
        assert_eq!(fs::metadata(one.join("sub/b.txt")).unwrap().ino(), fs::metadata(two.join("sub/b.txt")).unwrap().ino());
        assert_eq!(fs::read_link(two.join("link")).unwrap(), Path::new("a.txt"));
        run_in(&root, &j, &task(), 1_800_172_800).unwrap();
        let after = snapshots(&j);
        assert_eq!(after.len(), 2);
        assert!(!after.contains(&names[0]));
    }

    #[test]
    fn two_runs_within_a_second_both_keep_their_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let j = job(&root);
        fs::create_dir_all(root.join("data/docs/sub")).unwrap();
        fs::write(root.join("data/docs/a.txt"), "aaa").unwrap();
        fs::write(root.join("data/docs/sub/b.txt"), "bbb").unwrap();
        symlink("a.txt", root.join("data/docs/link")).unwrap();
        let first = run_in(&root, &j, &task(), 1_800_000_000).unwrap();
        let second = run_in(&root, &j, &task(), 1_800_000_000).unwrap();
        assert_ne!(first.split(':').next(), second.split(':').next());
        assert_eq!(snapshots(&j).len(), 2);
    }

    #[test]
    fn a_folder_that_is_not_the_backups_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let j = job(&root);
        fs::create_dir_all(root.join("data/docs")).unwrap();
        fs::create_dir_all(root.join("backup/docs")).unwrap();
        fs::write(root.join("backup/docs/precious"), "x").unwrap();
        assert!(run_in(&root, &j, &task(), 1_800_000_000).is_err());
        assert!(root.join("backup/docs/precious").exists());
    }

    #[test]
    fn the_hour_decides_and_a_missed_one_waits_a_day() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::in_dir(dir.path());
        let j = job(Path::new("/srv/volumes"));
        store.save(&j).unwrap();
        let day = 1_800_000_000 - 1_800_000_000 % 86_400;
        assert!(!store.due(&j, day + 2 * 3600));
        assert!(store.due(&j, day + 3 * 3600));
        store.record("docs", &Run { time: day + 3 * 3600, ok: true, summary: String::new() }).unwrap();
        assert!(!store.due(&j, day + 3 * 3600 + 3600));
        assert!(store.due(&j, day + 86_400 + 3 * 3600));
        assert!(store.due(&j, day + 2 * 86_400 + 5 * 3600));
        assert_eq!(snapshot_name(0), "1970-01-01_000000");
    }
}
