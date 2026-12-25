//! The clock of the machine: its time zone, whether it follows the time of the network (NTP), from which servers, and
//! giving the time to the other machines of the network.
//!
//! Feroxd never sets the clock itself (its service is not allowed to): it asks systemd (`timedatectl`), or changes the
//! configuration of the program that keeps the time, `chrony` or `systemd-timesyncd`.

use crate::confblock;
use crate::services::{self, Verb};
use feroxd_sys::exec::Runner;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

const SHORT: Duration = Duration::from_secs(20);
const MAX_SERVERS: usize = 10;

/// The files that hold the time zones and the settings of the clock.
#[derive(Debug, Clone)]
pub struct Files {
    /// The folder of the time zones.
    pub zones: PathBuf,
    /// The zone in use (a link to a file of `zones`).
    pub localtime: PathBuf,
    /// The configuration of chrony.
    pub chrony: PathBuf,
    /// The file Feroxd writes for `systemd-timesyncd`.
    pub timesyncd: PathBuf,
}

impl Files {
    /// Where they are on this system.
    #[must_use]
    pub fn standard() -> Self {
        let chrony = ["/etc/chrony/chrony.conf", "/etc/chrony.conf", "/usr/local/etc/chrony.conf", "/usr/pkg/etc/chrony.conf"];
        Self {
            zones: PathBuf::from("/usr/share/zoneinfo"),
            localtime: PathBuf::from("/etc/localtime"),
            chrony: chrony.iter().map(PathBuf::from).find(|p| p.is_file()).unwrap_or_else(|| PathBuf::from(chrony[0])),
            timesyncd: PathBuf::from("/etc/systemd/timesyncd.conf.d/feroxd.conf"),
        }
    }
}

/// The program that keeps the time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Keeper {
    Chrony,
    Timesyncd,
}

/// A server the clock follows, as chrony sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TimeSource {
    pub address: String,
    /// It is the one followed now.
    pub selected: bool,
    /// It answered lately.
    pub reachable: bool,
    pub stratum: u32,
}

/// The state of the clock.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Status {
    /// The time of the machine (seconds since 1970).
    pub now: i64,
    pub timezone: Option<String>,
    /// The clock is set right by the network.
    pub synchronized: Option<bool>,
    /// The program that keeps it right is on.
    pub ntp: Option<bool>,
    pub keeper: Option<Keeper>,
    /// How far the clock is from the time of the servers (seconds).
    pub offset_seconds: Option<f64>,
    pub sources: Vec<TimeSource>,
    /// The servers in the configuration.
    pub servers: Vec<String>,
    /// They were chosen in Feroxd (otherwise they are the ones of the system).
    pub servers_chosen: bool,
    /// The networks the time is given to.
    pub serve: Vec<String>,
    /// The networks of this machine.
    pub local_networks: Vec<String>,
}

/// What to change (what is not given stays).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub timezone: Option<String>,
    pub ntp: Option<bool>,
    /// The servers to follow (an empty list: those of the system again).
    pub servers: Option<Vec<String>>,
    /// The networks to give the time to (an empty list: none).
    pub serve: Option<Vec<String>>,
}

/// The value of `key=value` in what `timedatectl show` prints.
fn shown<'t>(text: &'t str, key: &str) -> Option<&'t str> {
    text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('=')).map(str::trim).filter(|v| !v.is_empty())
}

/// Reads `chronyc -c -n sources`: `^,*,192.0.2.1,1,10,377,58,0.0045,…`, one server a line.
fn parse_sources(text: &str) -> Vec<TimeSource> {
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(',').collect();
            (f.len() >= 6 && matches!(f[0], "^" | "=")).then(|| TimeSource {
                address: f[2].to_owned(),
                selected: f[1] == "*",
                reachable: u32::from_str_radix(f[5], 8).is_ok_and(|r| r != 0),
                stratum: f[3].parse().unwrap_or(0),
            })
        })
        .collect()
}

/// The clock minus the time of the servers, from `chronyc -c tracking` (its fifth value).
fn parse_offset(text: &str) -> Option<f64> {
    text.trim().split(',').nth(4)?.parse::<f64>().ok().filter(|o| o.is_finite())
}

/// Is this a line of chrony that names servers to follow?
fn names_a_server(line: &str) -> bool {
    matches!(confblock::directive(line).as_str(), "server" | "pool" | "peer")
}

fn second_words(text: &str, wanted: &dyn Fn(&str) -> bool) -> Vec<String> {
    text.lines().filter(|l| wanted(l)).filter_map(|l| l.split_whitespace().nth(1)).map(str::to_owned).collect()
}

/// The block of the configuration of chrony.
fn chrony_block(servers: &[String], serve: &[String]) -> String {
    let mut out = String::new();
    for s in servers {
        // a name that stands for many servers: several are followed
        let word = if s.split('.').any(|part| part == "pool") { "pool" } else { "server" };
        out.push_str(&format!("{word} {s} iburst\n"));
    }
    for n in serve {
        out.push_str(&format!("allow {n}\n"));
    }
    out
}

fn check_server(name: &str) -> Result<(), String> {
    let host = !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|p| {
            (1..=63).contains(&p.len()) && !p.starts_with('-') && !p.ends_with('-') && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        });
    if host || name.parse::<std::net::IpAddr>().is_ok() {
        Ok(())
    } else {
        Err(format!("{name:?} is not the name or the address of a server"))
    }
}

/// Every time zone the machine knows (`Europe/Paris`), in order.
#[must_use]
pub fn zones(files: &Files) -> Vec<String> {
    fn walk(dir: &Path, prefix: &str, depth: u32, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(name) = entry.file_name().into_string() else { continue };
            // the zones start with a capital letter; the tables and the variants beside them do not, or have a dot
            let good = name.starts_with(|c: char| c.is_ascii_uppercase())
                && name.chars().all(|c| c.is_ascii_alphanumeric() || "_-+".contains(c))
                && name != "Factory"
                && name != "SystemV";
            if !good {
                continue;
            }
            let full = format!("{prefix}{name}");
            // `metadata` follows the links: some systems link the old names to the new ones
            match std::fs::metadata(entry.path()) {
                Ok(m) if m.is_dir() && depth < 3 => walk(&entry.path(), &format!("{full}/"), depth + 1, out),
                Ok(m) if m.is_file() => out.push(full),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(&files.zones, "", 0, &mut out);
    out.sort();
    out
}

/// The clock, as Feroxd drives it.
pub struct Clock<'a> {
    pub runner: &'a dyn Runner,
    pub files: &'a Files,
}

impl Clock<'_> {
    fn keeper(&self) -> Option<Keeper> {
        if services::is_installed(self.runner, "ntp") {
            return Some(Keeper::Chrony);
        }
        let there = if self.runner.is_real() {
            ["/lib/systemd/systemd-timesyncd", "/usr/lib/systemd/systemd-timesyncd"].iter().any(|p| Path::new(p).is_file())
        } else {
            self.runner.run("systemd-timesyncd", &["--version"], SHORT).is_ok()
        };
        there.then_some(Keeper::Timesyncd)
    }

    fn ask(&self, program: &str, args: &[&str]) -> Option<String> {
        self.runner.run(program, args, SHORT).ok().filter(|o| o.success()).map(|o| o.stdout)
    }

    fn chrony_text(&self) -> String {
        std::fs::read_to_string(&self.files.chrony).unwrap_or_default()
    }

    /// The servers of the configuration, whether Feroxd wrote them, and the networks Feroxd gives the time to.
    fn configured(&self, keeper: Option<Keeper>) -> (Vec<String>, bool, Vec<String>) {
        match keeper {
            Some(Keeper::Chrony) => {
                let text = self.chrony_text();
                let block = confblock::read(&text).unwrap_or_default();
                let chosen = block.lines().any(names_a_server);
                (second_words(&text, &names_a_server), chosen, second_words(&block, &|l| confblock::directive(l) == "allow"))
            }
            Some(Keeper::Timesyncd) => {
                let ours = std::fs::read_to_string(&self.files.timesyncd).unwrap_or_default();
                let list: Vec<String> = shown(&ours, "NTP").unwrap_or("").split_whitespace().map(str::to_owned).collect();
                let chosen = !list.is_empty();
                (list, chosen, Vec::new())
            }
            None => (Vec::new(), false, Vec::new()),
        }
    }

    /// The zone the link of the local time points to (`/usr/share/zoneinfo/Europe/Paris`).
    fn linked_zone(&self) -> Option<String> {
        let target = std::fs::read_link(&self.files.localtime).ok()?;
        let text = target.to_str()?;
        text.split_once("zoneinfo/").map(|(_, z)| z.to_owned())
    }

    /// How the clock is.
    #[must_use]
    pub fn status(&self, local_networks: Vec<String>) -> Status {
        let shows = self.ask("timedatectl", &["show"]).unwrap_or_default();
        let is = |key: &str| shown(&shows, key).map(|v| v == "yes");
        let keeper = self.keeper();
        let (servers, servers_chosen, serve) = self.configured(keeper);
        let chrony = keeper == Some(Keeper::Chrony);
        let sources = if chrony {
            self.ask("chronyc", &["-c", "-n", "sources"]).map(|t| parse_sources(&t)).unwrap_or_default()
        } else {
            Vec::new()
        };
        Status {
            now: feroxd_core::time::now(),
            timezone: shown(&shows, "Timezone").map(str::to_owned).or_else(|| self.linked_zone()),
            // without systemd, chrony itself says whether it follows a server
            synchronized: is("NTPSynchronized").or_else(|| chrony.then(|| sources.iter().any(|s| s.selected))),
            ntp: is("NTP").or_else(|| chrony.then(|| services::is_active(self.runner, "chrony"))),
            offset_seconds: chrony.then(|| self.ask("chronyc", &["-c", "-n", "tracking"])).flatten().and_then(|t| parse_offset(&t)),
            keeper,
            sources,
            servers,
            servers_chosen,
            serve,
            local_networks,
        }
    }

    /// Changes the clock. Everything is checked before anything is changed.
    ///
    /// # Errors
    /// If something is not acceptable, or the system refuses.
    pub fn change(&self, change: &Change) -> Result<(), String> {
        let zone = change.timezone.as_deref();
        if let Some(z) = zone
            && !zones(self.files).iter().any(|known| known == z)
        {
            return Err(format!("{z:?} is not a time zone of this machine"));
        }
        let mut servers = change.servers.clone();
        if let Some(list) = &mut servers {
            list.iter().try_for_each(|s| check_server(s))?;
            let mut seen = Vec::new();
            list.retain(|s| !seen.contains(s) && { seen.push(s.clone()); true });
            if list.len() > MAX_SERVERS {
                return Err(format!("at most {MAX_SERVERS} servers"));
            }
        }
        let serve = change.serve.as_deref().map(crate::lan::networks).transpose()?;
        let keeper = self.keeper();
        if keeper.is_none() && (servers.is_some() || change.ntp == Some(true)) {
            return Err("nothing keeps the time on this machine: install chrony (Settings, services)".to_owned());
        }
        if keeper != Some(Keeper::Chrony) && serve.as_ref().is_some_and(|s| !s.is_empty()) {
            return Err("only chrony can give the time to the network: install it (Settings, services)".to_owned());
        }
        if let Some(z) = zone {
            self.set_zone(z)?;
        }
        if servers.is_some() || serve.is_some() {
            self.configure(keeper, servers, serve)?;
        }
        if let Some(on) = change.ntp {
            self.set_ntp(on)?;
        }
        Ok(())
    }

    fn set_zone(&self, zone: &str) -> Result<(), String> {
        match self.runner.run("timedatectl", &["set-timezone", zone], SHORT) {
            Ok(o) if o.success() => Ok(()),
            Ok(o) => Err(format!("timedatectl: {}", o.explanation())),
            // no systemd (BSD, other Linux): the zone is a link, replaced in one step
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let new = self.files.localtime.with_extension("feroxd-new");
                let _ = std::fs::remove_file(&new);
                std::os::unix::fs::symlink(self.files.zones.join(zone), &new)
                    .and_then(|()| std::fs::rename(&new, &self.files.localtime))
                    .map_err(|e| format!("cannot change {}: {e}", self.files.localtime.display()))
            }
            Err(e) => Err(format!("timedatectl: {e}")),
        }
    }

    fn set_ntp(&self, on: bool) -> Result<(), String> {
        match self.runner.run("timedatectl", &["set-ntp", if on { "true" } else { "false" }], SHORT) {
            Ok(o) if o.success() => Ok(()),
            Ok(o) => Err(format!("timedatectl: {}", o.explanation())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                services::control(self.runner, if on { Verb::Enable } else { Verb::Disable }, "chrony")
            }
            Err(e) => Err(format!("timedatectl: {e}")),
        }
    }

    fn configure(&self, keeper: Option<Keeper>, servers: Option<Vec<String>>, serve: Option<Vec<String>>) -> Result<(), String> {
        let (path, before, after, unit) = match keeper {
            Some(Keeper::Chrony) => {
                let before = self.chrony_text();
                if before.is_empty() {
                    return Err(format!("{} cannot be read", self.files.chrony.display()));
                }
                let block = confblock::read(&before).unwrap_or_default();
                let servers = servers.unwrap_or_else(|| second_words(&block, &names_a_server));
                let serve = serve.unwrap_or_else(|| second_words(&block, &|l| confblock::directive(l) == "allow"));
                let chosen = !servers.is_empty();
                let after = confblock::merge(&before, &chrony_block(&servers, &serve), &|l| chosen && names_a_server(l));
                (&self.files.chrony, before, after, "chrony")
            }
            Some(Keeper::Timesyncd) => {
                let Some(servers) = servers else { return Ok(()) };
                let before = std::fs::read_to_string(&self.files.timesyncd).unwrap_or_default();
                let after = if servers.is_empty() {
                    String::new()
                } else {
                    format!("# written by Feroxd\n[Time]\nNTP={}\n", servers.join(" "))
                };
                (&self.files.timesyncd, before, after, "systemd-timesyncd")
            }
            None => return Ok(()),
        };
        if after == before {
            return Ok(());
        }
        let put = |text: &str| {
            if text.is_empty() {
                std::fs::remove_file(path)
            } else {
                crate::fsutil::write_atomic(path, text, 0o644)
            }
            .map_err(|e| format!("cannot write {}: {e}", path.display()))
        };
        put(&after)?;
        // a clock that is not kept (NTP off) stays so: the program is only started again if it runs
        services::control(self.runner, Verb::RestartIfRunning, unit).map_err(|e| {
            let _ = put(&before);
            let _ = services::control(self.runner, Verb::Restart, unit);
            format!("{unit} did not start with these settings, they were put back: {e}")
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use feroxd_sys::exec::fake::FakeRunner;

    const SHOW: &str = "Timezone=Etc/UTC\nLocalRTC=no\nCanNTP=yes\nNTP=yes\nNTPSynchronized=yes\nTimeUSec=Fri 2026-12-25 03:12:05 UTC\n";
    const SOURCES: &str = "^,*,82.65.248.56,1,10,377,58,0.004575082,0.004527952,0.020110667\n^,?,192.0.2.7,0,6,0,4294967295,0,0,0\n";
    const TRACKING: &str = "5241F838,82.65.248.56,2,1798168280.140837516,-0.000064184,-0.000047130,0.000845326,4.161,-0.001,0.157,0.028216705,0.003860497,1039.4,Normal\n";
    const CHRONY: &str = "server pool.ntp.org iburst\nkeyfile /etc/chrony/chrony.keys\nrtcsync\n";

    fn files(dir: &Path) -> Files {
        for zone in ["zones/Europe/Paris", "zones/America/Argentina/Ushuaia", "zones/UTC", "zones/posix/Europe/Paris", "zones/zone.tab", "zones/Factory"] {
            let p = dir.join(zone);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "TZif").unwrap();
        }
        std::fs::write(dir.join("chrony.conf"), CHRONY).unwrap();
        Files {
            zones: dir.join("zones"),
            localtime: dir.join("localtime"),
            chrony: dir.join("chrony.conf"),
            timesyncd: dir.join("conf.d/feroxd.conf"),
        }
    }

    fn chrony() -> FakeRunner {
        FakeRunner::new()
            .on("chronyd --version", 0, "", "")
            .on("timedatectl show", 0, SHOW, "")
            .on("timedatectl", 0, "", "")
            .on("chronyc -c -n sources", 0, SOURCES, "")
            .on("chronyc -c -n tracking", 0, TRACKING, "")
            .on("systemctl", 0, "", "")
    }

    fn list(words: &[&str]) -> Option<Vec<String>> {
        Some(words.iter().map(|w| (*w).to_owned()).collect())
    }

    #[test]
    fn the_state_comes_from_systemd_and_chrony() {
        let dir = tempfile::tempdir().unwrap();
        let (runner, files) = (chrony(), files(dir.path()));
        let s = Clock { runner: &runner, files: &files }.status(vec!["192.168.1.0/24".into()]);
        assert_eq!((s.timezone.as_deref(), s.synchronized, s.ntp, s.keeper), (Some("Etc/UTC"), Some(true), Some(true), Some(Keeper::Chrony)));
        assert_eq!(s.servers, ["pool.ntp.org"]);
        assert!(!s.servers_chosen && s.serve.is_empty());
        assert_eq!(s.sources.len(), 2);
        assert!(s.sources[0].selected && s.sources[0].reachable && !s.sources[1].reachable);
        assert!((s.offset_seconds.unwrap() + 0.000_064_184).abs() < 1e-9);
    }

    #[test]
    fn only_a_zone_of_the_machine_is_set() {
        let dir = tempfile::tempdir().unwrap();
        let (runner, files) = (chrony(), files(dir.path()));
        assert_eq!(zones(&files), ["America/Argentina/Ushuaia", "Europe/Paris", "UTC"]);
        let clock = Clock { runner: &runner, files: &files };
        let zone = |z: &str| Change { timezone: Some(z.to_owned()), ..Change::default() };
        clock.change(&zone("Europe/Paris")).unwrap();
        assert_eq!(runner.calls(), ["chronyd --version", "timedatectl set-timezone Europe/Paris"]);
        for bad in ["--help", "../../etc/passwd", "posix/Europe/Paris", "Mars/Base", ""] {
            assert!(clock.change(&zone(bad)).is_err(), "{bad}");
        }
        assert_eq!(runner.calls().len(), 2, "nothing is run for a zone that does not exist");
    }

    #[test]
    fn without_systemd_the_zone_is_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let (runner, files) = (FakeRunner::new(), files(dir.path()));
        // the folder of the system is called zoneinfo: here too, for the name to be read back
        let files = Files { zones: { std::fs::rename(&files.zones, dir.path().join("zoneinfo")).unwrap(); dir.path().join("zoneinfo") }, ..files };
        let clock = Clock { runner: &runner, files: &files };
        clock.change(&Change { timezone: Some("Europe/Paris".into()), ..Change::default() }).unwrap();
        let s = clock.status(vec![]);
        assert_eq!((s.timezone.as_deref(), s.ntp, s.keeper), (Some("Europe/Paris"), None, None));
        assert!(clock.change(&Change { ntp: Some(true), ..Change::default() }).unwrap_err().contains("chrony"));
    }

    #[test]
    fn the_servers_replace_those_of_chrony_and_come_back() {
        let dir = tempfile::tempdir().unwrap();
        let (runner, files) = (chrony(), files(dir.path()));
        let clock = Clock { runner: &runner, files: &files };
        let read = || std::fs::read_to_string(&files.chrony).unwrap();
        clock.change(&Change { servers: list(&["ntp.example.org", "2.fr.pool.ntp.org", "ntp.example.org"]), ..Change::default() }).unwrap();
        assert!(read().contains("#feroxd# server pool.ntp.org iburst\n"), "{}", read());
        assert!(read().contains("\nserver ntp.example.org iburst\npool 2.fr.pool.ntp.org iburst\n"));
        clock.change(&Change { serve: list(&["192.168.1.3/24"]), ntp: Some(false), ..Change::default() }).unwrap();
        let s = clock.status(vec![]);
        assert_eq!((s.servers, s.servers_chosen, s.serve), (list(&["ntp.example.org", "2.fr.pool.ntp.org"]).unwrap(), true, list(&["192.168.1.0/24"]).unwrap()));
        let calls = runner.calls();
        assert!(calls.contains(&"systemctl try-restart chrony".to_owned()) && calls.contains(&"timedatectl set-ntp false".to_owned()));
        clock.change(&Change { servers: list(&[]), ..Change::default() }).unwrap();
        assert!(read().starts_with(CHRONY) && read().contains("\nallow 192.168.1.0/24\n"));
        clock.change(&Change { serve: list(&[]), ..Change::default() }).unwrap();
        assert_eq!(read(), CHRONY);
        for bad in ["a b", "x\nallow all", "-h", "", "a..b", "ntp.example.org;"] {
            assert!(clock.change(&Change { servers: list(&[bad]), ..Change::default() }).is_err(), "{bad}");
        }
        assert!(clock.change(&Change { serve: list(&["0.0.0.0/0"]), ..Change::default() }).is_err());
    }

    #[test]
    fn a_configuration_that_is_refused_is_put_back() {
        let dir = tempfile::tempdir().unwrap();
        let files = files(dir.path());
        let runner = FakeRunner::new().on("chronyd --version", 0, "", "").on("systemctl try-restart", 1, "", "failed").on("systemctl", 0, "", "");
        let e = Clock { runner: &runner, files: &files }.change(&Change { servers: list(&["a.example"]), ..Change::default() }).unwrap_err();
        assert!(e.contains("put back"), "{e}");
        assert_eq!(std::fs::read_to_string(&files.chrony).unwrap(), CHRONY);
    }

    #[test]
    fn timesyncd_has_a_file_of_its_own_and_cannot_give_the_time() {
        let dir = tempfile::tempdir().unwrap();
        let files = files(dir.path());
        let runner = FakeRunner::new().on("systemd-timesyncd --version", 0, "", "").on("timedatectl show", 0, SHOW, "").on("systemctl", 0, "", "");
        let clock = Clock { runner: &runner, files: &files };
        clock.change(&Change { servers: list(&["192.0.2.1", "fd00::1"]), ..Change::default() }).unwrap();
        assert!(std::fs::read_to_string(&files.timesyncd).unwrap().ends_with("[Time]\nNTP=192.0.2.1 fd00::1\n"));
        assert_eq!(clock.status(vec![]).servers, ["192.0.2.1", "fd00::1"]);
        clock.change(&Change { servers: list(&[]), ..Change::default() }).unwrap();
        assert!(!files.timesyncd.exists());
        assert!(clock.change(&Change { serve: list(&["10.0.0.0/8"]), ..Change::default() }).unwrap_err().contains("chrony"));
        assert!(std::fs::read_to_string(&files.chrony).unwrap() == CHRONY);
    }
}
