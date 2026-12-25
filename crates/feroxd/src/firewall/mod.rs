//! A simple firewall for what the machine serves: which services, from where, and everything else refused.
//!
//! The rules, their checks and what they resolve to do not depend on the system; a [`Backend`] turns them into the
//! language of the packet filter of the machine and loads them (`nft` on Linux, `pf` on the BSDs). Another system is
//! another implementation of [`Backend`], chosen in [`backend`].
//!
//! Three files of the state folder hold the rules: `firewall` (as they are being written), `firewall-active` (in force:
//! no file, no firewall) and `firewall-pending` (loaded, waiting for somebody to say they can still reach the machine).
//! Rules that nobody confirms in time are replaced by the active ones, by the service itself ([`watch`]). A machine
//! that restarts meanwhile starts with the active ones.
//!
//! The web interface and SSH always stay open to the private networks: no rule comes before that.

pub mod net;
mod nft;
mod pf;

use feroxd_sys::exec::{Output, Runner};
use net::{Cidr, Ports, Proto};
use std::fs;
use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_RULES: usize = 100;
const MAX_SOURCES: usize = 32;
/// Seconds to confirm new rules, unless said otherwise.
pub const CONFIRM_WITHIN: u32 = 60;

/// What happens to what is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Refuse {
    /// Nothing is answered.
    #[default]
    Drop,
    /// The other side is told.
    Reject,
}

/// What a rule does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    #[default]
    Allow,
    Deny,
}

/// Where a rule applies from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Any,
    /// The local networks of the machine, as they are when the rules are loaded.
    Lan,
    Nets(Vec<Cidr>),
}

impl Source {
    fn parse(text: &str) -> Result<Self, String> {
        match text.trim() {
            "any" => Ok(Self::Any),
            "lan" => Ok(Self::Lan),
            other => {
                let nets = net::words(other).map(Cidr::parse).collect::<Result<Vec<_>, _>>()?;
                if nets.is_empty() || nets.len() > MAX_SOURCES {
                    return Err(format!("the source is any, lan, or 1 to {MAX_SOURCES} networks"));
                }
                Ok(Self::Nets(net::tidy(&nets)))
            }
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Any => "any".to_owned(),
            Self::Lan => "lan".to_owned(),
            Self::Nets(nets) => net::list(nets),
        }
    }
}

/// A rule as people write it, and as it is kept.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// Its number (0: a new one).
    #[serde(default)]
    pub id: u32,
    /// A service of [`SERVICES`], or empty when `ports` says it.
    #[serde(default)]
    pub service: String,
    /// `8080/tcp, 6000-6010/udp`.
    #[serde(default)]
    pub ports: String,
    /// `any`, `lan`, or networks.
    pub source: String,
    #[serde(default)]
    pub action: Action,
    /// A note for people; it goes nowhere else.
    #[serde(default)]
    pub label: String,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

impl Rule {
    /// The rule with every word checked and written the usual way.
    ///
    /// # Errors
    /// What is wrong with it, in words.
    pub fn checked(&self) -> Result<Self, String> {
        let label = self.label.trim();
        if label.chars().any(char::is_control) || label.chars().count() > 60 {
            return Err("the note is one line of 60 characters at most".to_owned());
        }
        let ports = net::parse_ports(&self.ports)?;
        match (self.service.as_str(), ports.is_empty()) {
            ("", true) => return Err("a service or ports are needed".to_owned()),
            ("", false) => {}
            (_, false) => return Err("a service or ports, not both".to_owned()),
            (id, true) if SERVICES.iter().any(|s| s.id == id) => {}
            (id, true) => return Err(format!("{id:?} is not a service of the firewall")),
        }
        Ok(Self {
            ports: net::list(&ports),
            source: Source::parse(&self.source)?.text(),
            label: label.to_owned(),
            ..self.clone()
        })
    }
}

/// A service with a name of its own in the rules.
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    /// Its ports; empty when they are those the machine is set to.
    pub ports: &'static str,
}

/// What a rule can name instead of ports.
pub const SERVICES: &[Preset] = &[
    Preset { id: "web", label: "Feroxd (web interface, WebDAV)", ports: "" },
    Preset { id: "ssh", label: "SSH, SFTP", ports: "" },
    Preset { id: "smb", label: "SMB", ports: "445/tcp, 139/tcp, 137-138/udp" },
    Preset { id: "nfs", label: "NFS", ports: "2049/tcp, 2049/udp, 111/tcp, 111/udp" },
    Preset { id: "webdav", label: "WebDAV (shares with their own port)", ports: "" },
    Preset { id: "dlna", label: "DLNA", ports: "8200/tcp, 1900/udp" },
    Preset { id: "mdns", label: "mDNS (NAME.local)", ports: "5353/udp" },
    Preset { id: "wsd", label: "WS-Discovery (Windows network)", ports: "3702/udp, 5357/tcp" },
    Preset { id: "ftp", label: "FTP, FTPS", ports: "21/tcp, 990/tcp" },
    Preset { id: "s3", label: "S3", ports: "9000/tcp" },
    Preset { id: "rsync", label: "rsync", ports: "873/tcp" },
    Preset { id: "iscsi", label: "iSCSI", ports: "3260/tcp" },
    Preset { id: "http", label: "HTTP, HTTPS", ports: "80/tcp, 443/tcp" },
    Preset { id: "wireguard", label: "WireGuard", ports: "" },
];

/// The rules and the settings that go with them.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Config {
    pub refuse: Refuse,
    /// Minutes an address that tries too many passwords is refused; 0: never.
    pub ban_minutes: u32,
    /// In order: the first that applies decides.
    pub rules: Vec<Rule>,
}

impl Default for Config {
    /// What the local network uses, so that turning the firewall on cuts nobody there.
    fn default() -> Self {
        let rules = ["smb", "nfs", "webdav", "dlna", "mdns", "wsd"]
            .iter()
            .zip(1..)
            .map(|(service, id)| Rule {
                id,
                service: (*service).to_owned(),
                source: "lan".to_owned(),
                enabled: true,
                ..Rule::default()
            })
            .collect();
        Self { refuse: Refuse::Drop, ban_minutes: 0, rules }
    }
}

impl Config {
    fn write(&self) -> String {
        let mut out = format!(
            "refuse\t{}\nban\t{}\n",
            if self.refuse == Refuse::Drop { "drop" } else { "reject" },
            self.ban_minutes
        );
        for r in &self.rules {
            out.push_str(&format!(
                "rule\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                r.id,
                u8::from(r.enabled),
                if r.action == Action::Allow { "allow" } else { "deny" },
                r.service,
                r.ports,
                r.source,
                r.label
            ));
        }
        out
    }

    /// Reads what [`Config::write`] wrote.
    ///
    /// # Errors
    /// At the first line that is not right: rules are never half understood.
    fn read(text: &str) -> Result<Self, String> {
        let mut config = Self { rules: Vec::new(), ..Self::default() };
        for line in text.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            match f[..] {
                ["refuse", "drop"] => config.refuse = Refuse::Drop,
                ["refuse", "reject"] => config.refuse = Refuse::Reject,
                ["ban", minutes] => config.ban_minutes = minutes.parse().map_err(|_| format!("ban {minutes:?}"))?,
                ["rule", id, enabled, action, service, ports, source, label] => {
                    let rule = Rule {
                        id: id.parse().map_err(|_| format!("rule {id:?}"))?,
                        enabled: enabled == "1",
                        action: match action {
                            "allow" => Action::Allow,
                            "deny" => Action::Deny,
                            _ => return Err(format!("rule {id}: {action:?}")),
                        },
                        service: service.to_owned(),
                        ports: ports.to_owned(),
                        source: source.to_owned(),
                        label: label.to_owned(),
                    };
                    config.rules.push(rule.checked().map_err(|e| format!("rule {id}: {e}"))?);
                }
                _ => return Err(format!("line {line:?}")),
            }
        }
        Ok(config)
    }

    /// Adds a rule at the end, or replaces the one of the same number. Gives its number.
    ///
    /// # Errors
    /// If the rule is not right, there are too many, or its number is unknown.
    pub fn put(&mut self, rule: &Rule) -> Result<u32, String> {
        let mut rule = rule.checked()?;
        if rule.id == 0 {
            if self.rules.len() >= MAX_RULES {
                return Err(format!("{MAX_RULES} rules at most"));
            }
            rule.id = self.rules.iter().map(|r| r.id).max().unwrap_or(0).saturating_add(1);
            self.rules.push(rule.clone());
        } else {
            *self.find(rule.id)? = rule.clone();
        }
        Ok(rule.id)
    }

    fn find(&mut self, id: u32) -> Result<&mut Rule, String> {
        self.rules.iter_mut().find(|r| r.id == id).ok_or_else(|| format!("there is no rule {id}"))
    }

    /// Turns a rule on or off.
    ///
    /// # Errors
    /// If there is no such rule.
    pub fn enable(&mut self, id: u32, on: bool) -> Result<(), String> {
        self.find(id)?.enabled = on;
        Ok(())
    }

    /// Removes a rule.
    ///
    /// # Errors
    /// If there is no such rule.
    pub fn remove(&mut self, id: u32) -> Result<(), String> {
        self.find(id)?;
        self.rules.retain(|r| r.id != id);
        Ok(())
    }

    /// Moves a rule one place up or down (nothing happens at the end of the list).
    ///
    /// # Errors
    /// If there is no such rule.
    pub fn shift(&mut self, id: u32, up: bool) -> Result<(), String> {
        let at = self.rules.iter().position(|r| r.id == id).ok_or_else(|| format!("there is no rule {id}"))?;
        let to = if up { at.saturating_sub(1) } else { (at + 1).min(self.rules.len() - 1) };
        self.rules.swap(at, to);
        Ok(())
    }

    /// Changes the settings.
    ///
    /// # Errors
    /// If the ban is longer than a week.
    pub fn set(&mut self, refuse: Refuse, ban_minutes: u32) -> Result<(), String> {
        if ban_minutes > 7 * 24 * 60 {
            return Err("an address is refused for a week (10080 minutes) at most".to_owned());
        }
        self.refuse = refuse;
        self.ban_minutes = ban_minutes;
        Ok(())
    }
}

// ------------------------------------------------------------------------------------- what a backend is given

/// Whether what matches comes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Accept,
    /// Refused as [`Filter::refuse`] says.
    Refuse,
}

/// A rule with nothing left to look up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub ports: Vec<Ports>,
    /// `None`: from anywhere.
    pub from: Option<Vec<Cidr>>,
    pub verdict: Verdict,
}

/// What may come in. What no rule accepts is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    pub refuse: Refuse,
    pub rules: Vec<Resolved>,
}

/// What the clients of the VPN send further than this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Routing {
    pub interface: String,
    pub subnet: Cidr,
    /// Some of it goes through; else none does, even on a machine that routes for other reasons (Docker).
    pub open: bool,
    pub lan: Vec<Cidr>,
    /// Clients kept to the local networks.
    pub lan_only: Vec<Ipv4Addr>,
    /// Clients kept to this machine.
    pub nowhere: Vec<Ipv4Addr>,
}

/// Everything Feroxd asks of the packet filter.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    pub filter: Option<Filter>,
    pub routing: Option<Routing>,
}

/// The packet filter of a system.
pub trait Backend: Sync {
    /// The program that drives it.
    fn program(&self) -> &'static str;
    /// What to install to have it.
    fn package(&self) -> &'static str;
    /// Can it route the clients of the VPN?
    fn routes(&self) -> bool;
    /// The plan in its language.
    fn text(&self, plan: &Plan) -> String;
    /// Replaces the rules of Feroxd by this text, all at once or not at all.
    fn load(&self, runner: &dyn Runner, text: &str) -> Result<(), String>;
    /// Are rules of Feroxd loaded?
    fn loaded(&self, runner: &dyn Runner) -> bool;
    /// Takes the rules of Feroxd out.
    fn clear(&self, runner: &dyn Runner) -> Result<(), String>;
    fn ban(&self, runner: &dyn Runner, ip: IpAddr, seconds: u32) -> Result<(), String>;
    fn unban(&self, runner: &dyn Runner, ip: IpAddr) -> Result<(), String>;
    fn banned(&self, runner: &dyn Runner) -> Vec<IpAddr>;
}

/// The packet filter of this system.
#[must_use]
pub fn backend() -> &'static dyn Backend {
    if cfg!(any(target_os = "freebsd", target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly")) {
        &pf::Pf
    } else {
        &nft::Nft
    }
}

fn checked(program: &str, result: io::Result<Output>) -> Result<Output, String> {
    match result {
        Ok(out) if out.success() => Ok(out),
        Ok(out) => Err(format!("{program}: {}", out.explanation())),
        Err(e) => Err(format!("{program}: {e}")),
    }
}

/// What the rules are resolved with: the ports and the networks of the machine now.
#[derive(Debug, Clone, Default)]
pub struct Env {
    pub web: Vec<u16>,
    pub webdav: Vec<u16>,
    pub ssh: Vec<u16>,
    /// The ports of FTP the machine is set to, those of its transfers included (`None`: the usual ones).
    pub ftp: Option<(u16, (u16, u16))>,
    /// The port of S3 the machine is set to (`None`: the usual one).
    pub s3: Option<u16>,
    pub lan: Vec<Cidr>,
    /// The port of the VPN, when it is on.
    pub vpn: Option<u16>,
    pub routing: Option<Routing>,
}

impl Env {
    /// The ports of a service.
    #[must_use]
    pub fn ports(&self, service: &str) -> Vec<Ports> {
        let tcp = |ports: &[u16]| ports.iter().map(|p| Ports::one(Proto::Tcp, *p)).collect();
        match service {
            "web" => tcp(&self.web),
            "webdav" => tcp(&self.webdav),
            "ssh" => tcp(&self.ssh),
            // the transfers come on ports of their own, which an encrypted connection hides from connection tracking
            "ftp" if self.ftp.is_some() => self.ftp.map_or_else(Vec::new, |(port, (first, last))| {
                net::parse_ports(&format!("{port}/tcp, 990/tcp, {first}-{last}/tcp")).unwrap_or_default()
            }),
            "s3" if self.s3.is_some() => tcp(&self.s3.into_iter().collect::<Vec<_>>()),
            "wireguard" => self.vpn.iter().map(|p| Ports::one(Proto::Udp, *p)).collect(),
            id => SERVICES
                .iter()
                .find(|s| s.id == id)
                .and_then(|s| net::parse_ports(s.ports).ok())
                .unwrap_or_default(),
        }
    }

    /// What is always open: the web interface and SSH to the private networks. Rules come after it.
    #[must_use]
    pub fn guard(&self) -> Resolved {
        let mut from = net::private_ranges();
        from.extend(&self.lan);
        Resolved {
            ports: [self.ports("web"), self.ports("ssh")].concat(),
            from: Some(net::tidy(&from)),
            verdict: Verdict::Accept,
        }
    }

    /// The rules of a configuration with nothing left to look up.
    #[must_use]
    pub fn resolve(&self, config: &Config) -> Filter {
        let mut rules = vec![self.guard()];
        for rule in config.rules.iter().filter(|r| r.enabled) {
            let (Ok(ports), Ok(source)) = (net::parse_ports(&rule.ports), Source::parse(&rule.source)) else {
                continue;
            };
            rules.push(Resolved {
                ports: if rule.service.is_empty() { ports } else { self.ports(&rule.service) },
                from: match source {
                    Source::Any => None,
                    // the addresses cannot be read: every private network, rather than nobody
                    Source::Lan if self.lan.is_empty() => Some(net::private_ranges()),
                    Source::Lan => Some(self.lan.clone()),
                    Source::Nets(nets) => Some(nets),
                },
                verdict: if rule.action == Action::Allow { Verdict::Accept } else { Verdict::Refuse },
            });
        }
        // the VPN was turned on to be reached; a rule above may still refuse somebody
        if self.vpn.is_some() {
            rules.push(Resolved { ports: self.ports("wireguard"), from: None, verdict: Verdict::Accept });
        }
        Filter { refuse: config.refuse, rules }
    }
}

/// The ports OpenSSH listens on, from the text of its configuration.
fn ssh_ports(text: &str) -> Vec<u16> {
    text.lines()
        .filter_map(|line| {
            let mut w = line.split(|c: char| c.is_whitespace() || c == '=').filter(|w| !w.is_empty());
            let key = w.next()?.to_ascii_lowercase();
            let value = w.next()?;
            match key.as_str() {
                "port" => value.parse().ok(),
                // `ListenAddress 0.0.0.0:2222`, `[::]:2222`; an IPv6 address alone has no port
                "listenaddress" if value.contains("]:") || value.matches(':').count() == 1 => {
                    value.rsplit(':').next()?.parse().ok()
                }
                _ => None,
            }
        })
        .collect()
}

fn ssh_ports_of_the_machine() -> Vec<u16> {
    let mut text = fs::read_to_string(crate::sftp::MAIN_CONFIG).unwrap_or_default();
    for entry in fs::read_dir("/etc/ssh/sshd_config.d").into_iter().flatten().flatten() {
        if entry.path().extension().is_some_and(|e| e == "conf") {
            text.push('\n');
            text.push_str(&fs::read_to_string(entry.path()).unwrap_or_default());
        }
    }
    let mut ports = ssh_ports(&text);
    // always, too: a machine without OpenSSH has nothing there, and one started by a socket may not say its port
    ports.push(22);
    ports.sort_unstable();
    ports.dedup();
    ports
}

// ------------------------------------------------------------------------------------------------- the engine

/// Rules that were loaded and wait to be confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub id: String,
    /// When they were loaded (milliseconds since 1970).
    pub since: i64,
    /// Seconds to confirm them.
    pub window: u32,
    pub config: Config,
}

impl Pending {
    /// Seconds left before the rules in force before come back.
    #[must_use]
    pub fn seconds_left(&self, now_ms: i64) -> u32 {
        let gone = u32::try_from((now_ms - self.since).max(0) / 1000).unwrap_or(u32::MAX);
        self.window.saturating_sub(gone)
    }

    fn write(&self) -> String {
        format!("pending\t{}\t{}\t{}\n{}", self.id, self.since, self.window, self.config.write())
    }

    fn read(text: &str) -> Option<Self> {
        let (head, rest) = text.split_once('\n')?;
        let mut f = head.split('\t').skip(1);
        Some(Self {
            id: f.next()?.to_owned(),
            since: f.next()?.parse().ok()?,
            window: f.next()?.parse().ok()?,
            config: Config::read(rest).ok()?,
        })
    }
}

/// Milliseconds since 1970.
#[must_use]
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

/// One change at a time in this process.
static TURN: Mutex<()> = Mutex::new(());

fn turn() -> MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The firewall of the machine.
pub struct Firewall<'a> {
    runner: &'a dyn Runner,
    state_dir: &'a Path,
    config_path: &'a Path,
    /// The ports the running service listens on, when it is the one asking (the file may say others since).
    listening: Vec<u16>,
}

impl<'a> Firewall<'a> {
    #[must_use]
    pub fn new(runner: &'a dyn Runner, state_dir: &'a Path, config_path: &'a Path) -> Self {
        Self { runner, state_dir, config_path, listening: Vec::new() }
    }

    /// The firewall as the running service sees it.
    #[must_use]
    pub fn of(state: &'a crate::api::AppState) -> Self {
        let port = |a: &str| a.parse::<std::net::SocketAddr>().ok().map(|a| a.port());
        Self {
            listening: [port(&state.settings.bind), port(&state.settings.https_bind)].into_iter().flatten().collect(),
            ..Self::new(state.runner.as_ref(), &state.state_dir, state.config_path())
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.state_dir.join(name)
    }

    /// The text that is loaded, kept to be looked at and to be loaded by the system before Feroxd starts.
    fn text_file(&self) -> PathBuf {
        if self.runner.is_real() {
            self.config_path.with_file_name("firewall.nft")
        } else {
            self.file("firewall.nft")
        }
    }

    /// Is the program of the packet filter here?
    #[must_use]
    pub fn available(&self) -> bool {
        crate::services::has_program(self.runner, backend().program())
    }

    fn need(&self) -> Result<(), String> {
        if self.available() {
            Ok(())
        } else {
            Err(format!("{} is not installed (Settings, or the package {})", backend().program(), backend().package()))
        }
    }

    fn read(&self, name: &str) -> Result<Option<String>, String> {
        match fs::read_to_string(self.file(name)) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", self.file(name).display())),
        }
    }

    fn store(&self, name: &str, text: &str) -> Result<(), String> {
        crate::fsutil::write_private(&self.file(name), text).map_err(|e| format!("{}: {e}", self.file(name).display()))
    }

    /// Takes a file away. `false`: somebody else did it before.
    fn take(&self, name: &str) -> bool {
        fs::remove_file(self.file(name)).is_ok()
    }

    /// The rules as they are being written.
    ///
    /// # Errors
    /// If the file cannot be understood.
    pub fn config(&self) -> Result<Config, String> {
        match self.read("firewall")? {
            Some(text) => Config::read(&text).map_err(|e| format!("{}: {e}", self.file("firewall").display())),
            None => Ok(Config::default()),
        }
    }

    /// Changes the rules being written. Nothing is loaded before [`Firewall::apply`].
    ///
    /// # Errors
    /// What `change` says, or if the file cannot be written.
    pub fn edit<T>(&self, change: impl FnOnce(&mut Config) -> Result<T, String>) -> Result<T, String> {
        let _turn = turn();
        let mut config = self.config()?;
        let done = change(&mut config)?;
        self.store("firewall", &config.write())?;
        Ok(done)
    }

    /// The rules in force; none when the firewall is off.
    ///
    /// # Errors
    /// If the file cannot be understood.
    pub fn active(&self) -> Result<Option<Config>, String> {
        self.read("firewall-active")?
            .map(|text| Config::read(&text).map_err(|e| format!("{}: {e}", self.file("firewall-active").display())))
            .transpose()
    }

    /// The rules that wait to be confirmed.
    #[must_use]
    pub fn pending(&self) -> Option<Pending> {
        Pending::read(&self.read("firewall-pending").ok()??)
    }

    /// The ports and the networks of the machine now.
    #[must_use]
    pub fn env(&self) -> Env {
        let config = crate::config::Config::load(self.config_path).unwrap_or_default();
        let mut web: Vec<u16> = [config.bind_addr(), config.https_addr()].into_iter().flatten().map(|a| a.port()).collect();
        web.extend(&self.listening);
        web.sort_unstable();
        web.dedup();
        let shares = crate::shares::ShareFile::new(crate::shares::ShareFile::beside(self.config_path)).all().unwrap_or_default();
        let mut lan = net::lan_of(&net::interfaces(self.runner));
        let vpn = crate::wireguard::Vpn::new(self.runner, self.state_dir, self.config_path).state().unwrap_or_default();
        if vpn.server.enabled {
            // its clients are part of the local network, whether its interface is up yet or not
            lan.push(vpn.server.subnet);
            lan = net::tidy(&lan);
        }
        Env {
            web,
            webdav: shares.iter().filter_map(crate::shares::ShareDef::own_webdav_port).collect(),
            ssh: ssh_ports_of_the_machine(),
            ftp: config.ftp_addr().ok().zip(config.ftp_ports().ok()).map(|(a, range)| (a.port(), range)),
            s3: config.s3_addr().ok().flatten().map(|a| a.port()),
            routing: vpn.routing(&lan).filter(|r| backend().routes() && (r.open || self.available())),
            vpn: vpn.server.enabled.then_some(vpn.server.port),
            lan,
        }
    }

    fn plan(&self, config: Option<&Config>) -> Plan {
        let env = self.env();
        Plan { filter: config.map(|c| env.resolve(c)), routing: env.routing }
    }

    /// The text of the rules being written, as they would be loaded.
    ///
    /// # Errors
    /// If the rules cannot be read.
    pub fn preview(&self) -> Result<String, String> {
        Ok(backend().text(&self.plan(Some(&self.config()?))))
    }

    /// Loads the rules in force again if something they depend on changed (the addresses of the machine, a port, the
    /// VPN), or if they are not there any more. Rules waiting to be confirmed are left alone.
    ///
    /// # Errors
    /// If they cannot be read or loaded.
    pub fn refresh(&self) -> Result<(), String> {
        let _turn = turn();
        if self.pending().is_some() {
            return Ok(());
        }
        self.settle(false)
    }

    /// Makes the packet filter hold what is in force.
    fn settle(&self, always: bool) -> Result<(), String> {
        let plan = self.plan(self.active()?.as_ref());
        let file = self.text_file();
        let last = fs::read_to_string(&file).ok();
        if plan == Plan::default() {
            // nothing of ours was ever loaded: the packet filter is not even asked
            if (always || last.is_some()) && self.available() && backend().loaded(self.runner) {
                backend().clear(self.runner)?;
            }
            let _ = fs::remove_file(&file);
            return Ok(());
        }
        self.need()?;
        let text = backend().text(&plan);
        if !always && last.as_deref() == Some(&text) && backend().loaded(self.runner) {
            return Ok(());
        }
        backend().load(self.runner, &text)?;
        crate::fsutil::write_private(&file, &text).map_err(|e| format!("{}: {e}", file.display()))
    }

    /// Loads the rules being written, for `window` seconds: unless [`Firewall::confirm`] is called, the service brings
    /// back what was in force.
    ///
    /// # Errors
    /// If other rules wait already, or these cannot be loaded (nothing changed then).
    pub fn apply(&self, window: u32) -> Result<Pending, String> {
        if !(15..=600).contains(&window) {
            return Err("between 15 and 600 seconds are given to confirm".to_owned());
        }
        let _turn = turn();
        self.need()?;
        if self.pending().is_some() {
            return Err("rules are already waiting to be confirmed".to_owned());
        }
        let mut id = [0_u8; 8];
        crate::random::fill(&mut id)?;
        let mut pending = Pending {
            id: id.iter().map(|b| format!("{b:02x}")).collect(),
            since: now_ms(),
            window,
            config: self.config()?,
        };
        let text = backend().text(&self.plan(Some(&pending.config)));
        // written first: whatever happens from here, the service finds it and goes back
        self.store("firewall-pending", &pending.write())?;
        if let Err(e) = backend().load(self.runner, &text) {
            self.take("firewall-pending");
            return Err(e);
        }
        pending.since = now_ms();
        self.store("firewall-pending", &pending.write())?;
        Ok(pending)
    }

    /// Keeps the rules that wait: they are in force from now on.
    ///
    /// # Errors
    /// If nothing waits under this number, or the files cannot be written.
    pub fn confirm(&self, id: &str) -> Result<(), String> {
        let _turn = turn();
        let gone = || "nothing waits to be confirmed: the rules in force before are back".to_owned();
        let pending = self.pending().filter(|p| p.id == id).ok_or_else(gone)?;
        // the service may be going back at this very moment: whoever takes the file away decides
        if !self.take("firewall-pending") {
            return Err(gone());
        }
        self.store("firewall-active", &pending.config.write())?;
        self.settle(true)
    }

    /// Brings back what was in force, without waiting for the end of the delay.
    ///
    /// # Errors
    /// If nothing waits, or the rules cannot be loaded.
    pub fn revert(&self) -> Result<(), String> {
        let _turn = turn();
        if !self.take("firewall-pending") {
            return Err("nothing waits to be confirmed".to_owned());
        }
        // rather no rules than rules that may shut the administrator out
        self.settle(true).inspect_err(|_| {
            let _ = backend().clear(self.runner);
        })
    }

    /// At the start of the service: what was in force is loaded whatever the packet filter holds now (the service may
    /// have stopped between two steps). Tells whether rules were waiting, which are forgotten.
    fn restart(&self) -> (bool, Result<(), String>) {
        let _turn = turn();
        let waiting = self.take("firewall-pending");
        (waiting, self.settle(true))
    }

    /// Puts the rules being written in force at once, without a way back.
    ///
    /// # Errors
    /// If they cannot be loaded.
    pub fn apply_now(&self) -> Result<(), String> {
        let _turn = turn();
        self.need()?;
        let config = self.config()?;
        backend().load(self.runner, &backend().text(&self.plan(Some(&config))))?;
        self.store("firewall-active", &config.write())?;
        self.take("firewall-pending");
        self.settle(true)
    }

    /// Turns the firewall off. The rules being written are kept.
    ///
    /// # Errors
    /// If the rules cannot be taken out.
    pub fn off(&self) -> Result<(), String> {
        let _turn = turn();
        self.take("firewall-pending");
        self.take("firewall-active");
        self.settle(true)
    }

    /// Is something of Feroxd in the packet filter, or about to be?
    #[must_use]
    pub fn in_use(&self) -> bool {
        self.pending().is_some() || self.file("firewall-active").exists() || self.text_file().exists()
    }

    /// The addresses refused for having tried too many passwords.
    #[must_use]
    pub fn banned(&self) -> Vec<IpAddr> {
        match self.active() {
            Ok(Some(c)) if c.ban_minutes > 0 => backend().banned(self.runner),
            _ => Vec::new(),
        }
    }

    /// Lets an address come back.
    ///
    /// # Errors
    /// If it is not refused.
    pub fn unban(&self, ip: IpAddr) -> Result<(), String> {
        backend().unban(self.runner, ip)
    }

    /// Refuses an address that tried too many passwords, if the settings say so. The private networks never are: that
    /// would shut the administrator out for a few typing mistakes.
    ///
    /// # Errors
    /// If the packet filter refuses.
    pub fn offender(&self, ip: IpAddr) -> Result<Option<u32>, String> {
        let minutes = self.active()?.map_or(0, |c| c.ban_minutes);
        if minutes == 0 || net::is_private(ip) {
            return Ok(None);
        }
        backend().ban(self.runner, ip, minutes * 60)?;
        Ok(Some(minutes))
    }
}

/// Tells the firewall that an address used all its attempts to log in, apart: the answer does not wait for it.
pub fn too_many_attempts(state: &crate::api::Shared, ip: IpAddr) {
    static LAST: Mutex<Vec<(IpAddr, Instant)>> = Mutex::new(Vec::new());
    if net::is_private(ip) {
        return;
    }
    {
        // a refusal is not repeated for each request of a machine that insists (behind a proxy they still arrive)
        let mut last = LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        last.retain(|(_, at)| at.elapsed() < Duration::from_secs(60));
        if last.len() >= 256 || last.iter().any(|(a, _)| *a == ip) {
            return;
        }
        last.push((ip, Instant::now()));
    }
    let state = state.clone();
    tokio::task::spawn_blocking(move || match Firewall::of(&state).offender(ip) {
        Ok(Some(minutes)) => state.journal.warn("firewall", &format!("{ip} is refused for {minutes} min: too many wrong passwords")),
        Ok(None) => {}
        Err(e) => state.journal.warn("firewall", &format!("{ip} could not be refused: {e}")),
    });
}

/// Loads the rules in force when the service starts. Rules nobody confirmed before it stopped are forgotten.
pub fn start(state: &crate::api::AppState) {
    let firewall = Firewall::of(state);
    let (waiting, done) = firewall.restart();
    match done {
        Ok(()) if waiting => state.journal.warn("firewall", "rules nobody confirmed were dropped: those in force before are back"),
        Ok(()) => {}
        Err(e) => state.journal.error("firewall", &format!("the rules could not be loaded: {e}")),
    }
}

/// What [`watch`] remembers between two looks: the rules that wait, and when it first saw them. The clock of the
/// machine may jump (a NAS often gets the time from the network after it started); this one does not.
pub type Seen = Option<(String, Instant)>;

/// Looks whether rules waited too long, and brings back those in force before. `true` when it did.
///
/// # Errors
/// If the rules cannot be brought back (none are left then).
pub fn watch(firewall: &Firewall, seen: &mut Seen, now: Instant) -> Result<bool, String> {
    if !firewall.file("firewall-pending").exists() {
        *seen = None;
        return Ok(false);
    }
    let window = match firewall.pending() {
        Some(p) => {
            if seen.as_ref().is_none_or(|(id, _)| *id != p.id) {
                *seen = Some((p.id.clone(), now));
            }
            Duration::from_secs(u64::from(p.window))
        }
        // a file that cannot be read cannot be confirmed either
        None => Duration::ZERO,
    };
    if seen.as_ref().is_some_and(|(_, since)| now.duration_since(*since) < window) {
        return Ok(false);
    }
    *seen = None;
    if !firewall.file("firewall-pending").exists() {
        return Ok(false); // confirmed meanwhile
    }
    firewall.revert().map(|()| true)
}

#[cfg(test)]
mod tests;
