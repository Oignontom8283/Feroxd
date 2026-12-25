//! Automatic updates of the packages of the machine, about once a week.
//!
//! On a Debian machine it runs `apt-get`, upgrades what is installed and **never the kernel** (the packages that carry
//! it are left out). It can be replaced by any command of the administrator's choice. It never restarts the machine.
//! When it ran, and how it went, is written in a small file in the state folder of Feroxd, because nothing else on
//! the machine says it in a form a program can rely on.

use crate::config::UpdatesConfig;
use feroxd_core::tasks::TaskHandle;
use feroxd_core::tools::{Support, TestedRange, ToolPolicy, Version};
use feroxd_sys::exec::{Output, Runner};
use serde::Serialize;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use toml_edit::{DocumentMut, value};

const UPDATE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const UPGRADE_TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);
const SHORT: Duration = Duration::from_secs(30);
const STATE_FILE: &str = "updates.toml";
/// How many lines of what a program printed are kept in the task.
const LOG_LINES: usize = 25;

/// Seconds since 1970.
#[must_use]
pub fn now() -> i64 {
    feroxd_core::time::now()
}

/// Only one update at a time.
static RUNNING: Mutex<()> = Mutex::new(());

/// The tested versions of apt: the 2.x of Debian 12 and the 3.x of Debian 13.
#[must_use]
pub fn apt_policy() -> ToolPolicy {
    ToolPolicy::new(
        "apt",
        vec![
            TestedRange::new(Version::new(2, 0, 0), Version::new(2, 9, 99)),
            TestedRange::new(Version::new(3, 0, 0), Version::new(3, 9, 99)),
        ],
    )
}

/// Does this package carry the kernel? Those are never upgraded here.
#[must_use]
pub fn is_kernel_package(name: &str) -> bool {
    [
        "linux-image",
        "linux-headers",
        "linux-modules",
        "linux-kbuild",
        "linux-compiler",
        "linux-source",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
}

/// The packages `apt-get -s upgrade` says it would upgrade (lines `Inst name [old] (new ...)`).
#[must_use]
pub fn upgradable(simulation: &str) -> Vec<String> {
    simulation
        .lines()
        .filter_map(|l| l.strip_prefix("Inst "))
        .filter_map(|rest| rest.split_whitespace().next())
        .map(str::to_owned)
        .collect()
}

/// What the last update did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LastRun {
    /// When it ended, in seconds since 1970.
    pub time: i64,
    /// Did it work?
    pub ok: bool,
    /// `apt` or `command`.
    pub method: String,
    /// What it did, or what went wrong.
    pub summary: String,
}

/// What the interface shows about the updates.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Status {
    /// Is the function turned on?
    pub enabled: bool,
    /// Can this machine do it (apt found and in a tested version, or a command set)?
    pub capable: bool,
    /// Why not, when it cannot.
    pub problem: Option<String>,
    /// `apt` or `command`.
    pub method: String,
    /// Days between two updates.
    pub interval_days: u32,
    /// The hour (UTC) it starts at.
    pub hour: u32,
    /// The command that replaces apt, if one is set.
    pub command: Vec<String>,
    /// The last time.
    pub last: Option<LastRun>,
    /// Is one running now?
    pub running: bool,
}

/// The updates.
pub struct Updater<'a> {
    runner: &'a dyn Runner,
    state_file: PathBuf,
}

impl<'a> Updater<'a> {
    /// Updates that keep their record in `state_dir`.
    #[must_use]
    pub fn new(runner: &'a dyn Runner, state_dir: &Path) -> Self {
        Self {
            runner,
            state_file: state_dir.join(STATE_FILE),
        }
    }

    /// When and how the last update went.
    #[must_use]
    pub fn last_run(&self) -> Option<LastRun> {
        let doc: DocumentMut = std::fs::read_to_string(&self.state_file)
            .ok()?
            .parse()
            .ok()?;
        Some(LastRun {
            time: doc.get("time")?.as_integer()?,
            ok: doc.get("ok")?.as_bool()?,
            method: doc.get("method")?.as_str()?.to_owned(),
            summary: doc.get("summary")?.as_str()?.to_owned(),
        })
    }

    fn record(&self, run: &LastRun) -> io::Result<()> {
        let mut doc = DocumentMut::new();
        doc["time"] = value(run.time);
        doc["ok"] = value(run.ok);
        doc["method"] = value(run.method.as_str());
        doc["summary"] = value(run.summary.as_str());
        crate::fsutil::write_atomic(&self.state_file, &doc.to_string(), 0o644)
    }

    fn apt_version(&self) -> Result<Option<Version>, ()> {
        match self.runner.run("apt-get", &["--version"], SHORT) {
            Ok(out) if out.success() => Ok(Version::find_in(&out.stdout)),
            Ok(_) => Ok(None),
            Err(_) => Err(()),
        }
    }

    /// What the interface needs to say about the updates.
    #[must_use]
    pub fn status(&self, cfg: &UpdatesConfig) -> Status {
        let custom = !cfg.command.is_empty();
        let (capable, problem) = if custom {
            (true, None)
        } else {
            match self.apt_version() {
                Err(()) => (false, Some("apt-get is not installed: this machine has no package manager Feroxd knows".to_owned())),
                Ok(version) => {
                    let policy = apt_policy();
                    match policy.check(version) {
                        Support::Full => (true, None),
                        _ => (false, Some(policy.explain(version))),
                    }
                }
            }
        };
        Status {
            enabled: cfg.enabled,
            capable,
            problem,
            method: if custom { "command" } else { "apt" }.to_owned(),
            interval_days: cfg.interval_days,
            hour: cfg.hour,
            command: cfg.command.clone(),
            last: self.last_run(),
            running: RUNNING.try_lock().is_err(),
        }
    }

    /// Is it time? An update is due when the function is on, the machine can do it, and a week (or the interval) has
    /// passed since the last one, at the hour chosen; if that hour was missed it starts a day later whatever the hour.
    /// The first one waits for its hour too: nothing happens the moment Feroxd starts.
    #[must_use]
    pub fn due(&self, cfg: &UpdatesConfig, now: i64) -> bool {
        if !cfg.enabled || !self.status(cfg).capable {
            return false;
        }
        let interval = i64::from(cfg.interval_days) * 86_400;
        let hour = u32::try_from((now.rem_euclid(86_400)) / 3600).unwrap_or(0);
        match self.last_run() {
            None => hour == cfg.hour,
            Some(last) => {
                let elapsed = now - last.time;
                elapsed >= interval && (hour == cfg.hour || elapsed >= interval + 86_400)
            }
        }
    }

    fn run_logged(
        &self,
        task: &TaskHandle,
        program: &str,
        args: &[&str],
        timeout: Duration,
    ) -> Result<Output, String> {
        task.log(&format!("$ {program} {}", args.join(" ")));
        let out = self
            .runner
            .run(program, args, timeout)
            .map_err(|e| format!("{program}: {e}"))?;
        let all = format!("{}{}", out.stdout, out.stderr);
        let lines: Vec<&str> = all.lines().filter(|l| !l.trim().is_empty()).collect();
        for line in lines.iter().skip(lines.len().saturating_sub(LOG_LINES)) {
            task.log(line);
        }
        Ok(out)
    }

    /// Runs an update now, records how it went and ends the task (see [`Updater::perform`]).
    ///
    /// # Errors
    /// If one is already running. A failed update is not an error here: it is recorded and reported in the task.
    pub fn run(&self, cfg: &UpdatesConfig, task: TaskHandle, now: i64) -> Result<LastRun, String> {
        match self.perform(cfg, &task, now) {
            Ok(run) => {
                if run.ok {
                    task.succeed();
                } else {
                    task.fail(&run.summary);
                }
                Ok(run)
            }
            Err(busy) => {
                task.stop(&busy);
                Err(busy)
            }
        }
    }

    /// Runs an update now (the one apt does, or the command of the administrator) and records how it went. Only
    /// one runs at a time: a second request while one is running is refused.
    ///
    /// # Errors
    /// If one is already running. A failed update is not an error here: it is recorded.
    pub fn perform(&self, cfg: &UpdatesConfig, task: &TaskHandle, now: i64) -> Result<LastRun, String> {
        let Ok(_lock) = RUNNING.try_lock() else {
            return Err("an update is already running".to_owned());
        };
        let custom = !cfg.command.is_empty();
        let result = if custom {
            self.run_command(task, &cfg.command)
        } else {
            self.run_apt(task)
        };
        let run = LastRun {
            time: now,
            ok: result.is_ok(),
            method: if custom { "command" } else { "apt" }.to_owned(),
            summary: match result {
                Ok(summary) | Err(summary) => summary,
            },
        };
        if let Err(e) = self.record(&run) {
            task.log(&format!("the result could not be written: {e}"));
        }
        Ok(run)
    }

    fn run_command(&self, task: &TaskHandle, command: &[String]) -> Result<String, String> {
        let args: Vec<&str> = command[1..].iter().map(String::as_str).collect();
        let out = self.run_logged(task, &command[0], &args, UPGRADE_TIMEOUT)?;
        if out.success() {
            Ok(format!("the command {} ended well", command[0]))
        } else {
            Err(format!(
                "the command {} failed: {}",
                command[0],
                out.explanation()
            ))
        }
    }

    fn run_apt(&self, task: &TaskHandle) -> Result<String, String> {
        let _turn = crate::services::apt_turn(&|| {
            task.log("another package operation is running: waiting for it to end");
        });
        let policy = apt_policy();
        let version = self
            .apt_version()
            .map_err(|()| "apt-get is not installed".to_owned())?;
        if policy.check(version) != Support::Full {
            return Err(policy.explain(version));
        }
        let update = self.run_logged(task, "apt-get", &["-q", "update"], UPDATE_TIMEOUT)?;
        if !update.success() {
            return Err(format!("apt-get update failed: {}", update.explanation()));
        }
        let simulation =
            self.run_logged(task, "apt-get", &["-q", "-s", "upgrade"], UPDATE_TIMEOUT)?;
        if !simulation.success() {
            return Err(format!(
                "apt-get could not plan the upgrade: {}",
                simulation.explanation()
            ));
        }
        let (kernel, wanted): (Vec<String>, Vec<String>) = upgradable(&simulation.stdout)
            .into_iter()
            .partition(|name| is_kernel_package(name));
        if !kernel.is_empty() {
            task.log(&format!(
                "left alone, they carry the kernel: {}",
                kernel.join(" ")
            ));
        }
        if wanted.is_empty() {
            return Ok(if kernel.is_empty() {
                "everything is up to date".to_owned()
            } else {
                format!(
                    "everything is up to date except the kernel ({} packages left alone)",
                    kernel.len()
                )
            });
        }
        let mut args = vec![
            "-q",
            "-y",
            "-o",
            "Dpkg::Options::=--force-confold",
            "-o",
            "Dpkg::Options::=--force-confdef",
            "install",
            "--only-upgrade",
        ];
        args.extend(wanted.iter().map(String::as_str));
        let upgrade = self.run_logged(task, "apt-get", &args, UPGRADE_TIMEOUT)?;
        if upgrade.success() {
            Ok(format!(
                "{} packages upgraded{}",
                wanted.len(),
                if kernel.is_empty() {
                    String::new()
                } else {
                    format!(", the kernel left alone ({} packages)", kernel.len())
                }
            ))
        } else {
            Err(format!("apt-get install failed: {}", upgrade.explanation()))
        }
    }
}

/// Runs an update in the service and tells its failure.
pub fn run_and_tell(state: &crate::api::AppState, task: TaskHandle) {
    let updater = Updater::new(state.runner.as_ref(), &state.state_dir);
    if let Ok(run) = updater.run(&state.updates, task, now())
        && !run.ok
    {
        crate::notify::event(state, crate::notify::Event::UpdateFailed, "Package update failed", &run.summary);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
