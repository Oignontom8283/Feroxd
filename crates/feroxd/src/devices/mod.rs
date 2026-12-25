//! The devices of the local network: who is there, since when, what each one is, and what can be done with it.
//!
//! The list is kept in memory and in a private file of the state folder, written when somebody changes it, when a
//! device appears, and otherwise every half hour. A device is known by its hardware address, or by its IP address when
//! it is on another network. What a scan does is in [`scan`]; what depends on the operating system is in [`platform`].

pub mod names;
pub mod oui;
pub mod platform;
pub mod scan;
pub mod ssh;
pub mod tools;

use crate::api::Shared;
use feroxd_core::time;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The history: one bit per half hour, for a week.
const SLOT: i64 = 1800;
const SLOTS: i64 = 336;
const DAY_SLOTS: i64 = 48;
/// Devices kept.
const MAX_DEVICES: usize = 1024;
/// A device that nobody named or accepted is forgotten after this long without being seen.
const FORGET_AFTER: i64 = 30 * 86_400;
/// The ports and the names of a device are looked at again after this long.
const LOOK_AGAIN: i64 = 6 * 3600;
const MAX_IPS: usize = 8;
/// Before this date the clock of the machine is not set yet (a machine without a battery starts in 1970).
const CLOCK_SET: i64 = 1_600_000_000;
const HEADER: &str = "#feroxd-devices 1";

/// The ports looked at when the configuration does not say.
pub const DEFAULT_PORTS: &str = "22,53,80,139,443,445,554,631,1883,3389,5900,8006,8080,8123,8443,32400";

/// A hardware address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Mac(pub [u8; 6]);

impl Mac {
    /// Is it the address of one device, and not of a group, of everybody, or of nobody?
    #[must_use]
    pub fn is_device(self) -> bool {
        self.0[0] & 1 == 0 && self.0 != [0; 6]
    }
}

impl fmt::Display for Mac {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{g:02x}")
    }
}

impl std::str::FromStr for Mac {
    type Err = String;

    /// `00:1b:21:aa:bb:cc`, `0:1b:21:a:b:c` (some BSD programs) or `00-1b-21-aa-bb-cc` (Windows).
    fn from_str(text: &str) -> Result<Self, String> {
        let wrong = || format!("{text:?} is not a hardware address such as 00:1b:21:aa:bb:cc");
        let mut out = [0_u8; 6];
        let mut parts = text.split([':', '-']);
        for b in &mut out {
            let part = parts.next().filter(|p| (1..=2).contains(&p.len())).ok_or_else(wrong)?;
            if !part.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(wrong());
            }
            *b = u8::from_str_radix(part, 16).map_err(|_| wrong())?;
        }
        if parts.next().is_some() { Err(wrong()) } else { Ok(Self(out)) }
    }
}

/// A week of half hours.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Bits([u8; 42]);

impl Default for Bits {
    fn default() -> Self {
        Self([0; 42])
    }
}

impl Bits {
    fn place(slot: i64) -> (usize, u8) {
        let n = usize::try_from(slot.rem_euclid(SLOTS)).unwrap_or(0);
        (n / 8, 1 << (n % 8))
    }

    fn set(&mut self, slot: i64, on: bool) {
        let (byte, bit) = Self::place(slot);
        if on {
            self.0[byte] |= bit;
        } else {
            self.0[byte] &= !bit;
        }
    }

    fn get(&self, slot: i64) -> bool {
        let (byte, bit) = Self::place(slot);
        self.0[byte] & bit != 0
    }

    fn write(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn read(text: &str) -> Self {
        let mut out = Self::default();
        for (n, b) in out.0.iter_mut().enumerate() {
            *b = text
                .get(n * 2..n * 2 + 2)
                .and_then(|t| u8::from_str_radix(t, 16).ok())
                .unwrap_or(0);
        }
        out
    }
}

/// A device, as it is kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Device {
    mac: Option<Mac>,
    /// The one used last comes first.
    ips: Vec<IpAddr>,
    name: String,
    notes: String,
    tags: Vec<String>,
    known: bool,
    ignored: bool,
    manual: bool,
    online: bool,
    this: bool,
    hostname: String,
    /// How good the host name is: 1 is the best (see [`best_name`]).
    rank: u8,
    label: String,
    model: String,
    services: Vec<String>,
    ports: Vec<u16>,
    first: i64,
    last: i64,
    /// When its ports and names were looked at.
    looked: i64,
    /// Microseconds, smoothed.
    latency: Option<u32>,
    up: Bits,
    /// Found again from the hardware address.
    vendor: Option<&'static str>,
}

/// What a person can change.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Change {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub known: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ignored: Option<bool>,
}

/// A device added by hand.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct New {
    pub name: String,
    pub ip: String,
    pub mac: String,
    pub notes: String,
    pub tags: Vec<String>,
}

/// A device, as it is shown.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct View {
    pub id: String,
    /// The name to show: the one given, else the best one found.
    pub title: String,
    pub name: String,
    pub hostname: String,
    pub label: String,
    pub model: String,
    pub vendor: String,
    pub mac: Option<String>,
    /// The address was made up by the device (phones do it).
    pub private_mac: bool,
    pub ips: Vec<IpAddr>,
    pub kind: &'static str,
    pub gateway: bool,
    pub this: bool,
    pub known: bool,
    pub ignored: bool,
    pub manual: bool,
    pub online: bool,
    pub notes: String,
    pub tags: Vec<String>,
    pub services: Vec<String>,
    pub ports: Vec<u16>,
    pub first_seen: i64,
    /// 0: never.
    pub last_seen: i64,
    pub latency_ms: Option<f64>,
    /// How much of the last day and of the last week it was there, 0 to 1. Nothing when it was not looked for.
    pub day: Option<f64>,
    pub week: Option<f64>,
    /// The bytes of its connections open now through this machine: sent, received.
    pub traffic: Option<(u64, u64)>,
}

/// The history of a device: a letter per half hour, the oldest first (`1` there, `0` away, `-` not looked at).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct History {
    pub slot_seconds: i64,
    /// The end of the last half hour.
    pub until: i64,
    pub slots: String,
}

/// The list, as it is shown.
#[derive(Debug, Clone, Serialize)]
pub struct Overview {
    pub devices: Vec<View>,
    pub networks: Vec<String>,
    /// When the last scan ended (0: never).
    pub scanned: i64,
    pub scanning: bool,
}

/// The devices and what is known of the scans.
#[derive(Debug, Default)]
struct Inventory {
    devices: Vec<Device>,
    /// The half hours when the network was looked at.
    looked: Bits,
    /// The last half hour of the histories.
    slot: i64,
    scanned: i64,
    networks: Vec<String>,
    gateway: Option<Ipv4Addr>,
    traffic: std::collections::HashMap<Ipv4Addr, (u64, u64)>,
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
        .replace('\r', "")
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some(other) => out.push(other),
                None => {}
            },
            c => out.push(c),
        }
    }
    out
}

fn join<T: ToString>(list: &[T]) -> String {
    list.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")
}

fn split<T: std::str::FromStr>(text: &str) -> Vec<T> {
    text.split(',').filter_map(|t| t.parse().ok()).collect()
}

fn vendor_of(mac: Option<Mac>) -> Option<&'static str> {
    mac.and_then(|m| oui::vendor(m.0))
}

/// The best name among the clues, and how good it is: the one the device announces, its Windows name, the one it gave
/// the DHCP server, the one of the DNS server.
fn best_name(seen: &scan::Seen) -> Option<(u8, String)> {
    [&seen.clues.mdns, &seen.clues.netbios, &seen.lease, &seen.clues.dns]
        .into_iter()
        .zip(1_u8..)
        .find_map(|(name, rank)| Some((rank, names::clean(name.as_deref()?, 64)?)))
}

impl Device {
    fn id(&self) -> String {
        match (self.mac, self.ips.first()) {
            (Some(m), _) => m.0.iter().map(|b| format!("{b:02x}")).collect(),
            (None, Some(ip)) => format!("ip-{ip}"),
            (None, None) => "unknown".to_owned(),
        }
    }

    fn title(&self) -> String {
        [&self.name, &self.hostname, &self.label, &self.model]
            .into_iter()
            .find(|t| !t.is_empty())
            .cloned()
            .or_else(|| self.vendor.map(str::to_owned))
            .or_else(|| self.ips.first().map(ToString::to_string))
            .or_else(|| self.mac.map(|m| m.to_string()))
            .unwrap_or_default()
    }

    /// What it seems to be, for its icon.
    fn kind(&self, gateway: Option<Ipv4Addr>) -> &'static str {
        let offers = |list: &[&str]| self.services.iter().any(|s| list.contains(&s.as_str()));
        let open = |list: &[u16]| self.ports.iter().any(|p| list.contains(p));
        let made_by = |list: &[&str]| self.vendor.is_some_and(|v| list.contains(&v));
        if self.this {
            "nas"
        } else if gateway.is_some_and(|g| self.ips.contains(&IpAddr::V4(g))) {
            "router"
        } else if offers(&["_ipp._tcp", "_ipps._tcp", "_printer._tcp", "_pdl-datastream._tcp"]) || open(&[631]) && !open(&[22]) {
            "printer"
        } else if offers(&["_adisk._tcp"]) || made_by(&["QNAP", "Synology"]) {
            "nas"
        } else if offers(&["_googlecast._tcp", "_airplay._tcp", "_raop._tcp", "_spotify-connect._tcp", "_androidtvremote2._tcp"])
            || made_by(&["Sonos", "Roku", "Vizio", "Bose"])
        {
            "media"
        } else if open(&[554]) || made_by(&["Hikvision", "Dahua", "Axis", "Reolink", "Arlo"]) {
            "camera"
        } else if open(&[8006]) {
            "server"
        } else if offers(&["_apple-mobdev2._tcp"]) {
            "phone"
        } else if open(&[22, 139, 445, 3389, 5900]) || offers(&["_smb._tcp", "_ssh._tcp", "_workstation._tcp"]) {
            "computer"
        } else if offers(&["_hap._tcp"]) || open(&[1883, 8123]) || made_by(&["Espressif", "Tuya", "Shelly"]) {
            "iot"
        } else if self.mac.is_some_and(|m| oui::is_private(m.0)) && self.ports.is_empty() {
            "phone"
        } else {
            "unknown"
        }
    }

    fn write(&self) -> String {
        let flag = |on: bool, letter: char| if on { letter } else { '-' };
        let flags: String = [
            flag(self.known, 'k'),
            flag(self.ignored, 'i'),
            flag(self.manual, 'm'),
            flag(self.online, 'o'),
            flag(self.this, 't'),
        ]
        .iter()
        .collect();
        [
            self.mac.map(|m| m.to_string()).unwrap_or_default(),
            join(&self.ips),
            flags,
            escape(&self.name),
            escape(&self.notes),
            escape(&self.tags.join(",")),
            escape(&self.hostname),
            self.rank.to_string(),
            escape(&self.label),
            escape(&self.model),
            join(&self.services),
            join(&self.ports),
            self.first.to_string(),
            self.last.to_string(),
            self.looked.to_string(),
            self.latency.map(|l| l.to_string()).unwrap_or_default(),
            self.up.write(),
        ]
        .join("\t")
    }

    fn read(line: &str) -> Option<Self> {
        let mut f = line.split('\t');
        let mut next = || f.next().unwrap_or_default();
        let mac = next().parse().ok();
        let ips = split(next());
        let flags = next();
        let d = Self {
            mac,
            ips,
            known: flags.contains('k'),
            ignored: flags.contains('i'),
            manual: flags.contains('m'),
            online: flags.contains('o'),
            this: flags.contains('t'),
            name: unescape(next()),
            notes: unescape(next()),
            tags: unescape(next()).split(',').filter(|t| !t.is_empty()).map(str::to_owned).collect(),
            hostname: unescape(next()),
            rank: next().parse().unwrap_or(u8::MAX),
            label: unescape(next()),
            model: unescape(next()),
            services: split(next()).into_iter().filter(|s: &String| !s.is_empty()).collect(),
            ports: split(next()),
            first: next().parse().unwrap_or(0),
            last: next().parse().unwrap_or(0),
            looked: next().parse().unwrap_or(0),
            latency: next().parse().ok(),
            up: Bits::read(next()),
            vendor: vendor_of(mac),
        };
        (d.mac.is_some() || !d.ips.is_empty()).then_some(d)
    }

    /// Takes in what a scan saw.
    fn update(&mut self, seen: &scan::Seen, now: i64, slot: i64) {
        self.online = true;
        self.this = seen.this;
        if self.first == 0 {
            self.first = now;
        }
        self.last = now;
        self.up.set(slot, true);
        self.ips.retain(|ip| !seen.ips.contains(ip));
        self.ips.splice(0..0, seen.ips.iter().copied());
        // the address in use is always kept, before the IPv6 ones
        self.ips.sort_by_key(|ip| ip.is_ipv6());
        self.ips.truncate(MAX_IPS);
        if let Some(l) = seen.latency {
            self.latency = Some(match self.latency {
                Some(old) => u32::try_from((u64::from(old) * 7 + u64::from(l) * 3) / 10).unwrap_or(l),
                None => l,
            });
        }
        if let Some(ports) = &seen.ports {
            self.ports.clone_from(ports);
            self.looked = now;
        }
        if let Some((rank, name)) = best_name(seen)
            && (self.hostname.is_empty() || rank <= self.rank)
        {
            self.hostname = name;
            self.rank = rank;
        }
        if let Some(label) = &seen.clues.label {
            self.label.clone_from(label);
        }
        if let Some(model) = &seen.clues.model {
            self.model.clone_from(model);
        }
        if !seen.clues.services.is_empty() {
            self.services = seen.clues.services.iter().cloned().collect();
        }
    }
}

fn check_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err("the name is 64 characters at most, on one line".to_owned());
    }
    Ok(name.to_owned())
}

fn check_notes(notes: &str) -> Result<String, String> {
    if notes.chars().count() > 500 || notes.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r')) {
        return Err("the notes are 500 characters at most".to_owned());
    }
    Ok(notes.replace('\r', "").trim().to_owned())
}

fn check_tags(tags: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for t in tags.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
        if t.chars().count() > 24 || t.chars().any(|c| c.is_control() || c == ',') {
            return Err("a tag is 24 characters at most, without a comma".to_owned());
        }
        if !out.iter().any(|o| o == t) {
            out.push(t.to_owned());
        }
    }
    if out.len() > 10 {
        return Err("a device has 10 tags at most".to_owned());
    }
    Ok(out)
}

impl Inventory {
    fn load(file: &Path) -> Self {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let mut lines = text.lines();
        let mut inv = Self::default();
        let head: Vec<&str> = lines.next().unwrap_or_default().split('\t').collect();
        if head.first() != Some(&HEADER) {
            return inv;
        }
        let number = |n: usize| head.get(n).and_then(|t| t.parse().ok()).unwrap_or(0);
        inv.slot = number(1);
        inv.scanned = number(2);
        inv.looked = Bits::read(head.get(3).unwrap_or(&""));
        inv.networks = head.get(4).map(|t| split(t)).unwrap_or_default();
        inv.networks.retain(|n| !n.is_empty());
        inv.gateway = head.get(5).and_then(|t| t.parse().ok());
        inv.devices = lines.filter_map(Device::read).take(MAX_DEVICES).collect();
        inv
    }

    fn save(&self, file: &Path) -> Result<(), String> {
        let mut text = format!(
            "{HEADER}\t{}\t{}\t{}\t{}\t{}\n",
            self.slot,
            self.scanned,
            self.looked.write(),
            join(&self.networks),
            self.gateway.map(|g| g.to_string()).unwrap_or_default()
        );
        for d in &self.devices {
            text.push_str(&d.write());
            text.push('\n');
        }
        crate::fsutil::write_private(file, &text).map_err(|e| format!("cannot write the list of the devices: {e}"))
    }

    /// Moves the histories to `slot`: the half hours in between are empty.
    fn advance(&mut self, slot: i64) {
        // the clock went back by more than a week, or was a week ahead: the histories mean nothing any more
        if (slot - self.slot).abs() >= SLOTS {
            self.looked = Bits::default();
            self.devices.iter_mut().for_each(|d| d.up = Bits::default());
            self.slot = slot;
        }
        while self.slot < slot {
            self.slot += 1;
            self.looked.set(self.slot, false);
            for d in &mut self.devices {
                d.up.set(self.slot, false);
            }
        }
    }

    /// Takes in what a scan found. Returns the titles of the devices never seen before.
    fn merge(&mut self, found: scan::Findings, now: i64) -> Vec<String> {
        let slot = now.div_euclid(SLOT);
        self.advance(slot);
        // of the first look at a network, nothing is new
        let first_look = self.scanned == 0;
        self.looked.set(slot, true);
        self.scanned = now;
        self.networks = found.networks;
        self.gateway = found.gateway;
        self.traffic = found.traffic;
        for d in &mut self.devices {
            d.online = false;
            d.this = false;
        }
        let mut new = Vec::new();
        for seen in &found.seen {
            let at = self.position(seen).unwrap_or_else(|| {
                self.devices.push(Device {
                    mac: seen.mac,
                    vendor: vendor_of(seen.mac),
                    rank: u8::MAX,
                    ..Device::default()
                });
                self.devices.len() - 1
            });
            let never_seen = self.devices[at].last == 0 && !self.devices[at].manual;
            // an address belongs to who has it now
            for (n, other) in self.devices.iter_mut().enumerate() {
                if n != at && !(other.mac.is_none() && other.ips.len() == 1) {
                    other.ips.retain(|ip| !seen.ips.contains(ip));
                }
            }
            let d = &mut self.devices[at];
            if d.mac.is_none() && seen.mac.is_some() {
                d.mac = seen.mac;
                d.vendor = vendor_of(seen.mac);
            }
            d.update(seen, now, slot);
            if seen.this {
                d.known = true;
            } else if never_seen && !first_look {
                let ip = seen.ips.first().map(ToString::to_string).unwrap_or_default();
                let mac = d.mac.map(|m| m.to_string()).unwrap_or_default();
                new.push(format!("{} ({ip}, {mac}{})", d.title(), d.vendor.map(|v| format!(", {v}")).unwrap_or_default()));
            }
        }
        self.devices.retain(|d| {
            let kept = d.known || d.ignored || d.manual || !d.name.is_empty() || !d.notes.is_empty() || !d.tags.is_empty();
            kept || now - d.last < FORGET_AFTER
        });
        if self.devices.len() > MAX_DEVICES {
            self.devices.sort_by_key(|d| (!(d.known || d.manual), std::cmp::Reverse(d.last)));
            self.devices.truncate(MAX_DEVICES);
        }
        new
    }

    fn position(&self, seen: &scan::Seen) -> Option<usize> {
        if let Some(mac) = seen.mac
            && let Some(at) = self.devices.iter().position(|d| d.mac == Some(mac))
        {
            return Some(at);
        }
        self.devices.iter().position(|d| {
            (d.mac.is_none() || seen.mac.is_none()) && d.ips.iter().any(|ip| seen.ips.contains(ip))
        })
    }

    /// The device a person means: its identifier, its hardware address, one of its addresses, or its name.
    fn find(&self, key: &str) -> Result<usize, String> {
        let key = key.trim();
        let mac: Option<Mac> = key.parse().ok();
        let ip: Option<IpAddr> = key.parse().ok();
        let exact = self
            .devices
            .iter()
            .position(|d| d.id() == key || (mac.is_some() && d.mac == mac) || ip.is_some_and(|ip| d.ips.contains(&ip)));
        if let Some(at) = exact {
            return Ok(at);
        }
        let named: Vec<usize> = (0..self.devices.len())
            .filter(|n| !key.is_empty() && self.devices[*n].title().eq_ignore_ascii_case(key))
            .collect();
        match named[..] {
            [at] => Ok(at),
            [] => Err(format!("no device {key}")),
            _ => Err(format!("several devices are called {key}: give the address of one")),
        }
    }

    /// The part of the last `slots` half hours, since it is known, when the device was there.
    fn ratio(&self, d: &Device, now: i64, slots: i64) -> Option<f64> {
        let end = now.div_euclid(SLOT).min(self.slot);
        let start = (end - slots + 1).max(d.first.div_euclid(SLOT)).max(self.slot - SLOTS + 1);
        let looked: Vec<i64> = (start..=end).filter(|s| self.looked.get(*s)).collect();
        if looked.is_empty() || d.first == 0 {
            return None;
        }
        let there = looked.iter().filter(|s| d.up.get(**s)).count();
        #[allow(clippy::cast_precision_loss)]
        Some((there as f64 / looked.len() as f64 * 1000.0).round() / 1000.0)
    }

    fn view(&self, d: &Device, now: i64) -> View {
        View {
            id: d.id(),
            title: d.title(),
            name: d.name.clone(),
            hostname: d.hostname.clone(),
            label: d.label.clone(),
            model: d.model.clone(),
            vendor: d.vendor.unwrap_or_default().to_owned(),
            mac: d.mac.map(|m| m.to_string()),
            private_mac: d.vendor.is_none() && d.mac.is_some_and(|m| oui::is_private(m.0)),
            ips: d.ips.clone(),
            kind: d.kind(self.gateway),
            gateway: self.gateway.is_some_and(|g| d.ips.contains(&IpAddr::V4(g))),
            this: d.this,
            known: d.known,
            ignored: d.ignored,
            manual: d.manual,
            online: d.online,
            notes: d.notes.clone(),
            tags: d.tags.clone(),
            services: d.services.clone(),
            ports: d.ports.clone(),
            first_seen: d.first,
            last_seen: d.last,
            latency_ms: d.latency.filter(|_| d.online).map(|l| f64::from(l / 10) / 100.0),
            day: self.ratio(d, now, DAY_SLOTS),
            week: self.ratio(d, now, SLOTS),
            traffic: d.ips.iter().find_map(|ip| match ip {
                IpAddr::V4(ip) => self.traffic.get(ip).copied(),
                IpAddr::V6(_) => None,
            }),
        }
    }

    fn history(&self, d: &Device, now: i64) -> History {
        let end = now.div_euclid(SLOT);
        let slots = (end - SLOTS + 1..=end)
            .map(|s| {
                if s > self.slot || s <= self.slot - SLOTS || !self.looked.get(s) {
                    '-'
                } else if d.up.get(s) {
                    '1'
                } else {
                    '0'
                }
            })
            .collect();
        History {
            slot_seconds: SLOT,
            until: (end + 1) * SLOT,
            slots,
        }
    }

    fn change(&mut self, at: usize, change: &Change) -> Result<(), String> {
        // everything is checked before anything is changed
        let name = change.name.as_deref().map(check_name).transpose()?;
        let notes = change.notes.as_deref().map(check_notes).transpose()?;
        let tags = change.tags.as_deref().map(check_tags).transpose()?;
        let d = &mut self.devices[at];
        if let Some(v) = name {
            d.name = v;
        }
        if let Some(v) = notes {
            d.notes = v;
        }
        if let Some(v) = tags {
            d.tags = v;
        }
        if let Some(v) = change.known {
            d.known = v;
        }
        if let Some(v) = change.ignored {
            d.ignored = v;
        }
        Ok(())
    }

    fn add(&mut self, new: &New, now: i64) -> Result<usize, String> {
        let text = |t: &str| (!t.trim().is_empty()).then(|| t.trim().to_owned());
        let mac: Option<Mac> = text(&new.mac).map(|t| t.parse()).transpose()?;
        let ip: Option<IpAddr> = text(&new.ip)
            .map(|t| t.parse().map_err(|_| format!("{t:?} is not an IP address")))
            .transpose()?;
        if mac.is_none() && ip.is_none() {
            return Err("an IP address or a hardware address is needed".to_owned());
        }
        if mac.is_some_and(|m| !m.is_device()) || ip.is_some_and(|i| i.is_loopback() || i.is_multicast() || i.is_unspecified()) {
            return Err("this is not the address of a device".to_owned());
        }
        let taken = self
            .devices
            .iter()
            .find(|d| (mac.is_some() && d.mac == mac) || ip.is_some_and(|i| d.ips.contains(&i)));
        if let Some(d) = taken {
            return Err(format!("this address is already the one of {}", d.title()));
        }
        if self.devices.len() >= MAX_DEVICES {
            return Err(format!("{MAX_DEVICES} devices at most"));
        }
        let d = Device {
            mac,
            ips: ip.into_iter().collect(),
            name: check_name(&new.name)?,
            notes: check_notes(&new.notes)?,
            tags: check_tags(&new.tags)?,
            known: true,
            manual: true,
            first: now,
            rank: u8::MAX,
            vendor: vendor_of(mac),
            ..Device::default()
        };
        self.devices.push(d);
        Ok(self.devices.len() - 1)
    }
}

/// Something asked of the list, by the interface or the command line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "lowercase", deny_unknown_fields)]
pub enum Action {
    List,
    Show { device: String },
    Set { device: String, change: Change },
    Add { new: New },
    Forget { device: String },
    /// Every device becomes a known one.
    Accept,
    /// Ask for a scan now.
    Scan,
    /// Keep which of the ports that were looked at (`22,8000-8010`) are open.
    Ports { device: String, looked: String, open: Vec<u16> },
}

/// The list of the devices of this machine.
#[derive(Debug, Default)]
pub struct Registry {
    inner: Mutex<Option<Inventory>>,
    asked: tokio::sync::Notify,
    scanning: AtomicBool,
}

fn file(state_dir: &Path) -> PathBuf {
    state_dir.join("devices")
}

impl Registry {
    fn with<T>(&self, state_dir: &Path, work: impl FnOnce(&mut Inventory) -> T) -> T {
        let mut g = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        work(g.get_or_insert_with(|| Inventory::load(&file(state_dir))))
    }

    /// Changes the list and writes it.
    fn change<T>(&self, state_dir: &Path, work: impl FnOnce(&mut Inventory) -> Result<T, String>) -> Result<T, String> {
        self.with(state_dir, |inv| {
            let out = work(inv)?;
            inv.save(&file(state_dir))?;
            Ok(out)
        })
    }

    /// All the devices.
    pub fn overview(&self, state_dir: &Path) -> Overview {
        let now = time::now();
        self.with(state_dir, |inv| Overview {
            devices: inv.devices.iter().map(|d| inv.view(d, now)).collect(),
            networks: inv.networks.clone(),
            scanned: inv.scanned,
            scanning: self.scanning.load(Ordering::Relaxed),
        })
    }

    /// One device and its history.
    ///
    /// # Errors
    /// If there is no such device.
    pub fn show(&self, state_dir: &Path, key: &str) -> Result<(View, History), String> {
        let now = time::now();
        self.with(state_dir, |inv| {
            let d = &inv.devices[inv.find(key)?];
            Ok((inv.view(d, now), inv.history(d, now)))
        })
    }

    /// Asks for a scan: it starts within a moment, in the service.
    pub fn ask_scan(&self) {
        self.scanning.store(true, Ordering::Relaxed);
        self.asked.notify_one();
    }

    /// Does what is asked. The answer is what the command line prints with `--json`.
    ///
    /// # Errors
    /// Why it cannot be done, in words.
    pub fn act(&self, state_dir: &Path, action: &Action) -> Result<serde_json::Value, String> {
        match action {
            Action::List => Ok(json(&self.overview(state_dir))),
            Action::Show { device } => {
                let (view, history) = self.show(state_dir, device)?;
                Ok(serde_json::json!({ "device": view, "history": history }))
            }
            Action::Set { device, change } => self.change(state_dir, |inv| {
                let at = inv.find(device)?;
                inv.change(at, change)?;
                Ok(json(&inv.view(&inv.devices[at], time::now())))
            }),
            Action::Add { new } => self.change(state_dir, |inv| {
                let now = time::now();
                let at = inv.add(new, now)?;
                Ok(json(&inv.view(&inv.devices[at], now)))
            }),
            Action::Forget { device } => self.change(state_dir, |inv| {
                let at = inv.find(device)?;
                let title = inv.devices.remove(at).title();
                Ok(serde_json::json!({ "title": title }))
            }),
            Action::Accept => self.change(state_dir, |inv| {
                let mut count = 0;
                for d in inv.devices.iter_mut().filter(|d| !d.known) {
                    d.known = true;
                    count += 1;
                }
                Ok(serde_json::json!({ "accepted": count }))
            }),
            Action::Scan => {
                self.ask_scan();
                Ok(serde_json::json!({ "ok": true }))
            }
            Action::Ports { device, looked, open } => self.change(state_dir, |inv| {
                let looked = tools::parse_ports(looked, tools::MAX_PORTS)?;
                let at = inv.find(device)?;
                let ports = &mut inv.devices[at].ports;
                // what was not looked at stays as it was
                ports.retain(|p| looked.binary_search(p).is_err());
                ports.extend(open.iter().filter(|p| looked.binary_search(p).is_ok()));
                ports.sort_unstable();
                ports.dedup();
                ports.truncate(256);
                Ok(serde_json::json!({ "ports": ports }))
            }),
        }
    }

    /// What the next scan needs to know.
    fn brief(&self, state_dir: &Path, ports: Vec<u16>, whole: bool) -> scan::Ask {
        let now = time::now();
        self.with(state_dir, |inv| scan::Ask {
            ports,
            known: inv
                .devices
                .iter()
                .map(|d| scan::Known {
                    mac: d.mac,
                    ips: d.ips.clone(),
                    ports: d.ports.clone(),
                    fresh: !whole && d.looked <= now && now - d.looked < LOOK_AGAIN,
                })
                .collect(),
        })
    }

    /// Takes in what a scan found; returns the titles of the new devices. The file is only written when a device
    /// appears, or every half hour: the disks can sleep.
    ///
    /// # Errors
    /// If the clock of the machine is not set, or the file cannot be written.
    fn take(&self, state_dir: &Path, found: scan::Findings, now: i64, always: bool) -> Result<Vec<String>, String> {
        if now < CLOCK_SET {
            return Err("the clock of the machine is not set: the devices are not recorded".to_owned());
        }
        self.with(state_dir, |inv| {
            let (slot, count) = (inv.slot, inv.devices.len());
            let new = inv.merge(found, now);
            if always || inv.slot != slot || inv.devices.len() != count || !new.is_empty() {
                inv.save(&file(state_dir))?;
            }
            Ok(new)
        })
    }

    /// Looks at the network once and waits for the end (for the command line, without the service).
    ///
    /// # Errors
    /// As [`Registry::take`].
    pub async fn scan_here(
        &self,
        state_dir: &Path,
        runner: std::sync::Arc<dyn feroxd_sys::exec::Runner>,
        ports: Vec<u16>,
    ) -> Result<Vec<String>, String> {
        let found = scan::run(runner, self.brief(state_dir, ports, true)).await;
        self.take(state_dir, found, time::now(), true)
    }
}

/// A value as JSON. Nothing here can fail to be written.
fn json<T: Serialize>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or_default()
}

/// The list as a table for a spreadsheet.
#[must_use]
pub fn to_csv(devices: &[View]) -> String {
    csv_of(&devices.iter().map(json).collect::<Vec<_>>())
}

/// The same from the JSON of the views, which is what the command line gets from the service.
#[must_use]
pub fn csv_of(devices: &[serde_json::Value]) -> String {
    use serde_json::Value;
    const COLUMNS: [&str; 18] = [
        "title", "hostname", "ips", "mac", "vendor", "model", "kind", "online", "known", "ports", "services", "tags",
        "first_seen", "last_seen", "latency_ms", "day", "week", "notes",
    ];
    fn text(v: &Value) -> String {
        match v {
            Value::Null => String::new(),
            Value::String(s) => s.clone(),
            Value::Array(l) => l.iter().map(text).collect::<Vec<_>>().join(","),
            other => other.to_string(),
        }
    }
    let cell = |column: &str, v: &Value| {
        let text = match (column, v.as_u64()) {
            ("first_seen" | "last_seen", Some(0)) => String::new(),
            ("first_seen" | "last_seen", Some(t)) => time::UtcTime::from_unix(t).to_rfc3339(),
            _ => text(v),
        };
        // a name comes from the network: a spreadsheet must not take it for a formula
        let guard = if text.starts_with(['=', '+', '-', '@', '\t']) { "'" } else { "" };
        format!("\"{guard}{}\"", text.replace('"', "\"\""))
    };
    let mut out = COLUMNS.join(",");
    out.push_str("\r\n");
    for d in devices {
        let row: Vec<String> = COLUMNS.iter().map(|c| cell(c, d.get(c).unwrap_or(&Value::Null))).collect();
        out.push_str(&row.join(","));
        out.push_str("\r\n");
    }
    out
}

/// Tells about devices never seen before: in the journal, and to the notification address when it is wanted.
fn tell_new(state: &crate::api::AppState, new: &[String], notify: bool) {
    if new.is_empty() {
        return;
    }
    let mut text = new.iter().take(10).cloned().collect::<Vec<_>>().join("\n");
    if new.len() > 10 {
        text.push_str(&format!("\n+ {}", new.len() - 10));
    }
    state
        .journal
        .warn("devices", &format!("new on the network: {}", text.replace('\n', "; ")));
    if notify {
        crate::notify::event(state, crate::notify::Event::NewDevice, "New device on the network", &text);
    }
}

/// Runs for as long as the service: looks at the network every few minutes, and when somebody asks. The settings are
/// read again each time, so a change applies without a restart.
pub async fn run(state: Shared, config_path: PathBuf) {
    // the start of the machine has better to do
    let mut next = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let asked = tokio::select! {
            () = state.devices.asked.notified() => true,
            () = tokio::time::sleep(Duration::from_secs(30)) => false,
        };
        // the terminals of pages that are gone (an SSH session would keep the other machine busy)
        crate::terminal::sweep();
        if !asked && tokio::time::Instant::now() < next {
            continue;
        }
        let path = config_path.clone();
        let config = tokio::task::spawn_blocking(move || crate::config::Config::load(&path).unwrap_or_default())
            .await
            .unwrap_or_default();
        if !asked && !config.devices_scan {
            continue;
        }
        next = tokio::time::Instant::now() + Duration::from_secs(u64::from(config.devices_scan_minutes) * 60);
        state.devices.scanning.store(true, Ordering::Relaxed);
        let (s, ports) = (state.clone(), config.device_ports());
        let brief = tokio::task::spawn_blocking(move || s.devices.brief(&s.state_dir, ports, asked)).await;
        if let Ok(brief) = brief {
            let found = scan::run(state.runner.clone(), brief).await;
            let s = state.clone();
            let _ = tokio::task::spawn_blocking(move || match s.devices.take(&s.state_dir, found, time::now(), asked) {
                Ok(new) => tell_new(&s, &new, config.devices_alert_new),
                Err(e) => s.journal.warn("devices", &e),
            })
            .await;
        }
        state.devices.scanning.store(false, Ordering::Relaxed);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use names::Clues;

    const T0: i64 = 1_800_000_000 / SLOT * SLOT;

    fn mac(n: u8) -> Mac {
        Mac([0xB8, 0x27, 0xEB, 0, 0, n])
    }

    fn ip(n: u8) -> IpAddr {
        Ipv4Addr::new(192, 168, 1, n).into()
    }

    fn seen(m: u8, i: u8) -> scan::Seen {
        scan::Seen {
            mac: Some(mac(m)),
            ips: vec![ip(i)],
            latency: Some(1000),
            ..scan::Seen::default()
        }
    }

    fn found(seen: Vec<scan::Seen>) -> scan::Findings {
        scan::Findings {
            seen,
            networks: vec!["192.168.1.0/24".into()],
            gateway: Some(Ipv4Addr::new(192, 168, 1, 1)),
            ..scan::Findings::default()
        }
    }

    #[test]
    fn hardware_addresses_are_read_in_every_form() {
        for text in ["00:1b:21:0a:0b:0c", "0:1b:21:a:b:c", "00-1B-21-0A-0B-0C"] {
            assert_eq!(text.parse::<Mac>().unwrap().to_string(), "00:1b:21:0a:0b:0c");
        }
        for bad in ["", "00:1b:21:0a:0b", "00:1b:21:0a:0b:0c:0d", "00:1b:21:0a:0b:0g", "001b210a0b0c", "00:+b:21:0a:0b:0c"] {
            assert!(bad.parse::<Mac>().is_err(), "{bad}");
        }
        assert!(!Mac([0xFF; 6]).is_device() && !Mac([0; 6]).is_device() && mac(1).is_device());
    }

    #[test]
    fn only_what_comes_after_the_first_look_is_new() {
        let mut inv = Inventory::default();
        assert!(inv.merge(found(vec![seen(1, 1), seen(2, 2)]), T0).is_empty());
        let new = inv.merge(found(vec![seen(1, 1), seen(3, 3)]), T0 + 300);
        assert_eq!(new.len(), 1);
        assert!(new[0].contains("192.168.1.3") && new[0].contains("Raspberry Pi"), "{new:?}");
        assert!(inv.merge(found(vec![seen(3, 3)]), T0 + 600).is_empty(), "told once");
        let online: Vec<bool> = inv.devices.iter().map(|d| d.online).collect();
        assert_eq!(online, [false, false, true]);
        assert_eq!(inv.view(&inv.devices[0], T0 + 600).kind, "router");
    }

    #[test]
    fn an_address_follows_the_device_that_has_it() {
        let mut inv = Inventory::default();
        inv.merge(found(vec![seen(1, 10)]), T0);
        inv.merge(found(vec![seen(1, 11), seen(2, 10)]), T0 + 300);
        assert_eq!(inv.devices[0].ips, [ip(11)]);
        assert_eq!(inv.devices[1].ips, [ip(10)]);
        assert_eq!(inv.find("192.168.1.10").unwrap(), 1);
        assert_eq!(inv.find(&mac(1).to_string()).unwrap(), 0);
        assert_eq!(inv.find("b827eb000001").unwrap(), 0);
        assert!(inv.find("Raspberry Pi").is_err(), "two have this name");
    }

    #[test]
    fn a_device_added_by_hand_gets_its_hardware_address_when_it_is_seen() {
        let mut inv = Inventory::default();
        inv.merge(found(vec![]), T0);
        let new = New { name: "Router".into(), ip: "192.168.1.7".into(), ..New::default() };
        let at = inv.add(&new, T0).unwrap();
        assert_eq!(inv.devices[at].id(), "ip-192.168.1.7");
        assert!(inv.add(&new, T0).is_err(), "twice the same address");
        assert!(inv.merge(found(vec![seen(7, 7)]), T0 + 300).is_empty(), "not a surprise");
        assert_eq!(inv.devices.len(), 1);
        assert_eq!(inv.devices[0].mac, Some(mac(7)));
        assert_eq!(inv.devices[0].title(), "Router");
        for bad in [New::default(), New { ip: "x".into(), ..New::default() }, New { ip: "127.0.0.1".into(), ..New::default() }, New { mac: "ff:ff:ff:ff:ff:ff".into(), ..New::default() }] {
            assert!(inv.add(&bad, T0).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_part_of_the_time_it_was_there() {
        let mut inv = Inventory::default();
        for n in 0..10 {
            let list = if n % 2 == 0 { vec![seen(1, 1), seen(2, 2)] } else { vec![seen(2, 2)] };
            inv.merge(found(list), T0 + n * SLOT);
        }
        let now = T0 + 9 * SLOT;
        assert_eq!(inv.ratio(&inv.devices[0], now, DAY_SLOTS), Some(0.5));
        assert_eq!(inv.ratio(&inv.devices[1], now, SLOTS), Some(1.0));
        // the service was off for a day: what was not looked at does not count
        inv.merge(found(vec![seen(1, 1)]), now + 86_400);
        assert_eq!(inv.ratio(&inv.devices[0], now + 86_400, DAY_SLOTS), Some(1.0));
        let h = inv.history(&inv.devices[0], now + 86_400);
        assert_eq!(h.slots.len(), 336);
        assert!(h.slots.ends_with("-1") && h.slots.contains("1010101010"), "{}", h.slots);
        // a week later nothing of it is left, and a clock that goes back does not break anything
        inv.merge(found(vec![seen(2, 2)]), now + 20 * 86_400);
        assert_eq!(inv.ratio(&inv.devices[0], now + 20 * 86_400, SLOTS), Some(0.0));
        inv.merge(found(vec![seen(2, 2)]), T0);
        assert_eq!(inv.slot, T0 / SLOT);
    }

    #[test]
    fn a_device_nobody_kept_is_forgotten_after_a_month() {
        let mut inv = Inventory::default();
        inv.merge(found(vec![seen(1, 1), seen(2, 2)]), T0);
        inv.change(1, &Change { name: Some("Mine".into()), ..Change::default() }).unwrap();
        inv.merge(found(vec![]), T0 + FORGET_AFTER + 1);
        assert_eq!(inv.devices.len(), 1);
        assert_eq!(inv.devices[0].name, "Mine");
    }

    #[test]
    fn the_list_is_written_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let reg = Registry::default();
        let mut s = seen(1, 1);
        s.ports = Some(vec![22, 443]);
        s.clues = Clues { mdns: Some("pi".into()), dns: Some("pi.home".into()), model: Some("Model\tB".into()), ..Clues::default() };
        s.clues.services.insert("_ssh._tcp".into());
        reg.take(dir.path(), found(vec![s]), T0, false).unwrap();
        let change = Change { notes: Some("one\ntwo\t\\three".into()), tags: Some(vec!["lab".into(), " lab ".into(), "é".into()]), known: Some(true), ..Change::default() };
        reg.act(dir.path(), &Action::Set { device: "pi".into(), change }).unwrap();
        let before = reg.with(dir.path(), |i| i.devices.clone());
        let again = Registry::default();
        let after = again.with(dir.path(), |i| (i.devices.clone(), i.scanned, i.networks.clone()));
        assert_eq!(before, after.0);
        assert_eq!((after.1, after.2), (T0, vec!["192.168.1.0/24".to_owned()]));
        assert_eq!(after.0[0].tags, ["lab", "é"]);
        assert_eq!(after.0[0].notes, "one\ntwo\t\\three");
        assert_eq!(after.0[0].hostname, "pi");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(file(dir.path())).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // a file that is damaged gives what can be read of it
        std::fs::write(file(dir.path()), "#feroxd-devices 1\tx\n\t\t\nrubbish\n").unwrap();
        assert!(Registry::default().overview(dir.path()).devices.is_empty());
    }

    #[test]
    fn a_change_that_is_not_acceptable_changes_nothing() {
        let mut inv = Inventory::default();
        inv.merge(found(vec![seen(1, 1)]), T0);
        for bad in [
            Change { name: Some("a\nb".into()), ..Change::default() },
            Change { name: Some("x".repeat(65)), known: Some(true), ..Change::default() },
            Change { tags: Some(vec!["a,b".into()]), known: Some(true), ..Change::default() },
            Change { notes: Some("x".repeat(501)), known: Some(true), ..Change::default() },
        ] {
            assert!(inv.change(0, &bad).is_err());
        }
        assert!(!inv.devices[0].known);
    }

    #[test]
    fn the_ports_that_were_not_looked_at_stay() {
        let dir = tempfile::tempdir().unwrap();
        let reg = Registry::default();
        let mut s = seen(1, 1);
        s.ports = Some(vec![22, 80, 443]);
        reg.take(dir.path(), found(vec![s]), T0, false).unwrap();
        let ports = Action::Ports { device: "192.168.1.1".into(), looked: "80-90".into(), open: vec![81, 9999] };
        assert_eq!(reg.act(dir.path(), &ports).unwrap()["ports"], serde_json::json!([22, 81, 443]));
    }

    #[test]
    fn the_clock_must_be_set() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Registry::default().take(dir.path(), found(vec![seen(1, 1)]), 1000, true).is_err());
    }

    #[test]
    fn the_better_name_stays() {
        let mut inv = Inventory::default();
        let named = |mdns: Option<&str>, dns: &str| {
            let mut s = seen(1, 1);
            s.clues.mdns = mdns.map(str::to_owned);
            s.clues.dns = Some(dns.to_owned());
            s
        };
        inv.merge(found(vec![named(None, "host-1.home")]), T0);
        assert_eq!(inv.devices[0].hostname, "host-1.home");
        inv.merge(found(vec![named(Some("pi"), "host-1.home")]), T0 + 300);
        inv.merge(found(vec![named(None, "host-1.home")]), T0 + 600);
        assert_eq!(inv.devices[0].hostname, "pi");
    }

    #[test]
    fn a_name_of_the_network_is_not_a_formula_of_a_spreadsheet() {
        let mut inv = Inventory::default();
        let mut s = seen(1, 1);
        s.clues.label = Some("=cmd|\"x\"".into());
        inv.merge(found(vec![s]), T0);
        let csv = to_csv(&[inv.view(&inv.devices[0], T0)]);
        assert!(csv.lines().nth(1).unwrap().starts_with("\"'=cmd|\"\"x\"\"\","), "{csv}");
    }
}
