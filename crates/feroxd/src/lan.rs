//! The networks this machine is on, and checking a network somebody wrote (`192.168.1.0/24`).

use feroxd_sys::source::Source;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// The private networks: used when the ones of the machine cannot be read.
const PRIVATE: [&str; 3] = ["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16"];

/// Checks a network, or a single address, and writes it with its host bits cleared (`192.168.1.7/24` becomes
/// `192.168.1.0/24`).
///
/// # Errors
/// If it is not one, or if it is every address there is.
pub fn network(text: &str) -> Result<String, String> {
    let bad = || format!("{text:?} is not a network such as 192.168.1.0/24");
    let (address, prefix) = match text.split_once('/') {
        Some((a, p)) => (a, Some(p.parse::<u32>().map_err(|_| bad())?)),
        None => (text, None),
    };
    let address: IpAddr = address.parse().map_err(|_| bad())?;
    let most = if address.is_ipv4() { 32 } else { 128 };
    let prefix = prefix.unwrap_or(most);
    if prefix > most {
        return Err(bad());
    }
    if prefix == 0 {
        return Err(format!("{text}: that is every address of the internet, name your own networks"));
    }
    Ok(match address {
        IpAddr::V4(a) => format!("{}/{prefix}", Ipv4Addr::from(u32::from(a) & (u32::MAX << (32 - prefix)))),
        IpAddr::V6(a) => format!("{}/{prefix}", Ipv6Addr::from(u128::from(a) & (u128::MAX << (128 - prefix)))),
    })
}

/// Checks a list of networks; the order is kept, repeats are dropped.
///
/// # Errors
/// As [`network`].
pub fn networks(list: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for item in list {
        let n = network(item.trim())?;
        if !out.contains(&n) {
            out.push(n);
        }
    }
    Ok(out)
}

/// The networks reached without a gateway, from the table of the routes of Linux (`/proc/net/route`: addresses in
/// hexadecimal, in the byte order of the processor).
#[must_use]
pub fn parse_routes(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        let (Some(dest), Some(gateway), Some(mask)) = (f.get(1), f.get(2), f.get(7)) else { continue };
        let read = |t: &str| u32::from_str_radix(t, 16).ok().map(|v| Ipv4Addr::from(v.to_ne_bytes()));
        let (Some(dest), Some(gateway), Some(mask)) = (read(dest), read(gateway), read(mask)) else { continue };
        let prefix = u32::from(mask).leading_ones();
        if prefix == 0 || prefix == 32 || !gateway.is_unspecified() || dest.is_link_local() || dest.is_loopback() {
            continue;
        }
        let n = format!("{dest}/{prefix}");
        if !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

/// The networks this machine is on (the private networks when they cannot be read).
#[must_use]
pub fn local(source: &(dyn Source + Send + Sync)) -> Vec<String> {
    let found = source.read("/proc/net/route").map(|t| parse_routes(&t)).unwrap_or_default();
    if found.is_empty() { PRIVATE.iter().map(|n| (*n).to_owned()).collect() } else { found }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_network_is_checked_and_tidied() {
        assert_eq!(network("192.168.1.7/24").unwrap(), "192.168.1.0/24");
        assert_eq!(network("10.0.0.5").unwrap(), "10.0.0.5/32");
        assert_eq!(network("fd00::1/64").unwrap(), "fd00::/64");
        for bad in ["", "default", "0.0.0.0/0", "::/0", "1.2.3.4/33", "192.168.1.0/24 x", "a\nb", "1.2.3.4/"] {
            assert!(network(bad).is_err(), "{bad}");
        }
        assert_eq!(networks(&["10.1.0.0/16".into(), "10.1.2.3/16".into()]).unwrap(), ["10.1.0.0/16"]);
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn the_networks_of_the_machine_are_read_from_its_routes() {
        let text = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
                    eth0\t00000000\t0101A8C0\t0003\t0\t0\t1024\t00000000\t0\t0\t0\n\
                    eth0\t0001A8C0\t00000000\t0001\t0\t0\t1024\t00FFFFFF\t0\t0\t0\n\
                    eth0\t0101A8C0\t00000000\t0005\t0\t0\t1024\tFFFFFFFF\t0\t0\t0\n";
        assert_eq!(parse_routes(text), ["192.168.1.0/24"]);
        assert!(parse_routes("").is_empty());
    }
}
