//! What can be done to one device: wake it, time it, look at its ports, follow the way to it.

use super::platform::{self, Interface};
use super::Mac;
use feroxd_sys::exec::Runner;
use serde::Serialize;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::time::Duration;
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout};

/// The most ports of one look at a device, and the most without asking to confirm.
pub const MAX_PORTS: usize = 4096;
pub const WIDE: usize = 1024;

/// A device that answered a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answer {
    /// It accepted the connection (else it refused it: it is there all the same).
    pub open: bool,
    pub micros: u32,
}

/// A connection that was tried.
#[derive(Debug, Clone, Copy)]
pub struct Tried {
    pub ip: IpAddr,
    pub port: u16,
    pub answer: Option<Answer>,
}

async fn connect(ip: IpAddr, port: u16, patience: Duration) -> Tried {
    let start = Instant::now();
    let result = timeout(patience, tokio::net::TcpStream::connect(SocketAddr::new(ip, port))).await;
    let micros = u32::try_from(start.elapsed().as_micros()).unwrap_or(u32::MAX);
    let open = match result {
        Ok(Ok(_)) => Some(true),
        Ok(Err(e)) if matches!(e.kind(), std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::ConnectionReset) => Some(false),
        _ => None,
    };
    Tried {
        ip,
        port,
        answer: open.map(|open| Answer { open, micros }),
    }
}

/// Tries connections, `width` at a time. Each is closed at once.
pub async fn connect_all(tries: Vec<(IpAddr, u16)>, width: usize, patience: Duration) -> Vec<Tried> {
    let mut out = Vec::with_capacity(tries.len());
    let mut under_way = JoinSet::new();
    for (ip, port) in tries {
        if under_way.len() >= width
            && let Some(Ok(t)) = under_way.join_next().await
        {
            out.push(t);
        }
        under_way.spawn(connect(ip, port, patience));
    }
    while let Some(t) = under_way.join_next().await {
        out.extend(t.ok());
    }
    out
}

/// The ports of a text such as `22, 80 8000-8010`, in order, without repeats.
///
/// # Errors
/// What is not a port, or more than `max` of them.
pub fn parse_ports(text: &str, max: usize) -> Result<Vec<u16>, String> {
    let port = |t: &str| {
        t.parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or_else(|| format!("{t:?} is not a port (1 to 65535)"))
    };
    let mut all = std::collections::BTreeSet::new();
    for word in text.split([',', ' ']).filter(|w| !w.is_empty()) {
        let (from, to) = match word.split_once('-') {
            Some((a, b)) => (port(a)?, port(b)?),
            None => (port(word)?, port(word)?),
        };
        if from > to {
            return Err(format!("{word}: the first port is after the last"));
        }
        all.extend(from..=to);
        if all.len() > max {
            return Err(format!("{max} ports at most"));
        }
    }
    Ok(all.into_iter().collect())
}

/// Which of `ports` are open on a device of the local network.
///
/// # Errors
/// If the address is not one of a private network.
pub async fn open_ports(ip: IpAddr, ports: &[u16]) -> Result<Vec<u16>, String> {
    if !is_local(ip) {
        return Err(format!("{ip} is not on a private network: its ports are not looked at"));
    }
    let tries = ports.iter().map(|p| (ip, *p)).collect();
    let mut open: Vec<u16> = connect_all(tries, 128, Duration::from_millis(500))
        .await
        .iter()
        .filter(|t| t.answer.is_some_and(|a| a.open))
        .map(|t| t.port)
        .collect();
    open.sort_unstable();
    Ok(open)
}

/// Is it an address of a private network?
#[must_use]
pub fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => matches!(ip.segments()[0] & 0xFE00, 0xFC00) || ip.segments()[0] & 0xFFC0 == 0xFE80,
    }
}

/// How the probes of a device went.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Ping {
    pub address: String,
    pub sent: u32,
    pub received: u32,
    /// Milliseconds, of each answer.
    pub times: Vec<f64>,
    /// `icmp` (the program `ping`) or `tcp` (connections, without that program).
    pub method: &'static str,
}

/// Sends `count` probes to an address.
///
/// # Errors
/// If neither `ping` nor a connection can be tried.
pub fn ping(runner: &dyn Runner, ip: IpAddr, count: u32) -> Result<Ping, String> {
    let count = count.clamp(1, 10);
    let (program, args) = platform::ping_command(ip, count);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = runner
        .run(program, &args, Duration::from_secs(20))
        .map_err(|e| e.to_string())?;
    let times = ping_times(&out.stdout);
    if times.is_empty() && !out.success() && out.stdout.trim().is_empty() {
        return Err(out.explanation());
    }
    Ok(Ping {
        address: ip.to_string(),
        sent: count,
        received: u32::try_from(times.len()).unwrap_or(0).min(count),
        times,
        method: "icmp",
    })
}

/// The same with connections, when there is no program `ping`: a refused connection is an answer.
pub async fn ping_tcp(ip: IpAddr, count: u32, ports: &[u16]) -> Ping {
    let count = count.clamp(1, 10);
    let mut times = Vec::new();
    for _ in 0..count {
        for port in ports.iter().copied().chain([443, 80]).take(2) {
            if let Some(a) = connect(ip, port, Duration::from_secs(1)).await.answer {
                times.push(f64::from(a.micros) / 1000.0);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Ping {
        address: ip.to_string(),
        sent: count,
        received: u32::try_from(times.len()).unwrap_or(0),
        times,
        method: "tcp",
    }
}

/// The times in what `ping` writes: `time=0.42 ms`, `time<1ms`, or in another language `temps=3 ms`. An answer has a
/// TTL (or a hop limit), which the summary has not.
fn ping_times(text: &str) -> Vec<f64> {
    text.lines()
        .filter(|l| {
            let l = l.to_ascii_lowercase();
            l.contains("ttl=") || l.contains("hlim=") || l.contains("hop limit=")
        })
        .filter_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            words.iter().enumerate().find_map(|(n, w)| {
                let at = w.find(['=', '<'])?;
                let value = &w[at + 1..];
                let number = value.strip_suffix("ms").or_else(|| (words.get(n + 1) == Some(&"ms")).then_some(value))?;
                number.parse::<f64>().ok()
            })
        })
        .collect()
}

/// One step of the way to a device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Hop {
    pub step: u32,
    /// Nothing when that step did not answer.
    pub address: Option<String>,
    pub time: String,
}

/// The way to an address.
///
/// # Errors
/// If no program that shows it is installed.
pub fn trace(runner: &dyn Runner, ip: IpAddr) -> Result<Vec<Hop>, String> {
    for (program, args) in platform::trace_commands(ip) {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match runner.run(program, &args, Duration::from_secs(22)) {
            Ok(out) => return Ok(hops(&out.stdout)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("traceroute is not installed".to_owned())
}

fn hops(text: &str) -> Vec<Hop> {
    text.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let step = words.next()?.trim_end_matches([':', '?']).parse().ok()?;
            let rest: Vec<&str> = words.collect();
            Some(Hop {
                step,
                address: rest.iter().find_map(|w| w.parse::<IpAddr>().ok()).map(|a| a.to_string()),
                time: rest
                    .iter()
                    .enumerate()
                    .find_map(|(n, w)| match w.strip_suffix("ms") {
                        Some("") => rest.get(n.checked_sub(1)?).map(|t| format!("{t} ms")),
                        Some(t) => Some(format!("{t} ms")),
                        None => None,
                    })
                    .unwrap_or_default(),
            })
        })
        .collect()
}

/// The packet that wakes a sleeping device: six bytes 0xFF, then its address sixteen times.
fn magic(mac: Mac) -> Vec<u8> {
    let mut out = vec![0xFF; 6];
    for _ in 0..16 {
        out.extend_from_slice(&mac.0);
    }
    out
}

/// Sends the packet that wakes a device: on the network it was last seen on, else on all of them. Says how many
/// networks it went to.
///
/// # Errors
/// If it could be sent on none.
pub fn wake(runner: &dyn Runner, mac: Mac, ips: &[IpAddr]) -> Result<usize, String> {
    let all = platform::look(runner).interfaces;
    let near: Vec<&Interface> = all
        .iter()
        .filter(|i| ips.iter().any(|ip| matches!(ip, IpAddr::V4(ip) if i.holds(*ip))))
        .collect();
    let chosen = if near.is_empty() { all.iter().collect() } else { near };
    let packet = magic(mac);
    let send = |i: &Interface| -> std::io::Result<()> {
        let s = UdpSocket::bind((i.addr, 0))?;
        s.set_broadcast(true)?;
        s.send_to(&packet, (i.broadcast(), 9))?;
        // some drivers only let the general broadcast through
        let _ = s.send_to(&packet, (Ipv4Addr::BROADCAST, 9));
        Ok(())
    };
    let mut problem = "the machine is on no local network".to_owned();
    let mut sent = 0;
    for i in chosen {
        match send(i) {
            Ok(()) => sent += 1,
            Err(e) => problem = format!("{}: {e}", i.name),
        }
    }
    if sent == 0 { Err(problem) } else { Ok(sent) }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use feroxd_sys::exec::fake::FakeRunner;

    #[test]
    fn ports_are_read_with_ranges_and_a_limit() {
        assert_eq!(parse_ports("80, 22 8000-8002,80", 10).unwrap(), [22, 80, 8000, 8001, 8002]);
        assert_eq!(parse_ports("65535", 1).unwrap(), [65535]);
        assert!(parse_ports("", 10).unwrap().is_empty());
        for bad in ["0", "65536", "a", "5-2", "1-", "-1", "1-2-3", "1-65535"] {
            assert!(parse_ports(bad, 100).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_answers_of_ping_are_read_on_every_system() {
        let linux = "PING 192.168.1.1 (192.168.1.1) 56(84) bytes of data.\n64 bytes from 192.168.1.1: icmp_seq=1 ttl=64 time=0.420 ms\n64 bytes from 192.168.1.1: icmp_seq=2 ttl=64 time=1.5 ms\n\n--- 192.168.1.1 ping statistics ---\n3 packets transmitted, 2 received, 33% packet loss, time 402ms\nrtt min/avg/max/mdev = 0.4/0.9/1.5/0.5 ms\n";
        assert_eq!(ping_times(linux), [0.42, 1.5]);
        let windows = "Envoi d'une requête 'Ping'  192.168.1.1 avec 32 octets de données :\r\nRéponse de 192.168.1.1 : octets=32 temps=3 ms TTL=64\r\nRéponse de 192.168.1.1 : octets=32 temps<1ms TTL=64\r\n    Minimum = 0ms, Maximum = 3ms, Moyenne = 1ms\r\n";
        assert_eq!(ping_times(windows), [3.0, 1.0]);
        let runner = FakeRunner::new().on("ping", 0, linux, "");
        let p = ping(&runner, "192.168.1.1".parse().unwrap(), 3).unwrap();
        assert_eq!((p.sent, p.received), (3, 2));
        assert!(ping(&FakeRunner::new(), "192.168.1.1".parse().unwrap(), 3).is_err());
    }

    #[test]
    fn the_steps_of_the_way_are_read() {
        let unix = "traceroute to 10.0.0.9 (10.0.0.9), 15 hops max, 60 byte packets\n 1  192.168.1.1  0.512 ms\n 2  *\n 3  10.0.0.9  3.2 ms\n";
        let h = hops(unix);
        assert_eq!(h.len(), 3);
        assert_eq!(h[0].address.as_deref(), Some("192.168.1.1"));
        assert_eq!(h[0].time, "0.512 ms");
        assert_eq!(h[1].address, None);
        let windows = "  1    <1 ms    <1 ms    <1 ms  192.168.1.1\r\n";
        assert_eq!(hops(windows)[0].address.as_deref(), Some("192.168.1.1"));
        let tracepath = " 1:  192.168.1.1                                           0.500ms reached\n";
        assert_eq!(hops(tracepath)[0].time, "0.500 ms");
    }

    #[test]
    fn the_packet_that_wakes_is_the_expected_one() {
        let p = magic(Mac([1, 2, 3, 4, 5, 6]));
        assert_eq!(p.len(), 102);
        assert_eq!(&p[..8], &[255, 255, 255, 255, 255, 255, 1, 2]);
        assert_eq!(&p[96..], &[1, 2, 3, 4, 5, 6]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_connection_says_open_or_refused() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let open = l.local_addr().unwrap().port();
        let closed = {
            let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            other.local_addr().unwrap().port()
        };
        let ip: IpAddr = Ipv4Addr::LOCALHOST.into();
        let t = connect_all(vec![(ip, open), (ip, closed)], 1, Duration::from_secs(2)).await;
        let of = |p: u16| t.iter().find(|t| t.port == p).unwrap().answer.unwrap().open;
        assert!(of(open) && !of(closed));
        assert!(open_ports(ip, &[open]).await.is_err(), "only private networks");
        assert!(open_ports("8.8.8.8".parse().unwrap(), &[53]).await.is_err());
    }
}
