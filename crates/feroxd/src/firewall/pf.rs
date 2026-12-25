//! The backend of the BSDs: pf. The rules go into an anchor of their own, `feroxd`; the administrator writes
//! `anchor "feroxd"` once in `/etc/pf.conf`. **Never run on a real BSD yet**: the text is only checked by the tests.
//! The routing of the VPN is not done here (it differs between FreeBSD and OpenBSD).

use super::net::{self, Cidr, Proto};
use super::{Backend, Plan, Refuse, Verdict, checked};
use feroxd_sys::exec::Runner;
use std::fmt::Write;
use std::net::IpAddr;
use std::time::Duration;

const LIMIT: Duration = Duration::from_secs(20);

/// pf.
pub struct Pf;

impl Backend for Pf {
    fn program(&self) -> &'static str {
        "pfctl"
    }

    fn package(&self) -> &'static str {
        "pf"
    }

    fn routes(&self) -> bool {
        false
    }

    fn text(&self, plan: &Plan) -> String {
        let mut out = String::from("# Written by Feroxd: changes made here are lost.\n");
        let Some(filter) = &plan.filter else {
            return out;
        };
        let refusal = match filter.refuse {
            Refuse::Drop => "block drop",
            Refuse::Reject => "block return",
        };
        out.push_str(
            "table <feroxd_banned> persist\n\
             pass quick on lo0 all\n\
             block drop in quick from <feroxd_banned>\n\
             pass in quick inet proto icmp all\n\
             pass in quick inet6 proto icmp6 all\n\
             pass in quick proto igmp all allow-opts\n\
             pass in quick proto udp from any port 67 to any port 68\n\
             pass in quick inet6 proto udp from fe80::/10 to any port 546\n",
        );
        for rule in &filter.rules {
            let word = match rule.verdict {
                Verdict::Accept => "pass",
                Verdict::Refuse => refusal,
            };
            let from = match &rule.from {
                None => "any".to_owned(),
                Some(nets) if nets.is_empty() => continue,
                Some(nets) => format!("{{ {} }}", net::list(&net::tidy(nets))),
            };
            let ports = net::join_ports(&rule.ports);
            for proto in [Proto::Tcp, Proto::Udp] {
                let mine: Vec<String> = ports
                    .iter()
                    .filter(|p| p.proto == proto)
                    .map(|p| if p.from == p.to { p.from.to_string() } else { format!("{}:{}", p.from, p.to) })
                    .collect();
                if !mine.is_empty() {
                    let _ = writeln!(out, "{word} in quick proto {} from {from} to any port {{ {} }}", proto.as_str(), mine.join(", "));
                }
            }
        }
        let _ = writeln!(out, "{refusal} in quick all");
        out
    }

    fn load(&self, runner: &dyn Runner, text: &str) -> Result<(), String> {
        checked("pfctl", runner.run_with_input("pfctl", &["-a", "feroxd", "-f", "-"], Some(text), LIMIT)).map(|_| ())
    }

    fn loaded(&self, runner: &dyn Runner) -> bool {
        runner
            .run("pfctl", &["-a", "feroxd", "-s", "rules"], LIMIT)
            .is_ok_and(|o| o.success() && !o.stdout.trim().is_empty())
    }

    fn clear(&self, runner: &dyn Runner) -> Result<(), String> {
        checked("pfctl", runner.run("pfctl", &["-a", "feroxd", "-F", "all"], LIMIT)).map(|_| ())
    }

    /// pf has no time limit on an address of a table: the old ones are taken out each time one is added.
    fn ban(&self, runner: &dyn Runner, ip: IpAddr, seconds: u32) -> Result<(), String> {
        let table = ["-a", "feroxd", "-t", "feroxd_banned", "-T"];
        let old = seconds.to_string();
        let _ = runner.run("pfctl", &[&table[..], &["expire", &old]].concat(), LIMIT);
        let ip = whole(ip);
        checked("pfctl", runner.run("pfctl", &[&table[..], &["add", &ip]].concat(), LIMIT)).map(|_| ())
    }

    fn unban(&self, runner: &dyn Runner, ip: IpAddr) -> Result<(), String> {
        let ip = whole(ip);
        checked("pfctl", runner.run("pfctl", &["-a", "feroxd", "-t", "feroxd_banned", "-T", "delete", &ip], LIMIT))
            .map(|_| ())
    }

    fn banned(&self, runner: &dyn Runner) -> Vec<IpAddr> {
        match runner.run("pfctl", &["-a", "feroxd", "-t", "feroxd_banned", "-T", "show"], LIMIT) {
            Ok(o) if o.success() => o.stdout.lines().filter_map(|l| Cidr::parse(l.trim()).ok()).map(|n| n.addr).collect(),
            _ => Vec::new(),
        }
    }
}

/// An IPv6 address stands for its /64.
fn whole(ip: IpAddr) -> String {
    Cidr::new(ip, if ip.is_ipv4() { 32 } else { 64 }).to_string()
}
