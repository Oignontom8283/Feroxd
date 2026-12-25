//! Being found on the network, without a program apart: Feroxd answers multicast DNS (`nas.local` and the services of
//! the shares, for Mac, Linux and recent Windows: [`mdns`]) and WS-Discovery (the NAS in the "Network" of Windows
//! Explorer: [`wsd`]). Each one is a setting (`mdns`, `wsd`).
//!
//! Every thirty seconds the configuration, the addresses of the machine and the shares are read again, and what is
//! announced follows: a share served by SMB, SFTP or WebDAV adds its service, an address that changes is announced.
//! A responder of the machine that already does the work (Avahi, wsdd) is left alone and the journal says so once:
//! two responders for one name would contradict each other.

pub mod dns;
pub mod mdns;
pub mod wsd;

use crate::api::Shared;
use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::watch;

/// How often what is announced is looked at again.
const EVERY: Duration = Duration::from_secs(30);

/// An address of the machine on a network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Iface {
    pub addr: Ipv4Addr,
    pub prefix: u8,
}

impl Iface {
    /// Is `ip` on the network of this address?
    #[must_use]
    pub fn holds(&self, ip: Ipv4Addr) -> bool {
        let mask = if self.prefix == 0 {
            0
        } else {
            u32::MAX << (32 - u32::from(self.prefix.min(32)))
        };
        u32::from(ip) & mask == u32::from(self.addr) & mask
    }
}

/// A service announced by multicast DNS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// Its type, `_smb._tcp`.
    pub kind: &'static str,
    pub port: u16,
    pub txt: Vec<String>,
}

/// What the machine says of itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advert {
    /// Its name, without `.local`.
    pub host: String,
    pub ifaces: Vec<Iface>,
    pub offers: Vec<Offer>,
    /// The Windows workgroup (Samba's, `WORKGROUP` without it).
    pub workgroup: String,
}

/// The ports of the web interface, for WebDAV.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ports {
    pub http: Option<u16>,
    pub https: Option<u16>,
}

/// Runs for as long as the service: starts, changes and stops the two responders as the settings say.
pub async fn run(state: Shared, config_path: PathBuf, ports: Ports) {
    let (mdns_tx, mdns_rx) = watch::channel(None);
    let (wsd_tx, wsd_rx) = watch::channel(None);
    tokio::spawn(mdns::run(state.clone(), mdns_rx));
    tokio::spawn(wsd::run(state.clone(), wsd_rx, machine_uuid()));
    let mut told = HashSet::new();
    loop {
        let (s, p) = (state.clone(), config_path.clone());
        if let Ok((m, w, notes)) = tokio::task::spawn_blocking(move || plan(&s, &p, ports)).await {
            for note in notes {
                if told.insert(note.clone()) {
                    state.journal.warn("discovery", &note);
                }
            }
            for (tx, value) in [(&mdns_tx, m), (&wsd_tx, w)] {
                tx.send_if_modified(|now| {
                    let changed = *now != value;
                    *now = value;
                    changed
                });
            }
        }
        tokio::time::sleep(EVERY).await;
    }
}

/// What each responder must announce (None: it is off), and what the journal should be told.
fn plan(
    state: &crate::api::AppState,
    config_path: &Path,
    ports: Ports,
) -> (Option<Advert>, Option<Advert>, Vec<String>) {
    let config = crate::config::Config::load(config_path).unwrap_or_default();
    let mut notes = Vec::new();
    if !config.mdns && !config.wsd {
        return (None, None, notes);
    }
    let advert = advert(state, ports);
    if advert.ifaces.is_empty() {
        return (None, None, notes);
    }
    let real = state.runner.is_real();
    let mut mdns = config.mdns.then(|| advert.clone());
    if mdns.is_some() && real && running(|comm, _| comm == "avahi-daemon") {
        notes.push("avahi-daemon answers multicast DNS on this machine: Feroxd leaves it to it (`systemctl disable --now avahi-daemon` for Feroxd to answer)".to_owned());
        mdns = None;
    }
    let mut wsd = config.wsd.then_some(advert);
    if wsd.is_some()
        && real
        && running(|comm, line| comm == "wsdd" || comm == "wsdd2" || line.contains("/wsdd"))
    {
        notes.push("wsdd answers WS-Discovery on this machine: Feroxd leaves it to it (`systemctl disable --now wsdd-server` or `wsdd` for Feroxd to answer)".to_owned());
        wsd = None;
    }
    (mdns, wsd, notes)
}

/// Is a process of the machine (other than this one) such that `is(name, command line)`?
fn running(is: impl Fn(&str, &str) -> bool) -> bool {
    let me = std::process::id().to_string();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return false;
    };
    dir.flatten().any(|e| {
        let pid = e.file_name();
        let pid = pid.to_string_lossy();
        if !pid.bytes().all(|b| b.is_ascii_digit()) || pid == me {
            return false;
        }
        let comm = std::fs::read_to_string(e.path().join("comm")).unwrap_or_default();
        let line = std::fs::read(e.path().join("cmdline")).unwrap_or_default();
        is(
            comm.trim(),
            &String::from_utf8_lossy(&line).replace('\0', " "),
        )
    })
}

/// The name, the addresses, the services and the workgroup of the machine now.
fn advert(state: &crate::api::AppState, ports: Ports) -> Advert {
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .and_then(|h| h.trim().split('.').next().map(str::to_owned))
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "feroxd".to_owned());
    let ifaces = state
        .runner
        .run("ip", &["-o", "-4", "addr", "show"], Duration::from_secs(5))
        .ok()
        .filter(|o| o.success())
        .map(|o| parse_ip_addr(&o.stdout))
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| primary_address().into_iter().collect());
    let shares = state.shares.all().unwrap_or_default();
    let served = |service: &str| shares.iter().any(|s| s.served_by(service));
    let mut offers = Vec::new();
    let samba_runs = served("smb")
        && state
            .runner
            .run(
                "systemctl",
                &["is-active", "--quiet", "smbd"],
                Duration::from_secs(5),
            )
            .is_ok_and(|o| o.success());
    if samba_runs {
        offers.push(Offer {
            kind: "_smb._tcp",
            port: 445,
            txt: Vec::new(),
        });
        // the icon of the Finder
        offers.push(Offer {
            kind: "_device-info._tcp",
            port: 0,
            txt: vec!["model=Xserve".to_owned()],
        });
        if let Some(disks) = time_machine_txt(&shares) {
            offers.push(Offer {
                kind: "_adisk._tcp",
                port: 9,
                txt: disks,
            });
        }
    }
    if served("sftp") {
        offers.push(Offer {
            kind: "_sftp-ssh._tcp",
            port: 22,
            txt: Vec::new(),
        });
    }
    if served("webdav") {
        let path = format!("path={}/", crate::webdav::PREFIX);
        if let Some(port) = ports.https {
            offers.push(Offer {
                kind: "_webdavs._tcp",
                port,
                txt: vec![path.clone()],
            });
        }
        if let Some(port) = ports.http {
            offers.push(Offer {
                kind: "_webdav._tcp",
                port,
                txt: vec![path],
            });
        }
    }
    let workgroup = std::fs::read_to_string(&state.samba_files.0)
        .ok()
        .and_then(|t| workgroup_of(&t))
        .unwrap_or_else(|| "WORKGROUP".to_owned());
    Advert {
        host,
        ifaces,
        offers,
        workgroup,
    }
}

/// The text of `_adisk._tcp`, by which a Mac finds the shares it may back up into with Time Machine: one `dkN` per
/// share (`adVF=0x82`: a Time Machine disk over SMB).
fn time_machine_txt(shares: &[crate::shares::ShareDef]) -> Option<Vec<String>> {
    let disks: Vec<String> = shares
        .iter()
        .filter(|s| s.served_by("smb") && s.time_machine)
        .enumerate()
        .map(|(n, s)| format!("dk{n}=adVN={},adVF=0x82", s.name))
        .collect();
    if disks.is_empty() {
        return None;
    }
    Some(
        std::iter::once("sys=waMa=0,adVF=0x100".to_owned())
            .chain(disks)
            .collect(),
    )
}

/// The addresses of `ip -o -4 addr show`, without the loopback ones.
fn parse_ip_addr(text: &str) -> Vec<Iface> {
    text.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            words.find(|w| *w == "inet")?;
            let (addr, prefix) = words.next()?.split_once('/')?;
            let addr: Ipv4Addr = addr.parse().ok()?;
            let prefix: u8 = prefix.parse().ok().filter(|p| *p <= 32)?;
            (!addr.is_loopback() && !addr.is_link_local()).then_some(Iface { addr, prefix })
        })
        .collect()
}

/// Without `ip`: the address the machine would use to reach the multicast group (a /24 is supposed).
fn primary_address() -> Option<Iface> {
    let s = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect((mdns::GROUP, mdns::PORT)).ok()?;
    match s.local_addr().ok()? {
        SocketAddr::V4(a) if !a.ip().is_unspecified() => Some(Iface {
            addr: *a.ip(),
            prefix: 24,
        }),
        _ => None,
    }
}

/// `workgroup = NAME` of the `[global]` section of `smb.conf`.
fn workgroup_of(text: &str) -> Option<String> {
    let mut global = true;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            global = line.eq_ignore_ascii_case("[global]");
        } else if global
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("workgroup")
        {
            let value = value.trim();
            return (!value.is_empty()).then(|| value.to_owned());
        }
    }
    None
}

/// The identity of this machine in WS-Discovery: made from `/etc/machine-id`, so it stays the same across restarts
/// (Windows remembers it).
fn machine_uuid() -> String {
    use sha2::{Digest, Sha256};
    let seed = std::fs::read_to_string("/etc/machine-id")
        .or_else(|_| std::fs::read_to_string("/proc/sys/kernel/hostname"))
        .unwrap_or_default();
    let digest = Sha256::digest(format!("feroxd-wsd:{}", seed.trim()));
    uuid_text(&digest[..16])
}

/// A UUID (version 5 form) from 16 bytes.
fn uuid_text(bytes: &[u8]) -> String {
    let mut b = [0u8; 16];
    b.copy_from_slice(&bytes[..16]);
    b[6] = (b[6] & 0x0F) | 0x50;
    b[8] = (b[8] & 0x3F) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

/// A random UUID (version 4), for the identifiers of messages.
fn random_uuid() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::fill(&mut b);
    b[6] = (b[6] & 0x0F) | 0x40;
    let mut text = uuid_text(&b);
    // version 4, not the 5 that uuid_text writes
    text.replace_range(14..15, "4");
    text
}

/// A UDP socket on `port` of every address, in the multicast `group` on each network of `ifaces`.
fn multicast_socket(
    group: Ipv4Addr,
    port: u16,
    ifaces: &[Iface],
) -> std::io::Result<tokio::net::UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    #[cfg(unix)]
    s.set_reuse_port(true)?;
    s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
    s.set_multicast_ttl_v4(if port == mdns::PORT { 255 } else { 1 })?;
    s.set_multicast_loop_v4(false)?;
    let joined = ifaces
        .iter()
        .filter(|i| s.join_multicast_v4(&group, &i.addr).is_ok())
        .count();
    if joined == 0 {
        return Err(std::io::Error::other(format!(
            "cannot join the multicast group {group}"
        )));
    }
    s.set_nonblocking(true)?;
    tokio::net::UdpSocket::from_std(s.into())
}

/// Sends to the multicast `group` through the network of `iface`.
pub(crate) async fn send_multicast(
    socket: &tokio::net::UdpSocket,
    iface: Iface,
    group: Ipv4Addr,
    port: u16,
    bytes: &[u8],
) {
    if socket2::SockRef::from(socket)
        .set_multicast_if_v4(&iface.addr)
        .is_ok()
    {
        let _ = socket.send_to(bytes, (group, port)).await;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_addresses_come_from_ip_without_loopback() {
        let text = "1: lo    inet 127.0.0.1/8 scope host lo\\       valid_lft forever\n\
                    2: eth0    inet 192.168.1.200/24 brd 192.168.1.255 scope global eth0\\       valid_lft forever\n\
                    3: eth1    inet 169.254.3.4/16 scope link eth1\n";
        let l = parse_ip_addr(text);
        assert_eq!(
            l,
            vec![Iface {
                addr: Ipv4Addr::new(192, 168, 1, 200),
                prefix: 24
            }]
        );
        assert!(l[0].holds(Ipv4Addr::new(192, 168, 1, 42)));
        assert!(!l[0].holds(Ipv4Addr::new(192, 168, 2, 42)));
        assert!(
            Iface {
                addr: Ipv4Addr::new(10, 0, 0, 1),
                prefix: 0
            }
            .holds(Ipv4Addr::new(8, 8, 8, 8))
        );
    }

    #[test]
    fn the_time_machine_shares_are_listed_for_the_macs() {
        let mut list = Vec::new();
        assert_eq!(time_machine_txt(&list), None);
        let def = |name: &str, tm: bool| {
            let mut d: crate::shares::ShareDef = toml::from_str("path = \"/srv/x\"\n").unwrap();
            d.name = name.to_owned();
            d.time_machine = tm;
            d
        };
        list.push(def("Docs", false));
        list.push(def("Backups", true));
        list.push(def("Mac", true));
        assert_eq!(
            time_machine_txt(&list).unwrap(),
            vec![
                "sys=waMa=0,adVF=0x100",
                "dk0=adVN=Backups,adVF=0x82",
                "dk1=adVN=Mac,adVF=0x82"
            ]
        );
    }

    #[test]
    fn the_workgroup_is_read_from_the_global_section() {
        let conf = "[global]\n   Workgroup = MAISON\n[Main]\n workgroup = NO\n";
        assert_eq!(workgroup_of(conf).as_deref(), Some("MAISON"));
        assert_eq!(workgroup_of("[Main]\nworkgroup = X\n"), None);
    }

    #[test]
    fn uuids_have_their_version_and_stay_the_same() {
        let a = uuid_text(&[0xAB; 16]);
        assert_eq!(a, "abababab-abab-5bab-abab-abababababab");
        assert_eq!(&random_uuid()[14..15], "4");
        assert_ne!(random_uuid(), random_uuid());
    }
}
