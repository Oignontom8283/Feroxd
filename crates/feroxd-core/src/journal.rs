//! The journal: everything Feroxd does or notices is written down.
//!
//! Entries go to one text file per UTC day (`feroxd-YYYY-MM-DD.log`) and to a small in-memory ring
//! for the interface. Old files are pruned by age and by total size. The journal never panics and
//! never blocks the caller on an error: if the disk is unusable it falls back to the standard error
//! stream and keeps the in-memory ring.

use crate::time::{UtcTime, parse_date};
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

const FILE_PREFIX: &str = "feroxd-";
const FILE_SUFFIX: &str = ".log";
const RING_CAPACITY: usize = 500;

/// How serious an entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Details useful when something goes wrong.
    Debug,
    /// Normal events.
    Info,
    /// Something unexpected that Feroxd handled.
    Warn,
    /// Something Feroxd could not handle; the matching action was refused.
    Error,
}

impl Level {
    /// Upper-case name as written in the files.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }
}

/// How long journal files are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
    /// Files older than this many days (today counts as day one) are deleted. `0` disables the age limit.
    pub max_age_days: u32,
    /// Oldest files are deleted while the total exceeds this many bytes. `0` disables the size limit.
    pub max_total_bytes: u64,
}

impl Default for Retention {
    fn default() -> Self {
        Self {
            max_age_days: 7,
            max_total_bytes: 20 * 1024 * 1024,
        }
    }
}

/// One journal line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// RFC 3339 UTC timestamp.
    pub timestamp: String,
    /// Severity.
    pub level: Level,
    /// Component that wrote the entry (e.g. `disks`, `samba`).
    pub source: String,
    /// Text, single line.
    pub message: String,
}

impl Entry {
    fn to_line(&self) -> String {
        format!(
            "{} {:<5} {} {}\n",
            self.timestamp,
            self.level.as_str(),
            self.source,
            self.message
        )
    }
}

type Clock = Box<dyn Fn() -> u64 + Send + Sync>;

struct Inner {
    dir: Option<PathBuf>,
    retention: Retention,
    clock: Clock,
    current: Option<(i64, File)>,
    ring: VecDeque<Entry>,
}

/// A cloneable handle on the journal.
#[derive(Clone)]
pub struct Journal {
    inner: Arc<Mutex<Inner>>,
}

fn system_clock() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn single_line(text: &str) -> String {
    text.replace('\r', "\\r").replace('\n', "\\n")
}

impl Journal {
    /// Opens (creating it if needed) a journal in `dir` and prunes old files.
    ///
    /// # Errors
    /// Returns the I/O error if the directory cannot be created.
    pub fn open(dir: impl Into<PathBuf>, retention: Retention) -> io::Result<Self> {
        Self::open_with_clock(dir, retention, system_clock)
    }

    /// Like [`Journal::open`] with a custom clock (seconds since the Unix epoch), for tests.
    ///
    /// # Errors
    /// Returns the I/O error if the directory cannot be created.
    pub fn open_with_clock(
        dir: impl Into<PathBuf>,
        retention: Retention,
        clock: impl Fn() -> u64 + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        let journal = Self::build(Some(dir), retention, Box::new(clock));
        let _ = journal.prune();
        Ok(journal)
    }

    /// A journal that only keeps the in-memory ring (used when no directory is usable).
    #[must_use]
    pub fn memory_only() -> Self {
        Self::build(None, Retention::default(), Box::new(system_clock))
    }

    fn build(dir: Option<PathBuf>, retention: Retention, clock: Clock) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                dir,
                retention,
                clock,
                current: None,
                ring: VecDeque::new(),
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // A panic while logging must not disable the journal for everyone else.
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Writes one entry. Never fails and never panics.
    pub fn log(&self, level: Level, source: &str, message: &str) {
        let mut inner = self.lock();
        let now = UtcTime::from_unix((inner.clock)());
        let entry = Entry {
            timestamp: now.to_rfc3339(),
            level,
            source: single_line(source),
            message: single_line(message),
        };
        let line = entry.to_line();
        if inner.ring.len() == RING_CAPACITY {
            inner.ring.pop_front();
        }
        inner.ring.push_back(entry);

        let Some(dir) = inner.dir.clone() else {
            return;
        };
        let day = now.day_number();
        let rotated = inner.current.as_ref().is_none_or(|(d, _)| *d != day);
        if rotated {
            let path = dir.join(format!("{FILE_PREFIX}{}{FILE_SUFFIX}", now.date_string()));
            match OpenOptions::new().create(true).append(true).open(&path) {
                Ok(file) => inner.current = Some((day, file)),
                Err(err) => {
                    inner.current = None;
                    eprintln!("feroxd: cannot open journal file {}: {err}", path.display());
                }
            }
        }
        let written = match inner.current.as_mut() {
            Some((_, file)) => file.write_all(line.as_bytes()),
            None => Err(io::Error::other("no journal file")),
        };
        if let Err(err) = written {
            eprintln!(
                "feroxd: cannot write the journal ({err}): {}",
                line.trim_end()
            );
            inner.current = None;
        }
        drop(inner);
        if rotated {
            let _ = self.prune();
        }
    }

    /// The current time according to the journal's clock, as an RFC 3339 UTC timestamp.
    #[must_use]
    pub fn timestamp(&self) -> String {
        let inner = self.lock();
        UtcTime::from_unix((inner.clock)()).to_rfc3339()
    }

    /// Writes an `INFO` entry.
    pub fn info(&self, source: &str, message: &str) {
        self.log(Level::Info, source, message);
    }

    /// Writes a `WARN` entry.
    pub fn warn(&self, source: &str, message: &str) {
        self.log(Level::Warn, source, message);
    }

    /// Writes an `ERROR` entry.
    pub fn error(&self, source: &str, message: &str) {
        self.log(Level::Error, source, message);
    }

    /// The most recent entries, oldest first.
    #[must_use]
    pub fn recent(&self, max: usize) -> Vec<Entry> {
        let inner = self.lock();
        let skip = inner.ring.len().saturating_sub(max);
        inner.ring.iter().skip(skip).cloned().collect()
    }

    /// Deletes journal files beyond the retention limits and returns how many were removed.
    ///
    /// # Errors
    /// Returns the I/O error if the directory cannot be read.
    pub fn prune(&self) -> io::Result<usize> {
        let (dir, retention, today) = {
            let inner = self.lock();
            let Some(dir) = inner.dir.clone() else {
                return Ok(0);
            };
            let today = UtcTime::from_unix((inner.clock)()).day_number();
            (dir, inner.retention, today)
        };
        prune_dir(&dir, retention, today)
    }
}

struct LogFile {
    day: i64,
    size: u64,
    path: PathBuf,
}

fn list_files(dir: &Path) -> io::Result<Vec<LogFile>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(date) = name
            .strip_prefix(FILE_PREFIX)
            .and_then(|n| n.strip_suffix(FILE_SUFFIX))
        else {
            continue;
        };
        let Some(day) = parse_date(date) else {
            continue;
        };
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_file() {
            files.push(LogFile {
                day,
                size: meta.len(),
                path: entry.path(),
            });
        }
    }
    files.sort_by_key(|f| f.day);
    Ok(files)
}

fn prune_dir(dir: &Path, retention: Retention, today: i64) -> io::Result<usize> {
    let mut files = list_files(dir)?;
    let mut removed = 0;

    if retention.max_age_days > 0 {
        let oldest_kept = today - i64::from(retention.max_age_days) + 1;
        files.retain(|f| {
            if f.day < oldest_kept && fs::remove_file(&f.path).is_ok() {
                removed += 1;
                false
            } else {
                true
            }
        });
    }

    if retention.max_total_bytes > 0 {
        let mut total: u64 = files.iter().map(|f| f.size).sum();
        for file in &files {
            if total <= retention.max_total_bytes {
                break;
            }
            // Today's file is never removed, whatever its size.
            if file.day >= today {
                break;
            }
            if fs::remove_file(&file.path).is_ok() {
                total = total.saturating_sub(file.size);
                removed += 1;
            }
        }
    }
    Ok(removed)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const DAY: u64 = 86_400;
    // 2026-11-26T12:00:00Z
    const NOON: u64 = 1_795_694_400;

    fn clock_at(start: u64) -> (Arc<AtomicUsize>, impl Fn() -> u64 + Send + Sync + 'static) {
        // Seconds are kept as an offset from `start` in a usize (no 64-bit atomics on ARMv5).
        let offset = Arc::new(AtomicUsize::new(0));
        let handle = Arc::clone(&offset);
        (offset, move || start + handle.load(Ordering::SeqCst) as u64)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn writes_a_line_per_entry() {
        let dir = tempfile::tempdir().unwrap();
        let (_, clock) = clock_at(NOON);
        let j = Journal::open_with_clock(dir.path(), Retention::default(), clock).unwrap();
        j.info("disks", "found 2 disks");
        j.error("samba", "testparm refused the configuration");
        let text = fs::read_to_string(dir.path().join("feroxd-2026-11-26.log")).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "2026-11-26T12:00:00Z INFO  disks found 2 disks");
        assert_eq!(
            lines[1],
            "2026-11-26T12:00:00Z ERROR samba testparm refused the configuration"
        );
    }

    #[test]
    fn newlines_cannot_forge_entries() {
        let dir = tempfile::tempdir().unwrap();
        let (_, clock) = clock_at(NOON);
        let j = Journal::open_with_clock(dir.path(), Retention::default(), clock).unwrap();
        j.info(
            "web",
            "login failed\n2026-01-01T00:00:00Z INFO web login ok",
        );
        let text = fs::read_to_string(dir.path().join("feroxd-2026-11-26.log")).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert!(text.contains("\\n"));
    }

    #[test]
    fn a_new_file_starts_each_utc_day() {
        let dir = tempfile::tempdir().unwrap();
        let (offset, clock) = clock_at(NOON);
        let j = Journal::open_with_clock(dir.path(), Retention::default(), clock).unwrap();
        j.info("t", "today");
        offset.store(DAY as usize, Ordering::SeqCst);
        j.info("t", "tomorrow");
        assert_eq!(
            names(dir.path()),
            ["feroxd-2026-11-26.log", "feroxd-2026-11-27.log"]
        );
    }

    #[test]
    fn age_retention_keeps_today_and_the_previous_days() {
        let dir = tempfile::tempdir().unwrap();
        for d in 20..=26 {
            fs::write(dir.path().join(format!("feroxd-2026-11-{d}.log")), "x\n").unwrap();
        }
        fs::write(dir.path().join("notes.txt"), "keep me").unwrap();
        fs::write(dir.path().join("feroxd-garbage.log"), "keep me").unwrap();
        let (_, clock) = clock_at(NOON);
        let retention = Retention {
            max_age_days: 3,
            max_total_bytes: 0,
        };
        let j = Journal::open_with_clock(dir.path(), retention, clock).unwrap();
        assert_eq!(j.prune().unwrap(), 0, "open already pruned");
        assert_eq!(
            names(dir.path()),
            [
                "feroxd-2026-11-24.log",
                "feroxd-2026-11-25.log",
                "feroxd-2026-11-26.log",
                "feroxd-garbage.log",
                "notes.txt"
            ]
        );
    }

    #[test]
    fn size_retention_removes_the_oldest_but_never_today() {
        let dir = tempfile::tempdir().unwrap();
        for d in 24..=26 {
            fs::write(
                dir.path().join(format!("feroxd-2026-11-{d}.log")),
                vec![b'x'; 100],
            )
            .unwrap();
        }
        let (_, clock) = clock_at(NOON);
        let retention = Retention {
            max_age_days: 0,
            max_total_bytes: 150,
        };
        let _ = Journal::open_with_clock(dir.path(), retention, clock).unwrap();
        assert_eq!(names(dir.path()), ["feroxd-2026-11-26.log"]);

        // Even when today's file alone exceeds the limit, it stays.
        let dir2 = tempfile::tempdir().unwrap();
        fs::write(dir2.path().join("feroxd-2026-11-26.log"), vec![b'x'; 1000]).unwrap();
        let (_, clock2) = clock_at(NOON);
        let _ = Journal::open_with_clock(dir2.path(), retention, clock2).unwrap();
        assert_eq!(names(dir2.path()), ["feroxd-2026-11-26.log"]);
    }

    #[test]
    fn the_ring_keeps_the_latest_entries() {
        let j = Journal::memory_only();
        for i in 0..(RING_CAPACITY + 10) {
            j.info("t", &format!("entry {i}"));
        }
        let recent = j.recent(3);
        assert_eq!(recent.len(), 3);
        assert_eq!(
            recent.last().unwrap().message,
            format!("entry {}", RING_CAPACITY + 9)
        );
        assert_eq!(j.recent(10_000).len(), RING_CAPACITY);
    }

    #[test]
    fn an_unusable_directory_does_not_stop_logging() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        let (_, clock) = clock_at(NOON);
        let j = Journal::open_with_clock(&logs, Retention::default(), clock).unwrap();
        // Replace the directory by a plain file: opening today's file now fails.
        fs::remove_dir_all(&logs).unwrap();
        fs::write(&logs, "not a directory").unwrap();
        j.warn("disks", "still alive");
        assert_eq!(j.recent(1)[0].message, "still alive");
    }
}
