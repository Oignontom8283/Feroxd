//! Addresses, networks and ports as the firewall and the VPN handle them: typed values that are read from text once,
//! so that nothing a person typed ever reaches the text of a ruleset. The networks of the machine are read here too,
//! from `ip` on Linux and `ifconfig` elsewhere.

use feroxd_sys::exec::Runner;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

/// A network: an address and how many of its first bits count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    pub addr: IpAddr,
    pub prefix: u8,
}

fn mask(addr: IpAddr, prefix: u8) -> IpAddr {
    match addr {
        IpAddr::V4(a) => {
            let m = u32::MAX.checked_shl(32 - u32::from(prefix.min(32))).unwrap_or(0);
            IpAddr::V4(Ipv4Addr::from(u32::from(a) & m))
        }
        IpAddr::V6(a) => {
            let m = u128::MAX.checked_shl(128 - u32::from(prefix.min(128))).unwrap_or(0);
            IpAddr::V6(Ipv6Addr::from(u128::from(a) & m))
        }
    }
}

impl Cidr {
    /// The network `prefix` of an address (the bits after it are cleared).
    #[must_use]
    pub fn new(addr: IpAddr, prefix: u8) -> Self {
        Self { addr: mask(addr, prefix), prefix }
    }

    /// Reads `192.168.1.0/24`, `fd00::/8`, or an address alone.
    ///
    /// # Errors
    /// If it is not a network.
    pub fn parse(text: &str) -> Result<Self, String> {
        let bad = || format!("{text:?} is not an address or a network (192.168.1.0/24, fd00::/8)");
        let (addr, prefix) = match text.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (text, None),
        };
        let addr: IpAddr = addr.parse().map_err(|_| bad())?;
        if matches!(addr, IpAddr::V6(a) if a.to_ipv4_mapped().is_some()) {
            return Err(bad());
        }
        let most = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            None => most,
            Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                p.parse::<u8>().ok().filter(|p| *p <= most).ok_or_else(bad)?
            }
            Some(_) => return Err(bad()),
        };
        Ok(Self::new(addr, prefix))
    }

    #[must_use]
    pub fn is_ipv4(&self) -> bool {
        self.addr.is_ipv4()
    }

    /// Is this address in the network?
    #[must_use]
    pub fn holds(&self, ip: IpAddr) -> bool {
        ip.is_ipv4() == self.is_ipv4() && mask(ip, self.prefix) == self.addr
    }

    /// Do the two networks have addresses in common?
    #[must_use]
    pub fn overlaps(&self, other: &Self) -> bool {
        self.holds(other.addr) || other.holds(self.addr)
    }
}

impl fmt::Display for Cidr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.prefix == if self.is_ipv4() { 32 } else { 128 } {
            write!(f, "{}", self.addr)
        } else {
            write!(f, "{}/{}", self.addr, self.prefix)
        }
    }
}

/// The networks without those that are inside another one: a ruleset refuses a set that names an address twice.
#[must_use]
pub fn tidy(nets: &[Cidr]) -> Vec<Cidr> {
    let mut sorted = nets.to_vec();
    sorted.sort_by_key(|n| (!n.is_ipv4(), n.prefix, n.addr));
    let mut out: Vec<Cidr> = Vec::new();
    for net in sorted {
        if !out.iter().any(|o| o.overlaps(&net)) {
            out.push(net);
        }
    }
    out
}

/// The private ranges, which no address of the internet is in.
#[must_use]
pub fn private_ranges() -> Vec<Cidr> {
    let v4 = |a, b, prefix| Cidr::new(IpAddr::V4(Ipv4Addr::new(a, b, 0, 0)), prefix);
    let v6 = |a, prefix| Cidr::new(IpAddr::V6(Ipv6Addr::new(a, 0, 0, 0, 0, 0, 0, 0)), prefix);
    vec![v4(10, 0, 8), v4(172, 16, 12), v4(192, 168, 16), v4(169, 254, 16), v6(0xfc00, 7), v6(0xfe80, 10)]
}

/// Is it an address of a private network, or of the machine itself?
#[must_use]
pub fn is_private(ip: IpAddr) -> bool {
    ip.is_loopback() || private_ranges().iter().any(|n| n.holds(ip))
}

/// The protocol of a port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Proto {
    Tcp,
    Udp,
}

impl Proto {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }
}

/// Ports that follow each other, of one protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Ports {
    pub proto: Proto,
    pub from: u16,
    pub to: u16,
}

impl Ports {
    #[must_use]
    pub fn one(proto: Proto, port: u16) -> Self {
        Self { proto, from: port, to: port }
    }

    fn parse(word: &str) -> Result<Self, String> {
        let bad = || format!("{word:?} is not a port (8080/tcp, 6000-6010/udp)");
        let (numbers, proto) = match word.split_once('/') {
            None | Some((_, "tcp")) => (word.split('/').next().unwrap_or(""), Proto::Tcp),
            Some((n, "udp")) => (n, Proto::Udp),
            Some(_) => return Err(bad()),
        };
        let number = |t: &str| -> Result<u16, String> {
            if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
                return Err(bad());
            }
            t.parse().ok().filter(|p| *p > 0).ok_or_else(bad)
        };
        let (from, to) = match numbers.split_once('-') {
            Some((a, b)) => (number(a)?, number(b)?),
            None => (number(numbers)?, number(numbers)?),
        };
        if from > to {
            return Err(bad());
        }
        Ok(Self { proto, from, to })
    }
}

impl fmt::Display for Ports {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.from == self.to {
            write!(f, "{}/{}", self.from, self.proto.as_str())
        } else {
            write!(f, "{}-{}/{}", self.from, self.to, self.proto.as_str())
        }
    }
}

/// The words of a list written with commas or spaces.
pub fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split([',', ' ']).filter(|w| !w.is_empty())
}

/// Reads `8080/tcp, 6000-6010/udp` (`tcp` when the protocol is not said).
///
/// # Errors
/// If a word is not a port.
pub fn parse_ports(text: &str) -> Result<Vec<Ports>, String> {
    Ok(join_ports(&words(text).map(Ports::parse).collect::<Result<Vec<_>, _>>()?))
}

/// The same ports, in order, those that touch made one.
#[must_use]
pub fn join_ports(ports: &[Ports]) -> Vec<Ports> {
    let mut sorted = ports.to_vec();
    sorted.sort();
    let mut out: Vec<Ports> = Vec::new();
    for p in sorted {
        match out.last_mut() {
            Some(last) if last.proto == p.proto && u32::from(p.from) <= u32::from(last.to) + 1 => {
                last.to = last.to.max(p.to);
            }
            _ => out.push(p),
        }
    }
    out
}

/// Writes a list with commas.
#[must_use]
pub fn list<T: fmt::Display>(items: &[T]) -> String {
    items.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
}

/// An address of the machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    pub addr: IpAddr,
    pub prefix: u8,
}

impl Interface {
    #[must_use]
    pub fn network(&self) -> Cidr {
        Cidr::new(self.addr, self.prefix)
    }
}

/// Reads the list of the addresses one of the programs prints.
type Reader = fn(&str) -> Vec<Interface>;

/// The addresses of the machine, without those of the loopback. Empty when they cannot be read.
#[must_use]
pub fn interfaces(runner: &dyn Runner) -> Vec<Interface> {
    let limit = Duration::from_secs(5);
    let (program, args, read): (&str, &[&str], Reader) = if cfg!(target_os = "linux") {
        ("ip", &["-o", "addr", "show"], parse_ip)
    } else {
        ("ifconfig", &["-a"], parse_ifconfig)
    };
    let mut found = match runner.run(program, args, limit) {
        Ok(out) if out.success() => read(&out.stdout),
        _ => Vec::new(),
    };
    found.retain(|i| !i.addr.is_loopback());
    found
}

/// `ip -o addr show`: `2: eth0    inet 192.168.1.5/24 brd ...`.
fn parse_ip(text: &str) -> Vec<Interface> {
    text.lines()
        .filter_map(|line| {
            let mut w = line.split_whitespace().skip(1);
            let name = w.next()?.trim_end_matches(':').to_owned();
            w.find(|x| *x == "inet" || *x == "inet6")?;
            // a point-to-point interface writes `inet A peer B/32`: the address alone
            let address = w.next()?;
            let (addr, prefix) = address.split_once('/').unwrap_or((address, ""));
            let addr: IpAddr = addr.parse().ok()?;
            let most = if addr.is_ipv4() { 32 } else { 128 };
            Some(Interface { name, addr, prefix: prefix.parse().ok().filter(|p| *p <= most).unwrap_or(most) })
        })
        .collect()
}

/// `ifconfig -a` of the BSDs: `em0: flags=...` then `inet 192.168.1.5 netmask 0xffffff00` and
/// `inet6 fe80::1%em0 prefixlen 64`.
fn parse_ifconfig(text: &str) -> Vec<Interface> {
    let mut name = String::new();
    let mut out = Vec::new();
    for line in text.lines() {
        if !line.starts_with([' ', '\t']) {
            name = line.split(':').next().unwrap_or("").to_owned();
            continue;
        }
        let w: Vec<&str> = line.split_whitespace().collect();
        let after = |key: &str| w.iter().position(|x| *x == key).and_then(|i| w.get(i + 1)).copied();
        let read = match w.first().copied() {
            Some("inet") => w.get(1).and_then(|a| a.parse::<Ipv4Addr>().ok()).map(|a| {
                let bits = after("netmask")
                    .and_then(|m| u32::from_str_radix(m.trim_start_matches("0x"), 16).ok())
                    .map_or(32, u32::count_ones);
                (IpAddr::V4(a), u8::try_from(bits).unwrap_or(32))
            }),
            Some("inet6") => w
                .get(1)
                .and_then(|a| a.split('%').next())
                .and_then(|a| a.parse::<Ipv6Addr>().ok())
                .map(|a| (IpAddr::V6(a), after("prefixlen").and_then(|p| p.parse().ok()).unwrap_or(128))),
            _ => None,
        };
        if let Some((addr, prefix)) = read {
            out.push(Interface { name: name.clone(), addr, prefix });
        }
    }
    out
}

/// The local networks: the private ones the machine has an address in, and for IPv6 the network of each link, whose
/// addresses are public but only given to the machines of that link.
#[must_use]
pub fn lan_of(interfaces: &[Interface]) -> Vec<Cidr> {
    let nets: Vec<Cidr> = interfaces
        .iter()
        .filter(|i| !i.addr.is_loopback())
        .filter(|i| match i.addr {
            IpAddr::V4(_) => i.prefix < 32 && is_private(i.addr),
            IpAddr::V6(_) => (64..128).contains(&i.prefix),
        })
        .map(Interface::network)
        .collect();
    tidy(&nets)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn networks_are_read_strictly_and_normalised() {
        for (text, same) in [
            ("192.168.1.77/24", "192.168.1.0/24"),
            ("10.0.0.1", "10.0.0.1"),
            ("fd12:3456::9/32", "fd12:3456::/32"),
            ("::/0", "::/0"),
            ("0.0.0.0/0", "0.0.0.0/0"),
        ] {
            assert_eq!(Cidr::parse(text).unwrap().to_string(), same);
        }
        for bad in [
            "", "/", "10.0.0.0/33", "fd00::/129", "10.0.0.0/", "10.0.0.0/+8", "10.0.0/8", "host", "10.0.0.0/8 }",
            "10.0.0.1; flush ruleset", "10.0.0.0/8/8", "::ffff:10.0.0.1", "fe80::1%eth0",
        ] {
            assert!(Cidr::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_network_inside_another_is_left_out() {
        let nets: Vec<Cidr> = ["10.1.0.0/16", "10.0.0.0/8", "10.1.2.3", "fd00::/8", "fd00::1", "192.168.1.0/24", "192.168.1.0/24"]
            .iter()
            .map(|n| Cidr::parse(n).unwrap())
            .collect();
        assert_eq!(list(&tidy(&nets)), "10.0.0.0/8, 192.168.1.0/24, fd00::/8");
    }

    #[test]
    fn ports_are_read_strictly_and_joined() {
        assert_eq!(list(&parse_ports("8080, 6000-6010/udp 443/tcp 444/tcp 6005-6020/udp").unwrap()), "443-444/tcp, 8080/tcp, 6000-6020/udp");
        assert_eq!(list(&parse_ports("65535 65534-65535").unwrap()), "65534-65535/tcp");
        for bad in ["0", "65536", "80/icmp", "90-80", "80;", "a", "80-", "-80", "+80", "80/tcp/udp", "80}accept"] {
            assert!(parse_ports(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn private_addresses_are_known() {
        for yes in ["10.2.3.4", "172.31.0.1", "192.168.0.9", "127.0.0.1", "::1", "fd00::1", "fe80::1"] {
            assert!(is_private(yes.parse().unwrap()), "{yes}");
        }
        for no in ["8.8.8.8", "172.32.0.1", "2001:db8::1"] {
            assert!(!is_private(no.parse().unwrap()), "{no}");
        }
    }

    #[test]
    fn the_local_networks_come_from_the_addresses() {
        let linux = "1: lo    inet 127.0.0.1/8 scope host lo\n\
            2: eth0    inet 192.168.1.200/24 brd 192.168.1.255 scope global eth0\n\
            2: eth0    inet6 2001:db8:1:2::5/64 scope global dynamic\n\
            2: eth0    inet6 fe80::1/64 scope link\n\
            3: ppp0    inet 10.9.9.1 peer 10.9.9.2/32 scope global ppp0\n\
            4: eth1    inet 203.0.113.5/24 scope global eth1\n";
        let all = parse_ip(linux);
        assert_eq!(all[1].name, "eth0");
        assert_eq!(list(&lan_of(&all)), "192.168.1.0/24, 2001:db8:1:2::/64, fe80::/64");
        let bsd = "lo0: flags=8049<UP,LOOPBACK> metric 0 mtu 16384\n\tinet 127.0.0.1 netmask 0xff000000\n\
            em0: flags=8843<UP,BROADCAST> metric 0 mtu 1500\n\tether 00:11:22:33:44:55\n\
            \tinet 192.168.1.5 netmask 0xffffff00 broadcast 192.168.1.255\n\
            \tinet6 fe80::211:22ff:fe33:4455%em0 prefixlen 64 scopeid 0x1\n";
        assert_eq!(list(&lan_of(&parse_ifconfig(bsd))), "192.168.1.0/24, fe80::/64");
        assert_eq!(parse_ifconfig(bsd)[1].name, "em0");
    }
}
