//! Scheduled tasks: actions built into Feroxd (never a command) that run at an interval, or at a time of the day. The
//! list, and how each one last went, are two small files in the state folder.

use crate::notify::Event;
use feroxd_core::journal::Journal;
use feroxd_core::tasks::TaskHandle;
use feroxd_sys::exec::Runner;
use feroxd_sys::source::Source;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// Tasks one machine may have.
const MAX_ENTRIES: usize = 50;
const DAY: i64 = 86_400;
/// Before this (November 2023) the clock of the machine is not set yet: nothing is due.
const CLOCK_IS_SET: i64 = 1_700_000_000;
/// Levels of RAID whose copies or parity can be checked.
const CHECKED_LEVELS: [&str; 5] = ["raid1", "raid4", "raid5", "raid6", "raid10"];
const WEEKDAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

/// What a task can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    /// A self-test of a disk, or of all.
    SmartTest,
    /// Read the health of the disks and tell the new problems.
    SmartCheck,
    /// Run a backup of the Backups page.
    Backup,
    /// Check the copies or the parity of a RAID array.
    ScrubRaid,
    /// Delete what is old in the recycle bins.
    EmptyRecycle,
    /// Remove the links that ended.
    CleanupLinks,
    /// Update the packages.
    Update,
    /// Send a test message.
    NotifyTest,
}

impl Action {
    pub const ALL: [Self; 8] = [
        Self::SmartTest,
        Self::SmartCheck,
        Self::Backup,
        Self::ScrubRaid,
        Self::EmptyRecycle,
        Self::CleanupLinks,
        Self::Update,
        Self::NotifyTest,
    ];

    /// Its word, in the files and on the command line.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::SmartTest => "smart-test",
            Self::SmartCheck => "smart-check",
            Self::Backup => "backup",
            Self::ScrubRaid => "scrub-raid",
            Self::EmptyRecycle => "empty-recycle",
            Self::CleanupLinks => "cleanup-links",
            Self::Update => "update",
            Self::NotifyTest => "notify-test",
        }
    }

    /// The action of a word.
    #[must_use]
    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.word() == word)
    }

    /// The permission needed to do the same thing by hand: scheduling it needs it too.
    #[must_use]
    pub fn permission(self) -> &'static str {
        match self {
            Self::SmartTest | Self::SmartCheck => "disks.manage",
            Self::Backup => "backups.manage",
            Self::ScrubRaid => "raid.manage",
            Self::EmptyRecycle => "shares.manage",
            Self::CleanupLinks => "links.manage",
            Self::Update => "updates.manage",
            Self::NotifyTest => "settings.manage",
        }
    }
}

/// How often a task runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Every {
    Minutes(u32),
    Hours(u32),
    /// Every so many days, at a time of the day.
    Days(u32),
    /// On these days of the week (bit 0 is Monday), at a time of the day.
    Week(u8),
}

impl Every {
    /// Reads `30m`, `6h`, `2d` or `mon,thu`.
    ///
    /// # Errors
    /// What is accepted, in words.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let number = |unit: char| text.strip_suffix(unit).and_then(|n| n.parse::<u32>().ok());
        let every = if let Some(n) = number('m').filter(|n| (5..=1440).contains(n)) {
            Some(Self::Minutes(n))
        } else if let Some(n) = number('h').filter(|n| (1..=720).contains(n)) {
            Some(Self::Hours(n))
        } else if let Some(n) = number('d').filter(|n| (1..=365).contains(n)) {
            Some(Self::Days(n))
        } else {
            text.split(',')
                .map(|w| WEEKDAYS.iter().position(|d| *d == w.trim()))
                .try_fold(0_u8, |mask, day| day.map(|d| mask | (1 << d)))
                .map(Self::Week)
        };
        every.ok_or_else(|| {
            "every: minutes (5m to 1440m), hours (1h to 720h), days (1d to 365d) or days of the week (mon,tue,wed,thu,fri,sat,sun)".to_owned()
        })
    }

    /// As [`Every::parse`] reads it.
    #[must_use]
    pub fn text(self) -> String {
        match self {
            Self::Minutes(n) => format!("{n}m"),
            Self::Hours(n) => format!("{n}h"),
            Self::Days(n) => format!("{n}d"),
            Self::Week(mask) => {
                let days: Vec<&str> = (0..7).filter(|d| mask & (1 << d) != 0).map(|d| WEEKDAYS[d]).collect();
                days.join(",")
            }
        }
    }

    /// Does the time of the day matter?
    #[must_use]
    pub fn has_time(self) -> bool {
        matches!(self, Self::Days(_) | Self::Week(_))
    }
}

/// Reads a time of the day (`03:30`), as minutes since midnight.
///
/// # Errors
/// If it is not one.
pub fn parse_at(text: &str) -> Result<u32, String> {
    text.trim()
        .split_once(':')
        .filter(|(h, m)| (1..=2).contains(&h.len()) && m.len() == 2 && [h, m].iter().all(|t| t.bytes().all(|b| b.is_ascii_digit())))
        .and_then(|(h, m)| Some((h.parse::<u32>().ok()?, m.parse::<u32>().ok()?)))
        .filter(|(h, m)| *h < 24 && *m < 60)
        .map(|(h, m)| h * 60 + m)
        .ok_or_else(|| "the time is HH:MM (UTC)".to_owned())
}

/// `03:30`.
#[must_use]
pub fn at_text(minutes: u32) -> String {
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

fn as_text<S: serde::Serializer>(every: &Every, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&every.text())
}

fn as_time<S: serde::Serializer>(at: &u32, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&at_text(*at))
}

/// One scheduled task.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Entry {
    /// `a-z`, `0-9` and `-`.
    pub name: String,
    pub action: Action,
    /// The disk (or `all`), the backup or the array it is about. Empty for the other actions.
    pub target: String,
    /// `short` or `long`, for a self-test.
    pub test: String,
    /// What is older than this many days goes (recycle bins, links).
    pub older_than: u32,
    #[serde(serialize_with = "as_text")]
    pub every: Every,
    /// Minutes since midnight (UTC).
    #[serde(serialize_with = "as_time")]
    pub at: u32,
    pub enabled: bool,
    /// When it was saved: its first time comes after that.
    #[serde(skip)]
    pub since: i64,
}

/// How the last run of a task went, and when the schedule last started it.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct Run {
    /// When the schedule last started it (0: never). A run asked by hand does not move the schedule.
    #[serde(skip)]
    pub fired: i64,
    /// When it last ran, by schedule or by hand (0: never).
    pub time: i64,
    pub ok: bool,
    pub summary: String,
}

impl Entry {
    /// Checks a task, and puts away what its action does not use.
    ///
    /// # Errors
    /// What is wrong with it, in words.
    pub fn checked(mut self) -> Result<Self, String> {
        let name_ok = !self.name.is_empty()
            && self.name.len() <= 32
            && !self.name.starts_with('-')
            && self.name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !name_ok {
            return Err("the name is 1 to 32 characters: a-z, 0-9 and -".to_owned());
        }
        if self.action != Action::SmartTest {
            self.test.clear();
        }
        if !matches!(self.action, Action::EmptyRecycle | Action::CleanupLinks) {
            self.older_than = 0;
        } else if !(1..=3650).contains(&self.older_than) {
            return Err("the days are 1 to 3650".to_owned());
        }
        match self.action {
            Action::SmartTest => {
                if self.target.is_empty() {
                    self.target = "all".to_owned();
                }
                if self.target != "all" && !crate::smart::is_disk_name(&self.target) {
                    return Err(format!("{} is not a disk", self.target));
                }
                if self.test.is_empty() {
                    self.test = "short".to_owned();
                }
                if !["short", "long"].contains(&self.test.as_str()) {
                    return Err("a self-test is short or long".to_owned());
                }
            }
            Action::Backup => {
                let ok = !self.target.is_empty()
                    && self.target.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
                if !ok {
                    return Err("the name of a backup is needed".to_owned());
                }
            }
            Action::ScrubRaid => {
                if !is_array_name(&self.target) {
                    return Err("the name of a RAID array is needed (md0)".to_owned());
                }
            }
            _ => self.target.clear(),
        }
        if !self.every.has_time() {
            self.at = 0;
        }
        if self.at >= 1440 {
            return Err("the time is HH:MM (UTC)".to_owned());
        }
        Ok(self)
    }

    /// When it runs next, `fired` being when the schedule last started it (0: never). Nothing when it is off.
    #[must_use]
    pub fn next(&self, fired: i64, now: i64) -> Option<i64> {
        if !self.enabled {
            return None;
        }
        // a date in the future was written while the clock was wrong: it says nothing
        let past = |t: i64| if t > now + DAY { 0 } else { t };
        let (fired, since) = (past(fired), past(self.since));
        let base = fired.max(since);
        if base == 0 {
            return Some(now);
        }
        let at = i64::from(self.at) * 60;
        let day = base.div_euclid(DAY);
        // the first time of the day after `base`, that day or the next one
        let first = if day * DAY + at > base { day } else { day + 1 };
        Some(match self.every {
            Every::Minutes(n) => base + i64::from(n) * 60,
            Every::Hours(n) => base + i64::from(n) * 3600,
            Every::Days(n) if fired > since => (day + i64::from(n)) * DAY + at,
            Every::Days(_) => first * DAY + at,
            Every::Week(mask) => {
                // 1970-01-01 was a Thursday
                let found = (first..first + 7).find(|d| mask & (1 << (d + 3).rem_euclid(7)) != 0)?;
                found * DAY + at
            }
        })
    }

    /// The moment a run started now is written down as: for a time of the day, that time (a run made late does not
    /// shift the next ones).
    fn slot(&self, now: i64) -> i64 {
        if !self.every.has_time() {
            return now;
        }
        let today = now.div_euclid(DAY) * DAY + i64::from(self.at) * 60;
        if today > now { today - DAY } else { today }
    }

    /// Is it time?
    #[must_use]
    pub fn due(&self, fired: i64, now: i64) -> bool {
        now >= CLOCK_IS_SET && self.next(fired, now).is_some_and(|t| t <= now)
    }
}

fn is_array_name(name: &str) -> bool {
    name.strip_prefix("md").is_some_and(|n| !n.is_empty() && n.len() <= 4 && n.bytes().all(|b| b.is_ascii_digit()))
}

static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The tasks and the record of their runs, in the state folder.
pub struct Store {
    entries: PathBuf,
    runs: PathBuf,
}

impl Store {
    #[must_use]
    pub fn in_dir(state_dir: &Path) -> Self {
        Self {
            entries: state_dir.join("schedule"),
            runs: state_dir.join("schedule-runs"),
        }
    }

    /// The tasks, by name.
    #[must_use]
    pub fn list(&self) -> Vec<Entry> {
        let mut all: Vec<Entry> = fs::read_to_string(&self.entries)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let mut f = line.split('\t');
                Entry {
                    name: f.next()?.to_owned(),
                    action: Action::from_word(f.next()?)?,
                    target: f.next()?.to_owned(),
                    test: f.next()?.to_owned(),
                    older_than: f.next()?.parse().ok()?,
                    every: Every::parse(f.next()?).ok()?,
                    at: parse_at(f.next()?).ok()?,
                    enabled: f.next()? == "1",
                    since: f.next()?.parse().ok()?,
                }
                .checked()
                .ok()
            })
            .collect();
        all.sort_by(|a, b| a.name.cmp(&b.name));
        all
    }

    /// One task.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Entry> {
        self.list().into_iter().find(|e| e.name == name)
    }

    fn write(&self, entries: &[Entry]) -> Result<(), String> {
        let text: String = entries
            .iter()
            .map(|e| {
                format!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                    e.name,
                    e.action.word(),
                    e.target,
                    e.test,
                    e.older_than,
                    e.every.text(),
                    at_text(e.at),
                    u8::from(e.enabled),
                    e.since
                )
            })
            .collect();
        crate::fsutil::write_private(&self.entries, &text).map_err(|e| format!("cannot write the scheduled tasks: {e}"))
    }

    /// Adds a task, or replaces the one of the same name. It is due after `now`.
    ///
    /// # Errors
    /// If it is not valid, there are too many, or the file cannot be written.
    pub fn save(&self, entry: Entry, now: i64) -> Result<(), String> {
        let entry = Entry { since: now, ..entry }.checked()?;
        let _lock = lock();
        let mut all = self.list();
        all.retain(|e| e.name != entry.name);
        if all.len() >= MAX_ENTRIES {
            return Err(format!("{MAX_ENTRIES} scheduled tasks at most"));
        }
        all.push(entry);
        self.write(&all)
    }

    /// Removes a task, and what is known of its runs.
    ///
    /// # Errors
    /// If there is no such task, or the file cannot be written.
    pub fn remove(&self, name: &str) -> Result<(), String> {
        let _lock = lock();
        let mut all = self.list();
        let before = all.len();
        all.retain(|e| e.name != name);
        if all.len() == before {
            return Err(format!("no scheduled task called {name}"));
        }
        self.write(&all)?;
        let mut runs = self.runs();
        runs.retain(|(n, _)| n != name);
        self.write_runs(&runs)
    }

    /// How the last run of each task went.
    #[must_use]
    pub fn runs(&self) -> Vec<(String, Run)> {
        fs::read_to_string(&self.runs)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let mut f = line.splitn(5, '\t');
                Some((
                    f.next()?.to_owned(),
                    Run {
                        fired: f.next()?.parse().ok()?,
                        time: f.next()?.parse().ok()?,
                        ok: f.next()? == "1",
                        summary: f.next()?.to_owned(),
                    },
                ))
            })
            .collect()
    }

    /// How the last run of one task went.
    #[must_use]
    pub fn last(&self, name: &str) -> Run {
        self.runs().into_iter().find(|(n, _)| n == name).map(|(_, r)| r).unwrap_or_default()
    }

    fn write_runs(&self, runs: &[(String, Run)]) -> Result<(), String> {
        let text: String = runs
            .iter()
            .map(|(n, r)| {
                let summary = r.summary.replace(['\t', '\n', '\r'], " ");
                format!("{n}\t{}\t{}\t{}\t{summary}\n", r.fired, r.time, u8::from(r.ok))
            })
            .collect();
        crate::fsutil::write_private(&self.runs, &text).map_err(|e| format!("cannot write the runs: {e}"))
    }

    fn change_run(&self, name: &str, change: impl FnOnce(&mut Run)) -> Result<(), String> {
        let _lock = lock();
        let mut all = self.runs();
        match all.iter_mut().find(|(n, _)| n == name) {
            Some((_, run)) => change(run),
            None => {
                let mut run = Run::default();
                change(&mut run);
                all.push((name.to_owned(), run));
            }
        }
        self.write_runs(&all)
    }

    /// The tasks that are due. Each is marked as started before it is given, so that a machine that stops in the
    /// middle of one does not start it again and again.
    ///
    /// # Errors
    /// If a mark cannot be written (nothing is started then).
    pub fn take_due(&self, now: i64) -> Result<Vec<Entry>, String> {
        let due: Vec<Entry> = self.list().into_iter().filter(|e| e.due(self.last(&e.name).fired, now)).collect();
        for e in &due {
            self.change_run(&e.name, |r| r.fired = e.slot(now))?;
        }
        Ok(due)
    }
}

/// What the actions need of the machine.
pub struct Machine<'a> {
    pub runner: &'a dyn Runner,
    pub source: &'a dyn Source,
    pub journal: &'a Journal,
    pub shares: &'a crate::shares::ShareFile,
    pub updates: &'a crate::config::UpdatesConfig,
    pub notify: crate::notify::Settings,
    pub state_dir: &'a Path,
    /// The time between two looks at an array that is being checked.
    pub poll: Duration,
}

/// Why a task did not do its work.
struct Fault {
    text: String,
    /// It was already told by the action itself.
    told: bool,
}

impl From<String> for Fault {
    fn from(text: String) -> Self {
        Self { text, told: false }
    }
}

impl Machine<'_> {
    fn tell(&self, event: Event, title: &str, text: &str) {
        for problem in crate::notify::tell(self.runner, &self.notify, event, title, text) {
            self.journal.warn("notify", &problem);
        }
    }

    fn disks(&self) -> Vec<String> {
        let mut disks = self.source.list("/sys/block").unwrap_or_default();
        disks.retain(|n| crate::smart::is_disk_name(n));
        disks
    }

    /// Runs a task now, records how it went, tells its failure and ends `task`.
    pub fn run(&self, entry: &Entry, task: TaskHandle, now: i64) -> Run {
        let result = self.act(entry, &task, now);
        let ok = result.is_ok();
        let (summary, told) = match result {
            Ok(text) => (text, true),
            Err(fault) => (fault.text, fault.told),
        };
        let store = Store::in_dir(self.state_dir);
        let recorded = store.change_run(&entry.name, |r| {
            r.time = now;
            r.ok = ok;
            r.summary.clone_from(&summary);
        });
        if let Err(e) = recorded {
            task.log(&e);
        }
        let stopped = task.cancel_asked();
        if ok {
            self.journal.info("schedule", &format!("{}: {summary}", entry.name));
            task.succeed();
        } else {
            self.journal.error("schedule", &format!("{}: {summary}", entry.name));
            task.fail(&summary);
            // whoever stopped it knows
            if !told && !stopped {
                self.tell(Event::TaskFailed, &format!("Scheduled task {} failed", entry.name), &summary);
            }
        }
        Run { fired: 0, time: now, ok, summary }
    }

    fn act(&self, entry: &Entry, task: &TaskHandle, now: i64) -> Result<String, Fault> {
        match entry.action {
            Action::SmartTest => self.smart_test(entry, task).map_err(Fault::from),
            Action::SmartCheck => self.smart_check(task).map_err(Fault::from),
            Action::Backup => self.backup(&entry.target, task, now),
            Action::ScrubRaid => self.scrub(&entry.target, task).map_err(Fault::from),
            Action::EmptyRecycle => {
                let (files, bytes, problems) =
                    crate::api::files::purge_bins_older(self.shares, self.journal, entry.older_than);
                let done = format!("{files} files deleted ({bytes} bytes)");
                if problems.is_empty() { Ok(done) } else { Err(format!("{done}; {}", problems.join("; ")).into()) }
            }
            Action::CleanupLinks => {
                let before = now - i64::from(entry.older_than) * DAY;
                let gone = crate::sharelinks::Store::in_dir(self.state_dir).remove_ended(before)?;
                Ok(format!("{gone} links removed"))
            }
            Action::Update => {
                let run = crate::updates::Updater::new(self.runner, self.state_dir).perform(self.updates, task, now)?;
                if run.ok {
                    return Ok(run.summary);
                }
                self.tell(Event::UpdateFailed, "Package update failed", &run.summary);
                Err(Fault { text: run.summary, told: true })
            }
            Action::NotifyTest => {
                crate::notify::test(self.runner, &self.notify)?;
                Ok("test message sent".to_owned())
            }
        }
    }

    fn backup(&self, name: &str, task: &TaskHandle, now: i64) -> Result<String, Fault> {
        let store = crate::backup::Store::in_dir(self.state_dir);
        let job = store.get(name).ok_or_else(|| format!("no backup called {name}"))?;
        let claim = crate::backup::claim(name)?;
        let run = crate::backup::perform(&store, &job, task, now);
        drop(claim);
        let (event, title, text) = crate::backup::news(&job, &run);
        self.tell(event, &title, text);
        if run.ok { Ok(run.summary) } else { Err(Fault { text: run.summary, told: true }) }
    }

    fn smart_test(&self, entry: &Entry, task: &TaskHandle) -> Result<String, String> {
        if entry.target != "all" {
            crate::smart::start_test(self.runner, &entry.target, &entry.test)
                .map_err(|e| format!("{}: {e}", entry.target))?;
            return Ok(format!("{} self-test started on {}", entry.test, entry.target));
        }
        let (mut started, mut problems) = (Vec::new(), Vec::new());
        for disk in self.disks() {
            if task.cancel_asked() {
                return Err("stopped".to_owned());
            }
            // a memory card reader or a USB stick has no self-test: that is no failure
            match crate::smart::read(self.runner, &disk) {
                Ok(r) if r.passed.is_some() => {}
                Ok(_) => {
                    task.log(&format!("{disk}: left out, it has no SMART"));
                    continue;
                }
                Err(e) => {
                    task.log(&format!("{disk}: left out, {e}"));
                    continue;
                }
            }
            match crate::smart::start_test(self.runner, &disk, &entry.test) {
                Ok(()) => started.push(disk),
                Err(e) => problems.push(format!("{disk}: {e}")),
            }
        }
        if !problems.is_empty() {
            return Err(problems.join("; "));
        }
        if started.is_empty() {
            return Err("no disk with SMART could be read (package smartmontools)".to_owned());
        }
        Ok(format!("{} self-test started on {}", entry.test, started.join(", ")))
    }

    fn smart_check(&self, task: &TaskHandle) -> Result<String, String> {
        let disks = self.disks();
        if !disks.is_empty() && disks.iter().all(|d| {
            crate::smart::read(self.runner, d).map_err(|e| task.log(&format!("{d}: {e}"))).is_err()
        }) {
            return Err("no disk could be read".to_owned());
        }
        let mut send = |title: &str, text: &str| {
            self.journal.warn("disks", &format!("{title}: {text}"));
            self.tell(Event::SmartWarning, title, text);
        };
        let told = crate::smart::check_and_tell(self.runner, self.state_dir, &disks, &mut send);
        Ok(if told.is_empty() {
            format!("{} disks looked at, nothing new", disks.len())
        } else {
            format!("{} disks looked at, new problems on {}", disks.len(), told.join(", "))
        })
    }

    /// Checks an array and follows it to its end. Only an array that is complete and at rest is touched: the check reads
    /// everything and corrects nothing.
    fn scrub(&self, array: &str, task: &TaskHandle) -> Result<String, String> {
        if !is_array_name(array) {
            return Err(format!("{array} is not a RAID array"));
        }
        let md = format!("/sys/block/{array}/md");
        let read = |file: &str| self.source.read(&format!("{md}/{file}")).map(|t| t.trim().to_owned());
        let found = feroxd_sys::raid::read_array(self.source, array).ok_or_else(|| format!("no array called {array}"))?;
        let level = found.level.unwrap_or_default();
        if !CHECKED_LEVELS.contains(&level.as_str()) {
            return Err(format!("{array}: there is nothing to check in this kind of array ({level})"));
        }
        if found.degraded != Some(0) {
            return Err(format!("{array} is not complete: it is not checked"));
        }
        let state = found.state.unwrap_or_default();
        if !["clean", "active", "active-idle", "write-pending"].contains(&state.as_str()) {
            return Err(format!("{array} is {state}: it is not checked"));
        }
        let action = read("sync_action").map_err(|e| format!("{array}: {e}"))?;
        if action != "idle" {
            return Err(format!("{array} is already busy ({action})"));
        }
        self.ask_array(array, "check")?;
        task.set_cancellable();
        task.log(&format!("{array}: check started"));
        loop {
            let until = std::time::Instant::now() + self.poll;
            while std::time::Instant::now() < until && !task.cancel_asked() {
                std::thread::sleep(self.poll.min(Duration::from_millis(500)));
            }
            let now = read("sync_action").map_err(|e| format!("{array}: {e}"))?;
            if now != "check" {
                break;
            }
            if task.cancel_asked() {
                self.ask_array(array, "idle")?;
                return Err("stopped".to_owned());
            }
            if let Some(activity) = feroxd_sys::raid::read_array(self.source, array).and_then(|a| a.activity) {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                task.progress(activity.percent as u8);
            }
        }
        let after = feroxd_sys::raid::read_array(self.source, array);
        if after.and_then(|a| a.degraded) != Some(0) {
            return Err(format!("{array} lost a disk during the check"));
        }
        let differ: u64 = read("mismatch_cnt").ok().and_then(|t| t.parse().ok()).unwrap_or(0);
        let summary = format!("{array} checked, {differ} sectors differ");
        // mirrors differ without harm where a file was changing while it was written (the swap); parity never should
        if differ > 0 && ["raid4", "raid5", "raid6"].contains(&level.as_str()) { Err(summary) } else { Ok(summary) }
    }

    /// Writes `check` or `idle` in the `sync_action` of an array, through `mdadm`.
    fn ask_array(&self, array: &str, action: &str) -> Result<(), String> {
        let out = self
            .runner
            .run("mdadm", &[&format!("--action={action}"), &format!("/dev/{array}")], Duration::from_secs(30))
            .map_err(|e| format!("mdadm: {e}"))?;
        if out.success() { Ok(()) } else { Err(format!("{array}: {}", out.explanation())) }
    }
}

static RUNNING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Is this task running now?
#[must_use]
pub fn is_running(name: &str) -> bool {
    RUNNING.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().any(|n| n == name)
}

/// The title of the task that runs an entry.
#[must_use]
pub fn title(entry: &Entry) -> String {
    format!("Scheduled task {} ({})", entry.name, entry.action.word())
}

/// Starts a task in a thread of its own. One that is still running is not started twice.
///
/// # Errors
/// If it is already running.
pub fn launch(state: &crate::api::Shared, entry: Entry, owner: Option<&str>) -> Result<(), String> {
    {
        let mut running = RUNNING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if running.contains(&entry.name) {
            return Err(format!("{} is already running", entry.name));
        }
        running.push(entry.name.clone());
    }
    let task = match owner {
        Some(user) => state.tasks.start_for(&title(&entry), user),
        None => state.tasks.start(&title(&entry)),
    };
    let shared = state.clone();
    std::thread::spawn(move || {
        let machine = Machine {
            runner: shared.runner.as_ref(),
            source: shared.source.as_ref(),
            journal: &shared.journal,
            shares: &shared.shares,
            updates: &shared.updates,
            notify: shared.notify(),
            state_dir: &shared.state_dir,
            poll: Duration::from_secs(10),
        };
        machine.run(&entry, task, feroxd_core::time::now());
        RUNNING.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|n| *n != entry.name);
    });
    Ok(())
}

/// Starts what is due (once a minute).
pub fn tick(state: &crate::api::Shared) {
    match Store::in_dir(&state.state_dir).take_due(feroxd_core::time::now()) {
        Ok(due) => {
            for entry in due {
                if let Err(e) = launch(state, entry, None) {
                    state.journal.warn("schedule", &e);
                }
            }
        }
        Err(e) => state.journal.error("schedule", &e),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
