//! SNMP: lets a monitoring program of the network read how the machine is (processor, memory, disks, network), through
//! the agent of net-snmp. Reading only: nothing can be changed through it.
//!
//! The settings are kept in a block of the configuration of the agent, and read back from there. The passphrases of
//! the users are kept by the agent alone, turned into keys: they are shown once, when they are made.

use crate::confblock;
use crate::services::{self, Verb};
use feroxd_sys::exec::Runner;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const UNIT: &str = "snmpd";
const PASSPHRASE: usize = 24;
const MAX_USERS: usize = 20;

/// The files of the agent.
#[derive(Debug, Clone)]
pub struct Files {
    /// Its configuration.
    pub config: PathBuf,
    /// What it remembers: the keys of the users. It writes this file when it stops, so Feroxd only changes it then.
    pub kept: PathBuf,
}

impl Files {
    /// Where they are on this system.
    #[must_use]
    pub fn standard() -> Self {
        let first = |places: [&str; 3]| {
            let mut all = places.iter().map(PathBuf::from);
            all.find(|p| p.parent().is_some_and(Path::is_dir)).unwrap_or_else(|| PathBuf::from(places[0]))
        };
        Self {
            config: first(["/etc/snmp/snmpd.conf", "/usr/local/etc/snmp/snmpd.conf", "/usr/pkg/etc/snmp/snmpd.conf"]),
            kept: first(["/var/lib/snmp/snmpd.conf", "/var/net-snmp/snmpd.conf", "/var/db/net-snmp/snmpd.conf"]),
        }
    }
}

/// What can be set.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// What the agent answers for the name, the place and the person to call (empty: what it says by itself).
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub contact: String,
    /// Also answer the old version 2c, whose one password (the community) travels in clear.
    #[serde(default)]
    pub v2c: bool,
    /// The networks version 2c is answered to.
    #[serde(default)]
    pub networks: Vec<String>,
}

impl Settings {
    fn checked(&self) -> Result<Self, String> {
        for text in [&self.name, &self.location, &self.contact] {
            if text.chars().count() > 120 || text.chars().any(|c| c.is_control() || c == '#') {
                return Err(format!("{text:?}: at most 120 characters, on one line, without #"));
            }
        }
        let networks = crate::lan::networks(&self.networks)?;
        if self.v2c && networks.is_empty() {
            return Err("version 2c needs the networks it is answered to".to_owned());
        }
        Ok(Self {
            name: self.name.trim().to_owned(),
            location: self.location.trim().to_owned(),
            contact: self.contact.trim().to_owned(),
            v2c: self.v2c,
            networks: if self.v2c { networks } else { Vec::new() },
        })
    }
}

/// The agent, its settings and who may ask it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    pub installed: bool,
    /// Configured by Feroxd.
    pub enabled: bool,
    pub active: bool,
    pub settings: Settings,
    /// The users of version 3.
    pub users: Vec<String>,
}

/// The login of a new user of version 3. Shown once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewUser {
    pub user: String,
    pub auth_protocol: &'static str,
    pub auth_passphrase: String,
    pub privacy_protocol: &'static str,
    pub privacy_passphrase: String,
}

/// What was made and must be shown now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Shown {
    pub user: Option<NewUser>,
    pub community: Option<String>,
}

/// The block of the configuration.
fn block(s: &Settings, community: Option<&str>, users: &[String]) -> String {
    let mut out = String::from("agentaddress udp:161\n");
    for (word, text) in [("sysName", &s.name), ("sysLocation", &s.location), ("sysContact", &s.contact)] {
        if !text.is_empty() {
            // the rest of the line is the text: quotes would be part of it
            out.push_str(&format!("{word} {text}\n"));
        }
    }
    // everything can be read, except the accounts of the agent, the arguments of the programs that run (some hold
    // passwords) and the list of the packages (it takes minutes on a small processor)
    out.push_str(
        "view feroxd included .1\nview feroxd excluded .1.3.6.1.6.3\nview feroxd excluded .1.3.6.1.2.1.25.4.2.1.5\n\
         view feroxd excluded .1.3.6.1.2.1.25.6\nincludeAllDisks 10%\nload 12 10 5\n",
    );
    if let Some(c) = community {
        for n in &s.networks {
            let word = if n.contains(':') { "rocommunity6" } else { "rocommunity" };
            out.push_str(&format!("{word} {c} {n} -V feroxd\n"));
        }
    }
    for u in users {
        out.push_str(&format!("rouser {u} authpriv -V feroxd\n"));
    }
    out
}

/// The lines of the administrator that would say otherwise: where the agent listens, what it says of the machine, and
/// who may ask (the file of Debian answers the community "public", which must not be heard on the network).
fn contradicts(line: &str) -> bool {
    matches!(
        confblock::directive(line).as_str(),
        "agentaddress" | "sysname" | "syslocation" | "syscontact" | "rocommunity" | "rocommunity6" | "rwcommunity" | "rwcommunity6"
            | "rouser" | "rwuser" | "com2sec" | "com2sec6" | "group" | "access" | "authcommunity" | "authuser" | "authgroup"
    )
}

/// The settings, the community and the users that a configuration holds.
fn parse(config: &str) -> Option<(Settings, Option<String>, Vec<String>)> {
    let block = confblock::read(config)?;
    let mut s = Settings::default();
    let (mut community, mut users) = (None, Vec::new());
    for line in block.lines() {
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let mut parts = rest.split(' ');
        match word {
            "sysName" => s.name = rest.to_owned(),
            "sysLocation" => s.location = rest.to_owned(),
            "sysContact" => s.contact = rest.to_owned(),
            "rocommunity" | "rocommunity6" => {
                s.v2c = true;
                community = parts.next().map(str::to_owned);
                s.networks.extend(parts.next().map(str::to_owned));
            }
            "rouser" => users.extend(parts.next().map(str::to_owned)),
            _ => {}
        }
    }
    Some((s, community, users))
}

/// Does this line of what the agent keeps belong to `user`? The name is written as it is or in hexadecimal:
/// `usmUser 1 3 0x8000… 0x6d6f6e "mon" …`, or `createUser mon …` before the agent has read it.
fn belongs_to(line: &str, user: &str) -> bool {
    let f: Vec<&str> = line.split_whitespace().collect();
    let hex = || user.bytes().fold(String::from("0x"), |t, b| format!("{t}{b:02x}"));
    match f.first().copied() {
        Some("usmUser") => f.get(4).is_some_and(|n| n.trim_matches('"') == user || n.eq_ignore_ascii_case(&hex())),
        Some("createUser") => f.get(1).is_some_and(|n| n.trim_matches('"') == user),
        _ => false,
    }
}

/// What the agent keeps, without these users and with this new one.
fn keep(kept: &str, gone: &[&str], new: Option<&NewUser>) -> String {
    let mut out: String = kept
        .lines()
        .filter(|l| !gone.iter().any(|u| belongs_to(l, u)))
        .map(|l| format!("{l}\n"))
        .collect();
    if let Some(n) = new {
        out.push_str(&format!(
            "createUser {} {} \"{}\" {} \"{}\"\n",
            n.user, n.auth_protocol, n.auth_passphrase, n.privacy_protocol, n.privacy_passphrase
        ));
    }
    out
}

fn check_user(name: &str) -> Result<(), String> {
    let good = (1..=32).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
    if good { Ok(()) } else { Err("the name of a user is 1 to 32 letters, digits, - and _, starting with a letter".to_owned()) }
}

/// The agent, as Feroxd drives it.
pub struct Snmp<'a> {
    pub runner: &'a dyn Runner,
    pub files: &'a Files,
}

impl Snmp<'_> {
    fn config(&self) -> String {
        std::fs::read_to_string(&self.files.config).unwrap_or_default()
    }

    /// How it is.
    #[must_use]
    pub fn status(&self) -> Status {
        let installed = services::is_installed(self.runner, "snmp");
        let known = parse(&self.config());
        let enabled = known.is_some();
        let (settings, _, users) = known.unwrap_or_default();
        Status { installed, enabled, active: installed && services::is_active(self.runner, UNIT), settings, users }
    }

    /// Turns the agent on with these settings, or changes them. `user`: a user of version 3 to make. The community of
    /// version 2c stays the same unless `new_community`.
    ///
    /// # Errors
    /// If a setting is wrong, nobody could ask the agent, or it does not start (it is then put back as it was).
    pub fn save(&self, settings: &Settings, user: Option<&str>, new_community: bool) -> Result<Shown, String> {
        let settings = settings.checked()?;
        let (_, known, mut users) = parse(&self.config()).unwrap_or_default();
        let community = match known.filter(|_| !new_community) {
            _ if !settings.v2c => None,
            Some(c) => Some((c, false)),
            None => Some((crate::random::token(PASSPHRASE)?, true)),
        };
        let made = user.map(|u| self.make_user(u, &mut users)).transpose()?;
        if users.is_empty() && community.is_none() {
            return Err("nobody could ask the agent: give a user, or turn version 2c on".to_owned());
        }
        self.write(&block(&settings, community.as_ref().map(|(c, _)| c.as_str()), &users), &[], made.as_ref())?;
        Ok(Shown { user: made, community: community.filter(|(_, new)| *new).map(|(c, _)| c) })
    }

    fn make_user(&self, name: &str, users: &mut Vec<String>) -> Result<NewUser, String> {
        check_user(name)?;
        // the same name again: new passphrases
        if !users.iter().any(|u| u == name) {
            if users.len() >= MAX_USERS {
                return Err(format!("at most {MAX_USERS} users"));
            }
            users.push(name.to_owned());
        }
        Ok(NewUser {
            user: name.to_owned(),
            auth_protocol: "SHA-256",
            auth_passphrase: crate::random::token(PASSPHRASE)?,
            privacy_protocol: "AES",
            privacy_passphrase: crate::random::token(PASSPHRASE)?,
        })
    }

    /// Makes a user of version 3, or gives new passphrases to one.
    ///
    /// # Errors
    /// As [`Snmp::save`], or if the agent is off.
    pub fn new_user(&self, name: &str) -> Result<NewUser, String> {
        let (settings, _, _) = parse(&self.config()).ok_or("SNMP is off")?;
        self.save(&settings, Some(name), false)?.user.ok_or_else(|| "the user was not made".to_owned())
    }

    /// Takes a user away.
    ///
    /// # Errors
    /// If there is no such user, or nobody could ask the agent any more.
    pub fn remove_user(&self, name: &str) -> Result<(), String> {
        let (settings, community, mut users) = parse(&self.config()).ok_or("SNMP is off")?;
        let before = users.len();
        users.retain(|u| u != name);
        if users.len() == before {
            return Err(format!("there is no user {name:?}"));
        }
        if users.is_empty() && community.is_none() {
            return Err(format!("{name} is the only one who can ask the agent: turn SNMP off instead"));
        }
        self.write(&block(&settings, community.as_deref(), &users), &[name], None)
    }

    /// Turns the agent off and forgets its users; its configuration is given back as it was.
    ///
    /// # Errors
    /// If it does not stop or a file cannot be written.
    pub fn disable(&self) -> Result<(), String> {
        let config = self.config();
        let (_, _, users) = parse(&config).ok_or("SNMP is off")?;
        services::control(self.runner, Verb::Disable, UNIT)?;
        let gone: Vec<&str> = users.iter().map(String::as_str).collect();
        self.put(&confblock::merge(&config, "", &contradicts), &keep(&self.kept()?, &gone, None))
    }

    fn kept(&self) -> Result<String, String> {
        match std::fs::read_to_string(&self.files.kept) {
            Ok(t) => Ok(t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(format!("cannot read {}: {e}", self.files.kept.display())),
        }
    }

    fn put(&self, config: &str, kept: &str) -> Result<(), String> {
        for (path, text, mode) in [(&self.files.config, config, 0o640), (&self.files.kept, kept, 0o600)] {
            crate::fsutil::write_keeping_owner(path, text, mode).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        }
        Ok(())
    }

    /// Changes both files while the agent is stopped (it writes its own when it stops), then starts it. If it does not
    /// start, the files are put back and it is started as it was.
    fn write(&self, body: &str, gone: &[&str], new: Option<&NewUser>) -> Result<(), String> {
        if !services::is_installed(self.runner, "snmp") {
            return Err("snmpd is not installed (Settings, services, or apt install snmpd)".to_owned());
        }
        let was_active = services::is_active(self.runner, UNIT);
        services::control(self.runner, Verb::Stop, UNIT)?;
        let (config, kept) = (self.config(), self.kept()?);
        let mut gone = gone.to_vec();
        gone.extend(new.map(|n| n.user.as_str()));
        let done = self
            .put(&confblock::merge(&config, body, &contradicts), &keep(&kept, &gone, new))
            .and_then(|()| services::control(self.runner, Verb::Enable, UNIT));
        if let Err(e) = done {
            let _ = self.put(&config, &kept);
            if was_active {
                let _ = services::control(self.runner, Verb::Restart, UNIT);
            }
            return Err(format!("the agent did not start with these settings, they were put back: {e}"));
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use feroxd_sys::exec::fake::FakeRunner;

    const DEBIAN: &str = "sysLocation    Sitting on the Dock of the Bay\nsysServices    72\nmaster  agentx\n\
        agentaddress  127.0.0.1,[::1]\nview   systemonly  included   .1.3.6.1.2.1.1\n\
        rocommunity  public default -V systemonly\nrouser authPrivUser authpriv -V systemonly\n\
        includeDir /etc/snmp/snmpd.conf.d\n";
    const KEPT: &str = "setserialno 145363200\nusmUser 1 3 0x8000 0x6f74686572 0x6f74686572 NULL .1 0xaa .2 0xbb \"\"\nengineBoots 4\n";

    fn agent() -> FakeRunner {
        FakeRunner::new().on("snmpd --version", 0, "", "").on("systemctl", 0, "", "")
    }

    fn files(dir: &Path) -> Files {
        let f = Files { config: dir.join("snmpd.conf"), kept: dir.join("kept.conf") };
        std::fs::write(&f.config, DEBIAN).unwrap();
        std::fs::write(&f.kept, KEPT).unwrap();
        f
    }

    fn read(p: &Path) -> String {
        std::fs::read_to_string(p).unwrap()
    }

    #[test]
    fn a_user_is_made_while_the_agent_is_stopped_and_the_public_community_goes() {
        let dir = tempfile::tempdir().unwrap();
        let (runner, files) = (agent(), files(dir.path()));
        let snmp = Snmp { runner: &runner, files: &files };
        assert!(!snmp.status().enabled);
        let wanted = Settings { name: "nas".into(), location: "Rack 1, left".into(), ..Settings::default() };
        assert!(snmp.save(&wanted, None, false).unwrap_err().contains("nobody"));
        let made = snmp.save(&wanted, Some("monitor"), false).unwrap().user.unwrap();
        let config = read(&files.config);
        assert!(config.contains("#feroxd# rocommunity  public") && config.contains("#feroxd# agentaddress  127.0.0.1"), "{config}");
        assert!(config.contains("\nsysLocation Rack 1, left\n") && config.contains("\nrouser monitor authpriv -V feroxd\n"));
        assert!(config.contains("\nmaster  agentx\n") && !config.contains(&made.auth_passphrase));
        assert!(read(&files.kept).ends_with(&format!(
            "createUser monitor SHA-256 \"{}\" AES \"{}\"\n",
            made.auth_passphrase, made.privacy_passphrase
        )));
        let systemctl: Vec<_> = runner.calls().into_iter().filter(|c| c.contains("stop") || c.contains("enable")).collect();
        assert_eq!(systemctl, ["systemctl stop snmpd", "systemctl enable --now snmpd"]);
        let status = snmp.status();
        assert_eq!((status.settings, status.users), (wanted, vec!["monitor".to_owned()]));
        // new passphrases replace the line, another user is added, the last one cannot go
        snmp.new_user("monitor").unwrap();
        assert_eq!(read(&files.kept).matches("createUser monitor").count(), 1);
        snmp.new_user("second").unwrap();
        snmp.remove_user("monitor").unwrap();
        assert!(!read(&files.kept).contains("monitor") && snmp.remove_user("second").is_err());
        assert!(snmp.new_user("a b").is_err() && snmp.new_user("x\"").is_err());
        snmp.disable().unwrap();
        assert_eq!((read(&files.config), read(&files.kept)), (DEBIAN.to_owned(), KEPT.to_owned()));
        assert!(snmp.disable().is_err());
    }

    #[test]
    fn version_2c_has_a_random_community_and_only_answers_its_networks() {
        let dir = tempfile::tempdir().unwrap();
        let (runner, files) = (agent(), files(dir.path()));
        let snmp = Snmp { runner: &runner, files: &files };
        let mut s = Settings { v2c: true, networks: vec!["192.168.1.9/24".into(), "fd00::/64".into()], ..Settings::default() };
        let first = snmp.save(&s, None, false).unwrap().community.unwrap();
        let config = read(&files.config);
        assert!(config.contains(&format!("\nrocommunity {first} 192.168.1.0/24 -V feroxd\nrocommunity6 {first} fd00::/64 -V feroxd\n")));
        assert_eq!(snmp.status().settings.networks, ["192.168.1.0/24", "fd00::/64"]);
        assert_eq!(snmp.save(&s, None, false).unwrap(), Shown::default(), "the same one stays, and is not shown again");
        assert_ne!(snmp.save(&s, None, true).unwrap().community.unwrap(), first);
        for bad in [vec![], vec!["0.0.0.0/0".to_owned()], vec!["default".to_owned()]] {
            s.networks = bad;
            assert!(snmp.save(&s, None, false).is_err());
        }
        let injected = Settings { location: "x\nrwcommunity all".into(), ..Settings::default() };
        assert!(snmp.save(&injected, Some("a"), false).is_err());
    }

    #[test]
    fn an_agent_that_does_not_start_is_put_back_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let files = files(dir.path());
        let runner = FakeRunner::new()
            .on("snmpd --version", 0, "", "")
            .on("systemctl enable", 1, "", "Job for snmpd.service failed")
            .on("systemctl", 0, "", "");
        let e = Snmp { runner: &runner, files: &files }.save(&Settings::default(), Some("m"), false).unwrap_err();
        assert!(e.contains("failed"), "{e}");
        assert_eq!((read(&files.config), read(&files.kept)), (DEBIAN.to_owned(), KEPT.to_owned()));
        assert!(runner.calls().last().unwrap().contains("restart snmpd"));
        let none = FakeRunner::new();
        assert!(Snmp { runner: &none, files: &files }.save(&Settings::default(), Some("m"), false).unwrap_err().contains("not installed"));
    }

    #[test]
    fn the_keys_of_a_user_are_found_by_name_or_in_hexadecimal() {
        assert!(belongs_to("usmUser 1 3 0x80 0x6d6f6e5f31 0x6d6f6e5f31 NULL .1", "mon_1"));
        assert!(belongs_to("usmUser 1 3 0x80 \"mon_1\" \"mon_1\" NULL .1", "mon_1"));
        assert!(belongs_to("createUser mon_1 SHA \"x\" AES \"y\"", "mon_1"));
        assert!(!belongs_to("usmUser 1 3 0x80 0x6d6f6e5f3132 0x6d NULL .1", "mon_1") && !belongs_to("engineBoots 1", "mon_1"));
    }
}
