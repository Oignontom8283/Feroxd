//! Wake-on-LAN of this machine: which network cards wake it when it is off.
//!
//! The setting of a card does not outlive the power: a unit of the service manager, written here, arms the cards at
//! each shutdown. On a QNAP board (`qcontrol`) its microcontroller is told too, and the cards stay disarmed while the
//! machine runs, as that board takes a magic packet badly then.

use feroxd_sys::exec::Runner;
use serde::Serialize;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

const UNIT: &str = "feroxd-wol.service";
const TIMEOUT: Duration = Duration::from_secs(30);

/// A network card that could wake the machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Card {
    pub name: String,
    pub mac: String,
    /// It can be woken by a magic packet.
    pub supported: bool,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    /// `ethtool` is there.
    pub installed: bool,
    pub cards: Vec<Card>,
}

pub struct Wol<'a> {
    pub runner: &'a dyn Runner,
    /// `/sys/class/net`.
    pub net: PathBuf,
    /// Where the units of the administrator are.
    pub units: PathBuf,
}

/// Is `name` the name of a network card, which can be written in a unit as it is?
fn plain(name: &str) -> bool {
    !name.is_empty() && name.len() < 16 && !name.starts_with('-') && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// The modes `ethtool` says the card supports.
fn supports_magic(text: &str) -> bool {
    text.lines().filter_map(|l| l.trim().strip_prefix("Supports Wake-on:")).any(|modes| modes.contains('g'))
}

fn unit_text(cards: &[String], board: bool) -> String {
    let mut out = String::from("# Written by Feroxd (Settings, Wake-on-LAN): changes made here are lost.\n[Unit]\nDescription=Wake-on-LAN, armed when the machine shuts down\n");
    out.push_str(if board { "After=qcontrold.service network-pre.target\nWants=qcontrold.service\n" } else { "After=network-pre.target\n" });
    out.push_str("\n[Service]\nType=oneshot\nRemainAfterExit=yes\n");
    let while_running = if board { "d" } else { "g" };
    for card in cards {
        out.push_str(&format!("ExecStart=ethtool -s {card} wol {while_running}\n"));
    }
    if board {
        // no power saving that would deafen the card, no timed wake-up
        // after a power cut nothing is armed any more: the board then starts by itself when the power returns
        out.push_str("ExecStart=-qcontrol eup off\nExecStart=-qcontrol autopower on\n");
        out.push_str("ExecStart=-qcontrol wol off\nExecStop=-qcontrol eup off\nExecStop=-qcontrol rtc off\n");
    }
    for card in cards {
        out.push_str(&format!("ExecStop=ethtool -s {card} wol g\n"));
    }
    if board {
        out.push_str("ExecStop=-qcontrol wol on\n");
    }
    out.push_str("\n[Install]\nWantedBy=multi-user.target\n");
    out
}

impl<'a> Wol<'a> {
    #[must_use]
    pub fn standard(runner: &'a dyn Runner) -> Self {
        Self { runner, net: "/sys/class/net".into(), units: "/etc/systemd/system".into() }
    }

    /// The cards the unit arms.
    fn enabled(&self) -> Vec<String> {
        let text = fs::read_to_string(self.units.join(UNIT)).unwrap_or_default();
        text.lines().filter_map(|l| l.strip_prefix("ExecStop=ethtool -s ")?.strip_suffix(" wol g")).map(str::to_owned).collect()
    }

    /// The wired cards of the machine (not those made by programs).
    fn wired(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.net)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| plain(n) && self.net.join(n).join("device").exists())
            .filter(|n| !self.net.join(n).join("wireless").exists() && !self.net.join(n).join("phy80211").exists())
            .collect();
        names.sort();
        names
    }

    #[must_use]
    pub fn status(&self) -> Status {
        let enabled = self.enabled();
        let mut installed = true;
        let cards = self
            .wired()
            .into_iter()
            .map(|name| {
                let said = self.runner.run("ethtool", &[&name], TIMEOUT);
                installed &= said.is_ok();
                Card {
                    mac: fs::read_to_string(self.net.join(&name).join("address")).unwrap_or_default().trim().to_owned(),
                    supported: said.is_ok_and(|o| supports_magic(&o.stdout)),
                    enabled: enabled.contains(&name),
                    name,
                }
            })
            .collect();
        Status { installed, cards }
    }

    fn run(&self, program: &str, args: &[&str]) -> Result<(), String> {
        match self.runner.run(program, args, TIMEOUT) {
            Ok(o) if o.success() => Ok(()),
            Ok(o) => Err(format!("{program}: {}", o.explanation())),
            Err(e) => Err(format!("{program}: {e}")),
        }
    }

    /// Lets a card wake the machine, or not any more.
    ///
    /// # Errors
    /// If there is no such card, it cannot, or the service manager refuses.
    pub fn set(&self, card: &str, on: bool) -> Result<(), String> {
        let status = self.status();
        let found = status.cards.iter().find(|c| c.name == card).ok_or_else(|| format!("there is no network card {card:?}"))?;
        if on && !status.installed {
            return Err("ethtool is not installed (Settings, Services)".to_owned());
        }
        if on && !found.supported {
            return Err(format!("{card} cannot wake the machine"));
        }
        let mut cards: Vec<String> = self.enabled().into_iter().filter(|c| c != card && plain(c)).collect();
        if on {
            cards.push(card.to_owned());
        }
        let board = self.runner.run("qcontrol", &["--version"], TIMEOUT).is_ok();
        let path = self.units.join(UNIT);
        let write = |text: &str| crate::fsutil::write_atomic(&path, text, 0o644).map_err(|e| format!("{}: {e}", path.display()));
        // the unit is rewritten before it is stopped, so that stopping it never arms a card taken out
        write(&unit_text(&cards, board))?;
        self.run("systemctl", &["daemon-reload"])?;
        if !on {
            self.run("ethtool", &["-s", card, "wol", "d"])?;
        }
        if cards.is_empty() {
            self.run("systemctl", &["disable", "--now", UNIT])?;
            fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            self.run("systemctl", &["daemon-reload"])?;
            if board {
                self.run("qcontrol", &["wol", "off"])?;
                self.run("qcontrol", &["autopower", "off"])?;
            }
            return Ok(());
        }
        self.run("systemctl", &["enable", UNIT])?;
        self.run("systemctl", &["restart", UNIT])
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use feroxd_sys::exec::fake::FakeRunner;

    fn machine(dir: &std::path::Path) -> PathBuf {
        for (card, real) in [("eth0", true), ("eth1", true), ("lo", false)] {
            let at = dir.join("net").join(card);
            fs::create_dir_all(if real { at.join("device") } else { at.clone() }).unwrap();
            fs::write(at.join("address"), "00:08:9b:00:00:01\n").unwrap();
        }
        fs::create_dir_all(dir.join("units")).unwrap();
        dir.join("units").join(UNIT)
    }

    fn runner() -> FakeRunner {
        FakeRunner::new()
            .on("ethtool eth0", 0, "\tSupports Wake-on: pg\n\tWake-on: d\n", "")
            .on("ethtool eth1", 0, "\tSupports Wake-on: d\n", "")
            .on("ethtool -s", 0, "", "")
            .on("systemctl", 0, "", "")
    }

    #[test]
    fn a_card_is_armed_at_shutdown_and_taken_out_again() {
        let dir = tempfile::tempdir().unwrap();
        let unit = machine(dir.path());
        let runner = runner();
        let wol = Wol { runner: &runner, net: dir.path().join("net"), units: dir.path().join("units") };
        let cards = wol.status().cards;
        assert_eq!(cards.iter().map(|c| (c.name.as_str(), c.supported, c.enabled)).collect::<Vec<_>>(), [("eth0", true, false), ("eth1", false, false)]);
        assert!(wol.set("eth1", true).is_err() && wol.set("lo", true).is_err() && wol.set("x; reboot", true).is_err());
        wol.set("eth0", true).unwrap();
        let text = fs::read_to_string(&unit).unwrap();
        assert!(text.contains("ExecStop=ethtool -s eth0 wol g\n") && !text.contains("qcontrol"), "{text}");
        assert!(wol.status().cards[0].enabled);
        wol.set("eth0", false).unwrap();
        assert!(!unit.exists());
    }

    #[test]
    fn a_qnap_board_is_told_and_stays_disarmed_while_it_runs() {
        let text = unit_text(&["eth0".to_owned()], true);
        for line in ["ExecStart=ethtool -s eth0 wol d", "ExecStop=ethtool -s eth0 wol g", "ExecStop=-qcontrol wol on", "ExecStop=-qcontrol eup off", "ExecStart=-qcontrol wol off", "ExecStart=-qcontrol autopower on"] {
            assert!(text.lines().any(|l| l == line), "{line}\n{text}");
        }
    }
}
