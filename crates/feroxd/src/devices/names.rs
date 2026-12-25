//! What the devices say of themselves: multicast DNS (services, names, models), UPnP, NetBIOS names (Windows, Samba),
//! and the names the DNS server of the network knows. One ordinary UDP socket asks everything and hears the answers.
//!
//! Every text comes from the network: it is cut, cleaned and counted before it is kept, and a device only speaks for the
//! address it answers from.

use super::platform::Interface;
use crate::discovery::{dns, mdns, send_multicast};
use std::collections::{BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::time::{Instant, timeout, timeout_at};

/// How long the answers are waited for.
const WINDOW: Duration = Duration::from_millis(4500);
const SSDP: (Ipv4Addr, u16) = (Ipv4Addr::new(239, 255, 255, 250), 1900);
/// The list of the kinds of services of a network.
const ALL_KINDS: &str = "_services._dns-sd._udp.local";
/// Kinds asked at once, without waiting for the list.
const COMMON: [&str; 12] = [
    "_http._tcp.local",
    "_ipp._tcp.local",
    "_printer._tcp.local",
    "_smb._tcp.local",
    "_ssh._tcp.local",
    "_googlecast._tcp.local",
    "_airplay._tcp.local",
    "_raop._tcp.local",
    "_device-info._tcp.local",
    "_workstation._tcp.local",
    "_hap._tcp.local",
    "_companion-link._tcp.local",
];
/// Kinds and services kept, in all and for one device.
const MAX_KINDS: usize = 64;
const MAX_SERVICES: usize = 24;

/// What a device said of itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Clues {
    /// Its name in multicast DNS.
    pub mdns: Option<String>,
    /// Its NetBIOS name.
    pub netbios: Option<String>,
    /// Its name for the DNS server.
    pub dns: Option<String>,
    /// The name its owner gave it ("Living room").
    pub label: Option<String>,
    pub model: Option<String>,
    /// Kinds of services, `_ipp._tcp`.
    pub services: BTreeSet<String>,
    /// Where its UPnP description is.
    pub(super) location: Option<String>,
}

/// A text from the network, fit to be kept and shown: no control characters, no runs of blanks, `max` characters.
#[must_use]
pub fn clean(text: &str, max: usize) -> Option<String> {
    let out: String = text
        .chars()
        .map(|c| if c.is_control() || c == '\u{FFFD}' { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect();
    (!out.is_empty()).then_some(out)
}

/// Asks the networks of `interfaces`, and each of `hosts`, who they are.
pub async fn ask(
    interfaces: &[Interface],
    hosts: &[Ipv4Addr],
    nameserver: Option<Ipv4Addr>,
) -> HashMap<Ipv4Addr, Clues> {
    let mut found: HashMap<Ipv4Addr, Clues> = HashMap::new();
    let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await else {
        return found;
    };
    let everywhere = async |group: (Ipv4Addr, u16), bytes: &[u8]| {
        for i in interfaces {
            let iface = crate::discovery::Iface {
                addr: i.addr,
                prefix: i.prefix,
            };
            send_multicast(&socket, iface, group.0, group.1, bytes).await;
        }
    };
    let group = (mdns::GROUP, mdns::PORT);
    let first: Vec<String> = std::iter::once(ALL_KINDS)
        .chain(COMMON)
        .map(str::to_owned)
        .collect();
    let search = b"M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: upnp:rootdevice\r\n\r\n";
    everywhere(group, &dns::query(0, &first, dns::PTR, false)).await;
    everywhere(SSDP, search).await;
    for (n, ip) in hosts.iter().enumerate() {
        let _ = socket.send_to(&netbios_query(), (*ip, 137)).await;
        let asked = [reverse_name(*ip)];
        // the device itself may know (multicast DNS answers a direct question too), else the server of the network
        let _ = socket
            .send_to(&dns::query(0, &asked, dns::PTR, false), (*ip, mdns::PORT))
            .await;
        if let Some(server) = nameserver {
            let _ = socket
                .send_to(&dns::query(n as u16, &asked, dns::PTR, true), (server, 53))
                .await;
        }
        if n % 32 == 31 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    let mut asked: BTreeSet<String> = first.into_iter().collect();
    let mut kinds: BTreeSet<String> = BTreeSet::new();
    let start = Instant::now();
    let mut again = Some(start + Duration::from_millis(1500));
    let mut buf = [0_u8; 4096];
    loop {
        let until = again.unwrap_or(start + WINDOW);
        match timeout_at(until, socket.recv_from(&mut buf)).await {
            Ok(Ok((n, SocketAddr::V4(from)))) => {
                let ip = *from.ip();
                if interfaces.iter().any(|i| i.holds(ip)) {
                    hear(&mut found, &mut kinds, ip, from.port(), nameserver, &buf[..n]);
                }
            }
            // an error of a former sending (nobody listens there), told by the next reception on some systems
            Ok(_) => tokio::time::sleep(Duration::from_millis(5)).await,
            Err(_) if again.take().is_some() => {
                let more: Vec<String> = kinds.difference(&asked).cloned().collect();
                for part in more.chunks(16) {
                    everywhere(group, &dns::query(0, part, dns::PTR, false)).await;
                }
                asked.extend(more);
                everywhere(SSDP, search).await;
            }
            Err(_) => break,
        }
    }
    describe(&mut found).await;
    found
}

/// Reads one answer.
fn hear(
    found: &mut HashMap<Ipv4Addr, Clues>,
    kinds: &mut BTreeSet<String>,
    from: Ipv4Addr,
    port: u16,
    nameserver: Option<Ipv4Addr>,
    bytes: &[u8],
) {
    if bytes.starts_with(b"HTTP/1.1 200") {
        if let Some(at) = location(&String::from_utf8_lossy(bytes), from) {
            found.entry(from).or_default().location = Some(at);
        }
    } else if port == 137 {
        if let Some(name) = netbios_name(bytes) {
            found.entry(from).or_default().netbios = Some(name);
        }
    } else if port == 53 && Some(from) == nameserver {
        for r in dns::records(bytes) {
            if let (dns::Data::Ptr(to), Some(ip)) = (&r.data, reversed(&r.name)) {
                found.entry(ip).or_default().dns = host_name(to);
            }
        }
    } else if port == mdns::PORT {
        hear_mdns(found, kinds, from, bytes);
    }
}

fn hear_mdns(
    found: &mut HashMap<Ipv4Addr, Clues>,
    kinds: &mut BTreeSet<String>,
    from: Ipv4Addr,
    bytes: &[u8],
) {
    let records = dns::records(bytes);
    if records.is_empty() {
        return;
    }
    let c = found.entry(from).or_default();
    for r in records {
        match r.data {
            dns::Data::A(ip) if ip == from => c.mdns = host_name(&r.name).or(c.mdns.take()),
            dns::Data::A(_) => {}
            dns::Data::Ptr(to) if r.name.eq_ignore_ascii_case(ALL_KINDS) => {
                if let Some(kind) = kind_of(&to) {
                    if kinds.len() < MAX_KINDS {
                        kinds.insert(format!("{kind}.local"));
                    }
                    add_service(c, kind);
                }
            }
            dns::Data::Ptr(to) => {
                if reversed(&r.name) == Some(from) {
                    c.mdns = host_name(&to).or(c.mdns.take());
                } else if let Some(kind) = kind_of(&r.name) {
                    add_service(c, kind.clone());
                    if let Some(label) = label_of(&to, &r.name, &kind) {
                        c.label.get_or_insert(label);
                    }
                }
            }
            dns::Data::Srv { target, .. } => {
                if c.mdns.is_none() {
                    c.mdns = host_name(&target);
                }
            }
            dns::Data::Txt(items) => {
                for (key, value) in items.iter().filter_map(|i| i.split_once('=')) {
                    match key.to_ascii_lowercase().as_str() {
                        // the name given to a Chromecast, better than its identifier
                        "fn" => c.label = clean(value, 64).or(c.label.take()),
                        "md" | "model" | "ty" if c.model.is_none() => c.model = clean(value, 64),
                        _ => {}
                    }
                }
            }
        }
    }
}

fn add_service(c: &mut Clues, kind: String) {
    if c.services.len() < MAX_SERVICES {
        c.services.insert(kind);
    }
}

/// `_ipp._tcp` of `_ipp._tcp.local`, when it is made as a kind of service is.
fn kind_of(name: &str) -> Option<String> {
    let name = name.to_ascii_lowercase();
    let kind = name.strip_suffix(".local")?;
    let (service, protocol) = kind.split_once('.')?;
    let ok = matches!(protocol, "_tcp" | "_udp")
        && service.len() <= 20
        && service.strip_prefix('_').is_some_and(|s| {
            !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        });
    ok.then(|| kind.to_owned())
}

/// The name a person gave, in the name of an instance (`Living room._airplay._tcp.local`), for the kinds that have one.
fn label_of(instance: &str, kind_name: &str, kind: &str) -> Option<String> {
    if !matches!(
        kind,
        "_airplay._tcp" | "_raop._tcp" | "_ipp._tcp" | "_printer._tcp" | "_companion-link._tcp" | "_hap._tcp"
    ) {
        return None;
    }
    let cut = instance.len().checked_sub(kind_name.len() + 1)?;
    let label = instance.get(..cut)?;
    // `0123456789AB@Living room`
    clean(label.rsplit('@').next()?, 64)
}

/// The name of a machine, without the ending every device has.
fn host_name(name: &str) -> Option<String> {
    let name = name.trim_end_matches('.');
    let name = name.strip_suffix(".local").unwrap_or(name);
    let ok = !name.is_empty()
        && !name.ends_with(".arpa")
        && name.parse::<IpAddr>().is_err()
        && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'));
    ok.then(|| clean(name, 64)).flatten()
}

fn reverse_name(ip: Ipv4Addr) -> String {
    let [a, b, c, d] = ip.octets();
    format!("{d}.{c}.{b}.{a}.in-addr.arpa")
}

fn reversed(name: &str) -> Option<Ipv4Addr> {
    let ip: Ipv4Addr = name
        .to_ascii_lowercase()
        .strip_suffix(".in-addr.arpa")?
        .parse()
        .ok()?;
    let [a, b, c, d] = ip.octets();
    Some(Ipv4Addr::new(d, c, b, a))
}

/// The question "which names do you have?" (NBSTAT).
fn netbios_query() -> Vec<u8> {
    let mut out = vec![0x46, 0x58, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 32];
    // the name `*`, in the half-byte letters of NetBIOS
    out.extend_from_slice(b"CK");
    out.extend_from_slice(&[b'A'; 30]);
    out.extend_from_slice(&[0, 0, 0x21, 0, 1]);
    out
}

/// The name of the machine in the answer: the first one that is not of a group, of the kind "workstation".
fn netbios_name(bytes: &[u8]) -> Option<String> {
    let count = usize::from(*bytes.get(56)?);
    bytes.get(57..)?.chunks_exact(18).take(count).find_map(|e| {
        (e[15] == 0 && e[16] & 0x80 == 0)
            .then(|| host_name(String::from_utf8_lossy(&e[..15]).trim()))
            .flatten()
    })
}

/// The address of the description in an answer of UPnP, when it is on the device that answers.
fn location(text: &str, from: Ipv4Addr) -> Option<String> {
    let url = text.lines().find_map(|l| {
        let (key, value) = l.split_once(':')?;
        key.trim().eq_ignore_ascii_case("location").then(|| value.trim())
    })?;
    let (host, path) = url.strip_prefix("http://")?.split_once('/')?;
    let (ip, port) = host.split_once(':').unwrap_or((host, "80"));
    let fine = ip.parse() == Ok(from)
        && port.parse::<u16>().is_ok_and(|p| p > 0)
        && path.len() < 512
        && path.bytes().all(|b| b.is_ascii_graphic());
    fine.then(|| format!("{ip}:{port}/{path}"))
}

/// Reads the UPnP descriptions: a name and a model.
async fn describe(found: &mut HashMap<Ipv4Addr, Clues>) {
    for c in found.values_mut().filter(|c| c.location.is_some()).take(64) {
        let Some(at) = c.location.take() else {
            continue;
        };
        let Ok(Some(text)) = timeout(Duration::from_secs(2), fetch(&at)).await else {
            continue;
        };
        if let Some(name) = element(&text, "friendlyName") {
            c.label.get_or_insert(name);
        }
        let model = match (element(&text, "manufacturer"), element(&text, "modelName")) {
            (Some(maker), Some(model)) if !model.starts_with(&maker) => Some(format!("{maker} {model}")),
            (maker, model) => model.or(maker),
        };
        if c.model.is_none() {
            c.model = model.and_then(|m| clean(&m, 64));
        }
    }
}

/// A page of a device, 64 KiB at most.
async fn fetch(at: &str) -> Option<String> {
    use std::io::ErrorKind::WouldBlock;
    let (host, path) = at.split_once('/')?;
    let s = tokio::net::TcpStream::connect(host).await.ok()?;
    let request = format!("GET /{path} HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    let mut rest = request.as_bytes();
    while !rest.is_empty() {
        s.writable().await.ok()?;
        match s.try_write(rest) {
            Ok(n) => rest = &rest[n..],
            Err(e) if e.kind() == WouldBlock => {}
            Err(_) => return None,
        }
    }
    let mut out = Vec::new();
    let mut buf = [0_u8; 4096];
    while out.len() < 64 * 1024 {
        s.readable().await.ok()?;
        match s.try_read(&mut buf) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == WouldBlock => {}
            Err(_) => return None,
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// The text of the first `<name>` of a document.
fn element(text: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let start = text.find(&open)? + open.len();
    let len = text[start..].find('<')?;
    let raw = text[start..start + len]
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
    clean(&raw, 64)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use dns::{Data, Record};

    const TV: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 40);

    fn record(name: &str, data: Data) -> Record {
        Record {
            name: name.to_owned(),
            data,
            ttl: 120,
            unique: false,
        }
    }

    #[test]
    fn a_television_says_who_it_is() {
        let bytes = dns::response(
            0,
            &[],
            &[
                record(ALL_KINDS, Data::Ptr("_googlecast._tcp.local".into())),
                record("_airplay._tcp.local", Data::Ptr("Salon._airplay._tcp.local".into())),
                record("x._googlecast._tcp.local", Data::Txt(vec!["fn=Télé du salon".into(), "md=Chromecast".into()])),
                record("tv-1.local", Data::A(TV)),
                record("other.local", Data::A(Ipv4Addr::new(192, 168, 1, 99))),
            ],
            &[],
            false,
        );
        let (mut found, mut kinds) = (HashMap::new(), BTreeSet::new());
        hear(&mut found, &mut kinds, TV, 5353, None, &bytes);
        assert_eq!(found.len(), 1, "a device only speaks for itself");
        let c = &found[&TV];
        assert_eq!(c.mdns.as_deref(), Some("tv-1"));
        assert_eq!(c.label.as_deref(), Some("Télé du salon"));
        assert_eq!(c.model.as_deref(), Some("Chromecast"));
        assert_eq!(c.services.len(), 2);
        assert!(kinds.contains("_googlecast._tcp.local"));
    }

    #[test]
    fn names_from_the_dns_server_only_come_from_it() {
        let server = Ipv4Addr::new(192, 168, 1, 1);
        let bytes = dns::response(0, &[], &[record(&reverse_name(TV), Data::Ptr("tv.home.".into()))], &[], false);
        let (mut found, mut kinds) = (HashMap::new(), BTreeSet::new());
        hear(&mut found, &mut kinds, TV, 53, Some(server), &bytes);
        assert!(found.is_empty());
        hear(&mut found, &mut kinds, server, 53, Some(server), &bytes);
        assert_eq!(found[&TV].dns.as_deref(), Some("tv.home"));
    }

    #[test]
    fn a_netbios_answer_gives_the_name_of_the_machine() {
        let mut b = vec![0_u8; 56];
        b.push(2);
        b.extend_from_slice(b"WORKGROUP      \x00\x84\x00");
        b.extend_from_slice(b"DESKTOP-1      \x00\x04\x00");
        assert_eq!(netbios_name(&b).as_deref(), Some("DESKTOP-1"));
        for n in 0..b.len() {
            let _ = netbios_name(&b[..n]);
        }
        assert_eq!(netbios_query().len(), 50);
    }

    #[test]
    fn a_description_is_only_read_on_the_device_itself() {
        let answer = |url: &str| format!("HTTP/1.1 200 OK\r\nLOCATION: {url}\r\nST: upnp:rootdevice\r\n\r\n");
        assert_eq!(location(&answer("http://192.168.1.40:8060/dial.xml"), TV).as_deref(), Some("192.168.1.40:8060/dial.xml"));
        for bad in ["http://192.168.1.1/x", "https://192.168.1.40/x", "http://192.168.1.40:0/x", "http://192.168.1.40/a b", "file:///etc/passwd"] {
            assert_eq!(location(&answer(bad), TV), None, "{bad}");
        }
        let xml = "<root><device><friendlyName>Salon &amp; co</friendlyName><modelName>R1</modelName></device></root>";
        assert_eq!(element(xml, "friendlyName").as_deref(), Some("Salon & co"));
        assert_eq!(element("<modelName>", "modelName"), None);
    }

    #[test]
    fn texts_of_the_network_are_cleaned() {
        assert_eq!(clean(" a\tb\n\u{1b}[31m ", 64).as_deref(), Some("a b [31m"));
        assert_eq!(clean("\u{0}\n", 64), None);
        assert_eq!(clean("abcdef", 3).as_deref(), Some("abc"));
        assert_eq!(host_name("a b"), None);
        assert_eq!(host_name("192.168.1.4"), None);
        assert_eq!(kind_of("_ipp._tcp.local").as_deref(), Some("_ipp._tcp"));
        assert_eq!(kind_of("_ipp;x._tcp.local"), None);
        assert_eq!(label_of("AB@Salon._raop._tcp.local", "_raop._tcp.local", "_raop._tcp").as_deref(), Some("Salon"));
    }
}
