//! Turning the machine off, restarting it, or putting it to sleep.
//!
//! The order is given by the service manager of the system (`systemctl` where there is systemd, the plain `poweroff`,
//! `reboot` commands otherwise), a second after the answer has left, so that the interface learns that it worked.

use feroxd_sys::exec::Runner;
use feroxd_sys::source::Source;
use serde::Serialize;
use std::time::Duration;

/// What can be asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// Turn the machine off.
    Poweroff,
    /// Restart it.
    Reboot,
    /// Put it to sleep (in memory).
    Suspend,
}

impl Action {
    /// The word used in the journal.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Poweroff => "poweroff",
            Self::Reboot => "reboot",
            Self::Suspend => "suspend",
        }
    }
}

/// What this machine can do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Abilities {
    /// The actions this machine can do, in the order to show them.
    pub actions: Vec<Action>,
}

/// Turning off and restarting are always possible; sleeping only when the kernel offers it.
#[must_use]
pub fn abilities(src: &(dyn Source + Send + Sync)) -> Abilities {
    let mut actions = vec![Action::Poweroff, Action::Reboot];
    let sleeps = src
        .read("/sys/power/state")
        .is_ok_and(|t| t.split_whitespace().any(|w| w == "mem" || w == "freeze"));
    if sleeps {
        actions.push(Action::Suspend);
    }
    Abilities { actions }
}

/// The command that does it: systemd's when it is there, the plain commands otherwise.
#[must_use]
pub fn command(runner: &dyn Runner, action: Action) -> (&'static str, Vec<&'static str>) {
    let systemd = runner
        .run("systemctl", &["--version"], Duration::from_secs(5))
        .is_ok_and(|o| o.success());
    match (systemd, action) {
        (true, a) => ("systemctl", vec![a.as_str()]),
        (false, Action::Poweroff) => ("poweroff", vec![]),
        (false, Action::Reboot) => ("reboot", vec![]),
        (false, Action::Suspend) => ("sh", vec!["-c", "echo mem > /sys/power/state"]),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use feroxd_sys::exec::fake::FakeRunner;
    use feroxd_sys::source::FakeFs;

    #[test]
    fn sleep_is_offered_only_when_the_kernel_can() {
        let none = FakeFs::new();
        assert_eq!(
            abilities(&none).actions,
            vec![Action::Poweroff, Action::Reboot]
        );
        let can = FakeFs::new().with("/sys/power/state", "freeze mem disk\n");
        assert_eq!(abilities(&can).actions.last(), Some(&Action::Suspend));
        let disk_only = FakeFs::new().with("/sys/power/state", "disk\n");
        assert_eq!(abilities(&disk_only).actions.len(), 2);
    }

    #[test]
    fn systemd_is_used_when_it_is_there() {
        let systemd = FakeRunner::new().on("systemctl --version", 0, "systemd 252\n", "");
        assert_eq!(
            command(&systemd, Action::Reboot),
            ("systemctl", vec!["reboot"])
        );
        let other = FakeRunner::new();
        assert_eq!(command(&other, Action::Poweroff), ("poweroff", vec![]));
    }
}
