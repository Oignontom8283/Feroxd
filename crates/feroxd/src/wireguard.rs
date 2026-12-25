//! A WireGuard VPN server: the clients (phones, laptops) reach this machine, and its network if they are let to, from
//! anywhere. Feroxd keeps the server and its clients in a private file of the state folder, writes the configuration of
//! the interface [`INTERFACE`] from it, and has the tools of WireGuard (`wg`, `wg-quick`) do the rest.
//!
//! The private key of a client is made here, shown once in its configuration, and never kept. Keys only travel through
//! the standard input and output of `wg`, never in the arguments of a command, which every user of the machine can read.
//!
//! What depends on the system is in [`System`]; the rest is the same everywhere.

use crate::firewall::net::{self, Cidr};
use crate::firewall::{self, Firewall, Routing};
use feroxd_sys::exec::{Output, Runner};
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// The network interface of the VPN.
pub const INTERFACE: &str = "feroxd0";
const MAX_PEERS: usize = 200;
const SHORT: Duration = Duration::from_secs(15);
const LONG: Duration = Duration::from_secs(60);

type Command = (&'static str, &'static [&'static str]);

/// How a system runs a WireGuard interface.
struct System {
    /// Where `wg-quick` looks for the configuration.
    config: &'static str,
    /// Starts the interface, now and with the machine.
    start: Command,
    restart: Command,
    stop: Command,
    /// Lets packets go from an interface to another.
    forward: Command,
}

#[cfg(not(any(target_os = "freebsd", target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly")))]
const SYSTEM: System = System {
    config: "/etc/wireguard/feroxd0.conf",
    start: ("systemctl", &["enable", "--now", "wg-quick@feroxd0"]),
    restart: ("systemctl", &["restart", "wg-quick@feroxd0"]),
    stop: ("systemctl", &["disable", "--now", "wg-quick@feroxd0"]),
    forward: ("sysctl", &["-w", "net.ipv4.ip_forward=1"]),
};

/// Never run on a real BSD yet: `wg-quick` exists there, but starting with the machine is left to the administrator.
#[cfg(any(target_os = "freebsd", target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly"))]
const SYSTEM: System = System {
    config: "/usr/local/etc/wireguard/feroxd0.conf",
    start: ("wg-quick", &["up", "feroxd0"]),
    restart: ("wg-quick", &["up", "feroxd0"]),
    stop: ("wg-quick", &["down", "feroxd0"]),
    forward: ("sysctl", &["net.inet.ip.forwarding=1"]),
};

/// Where a client may go through the VPN.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// This machine only.
    Nas,
    /// This machine and its local networks.
    Lan,
    /// Everywhere: all the traffic of the client goes through the VPN.
    Full,
}

impl Scope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Nas => "nas",
            Self::Lan => "lan",
            Self::Full => "full",
        }
    }
}

/// The server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub enabled: bool,
    pub port: u16,
    pub subnet: Cidr,
    /// The name or address the clients connect to, with or without a port. Empty: the name of the machine.
    pub endpoint: String,
    /// The DNS server given to the clients. Empty: they keep theirs.
    pub dns: String,
    /// Clients may go further than this machine (with its firewall doing the address translation).
    pub route: bool,
    private: String,
    pub public: String,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 51820,
            subnet: Cidr { addr: IpAddr::V4(Ipv4Addr::new(10, 88, 0, 0)), prefix: 24 },
            endpoint: String::new(),
            dns: String::new(),
            route: false,
            private: String::new(),
            public: String::new(),
        }
    }
}

impl Server {
    /// The address of this machine in the VPN: the first of the network.
    #[must_use]
    pub fn address(&self) -> Ipv4Addr {
        self.host(1)
    }

    fn host(&self, n: u32) -> Ipv4Addr {
        match self.subnet.addr {
            IpAddr::V4(a) => Ipv4Addr::from(u32::from(a).saturating_add(n)),
            IpAddr::V6(_) => Ipv4Addr::UNSPECIFIED,
        }
    }
}

/// A client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    /// `a-z`, `0-9` and `-`.
    pub name: String,
    /// Whose it is, for people.
    pub account: String,
    pub scope: Scope,
    pub address: Ipv4Addr,
    pub public: String,
    preshared: String,
    pub enabled: bool,
}

/// The server and its clients.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct State {
    pub server: Server,
    pub peers: Vec<Peer>,
}

/// A key as `wg` writes it: 32 bytes in base64.
fn is_key(text: &str) -> bool {
    text.len() == 44
        && text.ends_with('=')
        && text[..43].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

fn check_name(name: &str) -> Result<(), String> {
    let ok = (1..=32).contains(&name.len())
        && !name.starts_with('-')
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok { Ok(()) } else { Err("the name is 1 to 32 characters: a-z, 0-9 and -".to_owned()) }
}

fn is_host(text: &str) -> bool {
    (1..=253).contains(&text.len())
        && !text.starts_with(['-', '.'])
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

/// `name`, `name:port`, an IPv4 or an IPv6 address, as the configuration of a client writes it.
fn endpoint_of(text: &str, port: u16) -> Result<String, String> {
    let bad = || format!("{text:?} is not a name or an address (nas.example.org, 203.0.113.5:51820)");
    if let Ok(v6) = text.parse::<Ipv6Addr>() {
        return Ok(format!("[{v6}]:{port}"));
    }
    let (host, port) = match text.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(bad)?),
        None => (text, port),
    };
    let v6 = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).is_some_and(|h| h.parse::<Ipv6Addr>().is_ok());
    if v6 || is_host(host) { Ok(format!("{host}:{port}")) } else { Err(bad()) }
}

impl State {
    fn write(&self) -> String {
        let s = &self.server;
        let mut out = format!(
            "enabled\t{}\nport\t{}\nsubnet\t{}\nendpoint\t{}\ndns\t{}\nroute\t{}\nprivate\t{}\npublic\t{}\n",
            u8::from(s.enabled), s.port, s.subnet, s.endpoint, s.dns, u8::from(s.route), s.private, s.public
        );
        for p in &self.peers {
            out.push_str(&format!(
                "peer\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                p.name, p.account, p.scope.as_str(), p.address, p.public, p.preshared, u8::from(p.enabled)
            ));
        }
        out
    }

    fn read(text: &str) -> Result<Self, String> {
        let mut state = Self::default();
        let s = &mut state.server;
        for (n, line) in text.lines().enumerate() {
            // the line may hold a key: it is not repeated in the message
            let bad = || format!("line {} is not understood", n + 1);
            let f: Vec<&str> = line.split('\t').collect();
            match f[..] {
                ["enabled", v] => s.enabled = v == "1",
                ["port", v] => s.port = v.parse().map_err(|_| bad())?,
                ["subnet", v] => s.subnet = Cidr::parse(v)?,
                ["endpoint", v] => s.endpoint = v.to_owned(),
                ["dns", v] => s.dns = v.to_owned(),
                ["route", v] => s.route = v == "1",
                ["private", v] => s.private = v.to_owned(),
                ["public", v] => s.public = v.to_owned(),
                ["peer", name, account, scope, address, public, preshared, enabled] => state.peers.push(Peer {
                    name: name.to_owned(),
                    account: account.to_owned(),
                    scope: match scope {
                        "nas" => Scope::Nas,
                        "lan" => Scope::Lan,
                        "full" => Scope::Full,
                        _ => return Err(bad()),
                    },
                    address: address.parse().map_err(|_| bad())?,
                    public: public.to_owned(),
                    preshared: preshared.to_owned(),
                    enabled: enabled == "1",
                }),
                _ => return Err(bad()),
            }
        }
        Ok(state)
    }

    /// What `wg` itself understands: without the address, which is a word of `wg-quick`.
    fn interface_text(&self, with_address: bool) -> String {
        let s = &self.server;
        let mut out = String::from("# Written by Feroxd: changes made here are lost.\n[Interface]\n");
        if with_address {
            out.push_str(&format!("Address = {}/{}\n", s.address(), s.subnet.prefix));
        }
        out.push_str(&format!("ListenPort = {}\nPrivateKey = {}\n", s.port, s.private));
        for p in self.peers.iter().filter(|p| p.enabled) {
            out.push_str(&format!(
                "\n[Peer]\n# {}\nPublicKey = {}\nPresharedKey = {}\nAllowedIPs = {}/32\n",
                p.name, p.public, p.preshared, p.address
            ));
        }
        out
    }

    /// The file a client loads. `private` is its key, or a word that says it has it already.
    fn client_text(&self, peer: &Peer, private: &str, hostname: &str, lan: &[Cidr]) -> Result<String, String> {
        let s = &self.server;
        let endpoint = endpoint_of(if s.endpoint.is_empty() { hostname } else { &s.endpoint }, s.port)?;
        let allowed = match peer.scope {
            Scope::Nas => format!("{}/32", s.address()),
            Scope::Lan => net::list(&local(&s.subnet, lan)),
            Scope::Full => "0.0.0.0/0, ::/0".to_owned(),
        };
        let dns = if s.dns.is_empty() { String::new() } else { format!("DNS = {}\n", s.dns) };
        Ok(format!(
            "[Interface]\nPrivateKey = {private}\nAddress = {}/32\n{dns}\n[Peer]\nPublicKey = {}\nPresharedKey = {}\n\
             AllowedIPs = {allowed}\nEndpoint = {endpoint}\nPersistentKeepalive = 25\n",
            peer.address, s.public, peer.preshared
        ))
    }

    /// What the packet filter does with what the clients send further than this machine.
    #[must_use]
    pub fn routing(&self, lan: &[Cidr]) -> Option<Routing> {
        let s = &self.server;
        if !s.enabled {
            return None;
        }
        let of = |scope: Scope| self.peers.iter().filter(|p| p.scope == scope).map(|p| p.address).collect();
        Some(Routing {
            interface: INTERFACE.to_owned(),
            subnet: s.subnet,
            open: s.route,
            lan: local(&s.subnet, lan),
            lan_only: of(Scope::Lan),
            nowhere: of(Scope::Nas),
        })
    }

    fn free_address(&self) -> Result<Ipv4Addr, String> {
        let size = 1_u32 << (32 - u32::from(self.server.subnet.prefix.min(32)));
        (2..size - 1)
            .map(|n| self.server.host(n))
            .find(|a| !self.peers.iter().any(|p| p.address == *a))
            .ok_or_else(|| "the network of the VPN is full".to_owned())
    }
}

/// The VPN and the local IPv4 networks.
fn local(subnet: &Cidr, lan: &[Cidr]) -> Vec<Cidr> {
    let mut nets: Vec<Cidr> = lan.iter().filter(|n| n.is_ipv4() && !n.overlaps(subnet)).copied().collect();
    nets.push(*subnet);
    net::tidy(&nets)
}

/// What can be changed on the server.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub enabled: bool,
    pub port: u16,
    pub subnet: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub dns: String,
    #[serde(default)]
    pub route: bool,
}

impl Change {
    /// The settings as they are, to change some of them.
    #[must_use]
    pub fn from(s: &Server) -> Self {
        Self {
            enabled: s.enabled,
            port: s.port,
            subnet: s.subnet.to_string(),
            endpoint: s.endpoint.clone(),
            dns: s.dns.clone(),
            route: s.route,
        }
    }
}

/// A client that was just made: its file, with its private key, which is not kept.
#[derive(Debug, Clone)]
pub struct Made {
    pub address: Ipv4Addr,
    pub config: String,
}

/// What `wg` says of a client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    pub public: String,
    /// Where it connects from.
    pub endpoint: Option<String>,
    /// The last handshake (seconds since 1970).
    pub handshake: Option<i64>,
    pub received: u64,
    pub sent: u64,
}

/// Reads `wg show feroxd0 dump`. Its first line is the interface, with the private key: it is skipped.
fn parse_dump(text: &str) -> Vec<Live> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let f: Vec<&str> = line.split('\t').collect();
            let [public, _preshared, endpoint, _allowed, handshake, received, sent, ..] = f[..] else {
                return None;
            };
            Some(Live {
                public: public.to_owned(),
                endpoint: (endpoint != "(none)").then(|| endpoint.to_owned()),
                handshake: handshake.parse().ok().filter(|t| *t > 0),
                received: received.parse().ok()?,
                sent: sent.parse().ok()?,
            })
        })
        .collect()
}

static TURN: Mutex<()> = Mutex::new(());

fn turn() -> MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The VPN of the machine.
pub struct Vpn<'a> {
    runner: &'a dyn Runner,
    state_dir: &'a Path,
    config_path: &'a Path,
}

impl<'a> Vpn<'a> {
    #[must_use]
    pub fn new(runner: &'a dyn Runner, state_dir: &'a Path, config_path: &'a Path) -> Self {
        Self { runner, state_dir, config_path }
    }

    fn file(&self) -> PathBuf {
        self.state_dir.join("vpn")
    }

    fn interface_file(&self) -> PathBuf {
        if self.runner.is_real() { PathBuf::from(SYSTEM.config) } else { self.state_dir.join("feroxd0.conf") }
    }

    /// Are the tools of WireGuard here?
    #[must_use]
    pub fn available(&self) -> bool {
        crate::services::has_program(self.runner, "wg")
    }

    fn firewall(&self) -> Firewall<'a> {
        Firewall::new(self.runner, self.state_dir, self.config_path)
    }

    /// Can the clients be let further than this machine here?
    #[must_use]
    pub fn can_route(&self) -> bool {
        firewall::backend().routes() && self.firewall().available()
    }

    /// The server and its clients.
    ///
    /// # Errors
    /// If the file cannot be read or understood.
    pub fn state(&self) -> Result<State, String> {
        let file = self.file();
        match fs::read_to_string(&file) {
            Ok(text) => State::read(&text).map_err(|e| format!("{}: {e}", file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(format!("{}: {e}", file.display())),
        }
    }

    fn store(&self, state: &State) -> Result<(), String> {
        crate::fsutil::write_private(&self.file(), &state.write()).map_err(|e| format!("{}: {e}", self.file().display()))
    }

    fn run(&self, (program, args): (&str, &[&str]), input: Option<&str>, limit: Duration) -> Result<Output, String> {
        match self.runner.run_with_input(program, args, input, limit) {
            Ok(out) if out.success() => Ok(out),
            Ok(out) => Err(format!("{program}: {}", out.explanation())),
            Err(e) => Err(format!("{program}: {e}")),
        }
    }

    fn key(&self, word: &str, input: Option<&str>) -> Result<String, String> {
        let out = self.run(("wg", &[word]), input, SHORT)?;
        let key = out.stdout.trim().to_owned();
        if is_key(&key) { Ok(key) } else { Err(format!("wg {word} did not give a key")) }
    }

    fn pair(&self) -> Result<(String, String), String> {
        let private = self.key("genkey", None)?;
        let public = self.key("pubkey", Some(&format!("{private}\n")))?;
        Ok((private, public))
    }

    fn need(&self) -> Result<(), String> {
        if self.available() {
            Ok(())
        } else {
            Err("wg is not installed (Settings, or the package wireguard-tools)".to_owned())
        }
    }

    /// What the clients are doing. Empty when the interface is down.
    #[must_use]
    pub fn live(&self) -> Option<Vec<Live>> {
        self.run(("wg", &["show", INTERFACE, "dump"]), None, SHORT).ok().map(|o| parse_dump(&o.stdout))
    }

    /// The name of the machine, which clients connect to when no other is set.
    #[must_use]
    pub fn hostname(&self) -> String {
        fs::read_to_string("/proc/sys/kernel/hostname")
            .ok()
            .or_else(|| self.run(("hostname", &[]), None, SHORT).ok().map(|o| o.stdout))
            .map(|h| h.trim().to_owned())
            .filter(|h| is_host(h))
            .unwrap_or_else(|| "feroxd".to_owned())
    }

    /// Changes the server, turns it on or off. Gives what the person should know.
    ///
    /// # Errors
    /// If a setting is not right, or the interface does not follow.
    pub fn set(&self, change: &Change) -> Result<Option<String>, String> {
        let _turn = turn();
        let mut state = self.state()?;
        let before = state.server.clone();
        let subnet = Cidr::parse(change.subnet.trim())?;
        if !subnet.is_ipv4() || !(16..=29).contains(&subnet.prefix) || !net::is_private(subnet.addr) {
            return Err("the network of the VPN is a private one, from /16 to /29 (10.88.0.0/24)".to_owned());
        }
        if change.port == 0 {
            return Err("the port is 1 to 65535".to_owned());
        }
        let endpoint = change.endpoint.trim();
        if !endpoint.is_empty() {
            endpoint_of(endpoint, change.port)?;
        }
        let dns = net::words(&change.dns)
            .map(|w| w.parse::<IpAddr>().map_err(|_| format!("{w:?} is not the address of a DNS server")))
            .collect::<Result<Vec<_>, _>>()?;
        if subnet != before.subnet && !state.peers.is_empty() {
            return Err("the network cannot change while there are clients: their files hold addresses of it".to_owned());
        }
        if change.enabled {
            self.need()?;
            if let Some(other) = net::interfaces(self.runner).iter().find(|i| i.name != INTERFACE && i.network().overlaps(&subnet)) {
                return Err(format!("{subnet} is already the network of {}: choose another one", other.name));
            }
            if change.route && !self.can_route() {
                return Err("letting the clients reach the network needs the firewall program (nftables): install it in Settings".to_owned());
            }
            if state.server.private.is_empty() {
                (state.server.private, state.server.public) = self.pair()?;
            }
        }
        let s = &mut state.server;
        s.enabled = change.enabled;
        s.port = change.port;
        s.subnet = subnet;
        s.endpoint = endpoint.to_owned();
        s.dns = net::list(&dns);
        s.route = change.route;
        let restart = before.enabled && (before.port != s.port || before.subnet != s.subnet);
        self.store(&state)?;
        self.sync(&state, before.enabled, restart)?;
        let outdated = !state.peers.is_empty()
            && (before.port != state.server.port || before.endpoint != state.server.endpoint || before.dns != state.server.dns);
        Ok(outdated.then(|| "the clients made before keep the old settings: change their file, or renew them".to_owned()))
    }

    /// Makes the interface and the packet filter follow the state.
    fn sync(&self, state: &State, was_on: bool, restart: bool) -> Result<(), String> {
        let file = self.interface_file();
        if state.server.enabled {
            crate::fsutil::write_private(&file, &state.interface_text(true)).map_err(|e| format!("{}: {e}", file.display()))?;
            if restart {
                self.run(SYSTEM.restart, None, LONG)?;
            } else if was_on && self.live().is_some() {
                // without cutting the clients that are connected
                self.run(("wg", &["syncconf", INTERFACE, "/dev/stdin"]), Some(&state.interface_text(false)), SHORT)?;
            } else {
                self.run(SYSTEM.start, None, LONG)?;
            }
            if state.server.route {
                self.run(SYSTEM.forward, None, SHORT)?;
            }
        } else if was_on {
            self.run(SYSTEM.stop, None, LONG)?;
            // it holds the private key: it is only there while it is used
            let _ = fs::remove_file(&file);
        }
        self.firewall().refresh()
    }

    /// At the start of the service: packets may go through again (the system forgets it when it restarts).
    ///
    /// # Errors
    /// If the state cannot be read or the system refuses.
    pub fn restart(&self) -> Result<(), String> {
        let server = self.state()?.server;
        if server.enabled && server.route {
            self.run(SYSTEM.forward, None, SHORT)?;
        }
        Ok(())
    }

    fn client(&self, state: &State, peer: &Peer, private: &str) -> Result<String, String> {
        let lan = net::lan_of(&net::interfaces(self.runner));
        state.client_text(peer, private, &self.hostname(), &lan)
    }

    fn save_peers(&self, state: &State) -> Result<(), String> {
        self.store(state)?;
        if state.server.enabled { self.sync(state, true, false) } else { Ok(()) }
    }

    /// Adds a client.
    ///
    /// # Errors
    /// If its name is not right or taken, the server was never turned on, or there is no address left.
    pub fn add(&self, name: &str, account: &str, scope: Scope) -> Result<Made, String> {
        check_name(name)?;
        let account = account.trim();
        if account.chars().any(char::is_control) || account.chars().count() > 60 {
            return Err("the owner is one line of 60 characters at most".to_owned());
        }
        let _turn = turn();
        self.need()?;
        let mut state = self.state()?;
        if state.server.public.is_empty() {
            return Err("turn the VPN on first".to_owned());
        }
        if scope != Scope::Nas && !state.server.route {
            return Err("the clients only reach this machine: let them reach the network in the settings of the VPN first".to_owned());
        }
        if state.peers.iter().any(|p| p.name == name) {
            return Err(format!("there is already a client called {name}"));
        }
        if state.peers.len() >= MAX_PEERS {
            return Err(format!("{MAX_PEERS} clients at most"));
        }
        let (private, public) = self.pair()?;
        let peer = Peer {
            name: name.to_owned(),
            account: account.to_owned(),
            scope,
            address: state.free_address()?,
            public,
            preshared: self.key("genpsk", None)?,
            enabled: true,
        };
        let config = self.client(&state, &peer, &private)?;
        let address = peer.address;
        state.peers.push(peer);
        self.save_peers(&state)?;
        Ok(Made { address, config })
    }

    fn change(&self, name: &str, change: impl FnOnce(&mut Peer) -> Result<(), String>) -> Result<State, String> {
        let mut state = self.state()?;
        let peer = state.peers.iter_mut().find(|p| p.name == name).ok_or_else(|| format!("no client called {name}"))?;
        change(peer)?;
        Ok(state)
    }

    /// Gives a client new keys: what it had does not open the VPN any more.
    ///
    /// # Errors
    /// If there is no such client, or the keys cannot be made.
    pub fn renew(&self, name: &str) -> Result<Made, String> {
        let _turn = turn();
        self.need()?;
        let (private, public) = self.pair()?;
        let preshared = self.key("genpsk", None)?;
        let state = self.change(name, |p| {
            p.public = public;
            p.preshared = preshared;
            Ok(())
        })?;
        let peer = state.peers.iter().find(|p| p.name == name).ok_or("no such client")?;
        let made = Made { address: peer.address, config: self.client(&state, peer, &private)? };
        self.save_peers(&state)?;
        Ok(made)
    }

    /// The file of a client as it would be made now, without its private key (only the client has it).
    ///
    /// # Errors
    /// If there is no such client.
    pub fn config_of(&self, name: &str) -> Result<String, String> {
        let state = self.state()?;
        let peer = state.peers.iter().find(|p| p.name == name).ok_or_else(|| format!("no client called {name}"))?;
        self.client(&state, peer, "(only the client has it)")
    }

    /// Lets a client in, or not.
    ///
    /// # Errors
    /// If there is no such client, or the interface does not follow.
    pub fn enable(&self, name: &str, enabled: bool) -> Result<(), String> {
        let _turn = turn();
        let state = self.change(name, |p| {
            p.enabled = enabled;
            Ok(())
        })?;
        self.save_peers(&state)
    }

    /// Removes a client: its keys do not open the VPN any more.
    ///
    /// # Errors
    /// If there is no such client, or the interface does not follow.
    pub fn remove(&self, name: &str) -> Result<(), String> {
        let _turn = turn();
        let mut state = self.change(name, |_| Ok(()))?;
        state.peers.retain(|p| p.name != name);
        self.save_peers(&state)
    }
}

#[cfg(test)]
#[path = "wireguard/tests.rs"]
mod tests;
