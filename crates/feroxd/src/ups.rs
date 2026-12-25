//! The UPS (the battery that keeps the machine running when the power fails), through Network UPS Tools: Feroxd writes
//! its configuration (a block in each file of its folder), reads the state of the UPS with `upsc` and tells when the
//! power fails and comes back. Turning the machine off in time is done by `upsmon`, with or without Feroxd running.
//!
//! The settings are kept nowhere else than in the files of Network UPS Tools: they are read back from the blocks.

use crate::confblock;
use crate::services::{self, Verb};
use feroxd_sys::exec::Runner;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How often the service looks at the UPS.
pub const POLL: Duration = Duration::from_secs(30);
/// A state read less than this ago is not read again.
const FRESH: Duration = Duration::from_secs(10);
/// How many times in a row the UPS must not answer before it is told.
const LOST_AFTER: u32 = 4;
/// Where the server of the UPS listens on this machine.
pub const SERVER: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 3493);
const FILES: [&str; 6] = ["nut.conf", "ups.conf", "upsd.conf", "upsd.users", "upsmon.conf", "upssched.conf"];
/// The account of this machine on the server of the UPS, and the one of the other machines.
const USER: &str = "feroxd";
const CLIENT: &str = "client";
/// The timer that turns the machine off is called as the word `upsmon -c` takes for it.
const TIMER: &str = "fsd";

/// The folder of the configuration of Network UPS Tools: the first of the usual places that exists.
#[must_use]
pub fn standard_dir() -> PathBuf {
    ["/etc/nut", "/usr/local/etc/nut", "/usr/pkg/etc/nut", "/etc/ups"]
        .iter()
        .map(PathBuf::from)
        .find(|d| d.is_dir())
        .unwrap_or_else(|| PathBuf::from("/etc/nut"))
}

/// What can be set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Its name on the network (`ups` is what other NAS look for).
    #[serde(default = "default_name")]
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// The driver of Network UPS Tools.
    pub driver: String,
    /// Where it is plugged: `auto` (USB), `/dev/ttyS0`, an address.
    #[serde(default = "default_port")]
    pub port: String,
    /// The serial number, to tell two UPS of the same model apart (empty: the first one found).
    #[serde(default)]
    pub serial: String,
    /// Turn the machine off cleanly before the battery is empty.
    #[serde(default = "yes")]
    pub shutdown: bool,
    /// Turn it off after this many minutes on battery (0: only when the battery is low).
    #[serde(default)]
    pub minutes: u32,
    /// The charge (percent) at which the battery is low (0: the UPS decides).
    #[serde(default)]
    pub low_charge: u32,
    /// Let the other machines of the network follow this UPS.
    #[serde(default)]
    pub network: bool,
}

fn default_name() -> String {
    "ups".to_owned()
}
fn default_port() -> String {
    "auto".to_owned()
}
fn yes() -> bool {
    true
}

impl Settings {
    /// Checks every setting: they are written in files where a quote or a line break would start another setting.
    ///
    /// # Errors
    /// What is wrong, in words.
    pub fn check(&self) -> Result<(), String> {
        let word = |t: &str, more: &str| t.chars().all(|c| c.is_ascii_alphanumeric() || more.contains(c));
        if self.name.is_empty() || self.name.len() > 32 || !word(&self.name, "-_") {
            return Err("the name of the UPS is made of 1 to 32 letters, digits, - and _".to_owned());
        }
        if self.driver.is_empty() || self.driver.len() > 40 || !word(&self.driver, "-_") {
            return Err(format!("{:?} is not the name of a driver", self.driver));
        }
        if self.port.is_empty() || self.port.len() > 200 || !word(&self.port, "/._:@-") {
            return Err(format!("{:?} is not a port: auto, a device such as /dev/ttyS0, or an address", self.port));
        }
        if self.serial.len() > 64 || !word(&self.serial, "-_. /") {
            return Err("the serial number holds a character that cannot be written".to_owned());
        }
        if self.description.chars().count() > 80 || self.description.chars().any(|c| c.is_control() || "\"\\#".contains(c)) {
            return Err("the description is at most 80 characters, without quotes, \\ or #".to_owned());
        }
        if self.minutes > 24 * 60 {
            return Err("at most 1440 minutes on battery".to_owned());
        }
        if self.low_charge > 95 {
            return Err("the low battery level is at most 95 %".to_owned());
        }
        Ok(())
    }
}

/// The passwords written in the files.
struct Secrets {
    own: String,
    client: Option<String>,
}

/// The programs `upsmon` starts are written with their folder: it does not look for them.
struct Programs {
    upssched: String,
    upsmon: String,
    poweroff: &'static str,
}

fn programs(runner: &dyn Runner) -> Programs {
    let at = |name: &str| {
        ["/sbin", "/usr/sbin", "/usr/local/sbin", "/usr/pkg/sbin"]
            .iter()
            .map(|d| format!("{d}/{name}"))
            .find(|p| runner.is_real() && Path::new(p).is_file())
            .unwrap_or_else(|| format!("/sbin/{name}"))
    };
    Programs {
        upssched: at("upssched"),
        upsmon: at("upsmon"),
        poweroff: if cfg!(target_os = "linux") { "systemctl poweroff" } else { "/sbin/shutdown -p now" },
    }
}

/// The block of each file.
fn blocks(s: &Settings, secrets: &Secrets, p: &Programs) -> BTreeMap<&'static str, String> {
    let mut ups = format!("[{}]\n\tdriver = {}\n\tport = {}\n", s.name, s.driver, s.port);
    if !s.description.is_empty() {
        ups.push_str(&format!("\tdesc = \"{}\"\n", s.description));
    }
    if !s.serial.is_empty() {
        ups.push_str(&format!("\tserial = \"{}\"\n", s.serial));
    }
    if s.low_charge > 0 {
        ups.push_str(&format!("\tignorelb\n\toverride.battery.charge.low = {}\n", s.low_charge));
    }
    let mut users = format!(
        "[{USER}]\n\tpassword = \"{}\"\n\tupsmon primary\n\tactions = FSD\n\tinstcmds = test.battery.start.quick\n",
        secrets.own
    );
    if let (true, Some(password)) = (s.network, &secrets.client) {
        users.push_str(&format!("[{CLIENT}]\n\tpassword = \"{password}\"\n\tupsmon secondary\n"));
    }
    // a UPS that feeds "0 supplies" is watched, and nothing is turned off
    let supplies = u8::from(s.shutdown);
    let mut monitor = format!(
        "MONITOR {}@127.0.0.1 {supplies} {USER} \"{}\" primary\nMINSUPPLIES {supplies}\n",
        s.name, secrets.own
    );
    let mut timer = String::new();
    if s.shutdown {
        monitor.push_str(&format!("SHUTDOWNCMD \"{}\"\n", p.poweroff));
        if s.minutes > 0 {
            monitor.push_str(&format!(
                "NOTIFYCMD {}\nNOTIFYFLAG ONBATT SYSLOG+WALL+EXEC\nNOTIFYFLAG ONLINE SYSLOG+WALL+EXEC\n",
                p.upssched
            ));
            timer = format!(
                "CMDSCRIPT \"{} -c\"\nPIPEFN /run/nut/upssched.pipe\nLOCKFN /run/nut/upssched.lock\n\
                 AT ONBATT * START-TIMER {TIMER} {}\nAT ONLINE * CANCEL-TIMER {TIMER}\n",
                p.upsmon,
                s.minutes * 60
            );
            if !cfg!(target_os = "linux") {
                timer = timer.replace("/run/nut/", "/var/db/nut/");
            }
        }
    }
    BTreeMap::from([
        ("nut.conf", format!("MODE={}\n", if s.network { "netserver" } else { "standalone" })),
        ("ups.conf", ups),
        ("upsd.conf", if s.network { "LISTEN 0.0.0.0 3493\n".to_owned() } else { String::new() }),
        ("upsd.users", users),
        ("upsmon.conf", monitor),
        ("upssched.conf", timer),
    ])
}

/// The value of `key = value` (or `key value`) in a block.
fn value(block: &str, key: &str) -> Option<String> {
    block.lines().find_map(|l| {
        let rest = l.trim().strip_prefix(key)?;
        let rest = rest.strip_prefix([' ', '=', '\t'])?;
        Some(rest.trim_start_matches([' ', '=', '\t']).trim().trim_matches('"').to_owned())
    })
}

fn section(block: &str, name: &str) -> String {
    let head = format!("[{name}]");
    block
        .lines()
        .skip_while(|l| l.trim() != head)
        .skip(1)
        .take_while(|l| !l.trim_start().starts_with('['))
        .map(|l| format!("{l}\n"))
        .collect()
}

fn read_block(dir: &Path, file: &str) -> Option<String> {
    confblock::read(&std::fs::read_to_string(dir.join(file)).ok()?)
}

/// The settings in force, read back from the files (nothing when Feroxd did not configure a UPS).
#[must_use]
pub fn settings(dir: &Path) -> Option<Settings> {
    let ups = read_block(dir, "ups.conf")?;
    let name = ups.lines().find_map(|l| l.trim().strip_prefix('[')?.strip_suffix(']').map(str::to_owned))?;
    let monitor = read_block(dir, "upsmon.conf").unwrap_or_default();
    let timer = read_block(dir, "upssched.conf").unwrap_or_default();
    let number = |t: Option<String>| t.and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
    Some(Settings {
        name,
        description: value(&ups, "desc").unwrap_or_default(),
        driver: value(&ups, "driver").unwrap_or_default(),
        port: value(&ups, "port").unwrap_or_default(),
        serial: value(&ups, "serial").unwrap_or_default(),
        shutdown: number(value(&monitor, "MINSUPPLIES")) > 0,
        minutes: number(value(&timer, &format!("AT ONBATT * START-TIMER {TIMER}"))) / 60,
        low_charge: number(value(&ups, "override.battery.charge.low")),
        network: value(&read_block(dir, "nut.conf").unwrap_or_default(), "MODE").as_deref() == Some("netserver"),
    })
}

fn password_of(dir: &Path, user: &str) -> Option<String> {
    value(&section(&read_block(dir, "upsd.users")?, user), "password")
}

/// How another machine follows this UPS. Shown when it is made, not later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClientLogin {
    pub user: &'static str,
    pub password: String,
}

/// Is Network UPS Tools there?
pub fn installed(runner: &dyn Runner) -> bool {
    services::is_installed(runner, "nut")
}

fn restart(runner: &dyn Runner) -> Result<(), String> {
    // systemd runs one unit per UPS: this one reads ups.conf and makes them (it exists nowhere else)
    let _ = runner.run("systemctl", &["restart", "nut-driver-enumerator.service"], Duration::from_secs(120));
    for unit in ["nut-server", "nut-monitor"] {
        services::control(runner, Verb::Enable, unit)?;
        services::control(runner, Verb::Restart, unit)?;
    }
    Ok(())
}

/// Replaces the block of every file. They hold passwords: only root and the account of the service read them.
fn write_all(dir: &Path, blocks: &BTreeMap<&'static str, String>) -> Result<(), String> {
    for file in FILES {
        let path = dir.join(file);
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        let body = blocks.get(file).map_or("", String::as_str);
        // where the server listens is one setting: a line of the administrator would open what is closed here
        let new = confblock::merge(&old, body, &|l| file == "upsd.conf" && confblock::directive(l) == "listen");
        if new != old {
            crate::fsutil::write_keeping_owner(&path, &new, 0o640)
                .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

/// Writes the configuration and starts what watches the UPS. Gives the login of the other machines when it was just
/// made (the first time they may follow the UPS, or when `new_client` asks for another password).
///
/// # Errors
/// If a setting is wrong, Network UPS Tools is missing, or it does not start.
pub fn configure(runner: &dyn Runner, dir: &Path, s: &Settings, new_client: bool) -> Result<Option<ClientLogin>, String> {
    s.check()?;
    if !installed(runner) {
        return Err("Network UPS Tools is not installed (Settings, services, or apt install nut)".to_owned());
    }
    let ups_conf = std::fs::read_to_string(dir.join("ups.conf")).unwrap_or_default();
    if confblock::without(&ups_conf).lines().any(|l| l.trim() == format!("[{}]", s.name)) {
        return Err(format!("{} already describes a UPS called {}: choose another name", dir.join("ups.conf").display(), s.name));
    }
    let own = match password_of(dir, USER) {
        Some(p) => p,
        None => crate::random::token(32)?,
    };
    let known = password_of(dir, CLIENT).filter(|_| !new_client);
    let made = s.network && known.is_none();
    let client = match (s.network, known) {
        (false, _) => None,
        (true, Some(p)) => Some(p),
        (true, None) => Some(crate::random::token(24)?),
    };
    let login = client.clone().filter(|_| made).map(|password| ClientLogin { user: CLIENT, password });
    write_all(dir, &blocks(s, &Secrets { own, client }, &programs(runner)))?;
    restart(runner)?;
    Ok(login)
}

/// Forgets the UPS: the files are given back as they were, and what watched it stops.
///
/// # Errors
/// If a file cannot be written or the service does not stop.
pub fn forget(runner: &dyn Runner, dir: &Path) -> Result<(), String> {
    if settings(dir).is_none() {
        return Err("no UPS is configured".to_owned());
    }
    for unit in ["nut-monitor", "nut-server"] {
        services::control(runner, Verb::Disable, unit)?;
    }
    write_all(dir, &BTreeMap::new())?;
    let _ = runner.run("systemctl", &["restart", "nut-driver-enumerator.service"], Duration::from_secs(120));
    Ok(())
}

/// A UPS that is plugged in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Found {
    pub driver: String,
    pub port: String,
    pub vendor: String,
    pub product: String,
    pub serial: String,
}

/// Reads what `nut-scanner -P` prints: `USB:driver="usbhid-ups",port="auto",vendorid="051D",…`, one UPS a line.
#[must_use]
pub fn parse_scan(text: &str) -> Vec<Found> {
    text.lines()
        .filter_map(|line| {
            let (_, mut rest) = line.split_once(':')?;
            let mut map = BTreeMap::new();
            while let Some((key, after)) = rest.split_once("=\"") {
                let (val, next) = after.split_once('"')?;
                map.insert(key.trim_start_matches(',').trim(), val.trim());
                rest = next;
            }
            let get = |k: &str| map.get(k).copied().unwrap_or("").to_owned();
            let found = Found {
                driver: get("driver"),
                port: if get("port").is_empty() { default_port() } else { get("port") },
                vendor: get("vendor"),
                product: get("product"),
                serial: get("serial"),
            };
            (!found.driver.is_empty()).then_some(found)
        })
        .collect()
}

/// The UPS plugged in a USB port.
///
/// # Errors
/// If the program that looks for them is missing or fails.
pub fn detect(runner: &dyn Runner) -> Result<Vec<Found>, String> {
    let out = runner.run("nut-scanner", &["-q", "-U", "-P"], Duration::from_secs(60)).map_err(|e| format!("nut-scanner: {e}"))?;
    let found = parse_scan(&out.stdout);
    if found.is_empty() && !out.success() {
        return Err(format!("nut-scanner: {}", out.explanation()));
    }
    Ok(found)
}

/// The state of the UPS.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Live {
    /// The words of its status: `OL` on line, `OB` on battery, `LB` low battery, `RB` battery to replace…
    pub status: Vec<String>,
    pub model: String,
    pub charge: Option<f64>,
    pub runtime_seconds: Option<f64>,
    pub load: Option<f64>,
    pub input_voltage: Option<f64>,
    pub test_result: Option<String>,
    /// Everything it says, as Network UPS Tools names it.
    pub vars: BTreeMap<String, String>,
}

impl Live {
    fn has(&self, word: &str) -> bool {
        self.status.iter().any(|w| w == word)
    }

    /// What to say of the battery in a message.
    #[must_use]
    pub fn battery(&self) -> String {
        let mut parts = Vec::new();
        if let Some(c) = self.charge {
            parts.push(format!("battery at {c:.0} %"));
        }
        if let Some(r) = self.runtime_seconds {
            parts.push(format!("about {:.0} min left", r / 60.0));
        }
        if parts.is_empty() { "the battery level is not known".to_owned() } else { parts.join(", ") }
    }
}

/// Reads what `upsc` prints: `battery.charge: 100`, one value a line.
#[must_use]
pub fn parse_upsc(text: &str) -> Live {
    let vars: BTreeMap<String, String> = text
        .lines()
        .filter_map(|l| l.split_once(": ").or_else(|| l.strip_suffix(':').map(|k| (k, ""))))
        .filter(|(k, _)| k.contains('.') && !k.contains(' '))
        .map(|(k, v)| (k.to_owned(), v.trim().to_owned()))
        .collect();
    let text = |k: &str| vars.get(k).filter(|v| !v.is_empty()).cloned();
    let number = |k: &str| text(k).and_then(|v| v.parse::<f64>().ok()).filter(|n| n.is_finite());
    let maker = text("ups.mfr").or_else(|| text("device.mfr")).unwrap_or_default();
    let model = text("ups.model").or_else(|| text("device.model")).unwrap_or_default();
    Live {
        status: text("ups.status").unwrap_or_default().split_whitespace().map(str::to_owned).collect(),
        model: if model.starts_with(&maker) { model } else { format!("{maker} {model}").trim().to_owned() },
        charge: number("battery.charge"),
        runtime_seconds: number("battery.runtime"),
        load: number("ups.load"),
        input_voltage: number("input.voltage"),
        test_result: text("ups.test.result"),
        vars,
    }
}

/// Asks the UPS how it is.
///
/// # Errors
/// If the service of the UPS does not answer, or has lost it.
pub fn live(runner: &dyn Runner, name: &str) -> Result<Live, String> {
    let out = runner
        .run("upsc", &[&format!("{name}@127.0.0.1")], Duration::from_secs(10))
        .map_err(|e| format!("upsc: {e}"))?;
    let live = parse_upsc(&out.stdout);
    if out.success() && !live.status.is_empty() {
        return Ok(live);
    }
    let said = out.stderr.lines().rev().find(|l| l.starts_with("Error")).map(str::to_owned);
    Err(said.unwrap_or_else(|| "the UPS says nothing of its state yet".to_owned()))
}

/// Asks the UPS for a short test of its battery, by the protocol of the server of Network UPS Tools (the command
/// `upscmd` would show the password to every user of the machine).
///
/// # Errors
/// If the server refuses, or the UPS cannot test its battery.
pub fn test_battery(dir: &Path, server: SocketAddr) -> Result<(), String> {
    let name = settings(dir).ok_or("no UPS is configured")?.name;
    let password = password_of(dir, USER).ok_or("the password of the UPS server is not in upsd.users")?;
    let limit = Duration::from_secs(10);
    let fail = |e: std::io::Error| format!("the server of the UPS does not answer: {e}");
    let mut stream = TcpStream::connect_timeout(&server, limit).map_err(fail)?;
    stream.set_read_timeout(Some(limit)).and_then(|()| stream.set_write_timeout(Some(limit))).map_err(fail)?;
    for line in [
        format!("USERNAME {USER}"),
        format!("PASSWORD {password}"),
        format!("INSTCMD {name} test.battery.start.quick"),
    ] {
        stream.write_all(format!("{line}\n").as_bytes()).map_err(fail)?;
        let answer = read_line(&mut stream).map_err(fail)?;
        if !answer.starts_with("OK") {
            return Err(match answer.trim_start_matches("ERR ").trim() {
                "CMD-NOT-SUPPORTED" => "this UPS cannot test its battery on demand".to_owned(),
                "DRIVER-NOT-CONNECTED" | "DATA-STALE" => "the UPS does not answer".to_owned(),
                "" => "the server of the UPS closed the connection".to_owned(),
                other => format!("the server of the UPS refused: {other}"),
            });
        }
    }
    let _ = stream.write_all(b"LOGOUT\n");
    Ok(())
}

/// One line of an answer (a short one: the server says `OK…` or `ERR…`).
fn read_line(stream: &mut TcpStream) -> std::io::Result<String> {
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    while line.len() < 512 && stream.read(&mut byte)? == 1 && byte[0] != b'\n' {
        line.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&line).trim().to_owned())
}

/// What is worth telling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    OnBattery,
    LowBattery,
    BackOnLine,
    ReplaceBattery,
    Lost,
    Found,
}

/// What was seen last, so that each thing is told once.
#[derive(Debug, Default)]
struct Seen {
    battery: bool,
    low: bool,
    replace: bool,
    lost: u32,
}

/// What is new since the last look (`now`: nothing when the UPS did not answer).
fn step(seen: &mut Seen, now: Option<&Live>) -> Vec<Event> {
    let mut events = Vec::new();
    let Some(live) = now else {
        seen.lost = seen.lost.saturating_add(1);
        if seen.lost == LOST_AFTER {
            events.push(Event::Lost);
        }
        return events;
    };
    if seen.lost >= LOST_AFTER {
        events.push(Event::Found);
    }
    seen.lost = 0;
    let battery = live.has("OB");
    // some UPS keep saying "low" while they charge again: it only matters on battery
    let low = battery && live.has("LB");
    let replace = live.has("RB");
    if battery && !seen.battery {
        events.push(Event::OnBattery);
    }
    if low && !seen.low {
        events.push(Event::LowBattery);
    }
    if !battery && seen.battery {
        events.push(Event::BackOnLine);
    }
    if replace && !seen.replace {
        events.push(Event::ReplaceBattery);
    }
    (seen.battery, seen.low, seen.replace) = (battery, low, replace);
    events
}

/// The last state read, and what was told.
#[derive(Default)]
pub struct Monitor {
    last: Mutex<Option<(Instant, Result<Live, String>)>>,
    seen: Mutex<Seen>,
}

impl Monitor {
    /// The state of the UPS, read again only when the last one is some seconds old (pages ask for it often).
    ///
    /// # Errors
    /// As [`live`].
    pub fn live(&self, runner: &dyn Runner, name: &str) -> Result<Live, String> {
        let mut last = self.last.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((at, result)) = last.as_ref()
            && at.elapsed() < FRESH
        {
            return result.clone();
        }
        let result = live(runner, name);
        *last = Some((Instant::now(), result.clone()));
        result
    }

    /// Forgets the last state: the configuration changed.
    pub fn reset(&self) {
        *self.last.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        *self.seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Seen::default();
    }
}

/// One look at the UPS by the service (nothing happens while none is configured): what is new is told.
pub fn watch(state: &crate::api::AppState) {
    let Some(settings) = settings(&state.nut_dir) else { return };
    let now = state.ups.live(state.runner.as_ref(), &settings.name);
    let events = step(&mut state.ups.seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner), now.as_ref().ok());
    let battery = now.as_ref().map(Live::battery).unwrap_or_default();
    for event in events {
        let (title, text) = match event {
            Event::OnBattery => ("The power failed: the NAS runs on the UPS", battery.clone()),
            Event::LowBattery if settings.shutdown => ("The battery of the UPS is low: the NAS turns itself off", battery.clone()),
            Event::LowBattery => ("The battery of the UPS is low", battery.clone()),
            Event::BackOnLine => ("The power is back", battery.clone()),
            Event::ReplaceBattery => ("The battery of the UPS must be replaced", battery.clone()),
            Event::Lost => ("The UPS does not answer any more", now.as_ref().err().cloned().unwrap_or_default()),
            Event::Found => ("The UPS answers again", battery.clone()),
        };
        tell(state, matches!(event, Event::BackOnLine | Event::Found), title, &text);
    }
}

/// Writes an event in the journal and tells about it.
fn tell(state: &crate::api::AppState, good: bool, title: &str, text: &str) {
    let line = format!("{title}: {text}");
    if good {
        state.journal.info("ups", &line);
    } else {
        state.journal.warn("ups", &line);
    }
    crate::notify::event(state, crate::notify::Event::Power, title, text);
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use feroxd_sys::exec::fake::FakeRunner;

    fn apc() -> Settings {
        Settings {
            name: "ups".into(),
            description: "Rack".into(),
            driver: "usbhid-ups".into(),
            port: "auto".into(),
            serial: "4B1234P12345".into(),
            shutdown: true,
            minutes: 5,
            low_charge: 30,
            network: true,
        }
    }

    fn nut() -> FakeRunner {
        FakeRunner::new().on("upsd --version", 0, "", "").on("systemctl", 0, "", "")
    }

    #[test]
    fn the_settings_are_written_and_read_back_and_the_files_given_back() {
        let dir = tempfile::tempdir().unwrap();
        let originals = [("nut.conf", "MODE=none\n"), ("ups.conf", "maxretry = 3\n"), ("upsd.conf", "LISTEN 10.0.0.1 3493\n"), ("upsmon.conf", "MINSUPPLIES 1\n")];
        for (f, t) in originals {
            std::fs::write(dir.path().join(f), t).unwrap();
        }
        let r = nut();
        let login = configure(&r, dir.path(), &apc(), false).unwrap().unwrap();
        assert_eq!((login.user, login.password.len()), ("client", 24));
        assert_eq!(settings(dir.path()), Some(apc()));
        let read = |f: &str| std::fs::read_to_string(dir.path().join(f)).unwrap();
        assert!(read("nut.conf").contains("\nMODE=netserver\n"));
        assert!(read("upsd.conf").starts_with("#feroxd# LISTEN 10.0.0.1") && read("upsd.conf").contains("\nLISTEN 0.0.0.0 3493\n"));
        assert!(read("upssched.conf").contains("AT ONBATT * START-TIMER fsd 300\n"), "{}", read("upssched.conf"));
        let own = password_of(dir.path(), USER).unwrap();
        assert!(own.len() == 32 && read("upsmon.conf").contains(&format!("MONITOR ups@127.0.0.1 1 feroxd \"{own}\" primary\n")));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.path().join("upsd.users")).unwrap().permissions().mode() & 0o777, 0o640);
        }
        // the same again: the passwords stay and are not shown; asked for, the one of the others changes
        assert_eq!(configure(&r, dir.path(), &apc(), false).unwrap(), None);
        assert_eq!(password_of(dir.path(), USER).unwrap(), own);
        assert_ne!(configure(&r, dir.path(), &apc(), true).unwrap().unwrap().password, login.password);
        // watched only: nothing is turned off, no timer, no other machine
        let quiet = Settings { shutdown: false, network: false, low_charge: 0, ..apc() };
        assert_eq!(configure(&r, dir.path(), &quiet, false).unwrap(), None);
        assert!(read("upsmon.conf").contains("ups@127.0.0.1 0 feroxd") && !read("upsmon.conf").contains("SHUTDOWNCMD"));
        assert!(!read("upssched.conf").contains("TIMER") && !read("upsd.users").contains("[client]"));
        assert_eq!(settings(dir.path()).unwrap(), Settings { minutes: 0, ..quiet });
        forget(&r, dir.path()).unwrap();
        for (f, t) in originals {
            assert_eq!(read(f), t);
        }
        assert!(settings(dir.path()).is_none() && forget(&r, dir.path()).is_err());
        assert!(!r.calls().iter().any(|c| c.contains(&own)), "a password never goes on a command line");
    }

    #[test]
    fn nothing_that_would_write_another_setting_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        for bad in [
            Settings { name: "a]\n[b".into(), ..apc() },
            Settings { driver: "../../bin/sh".into(), ..apc() },
            Settings { port: "auto\nuser = root".into(), ..apc() },
            Settings { serial: "x\"".into(), ..apc() },
            Settings { description: "a\"b".into(), ..apc() },
            Settings { low_charge: 100, ..apc() },
        ] {
            assert!(configure(&nut(), dir.path(), &bad, false).is_err(), "{bad:?}");
        }
        assert!(configure(&FakeRunner::new(), dir.path(), &apc(), false).unwrap_err().contains("not installed"));
        std::fs::write(dir.path().join("ups.conf"), "[ups]\n driver = x\n").unwrap();
        assert!(configure(&nut(), dir.path(), &apc(), false).unwrap_err().contains("already"));
    }

    const APC: &str = "battery.charge: 100\nbattery.charge.low: 10\nbattery.runtime: 2460\nbattery.voltage: 13.5\n\
        device.mfr: American Power Conversion\ndevice.model: Back-UPS ES 700G\ndriver.name: usbhid-ups\ninput.voltage: 232.0\n\
        ups.beeper.status: enabled\nups.load: 14\nups.mfr: American Power Conversion\nups.model: Back-UPS ES 700G\n\
        ups.status: OL CHRG\nups.test.result: No test initiated\nups.vendorid: 051d\n";

    #[test]
    fn the_state_is_read_from_upsc() {
        let r = FakeRunner::new().on("upsc ups@127.0.0.1", 0, APC, "Init SSL without certificate database\n");
        let l = live(&r, "ups").unwrap();
        assert_eq!(l.model, "American Power Conversion Back-UPS ES 700G");
        assert_eq!((l.charge, l.runtime_seconds, l.load, l.input_voltage), (Some(100.0), Some(2460.0), Some(14.0), Some(232.0)));
        assert_eq!(l.status, ["OL", "CHRG"]);
        assert_eq!(l.battery(), "battery at 100 %, about 41 min left");
        let gone = FakeRunner::new().on("upsc", 1, "", "Init SSL without certificate database\nError: Driver not connected\n");
        assert_eq!(live(&gone, "ups").unwrap_err(), "Error: Driver not connected");
        assert!(live(&FakeRunner::new(), "ups").is_err());
    }

    #[test]
    fn the_scan_gives_the_driver_and_the_names() {
        let text = "USB:driver=\"usbhid-ups\",port=\"auto\",vendorid=\"051D\",productid=\"0002\",product=\"Back-UPS ES 700G, FW:871.O2\",serial=\"5B1234T12345\",vendor=\"American Power Conversion\",bus=\"001\"\n\
                    Scanning USB bus.\n";
        let found = parse_scan(text);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].driver.as_str(), found[0].port.as_str(), found[0].serial.as_str()), ("usbhid-ups", "auto", "5B1234T12345"));
        assert_eq!(found[0].product, "Back-UPS ES 700G, FW:871.O2");
        assert!(parse_scan("USB:driver=\"cut").is_empty() && parse_scan("").is_empty());
    }

    fn with(status: &str) -> Live {
        parse_upsc(&format!("ups.status: {status}\n"))
    }

    #[test]
    fn each_event_is_told_once() {
        let mut seen = Seen::default();
        assert!(step(&mut seen, Some(&with("OL"))).is_empty());
        assert_eq!(step(&mut seen, Some(&with("OB DISCHRG"))), [Event::OnBattery]);
        assert!(step(&mut seen, Some(&with("OB DISCHRG"))).is_empty());
        assert_eq!(step(&mut seen, Some(&with("OB LB"))), [Event::LowBattery]);
        assert_eq!(step(&mut seen, Some(&with("OL CHRG LB"))), [Event::BackOnLine]);
        assert_eq!(step(&mut seen, Some(&with("OL RB"))), [Event::ReplaceBattery]);
        for i in 1..=6 {
            assert_eq!(step(&mut seen, None).len(), usize::from(i == LOST_AFTER));
        }
        assert_eq!(step(&mut seen, Some(&with("OL RB"))), [Event::Found]);
    }

    #[test]
    fn the_battery_test_is_asked_by_the_protocol() {
        use std::io::{BufRead, BufReader};
        let dir = tempfile::tempdir().unwrap();
        configure(&nut(), dir.path(), &apc(), false).unwrap();
        for (answer, good) in [("OK\n", true), ("ERR CMD-NOT-SUPPORTED\n", false)] {
            let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let at = server.local_addr().unwrap();
            let told = std::thread::spawn(move || {
                let (stream, _) = server.accept().unwrap();
                let mut out = stream.try_clone().unwrap();
                let mut lines = Vec::new();
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    let last = line.starts_with("INSTCMD");
                    out.write_all(if last { answer.as_bytes() } else { b"OK\n" }).unwrap();
                    lines.push(line);
                    if last {
                        break;
                    }
                }
                lines
            });
            let result = test_battery(dir.path(), at);
            assert_eq!(result.is_ok(), good, "{result:?}");
            assert_eq!(told.join().unwrap().last().unwrap(), "INSTCMD ups test.battery.start.quick");
        }
    }
}
