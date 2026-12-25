//! The backend of Linux: nftables. Everything is in one table of its own, `inet feroxd`, replaced whole in one
//! transaction: the tables of other programs (Docker, fail2ban...) are never touched.

use super::net::{self, Cidr, Ports, Proto};
use super::{Backend, Filter, Plan, Refuse, Routing, Verdict, checked};
use feroxd_sys::exec::Runner;
use std::fmt::Write;
use std::net::IpAddr;
use std::time::Duration;

const LIMIT: Duration = Duration::from_secs(20);
const TABLE: [&str; 3] = ["table", "inet", "feroxd"];

/// nftables.
pub struct Nft;

/// The conditions on the source, one per family that has addresses: `None` is "from anywhere".
fn sources(from: Option<&[Cidr]>) -> Vec<String> {
    let Some(nets) = from else {
        return vec![String::new()];
    };
    let nets = net::tidy(nets);
    [(true, "ip"), (false, "ip6")]
        .into_iter()
        .filter_map(|(v4, word)| {
            let mine: Vec<Cidr> = nets.iter().filter(|n| n.is_ipv4() == v4).copied().collect();
            (!mine.is_empty()).then(|| format!("{word} saddr {{ {} }} ", net::list(&mine)))
        })
        .collect()
}

/// The conditions on the ports, one per protocol.
fn targets(ports: &[Ports]) -> Vec<String> {
    let ports = net::join_ports(ports);
    [Proto::Tcp, Proto::Udp]
        .into_iter()
        .filter_map(|proto| {
            let mine: Vec<String> = ports
                .iter()
                .filter(|p| p.proto == proto)
                .map(|p| if p.from == p.to { p.from.to_string() } else { format!("{}-{}", p.from, p.to) })
                .collect();
            (!mine.is_empty()).then(|| format!("{} dport {{ {} }} ", proto.as_str(), mine.join(", ")))
        })
        .collect()
}

fn input(out: &mut String, filter: &Filter) {
    let refusal = match filter.refuse {
        Refuse::Drop => "drop",
        Refuse::Reject => "reject with icmpx type admin-prohibited",
    };
    out.push_str(
        "\tset banned4 {\n\t\ttype ipv4_addr\n\t\tsize 4096\n\t\tflags timeout\n\t}\n\
         \tset banned6 {\n\t\ttype ipv6_addr\n\t\tsize 4096\n\t\tflags timeout\n\t}\n\
         \tchain input {\n\
         \t\ttype filter hook input priority filter; policy drop;\n\
         \t\tiif \"lo\" accept\n\
         \t\tip saddr @banned4 drop\n\
         \t\tip6 saddr & ffff:ffff:ffff:ffff:: @banned6 drop\n\
         \t\tct state established,related accept\n\
         \t\tct state invalid drop\n\
         \t\ticmpv6 type { nd-router-solicit, nd-router-advert, nd-neighbor-solicit, nd-neighbor-advert, \
         mld-listener-query, mld-listener-report, mld-listener-done, mld2-listener-report } accept\n\
         \t\tmeta l4proto { icmp, ipv6-icmp } limit rate 20/second burst 40 packets accept\n\
         \t\tip protocol igmp accept\n\
         \t\tudp sport 67 udp dport 68 accept\n\
         \t\tip6 saddr fe80::/10 udp dport 546 accept\n",
    );
    for rule in &filter.rules {
        let verdict = match rule.verdict {
            Verdict::Accept => "accept",
            Verdict::Refuse => refusal,
        };
        for source in sources(rule.from.as_deref()) {
            for target in targets(&rule.ports) {
                let _ = writeln!(out, "\t\t{source}{target}{verdict}");
            }
        }
    }
    if filter.refuse == Refuse::Reject {
        let _ = writeln!(out, "\t\tmeta l4proto tcp reject with tcp reset\n\t\t{refusal}");
    }
    out.push_str("\t}\n");
}

fn routing(out: &mut String, r: &Routing) {
    let inside = &r.interface;
    if !r.open {
        let _ = write!(
            out,
            "\tchain forward {{\n\t\ttype filter hook forward priority filter; policy accept;\n\t\tiifname \"{inside}\" drop\n\t}}\n"
        );
        return;
    }
    let _ = write!(
        out,
        "\tchain forward {{\n\t\ttype filter hook forward priority filter; policy accept;\n\
         \t\tiifname \"{inside}\" ct state established,related accept\n"
    );
    let peers = |list: &[std::net::Ipv4Addr]| {
        net::list(&list.iter().map(|a| Cidr::new(IpAddr::V4(*a), 32)).collect::<Vec<_>>())
    };
    // a client that was only given the machine, or the local network, cannot take more by editing its file
    if !r.nowhere.is_empty() {
        let _ = writeln!(out, "\t\tiifname \"{inside}\" ip saddr {{ {} }} drop", peers(&r.nowhere));
    }
    if !r.lan_only.is_empty() {
        let lan: Vec<Cidr> = net::tidy(&r.lan).into_iter().filter(Cidr::is_ipv4).collect();
        let lan = if lan.is_empty() { String::new() } else { format!("ip daddr != {{ {} }} ", net::list(&lan)) };
        let _ = writeln!(out, "\t\tiifname \"{inside}\" ip saddr {{ {} }} {lan}drop", peers(&r.lan_only));
    }
    let _ = write!(
        out,
        "\t}}\n\tchain postrouting {{\n\t\ttype nat hook postrouting priority srcnat; policy accept;\n\
         \t\tip saddr {} oifname != \"{inside}\" masquerade\n\t}}\n",
        r.subnet
    );
}

impl Backend for Nft {
    fn program(&self) -> &'static str {
        "nft"
    }

    fn package(&self) -> &'static str {
        "nftables"
    }

    fn routes(&self) -> bool {
        true
    }

    fn text(&self, plan: &Plan) -> String {
        let mut out = String::from(
            "# Written by Feroxd: changes made here are lost.\n\
             table inet feroxd\ndelete table inet feroxd\ntable inet feroxd {\n",
        );
        if let Some(filter) = &plan.filter {
            input(&mut out, filter);
        }
        if let Some(r) = &plan.routing {
            routing(&mut out, r);
        }
        out.push_str("}\n");
        out
    }

    fn load(&self, runner: &dyn Runner, text: &str) -> Result<(), String> {
        checked("nft", runner.run_with_input("nft", &["-f", "-"], Some(text), LIMIT)).map(|_| ())
    }

    fn loaded(&self, runner: &dyn Runner) -> bool {
        let args = [&["-t", "list"], &TABLE[..]].concat();
        runner.run("nft", &args, LIMIT).is_ok_and(|o| o.success())
    }

    fn clear(&self, runner: &dyn Runner) -> Result<(), String> {
        self.load(runner, "table inet feroxd\ndelete table inet feroxd\n")
    }

    fn ban(&self, runner: &dyn Runner, ip: IpAddr, seconds: u32) -> Result<(), String> {
        let (set, ip) = place(ip);
        let element = format!("{{ {ip} timeout {seconds}s }}");
        checked("nft", runner.run("nft", &["add", "element", "inet", "feroxd", set, &element], LIMIT)).map(|_| ())
    }

    fn unban(&self, runner: &dyn Runner, ip: IpAddr) -> Result<(), String> {
        let (set, ip) = place(ip);
        let element = format!("{{ {ip} }}");
        checked("nft", runner.run("nft", &["delete", "element", "inet", "feroxd", set, &element], LIMIT)).map(|_| ())
    }

    fn banned(&self, runner: &dyn Runner) -> Vec<IpAddr> {
        ["banned4", "banned6"]
            .iter()
            .filter_map(|set| runner.run("nft", &["list", "set", "inet", "feroxd", set], LIMIT).ok())
            .filter(feroxd_sys::exec::Output::success)
            .flat_map(|o| parse_elements(&o.stdout))
            .collect()
    }
}

/// The set an address goes in. An IPv6 address stands for its /64, as it does for the limit on logins.
fn place(ip: IpAddr) -> (&'static str, IpAddr) {
    match ip {
        IpAddr::V4(_) => ("banned4", ip),
        IpAddr::V6(_) => ("banned6", Cidr::new(ip, 64).addr),
    }
}

/// The addresses of `elements = { 203.0.113.9 timeout 30m expires 29m58s, ... }`.
fn parse_elements(text: &str) -> Vec<IpAddr> {
    let Some((_, rest)) = text.split_once("elements = {") else {
        return Vec::new();
    };
    rest.split('}')
        .next()
        .unwrap_or("")
        .split(',')
        .filter_map(|e| e.split_whitespace().next()?.parse().ok())
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn banned_addresses_are_read_from_the_set() {
        let text = "table inet feroxd {\n\tset banned4 {\n\t\ttype ipv4_addr\n\t\tsize 4096\n\t\tflags timeout\n\
            \t\telements = { 203.0.113.9 timeout 30m expires 29m58s,\n\t\t\t     198.51.100.2 timeout 30m expires 2s }\n\t}\n}\n";
        assert_eq!(net::list(&parse_elements(text)), "203.0.113.9, 198.51.100.2");
        assert!(parse_elements("table inet feroxd {\n\tset banned4 {\n\t\ttype ipv4_addr\n\t}\n}\n").is_empty());
    }

    #[test]
    fn an_ipv6_address_is_banned_with_its_network() {
        assert_eq!(place("2001:db8:1:2:3:4:5:6".parse().unwrap()), ("banned6", "2001:db8:1:2::".parse().unwrap()));
    }
}
