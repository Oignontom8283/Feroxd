//! What each system says of its networks, and how it is asked. Everything that depends on the operating system is here:
//! the rest of the module only uses sockets, which are the same everywhere.
//!
//! | | Linux | FreeBSD, OpenBSD, NetBSD, macOS | Windows |
//! |---|---|---|---|
//! | networks | `ip addr`, `/sys` | `ifconfig` | `route print` |
//! | neighbours | `ip neigh`, `/proc/net/arp` | `arp -an` | `arp -a` |
//! | gateway | `/proc/net/route` | `netstat -rn` | `route print` |
//! | traffic | `/proc/net/nf_conntrack` | | |

// every reader is built (and tested) on every system, although each system only uses its own
#![allow(dead_code)]

use super::Mac;
use feroxd_sys::exec::Runner;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(5);

/// An address of the machine on a network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    pub addr: Ipv4Addr,
    pub prefix: u8,
    pub mac: Option<Mac>,
}

impl Interface {
    fn mask(&self) -> u32 {
        u32::MAX
            .checked_shl(32 - u32::from(self.prefix.min(32)))
            .unwrap_or(0)
    }

    /// Is `ip` on the network of this address?
    #[must_use]
    pub fn holds(&self, ip: Ipv4Addr) -> bool {
        u32::from(ip) & self.mask() == u32::from(self.addr) & self.mask()
    }

    /// The address that reaches every device of the network.
    #[must_use]
    pub fn broadcast(&self) -> Ipv4Addr {
        Ipv4Addr::from(u32::from(self.addr) | !self.mask())
    }

    /// `192.168.1.0/24`.
    #[must_use]
    pub fn network(&self) -> String {
        format!(
            "{}/{}",
            Ipv4Addr::from(u32::from(self.addr) & self.mask()),
            self.prefix
        )
    }
}

/// A device the system exchanged with lately.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Neighbour {
    pub ip: IpAddr,
    pub mac: Mac,
    /// Did it answer in the last moments? `None` when the system does not say.
    pub fresh: Option<bool>,
}

/// What the machine knows of its networks.
#[derive(Debug, Clone, Default)]
pub struct Machine {
    pub interfaces: Vec<Interface>,
    pub gateway: Option<Ipv4Addr>,
    /// A server of the local network that may know the names of the devices.
    pub nameserver: Option<Ipv4Addr>,
    /// What the DHCP server of this machine gave: address, name.
    pub leases: Vec<(Mac, String)>,
}

/// Reads what the machine knows.
#[must_use]
pub fn look(runner: &dyn Runner) -> Machine {
    let mut interfaces = os::interfaces(runner);
    if interfaces.is_empty() {
        interfaces.extend(primary());
    }
    interfaces.retain(usable);
    let gateway = os::gateway(runner);
    // a server outside the local network would learn which addresses are used here: it is not asked
    let nameserver = std::fs::read_to_string(os::RESOLV)
        .ok()
        .and_then(|t| resolv_server(&t))
        .filter(|a| a.is_private())
        .or(gateway);
    let leases = os::LEASES
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .flat_map(|t| parse_leases(&t))
        .collect();
    Machine {
        interfaces,
        gateway,
        nameserver,
        leases,
    }
}

/// The devices the system exchanged with lately.
#[must_use]
pub fn neighbours(runner: &dyn Runner) -> Vec<Neighbour> {
    let mut list = os::neighbours(runner);
    list.retain(|n| n.mac.is_device());
    list
}

/// The bytes of the connections open now through this machine, by local address: sent, received. Empty when the
/// system does not count them.
#[must_use]
pub fn traffic() -> HashMap<Ipv4Addr, (u64, u64)> {
    os::traffic()
}

/// The program and the arguments that send `count` echo requests.
#[must_use]
pub fn ping_command(ip: IpAddr, count: u32) -> (&'static str, Vec<String>) {
    let mut args = os::PING.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
    args.extend([os::PING_COUNT.to_owned(), count.to_string(), ip.to_string()]);
    let program = if ip.is_ipv6() { os::PING6 } else { "ping" };
    (program, args)
}

/// The programs that show the way to an address, the first one installed is used.
#[must_use]
pub fn trace_commands(ip: IpAddr) -> Vec<(&'static str, Vec<String>)> {
    os::TRACE
        .iter()
        .map(|(program, args)| {
            let mut args = args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
            args.push(ip.to_string());
            (*program, args)
        })
        .collect()
}

/// A network of devices, and not one made by the machine for its containers or a tunnel.
fn usable(i: &Interface) -> bool {
    const MADE_UP: [&str; 10] = [
        "lo", "docker", "br-", "veth", "virbr", "vnet", "tun", "wg", "podman", "cni",
    ];
    i.addr.is_private() && i.prefix <= 30 && !MADE_UP.iter().any(|p| i.name.starts_with(p))
}

/// Without a program that tells the addresses: the one the machine would use to reach others (a /24 is supposed).
fn primary() -> Option<Interface> {
    let s = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // nothing is sent: this only chooses the way out
    s.connect((Ipv4Addr::new(224, 0, 0, 251), 5353)).ok()?;
    match s.local_addr().ok()?.ip() {
        IpAddr::V4(addr) if !addr.is_unspecified() => Some(Interface {
            name: "net".to_owned(),
            addr,
            prefix: 24,
            mac: None,
        }),
        _ => None,
    }
}

fn output(runner: &dyn Runner, program: &str, args: &[&str]) -> Option<String> {
    runner
        .run(program, args, PATIENCE)
        .ok()
        .filter(feroxd_sys::exec::Output::success)
        .map(|o| o.stdout)
}

#[cfg(target_os = "linux")]
mod os {
    use super::{HashMap, Interface, Ipv4Addr, Neighbour, Runner, output};

    pub const RESOLV: &str = "/etc/resolv.conf";
    pub const LEASES: &[&str] = &[
        "/var/lib/misc/dnsmasq.leases",
        "/var/lib/dnsmasq/dnsmasq.leases",
        "/var/lib/dhcp/dhcpd.leases",
    ];
    pub const PING: &[&str] = &["-n", "-W", "1", "-i", "0.3"];
    pub const PING_COUNT: &str = "-c";
    pub const PING6: &str = "ping";
    pub const TRACE: &[(&str, &[&str])] = &[
        ("traceroute", &["-n", "-w", "1", "-q", "1", "-m", "15"]),
        ("tracepath", &["-n", "-m", "10"]),
    ];

    pub fn interfaces(runner: &dyn Runner) -> Vec<Interface> {
        let text = output(runner, "ip", &["-o", "-4", "addr", "show"]).unwrap_or_default();
        let mut list = super::parse_ip_addr(&text);
        for i in &mut list {
            i.mac = std::fs::read_to_string(format!("/sys/class/net/{}/address", i.name))
                .ok()
                .and_then(|t| t.trim().parse().ok());
        }
        list
    }

    pub fn neighbours(runner: &dyn Runner) -> Vec<Neighbour> {
        match output(runner, "ip", &["neigh", "show"]) {
            Some(text) => super::parse_ip_neigh(&text),
            None => super::parse_arp(&std::fs::read_to_string("/proc/net/arp").unwrap_or_default()),
        }
    }

    pub fn gateway(_runner: &dyn Runner) -> Option<Ipv4Addr> {
        super::parse_proc_route(&std::fs::read_to_string("/proc/net/route").ok()?)
    }

    pub fn traffic() -> HashMap<Ipv4Addr, (u64, u64)> {
        use std::io::BufRead;
        let mut sum = HashMap::new();
        if let Ok(f) = std::fs::File::open("/proc/net/nf_conntrack") {
            // line by line: a busy router has many thousands of connections
            for line in std::io::BufReader::new(f).lines().map_while(Result::ok) {
                super::add_conntrack(&line, &mut sum);
            }
        }
        sum
    }
}

#[cfg(any(
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly",
    target_os = "macos"
))]
mod os {
    use super::{HashMap, Interface, Ipv4Addr, Neighbour, Runner, output};

    pub const RESOLV: &str = "/etc/resolv.conf";
    pub const LEASES: &[&str] = &[
        "/var/db/dnsmasq.leases",
        "/var/db/dhcpd.leases",
        "/var/db/dhcpd/dhcpd.leases",
        "/var/dhcpd/var/db/dhcpd.leases",
    ];
    // how long to wait for an answer has another letter and another unit on each of them: the default is kept
    pub const PING: &[&str] = &["-n"];
    pub const PING_COUNT: &str = "-c";
    pub const PING6: &str = "ping6";
    pub const TRACE: &[(&str, &[&str])] =
        &[("traceroute", &["-n", "-w", "2", "-q", "1", "-m", "8"])];

    pub fn interfaces(runner: &dyn Runner) -> Vec<Interface> {
        super::parse_ifconfig(&output(runner, "ifconfig", &["-a"]).unwrap_or_default())
    }

    pub fn neighbours(runner: &dyn Runner) -> Vec<Neighbour> {
        super::parse_arp(&output(runner, "arp", &["-an"]).unwrap_or_default())
    }

    pub fn gateway(runner: &dyn Runner) -> Option<Ipv4Addr> {
        super::parse_netstat(&output(runner, "netstat", &["-rn", "-f", "inet"])?)
    }

    pub fn traffic() -> HashMap<Ipv4Addr, (u64, u64)> {
        HashMap::new()
    }
}

#[cfg(windows)]
mod os {
    use super::{HashMap, Interface, Ipv4Addr, Neighbour, Runner, output};

    pub const RESOLV: &str = "";
    pub const LEASES: &[&str] = &[];
    pub const PING: &[&str] = &["-w", "1000"];
    pub const PING_COUNT: &str = "-n";
    pub const PING6: &str = "ping";
    pub const TRACE: &[(&str, &[&str])] = &[("tracert", &["-d", "-w", "500", "-h", "10"])];

    pub fn interfaces(runner: &dyn Runner) -> Vec<Interface> {
        super::parse_route_print(&output(runner, "route", &["print", "-4"]).unwrap_or_default()).0
    }

    pub fn neighbours(runner: &dyn Runner) -> Vec<Neighbour> {
        super::parse_arp(&output(runner, "arp", &["-a"]).unwrap_or_default())
    }

    pub fn gateway(runner: &dyn Runner) -> Option<Ipv4Addr> {
        super::parse_route_print(&output(runner, "route", &["print", "-4"])?).1
    }

    pub fn traffic() -> HashMap<Ipv4Addr, (u64, u64)> {
        HashMap::new()
    }
}

// a system that is none of these: only what sockets can find
#[cfg(not(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly",
    target_os = "macos",
    windows
)))]
mod os {
    use super::{HashMap, Interface, Ipv4Addr, Neighbour, Runner};

    pub const RESOLV: &str = "/etc/resolv.conf";
    pub const LEASES: &[&str] = &[];
    pub const PING: &[&str] = &["-n"];
    pub const PING_COUNT: &str = "-c";
    pub const PING6: &str = "ping";
    pub const TRACE: &[(&str, &[&str])] = &[("traceroute", &["-n"])];

    pub fn interfaces(_runner: &dyn Runner) -> Vec<Interface> {
        Vec::new()
    }

    pub fn neighbours(_runner: &dyn Runner) -> Vec<Neighbour> {
        Vec::new()
    }

    pub fn gateway(_runner: &dyn Runner) -> Option<Ipv4Addr> {
        None
    }

    pub fn traffic() -> HashMap<Ipv4Addr, (u64, u64)> {
        HashMap::new()
    }
}

// -------------------------------------------------------------------------------------------- the readers

/// `ip -o -4 addr show` (Linux).
fn parse_ip_addr(text: &str) -> Vec<Interface> {
    text.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let name = words.nth(1)?.split('@').next()?.trim_end_matches(':');
            words.find(|w| *w == "inet")?;
            let (addr, prefix) = words.next()?.split_once('/')?;
            // the name becomes a part of a path of /sys
            (!name.contains('/') && !name.starts_with('.')).then_some(Interface {
                name: name.to_owned(),
                addr: addr.parse().ok()?,
                prefix: prefix.parse().ok().filter(|p| *p <= 32)?,
                mac: None,
            })
        })
        .collect()
}

/// `ip neigh show` (Linux): the only one that says whether the device answered lately.
fn parse_ip_neigh(text: &str) -> Vec<Neighbour> {
    text.lines()
        .filter_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            let at = words.iter().position(|w| *w == "lladdr")?;
            Some(Neighbour {
                ip: words.first()?.parse().ok()?,
                mac: words.get(at + 1)?.parse().ok()?,
                fresh: Some(words.contains(&"REACHABLE") || words.contains(&"PERMANENT")),
            })
        })
        .collect()
}

/// The table of the neighbours as `arp -an` (BSD, macOS), `arp -a` (Windows) and `/proc/net/arp` (Linux) write it: on
/// each line an IP address, then a hardware address. A line without both (a heading, an incomplete entry) is left out.
fn parse_arp(text: &str) -> Vec<Neighbour> {
    text.lines()
        .filter(|l| !l.contains("expired"))
        .filter_map(|line| {
            let mut words = line
                .split_whitespace()
                .map(|w| w.trim_matches(['(', ')'].as_slice()));
            let ip = words.find_map(|w| w.parse::<IpAddr>().ok())?;
            let mac = words.find_map(|w| w.parse::<Mac>().ok())?;
            Some(Neighbour {
                ip,
                mac,
                fresh: None,
            })
        })
        .collect()
}

/// `ifconfig -a` (BSD, macOS).
fn parse_ifconfig(text: &str) -> Vec<Interface> {
    let mut list: Vec<Interface> = Vec::new();
    let (mut name, mut mac) = (String::new(), None);
    for line in text.lines() {
        if !line.starts_with([' ', '\t']) {
            name = line.split(':').next().unwrap_or_default().to_owned();
            mac = None;
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["ether" | "lladdr" | "address:", m, ..] => {
                mac = m.parse().ok();
                for i in list.iter_mut().filter(|i| i.name == name) {
                    i.mac = mac;
                }
            }
            ["inet", addr, rest @ ..] => {
                let (addr, prefix) = match addr.split_once('/') {
                    Some((a, p)) => (a, p.parse().ok()),
                    None => (
                        *addr,
                        rest.iter()
                            .position(|w| *w == "netmask")
                            .and_then(|at| rest.get(at + 1))
                            .and_then(|m| mask_prefix(m)),
                    ),
                };
                if let (Ok(addr), Some(prefix)) = (addr.parse(), prefix.filter(|p| *p <= 32)) {
                    list.push(Interface {
                        name: name.clone(),
                        addr,
                        prefix,
                        mac,
                    });
                }
            }
            _ => {}
        }
    }
    list
}

/// `0xffffff00` or `255.255.255.0` as the number of bits.
fn mask_prefix(text: &str) -> Option<u8> {
    let bits = match text.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
        None => u32::from(text.parse::<Ipv4Addr>().ok()?),
    };
    let ones = bits.leading_ones();
    (bits.count_ones() == ones).then(|| u8::try_from(ones).unwrap_or(32))
}

/// The gateway in `/proc/net/route` (Linux): the destination and the gateway are written in the order of the processor.
fn parse_proc_route(text: &str) -> Option<Ipv4Addr> {
    text.lines().skip(1).find_map(|line| {
        let f: Vec<&str> = line.split_whitespace().collect();
        let gateway = u32::from_str_radix(f.get(2)?, 16).ok()?;
        (*f.get(1)? == "00000000" && gateway != 0)
            .then(|| Ipv4Addr::from(gateway.to_ne_bytes()))
    })
}

/// The gateway in `netstat -rn` (BSD, macOS).
fn parse_netstat(text: &str) -> Option<Ipv4Addr> {
    text.lines().find_map(|line| {
        let mut f = line.split_whitespace();
        matches!(f.next()?, "default" | "0.0.0.0" | "0.0.0.0/0").then(|| f.next()?.parse().ok())?
    })
}

/// `route print -4` (Windows): the networks of the machine and its gateway. The columns are the same in every
/// language, unlike the words of `ipconfig`: destination, mask, gateway (or "On-link", translated, in one word or
/// more), interface, metric.
fn parse_route_print(text: &str) -> (Vec<Interface>, Option<Ipv4Addr>) {
    let (mut list, mut gateway) = (Vec::new(), None);
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 5 || f[f.len() - 1].parse::<u32>().is_err() {
            continue;
        }
        let ip = |at: usize| f[at].parse::<Ipv4Addr>().ok();
        let (Some(to), Some(prefix), Some(addr)) = (ip(0), mask_prefix(f[1]), ip(f.len() - 2))
        else {
            continue;
        };
        if to.is_unspecified() && prefix == 0 {
            gateway = gateway.or(ip(2));
        } else if ip(2).is_none() && (8..=30).contains(&prefix) && !to.is_multicast() {
            let found = Interface {
                name: format!("net-{addr}"),
                addr,
                prefix,
                mac: None,
            };
            if found.holds(to) && !to.is_loopback() {
                list.push(found);
            }
        }
    }
    (list, gateway)
}

fn resolv_server(text: &str) -> Option<Ipv4Addr> {
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("nameserver"))
        .find_map(|r| r.trim().parse().ok())
}

/// The names in the lease file of dnsmasq (`expiry mac ip name id`) or of the ISC server (`lease IP { … }`).
fn parse_leases(text: &str) -> Vec<(Mac, String)> {
    let mut list = Vec::new();
    let mut mac: Option<Mac> = None;
    for line in text.lines().map(str::trim) {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["lease", _, "{"] => mac = None,
            ["hardware", "ethernet", m] => mac = m.trim_end_matches(';').parse().ok(),
            ["client-hostname", ..] => {
                if let (Some(m), Some(name)) = (mac, line.split('"').nth(1)) {
                    list.push((m, name.to_owned()));
                }
            }
            [_, m, ip, name, ..] if *name != "*" && ip.parse::<Ipv4Addr>().is_ok() => {
                if let Ok(m) = m.parse() {
                    list.push((m, (*name).to_owned()));
                }
            }
            _ => {}
        }
    }
    list
}

/// Adds a line of `/proc/net/nf_conntrack` to the sums. The first `src`, `dst` and `bytes` are those of who opened the
/// connection, the second ones those of the answers. Without counting (`nf_conntrack_acct`) there is no `bytes`.
fn add_conntrack(line: &str, sum: &mut HashMap<Ipv4Addr, (u64, u64)>) {
    let values = |key: &str| {
        line.split_whitespace()
            .filter_map(|w| w.strip_prefix(key))
            .take(2)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let bytes = values("bytes=");
    let numbers: Vec<u64> = bytes.iter().filter_map(|b| b.parse().ok()).collect();
    let [sent, received] = numbers[..] else {
        return;
    };
    let mut add = |ip: Option<&String>, up: u64, down: u64| {
        if let Some(ip) = ip.and_then(|t| t.parse::<Ipv4Addr>().ok())
            && ip.is_private()
        {
            let s = sum.entry(ip).or_default();
            s.0 = s.0.saturating_add(up);
            s.1 = s.1.saturating_add(down);
        }
    };
    add(values("src=").first(), sent, received);
    add(values("dst=").first(), received, sent);
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use feroxd_sys::exec::fake::FakeRunner;

    fn pairs(list: &[Neighbour]) -> Vec<(String, String)> {
        list.iter()
            .map(|n| (n.ip.to_string(), n.mac.to_string()))
            .collect()
    }

    fn pair(ip: &str, mac: &str) -> (String, String) {
        (ip.to_owned(), mac.to_owned())
    }

    #[test]
    fn linux_neighbours_say_who_answered() {
        let list = parse_ip_neigh(
            "192.168.1.1 dev eth0 lladdr 00:1b:21:aa:bb:cc REACHABLE\n\
             192.168.1.20 dev eth0 lladdr b8:27:eb:01:02:03 STALE\n\
             192.168.1.77 dev eth0 FAILED\n\
             192.168.1.78 dev eth0 INCOMPLETE\n\
             fe80::21b:21ff:feaa:bbcc dev eth0 lladdr 00:1b:21:aa:bb:cc router STALE\n",
        );
        assert_eq!(list.len(), 3);
        assert_eq!(
            list.iter().map(|n| n.fresh).collect::<Vec<_>>(),
            [Some(true), Some(false), Some(false)]
        );
        assert!(list[2].ip.is_ipv6());
    }

    #[test]
    fn linux_proc_net_arp_without_the_incomplete_ones() {
        let text = "IP address       HW type     Flags       HW address            Mask     Device\n\
                    192.168.1.1      0x1         0x2         00:1b:21:aa:bb:cc     *        eth0\n\
                    192.168.1.77     0x1         0x0         00:00:00:00:00:00     *        eth0\n";
        let mut list = parse_arp(text);
        list.retain(|n| n.mac.is_device());
        assert_eq!(pairs(&list), [pair("192.168.1.1", "00:1b:21:aa:bb:cc")]);
    }

    #[test]
    fn freebsd_and_macos_arp() {
        let text = "? (192.168.1.1) at 00:1b:21:aa:bb:cc on em0 expires in 1198 seconds [ethernet]\n\
                    ? (192.168.1.10) at 08:00:27:11:22:33 on em0 permanent [ethernet]\n\
                    ? (192.168.1.9) at (incomplete) on em0 expired [ethernet]\n\
                    ? (192.168.1.33) at 0:1b:21:a:b:c on en0 ifscope [ethernet]\n";
        assert_eq!(
            pairs(&parse_arp(text)),
            [
                pair("192.168.1.1", "00:1b:21:aa:bb:cc"),
                pair("192.168.1.10", "08:00:27:11:22:33"),
                pair("192.168.1.33", "00:1b:21:0a:0b:0c"),
            ]
        );
    }

    #[test]
    fn openbsd_arp() {
        let text = "Host                                 Ethernet Address    Netif Expire    Flags\n\
                    192.168.1.1                          00:0d:b9:11:22:33     em0 19m54s    \n\
                    192.168.1.10                         08:00:27:aa:bb:cc     em0 permanent l\n\
                    192.168.1.77                         (incomplete)          em0 expired   \n";
        assert_eq!(
            pairs(&parse_arp(text)),
            [
                pair("192.168.1.1", "00:0d:b9:11:22:33"),
                pair("192.168.1.10", "08:00:27:aa:bb:cc"),
            ]
        );
    }

    #[test]
    fn windows_arp_in_any_language() {
        let text = "\r\nInterface : 192.168.1.10 --- 0x5\r\n\
                    \x20 Adresse Internet      Adresse physique      Type\r\n\
                    \x20 192.168.1.1           00-1b-21-aa-bb-cc     dynamique \r\n\
                    \x20 192.168.1.255         ff-ff-ff-ff-ff-ff     statique  \r\n\
                    \x20 224.0.0.251           01-00-5e-00-00-fb     statique  \r\n";
        let mut list = parse_arp(text);
        assert_eq!(list.len(), 3);
        list.retain(|n| n.mac.is_device());
        assert_eq!(pairs(&list), [pair("192.168.1.1", "00:1b:21:aa:bb:cc")]);
    }

    #[test]
    fn the_networks_of_linux() {
        let list = parse_ip_addr(
            "1: lo    inet 127.0.0.1/8 scope host lo\\       valid_lft forever\n\
             2: eth0    inet 192.168.1.200/24 brd 192.168.1.255 scope global eth0\\       valid_lft forever\n\
             4: docker0    inet 172.17.0.1/16 brd 172.17.255.255 scope global docker0\\       valid_lft forever\n\
             5: ppp0    inet 10.8.0.1 peer 10.8.0.2/32 scope global ppp0\n",
        );
        assert_eq!(list.len(), 3);
        let kept: Vec<_> = list.iter().filter(|i| usable(i)).collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].network(), "192.168.1.0/24");
        assert_eq!(kept[0].broadcast(), Ipv4Addr::new(192, 168, 1, 255));
        assert!(kept[0].holds(Ipv4Addr::new(192, 168, 1, 3)));
        assert!(!kept[0].holds(Ipv4Addr::new(192, 168, 2, 3)));
    }

    #[test]
    fn the_networks_of_the_bsds() {
        let freebsd = "em0: flags=8863<UP,BROADCAST,RUNNING,SIMPLEX,MULTICAST> metric 0 mtu 1500\n\
                       \toptions=481009b<RXCSUM,TXCSUM>\n\
                       \tether 08:00:27:aa:bb:cc\n\
                       \tinet 192.168.1.10 netmask 0xffffff00 broadcast 192.168.1.255\n\
                       lo0: flags=8049<UP,LOOPBACK,RUNNING,MULTICAST> metric 0 mtu 16384\n\
                       \tinet 127.0.0.1 netmask 0xff000000\n";
        let list = parse_ifconfig(freebsd);
        assert_eq!(list.len(), 2);
        assert_eq!((list[0].name.as_str(), list[0].prefix), ("em0", 24));
        assert_eq!(list[0].mac.unwrap().to_string(), "08:00:27:aa:bb:cc");
        assert_eq!(list[1].mac, None);
        let openbsd = "em0: flags=808843<UP,BROADCAST,RUNNING> mtu 1500\n\
                       \tlladdr 00:0d:b9:11:22:33\n\
                       \tinet 10.0.0.2 netmask 0xfffffc00 broadcast 10.0.3.255\n";
        assert_eq!(parse_ifconfig(openbsd)[0].network(), "10.0.0.0/22");
        let netbsd = "wm0: flags=0x8843<UP> mtu 1500\n\taddress: 08:00:27:aa:bb:cc\n\tinet 192.168.1.10/24 broadcast 192.168.1.255 flags 0\n";
        assert_eq!(parse_ifconfig(netbsd)[0].prefix, 24);
    }

    #[test]
    fn the_gateways() {
        let proc = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n\
                    eth0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\n\
                    eth0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\n";
        if cfg!(target_endian = "little") {
            assert_eq!(parse_proc_route(proc), Some(Ipv4Addr::new(192, 168, 1, 1)));
        }
        let bsd = "Routing tables\n\nInternet:\nDestination        Gateway            Flags     Netif Expire\n\
                   default            192.168.1.1        UGS         em0\n127.0.0.1          link#2             UH          lo0\n";
        assert_eq!(parse_netstat(bsd), Some(Ipv4Addr::new(192, 168, 1, 1)));
        assert_eq!(parse_netstat("nothing"), None);
    }

    #[test]
    fn the_networks_and_the_gateway_of_windows() {
        let text = "IPv4 Route Table\r\n===\r\nActive Routes:\r\n\
            Network Destination        Netmask          Gateway       Interface  Metric\r\n\
            \x20         0.0.0.0          0.0.0.0      192.168.1.1     192.168.1.10     25\r\n\
            \x20       127.0.0.0        255.0.0.0         On-link         127.0.0.1    331\r\n\
            \x20     192.168.1.0    255.255.255.0         On-link      192.168.1.10    281\r\n\
            \x20    192.168.1.10  255.255.255.255         On-link      192.168.1.10    281\r\n\
            \x20       224.0.0.0        240.0.0.0         On-link      192.168.1.10    281\r\n";
        let (list, gateway) = parse_route_print(text);
        assert_eq!(gateway, Some(Ipv4Addr::new(192, 168, 1, 1)));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].network(), "192.168.1.0/24");
        assert_eq!(list[0].addr, Ipv4Addr::new(192, 168, 1, 10));
    }

    #[test]
    fn the_leases_of_two_servers() {
        let dnsmasq = "1735120000 b8:27:eb:01:02:03 192.168.1.20 raspberrypi 01:b8:27:eb:01:02:03\n\
                       1735120000 b8:27:eb:01:02:04 192.168.1.21 * *\n";
        let l = parse_leases(dnsmasq);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].1, "raspberrypi");
        let isc = "lease 192.168.1.30 {\n  starts 4 2026/12/24 10:00:00;\n  hardware ethernet 00:1b:21:aa:bb:cc;\n  client-hostname \"laptop\";\n}\n\
                   lease 192.168.1.31 {\n  client-hostname \"nobody\";\n}\n";
        let l = parse_leases(isc);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].1, "laptop");
    }

    #[test]
    fn the_traffic_is_counted_only_when_the_system_counts() {
        let mut sum = HashMap::new();
        add_conntrack(
            "ipv4 2 tcp 6 431999 ESTABLISHED src=192.168.1.5 dst=1.1.1.1 sport=1 dport=443 packets=3 bytes=300 src=1.1.1.1 dst=192.168.1.5 sport=443 dport=1 packets=5 bytes=5000 [ASSURED] use=1",
            &mut sum,
        );
        add_conntrack("ipv4 2 tcp 6 1 X src=192.168.1.6 dst=1.1.1.1 src=1.1.1.1 dst=192.168.1.6", &mut sum);
        assert_eq!(sum.len(), 1);
        assert_eq!(sum[&Ipv4Addr::new(192, 168, 1, 5)], (300, 5000));
    }

    #[test]
    fn the_programs_only_get_an_address() {
        let (program, args) = ping_command("192.168.1.5".parse().unwrap(), 4);
        assert_eq!(program, "ping");
        assert_eq!(args.last().unwrap(), "192.168.1.5");
        assert!(trace_commands("192.168.1.5".parse().unwrap()).iter().all(|(_, a)| a.last().unwrap() == "192.168.1.5"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_machine_is_read_through_its_programs() {
        let runner = FakeRunner::new()
            .on("ip -o -4 addr", 0, "2: eth0    inet 192.168.1.200/24 brd 192.168.1.255 scope global eth0\n", "")
            .on("ip neigh", 0, "192.168.1.1 dev eth0 lladdr 00:1b:21:aa:bb:cc REACHABLE\n", "");
        assert_eq!(look(&runner).interfaces.len(), 1);
        assert_eq!(neighbours(&runner).len(), 1);
    }
}
