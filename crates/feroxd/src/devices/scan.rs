//! Looking at the network. Each address of the local networks gets an empty datagram, so that the system asks the
//! network who has it; the devices that exist are then in its table of neighbours, whatever their firewall says. They
//! are timed and their usual ports tried with ordinary TCP connections. Nothing here needs special rights or a
//! particular system, and the pace is slow on purpose: a few seconds of a small processor for a home network.

use super::names::{self, Clues};
use super::platform::{self, Machine};
use super::{Mac, tools};
use feroxd_sys::exec::Runner;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// The largest network looked at in full: of a larger one, the part of this size around the machine is.
const LARGEST: u8 = 22;
/// Addresses asked at once, then a pause.
const STEP: usize = 64;
const PAUSE: Duration = Duration::from_millis(1000);
/// How long a system takes to find out that a neighbour it knew does not answer any more.
const SETTLE: Duration = Duration::from_secs(8);
/// TCP connections tried at the same time.
const WIDTH: usize = 24;
const PATIENCE: Duration = Duration::from_millis(800);

/// What is already known of a device.
#[derive(Debug, Clone)]
pub struct Known {
    pub mac: Option<Mac>,
    pub ips: Vec<IpAddr>,
    pub ports: Vec<u16>,
    /// Its ports and its names were looked at lately.
    pub fresh: bool,
}

/// What to look for.
#[derive(Debug, Clone, Default)]
pub struct Ask {
    /// The ports tried on each device.
    pub ports: Vec<u16>,
    pub known: Vec<Known>,
}

/// A device that is there.
#[derive(Debug, Clone, Default)]
pub struct Seen {
    pub mac: Option<Mac>,
    pub ips: Vec<IpAddr>,
    /// Microseconds.
    pub latency: Option<u32>,
    /// The ports that are open, when they were looked at.
    pub ports: Option<Vec<u16>>,
    pub clues: Clues,
    /// The name it gave the DHCP server of this machine.
    pub lease: Option<String>,
    /// It is this machine.
    pub this: bool,
}

/// What a scan found.
#[derive(Debug, Clone, Default)]
pub struct Findings {
    pub seen: Vec<Seen>,
    pub networks: Vec<String>,
    pub gateway: Option<Ipv4Addr>,
    pub traffic: HashMap<Ipv4Addr, (u64, u64)>,
}

/// The addresses to ask on the networks of the machine.
fn targets(machine: &Machine) -> Vec<Ipv4Addr> {
    let mut all = std::collections::BTreeSet::new();
    for i in &machine.interfaces {
        let prefix = i.prefix.max(LARGEST);
        let size = 1_u32 << (32 - u32::from(prefix));
        let base = u32::from(i.addr) & !(size - 1);
        all.extend((1..size - 1).map(|n| Ipv4Addr::from(base + n)));
    }
    for i in &machine.interfaces {
        all.remove(&i.addr);
    }
    all.into_iter().collect()
}

/// The neighbours seen during a scan.
#[derive(Default)]
struct Table {
    /// Everybody the system has an address for.
    macs: BTreeMap<IpAddr, Mac>,
    /// Those that answered for sure.
    answered: HashSet<IpAddr>,
    /// The system does not tell who answered: whoever is in the table counts.
    silent_system: bool,
}

impl Table {
    async fn read(&mut self, runner: &Arc<dyn Runner>) {
        let r = runner.clone();
        let list = tokio::task::spawn_blocking(move || platform::neighbours(r.as_ref()))
            .await
            .unwrap_or_default();
        for n in list {
            match n.fresh {
                Some(true) => {
                    self.answered.insert(n.ip);
                }
                Some(false) => {}
                None => self.silent_system = true,
            }
            self.macs.insert(n.ip, n.mac);
        }
    }

    fn there(&self, ip: IpAddr) -> bool {
        self.answered.contains(&ip) || (self.silent_system && self.macs.contains_key(&ip))
    }
}

/// Looks at the networks once. Takes about fifteen seconds for 254 addresses.
pub async fn run(runner: Arc<dyn Runner>, ask: Ask) -> Findings {
    let r = runner.clone();
    let machine = tokio::task::spawn_blocking(move || platform::look(r.as_ref()))
        .await
        .unwrap_or_default();
    let mut table = Table::default();
    sweep(&runner, &machine, &mut table).await;
    let swept = Instant::now();

    let on_network = |ip: Ipv4Addr| machine.interfaces.iter().any(|i| i.holds(ip));
    let mut hosts: Vec<Ipv4Addr> = table
        .macs
        .keys()
        .filter_map(|ip| match ip {
            IpAddr::V4(ip) if on_network(*ip) => Some(*ip),
            _ => None,
        })
        .collect();
    // the devices added by hand on other networks: only a connection tells whether they are there
    let far: Vec<Ipv4Addr> = ask
        .known
        .iter()
        .flat_map(|k| &k.ips)
        .filter_map(|ip| match ip {
            IpAddr::V4(ip) if ip.is_private() && !on_network(*ip) => Some(*ip),
            _ => None,
        })
        .collect();
    hosts.extend(far);
    hosts.extend(machine.interfaces.iter().map(|i| i.addr));
    hosts.sort_unstable();
    hosts.dedup();

    let known = |ip: Ipv4Addr| {
        let mac = table.macs.get(&IpAddr::V4(ip));
        ask.known.iter().find(|k| match (mac, k.mac) {
            (Some(a), Some(b)) => *a == b,
            _ => k.ips.contains(&IpAddr::V4(ip)),
        })
    };
    let (fresh, due): (Vec<Ipv4Addr>, Vec<Ipv4Addr>) = hosts
        .iter()
        .partition(|ip| known(**ip).is_some_and(|k| k.fresh));
    let mut tries = Vec::new();
    // one device after the other for the same port: no device gets all its connections at once
    for port in &ask.ports {
        tries.extend(due.iter().map(|ip| (IpAddr::V4(*ip), *port)));
    }
    // the open ports found by somebody who looked further
    for ip in &due {
        let more = known(*ip).map(|k| k.ports.clone()).unwrap_or_default();
        tries.extend(more.into_iter().filter(|p| !ask.ports.contains(p)).map(|p| (IpAddr::V4(*ip), p)));
    }
    for ip in &fresh {
        let port = known(*ip).and_then(|k| k.ports.first().copied()).unwrap_or(443);
        tries.push((IpAddr::V4(*ip), port));
    }
    let asked = async {
        if due.is_empty() {
            HashMap::new()
        } else {
            names::ask(&machine.interfaces, &due, machine.nameserver).await
        }
    };
    let (tried, mut clues) = tokio::join!(tools::connect_all(tries, WIDTH, PATIENCE), asked);
    tokio::time::sleep_until(swept + SETTLE).await;
    table.read(&runner).await;

    let mut seen = Vec::new();
    for ip in hosts {
        let at = IpAddr::V4(ip);
        let mine: Vec<_> = tried.iter().filter(|t| t.ip == at).collect();
        let own = machine.interfaces.iter().find(|i| i.addr == ip);
        let answered = mine.iter().any(|t| t.answer.is_some());
        if own.is_none() && !answered && !table.there(at) {
            continue;
        }
        let mac = match own {
            Some(i) => i.mac,
            None => table.macs.get(&at).copied(),
        };
        let mut ips = vec![at];
        if let Some(mac) = mac {
            ips.extend(table.macs.iter().filter(|(ip, m)| ip.is_ipv6() && **m == mac).map(|(ip, _)| *ip));
        }
        seen.push(Seen {
            mac,
            ips,
            latency: mine.iter().filter_map(|t| t.answer.map(|a| a.micros)).min().filter(|_| own.is_none()),
            ports: due.contains(&ip).then(|| {
                let mut open: Vec<u16> = mine
                    .iter()
                    .filter(|t| t.answer.is_some_and(|a| a.open))
                    .map(|t| t.port)
                    .collect();
                open.sort_unstable();
                open
            }),
            clues: clues.remove(&ip).unwrap_or_default(),
            lease: mac.and_then(|m| machine.leases.iter().rev().find(|(l, _)| *l == m).map(|(_, n)| n.clone())),
            this: own.is_some(),
        });
    }
    let traffic = tokio::task::spawn_blocking(platform::traffic)
        .await
        .unwrap_or_default();
    let mut networks: Vec<String> = machine.interfaces.iter().map(platform::Interface::network).collect();
    networks.dedup();
    Findings {
        seen,
        networks,
        gateway: machine.gateway,
        traffic,
    }
}

/// Makes the system ask the network for every address, and reads who answered.
async fn sweep(runner: &Arc<dyn Runner>, machine: &Machine, table: &mut Table) {
    let Ok(socket) = tokio::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await else {
        return;
    };
    for step in targets(machine).chunks(STEP) {
        for ip in step {
            // port 9 is "discard"
            let _ = socket.send_to(&[], (*ip, 9)).await;
        }
        tokio::time::sleep(PAUSE).await;
        table.read(runner).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform::Interface;

    fn machine(prefix: u8) -> Machine {
        Machine {
            interfaces: vec![Interface {
                name: "eth0".into(),
                addr: Ipv4Addr::new(10, 1, 2, 3),
                prefix,
                mac: None,
            }],
            ..Machine::default()
        }
    }

    #[test]
    fn a_network_is_asked_whole_but_never_more_than_a_thousand_addresses() {
        let t = targets(&machine(24));
        assert_eq!(t.len(), 253, "all but the network, the broadcast and the machine");
        assert_eq!(t[0], Ipv4Addr::new(10, 1, 2, 1));
        assert!(!t.contains(&Ipv4Addr::new(10, 1, 2, 3)));
        let t = targets(&machine(8));
        assert_eq!(t.len(), 1021);
        assert_eq!(t[0], Ipv4Addr::new(10, 1, 0, 1));
        assert_eq!(targets(&machine(29)).len(), 5, "six hosts, one of them the machine");
    }

    #[test]
    fn who_is_there_depends_on_what_the_system_tells() {
        let ip: IpAddr = Ipv4Addr::new(10, 1, 2, 9).into();
        let mut t = Table::default();
        t.macs.insert(ip, Mac([0, 1, 2, 3, 4, 5]));
        assert!(!t.there(ip), "known but it did not answer");
        t.silent_system = true;
        assert!(t.there(ip));
    }
}
