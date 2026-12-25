#![allow(clippy::unwrap_used)]

use super::*;
use feroxd_sys::exec::fake::FakeRunner;

const ADDRESSES: &str = "1: lo    inet 127.0.0.1/8 scope host lo\n\
    2: eth0    inet 192.168.1.200/24 brd 192.168.1.255 scope global eth0\n\
    2: eth0    inet6 fd12::200/64 scope global\n";

fn env() -> Env {
    Env {
        web: vec![8080, 8443],
        ssh: vec![22],
        lan: ["192.168.1.0/24", "fd12::/64"].iter().map(|n| Cidr::parse(n).unwrap()).collect(),
        ..Env::default()
    }
}

fn rule(service: &str, ports: &str, source: &str) -> Rule {
    Rule { service: service.into(), ports: ports.into(), source: source.into(), enabled: true, ..Rule::default() }
}

fn config(rules: &[Rule]) -> Config {
    let mut c = Config { rules: Vec::new(), ..Config::default() };
    for r in rules {
        c.put(r).unwrap();
    }
    c
}

fn text(env: &Env, config: &Config) -> String {
    nft::Nft.text(&Plan { filter: Some(env.resolve(config)), routing: env.routing.clone() })
}

/// A machine with nftables, whose rules load.
fn machine() -> FakeRunner {
    FakeRunner::new().on("nft", 0, "", "").on("ip -o addr", 0, ADDRESSES, "").on("ifconfig", 1, "", "")
}

/// What was loaded, in order.
fn loaded(runner: &FakeRunner) -> Vec<String> {
    runner.inputs().into_iter().filter(|(c, _)| c == "nft -f -").map(|(_, text)| text).collect()
}

#[test]
fn the_table_is_replaced_whole_and_nobody_elses_is_touched() {
    let t = text(&env(), &config(&[]));
    assert!(t.contains("table inet feroxd\ndelete table inet feroxd\ntable inet feroxd {\n"), "{t}");
    assert!(!t.contains("flush ruleset"));
    assert!(t.contains("policy drop;") && t.contains("iif \"lo\" accept") && t.contains("ct state established,related accept"));
    assert_eq!(t.matches('{').count(), t.matches('}').count());
}

#[test]
fn the_interface_and_ssh_stay_open_to_private_networks_before_any_rule() {
    let deny = Rule { action: Action::Deny, ..rule("ssh", "", "any") };
    let t = text(&env(), &config(&[deny]));
    let guard = t.find("ip saddr { 10.0.0.0/8, 172.16.0.0/12, 169.254.0.0/16, 192.168.0.0/16 } tcp dport { 22, 8080, 8443 } accept").unwrap();
    let guard6 = t.find("ip6 saddr { fc00::/7, fe80::/10 } tcp dport { 22, 8080, 8443 } accept").unwrap();
    let refused = t.find("\t\ttcp dport { 22 } drop").unwrap();
    assert!(guard < refused && guard6 < refused, "{t}");
    // a private address is never in the set of the banned ones, which comes first
    assert!(t.find("@banned4 drop").unwrap() < guard);
}

#[test]
fn rules_become_lines_in_their_order() {
    let mut off = rule("s3", "", "any");
    off.enabled = false;
    let deny = Rule { action: Action::Deny, ..rule("", "9000-9010/tcp,53/udp", "10.0.0.7") };
    let t = text(&env(), &config(&[rule("smb", "", "lan"), deny, rule("", "443", "any"), rule("", "81", "2001:db8::/32,1.2.3.4"), off]));
    let lines = [
        "ip saddr { 192.168.1.0/24 } tcp dport { 139, 445 } accept",
        "ip saddr { 192.168.1.0/24 } udp dport { 137-138 } accept",
        "ip6 saddr { fd12::/64 } tcp dport { 139, 445 } accept",
        "ip saddr { 10.0.0.7 } tcp dport { 9000-9010 } drop",
        "ip saddr { 10.0.0.7 } udp dport { 53 } drop",
        "\t\ttcp dport { 443 } accept",
        "ip saddr { 1.2.3.4 } tcp dport { 81 } accept",
        "ip6 saddr { 2001:db8::/32 } tcp dport { 81 } accept",
    ];
    let at: Vec<usize> = lines.iter().map(|l| t.find(l).unwrap_or_else(|| panic!("{l}\n{t}"))).collect();
    assert!(at.is_sorted(), "{t}");
    assert!(!t.contains("{ 9000 }"), "a rule that is off is not there");
    let polite = text(&env(), &Config { refuse: Refuse::Reject, ..config(&[]) });
    assert!(polite.contains("reject with tcp reset") && polite.contains("reject with icmpx type admin-prohibited"));
}

#[test]
fn nothing_typed_reaches_the_ruleset() {
    let evil = "x\"; } flush ruleset; #";
    for bad in [
        rule(evil, "", "any"),
        rule("", "80 } accept; flush ruleset", "any"),
        rule("", "80", "any; flush ruleset"),
        rule("", "80", "10.0.0.0/8 } accept"),
        rule("", "", "any"),
        rule("smb", "80", "any"),
        rule("smb", "", ""),
        Rule { label: "two\nlines".into(), ..rule("smb", "", "any") },
        Rule { label: "a\ttab".into(), ..rule("smb", "", "any") },
    ] {
        assert!(Config::default().put(&bad).is_err(), "{bad:?}");
    }
    let noted = config(&[Rule { label: evil.into(), ..rule("smb", "", "any") }]);
    assert!(!text(&env(), &noted).contains("flush"), "a note is for people");
}

#[test]
fn the_vpn_is_open_while_it_is_on_and_its_clients_are_held_to_what_they_were_given() {
    let mut e = env();
    e.vpn = Some(51820);
    let ip = |t: &str| t.parse::<Ipv4Addr>().unwrap();
    let mut routing = Routing {
        interface: "feroxd0".into(),
        subnet: Cidr::parse("10.88.0.0/24").unwrap(),
        open: true,
        lan: vec![Cidr::parse("192.168.1.0/24").unwrap()],
        lan_only: vec![ip("10.88.0.2")],
        nowhere: vec![ip("10.88.0.3"), ip("10.88.0.4")],
    };
    e.routing = Some(routing.clone());
    let t = text(&e, &config(&[]));
    assert!(t.contains("\t\tudp dport { 51820 } accept"), "{t}");
    assert!(t.contains("iifname \"feroxd0\" ip saddr { 10.88.0.3, 10.88.0.4 } drop"));
    assert!(t.contains("ip saddr { 10.88.0.2 } ip daddr != { 192.168.1.0/24 } drop"));
    assert!(t.contains("ip saddr 10.88.0.0/24 oifname != \"feroxd0\" masquerade"));
    // the firewall off: the routing alone, no filter on what comes in
    let alone = nft::Nft.text(&Plan { filter: None, routing: Some(routing.clone()) });
    assert!(alone.contains("masquerade") && !alone.contains("chain input"), "{alone}");
    routing.open = false;
    let closed = nft::Nft.text(&Plan { filter: None, routing: Some(routing) });
    assert!(closed.contains("iifname \"feroxd0\" drop") && !closed.contains("masquerade"));
}

#[test]
fn the_same_rules_in_the_language_of_pf() {
    let deny = Rule { action: Action::Deny, ..rule("", "6000-6010/udp", "any") };
    let t = pf::Pf.text(&Plan { filter: Some(env().resolve(&config(&[rule("smb", "", "lan"), deny]))), routing: None });
    assert!(t.contains("pass quick on lo0 all\n"));
    assert!(t.contains("pass in quick proto tcp from { 10.0.0.0/8, 172.16.0.0/12, 169.254.0.0/16, 192.168.0.0/16, fc00::/7, fe80::/10 } to any port { 22, 8080, 8443 }\n"), "{t}");
    assert!(t.contains("pass in quick proto udp from { 192.168.1.0/24, fd12::/64 } to any port { 137:138 }\n"));
    assert!(t.contains("block drop in quick proto udp from any to any port { 6000:6010 }\n"));
    assert!(t.ends_with("block drop in quick all\n"));
}

#[test]
fn rules_are_kept_as_they_are_and_a_damaged_file_is_not_half_read() {
    let mut c = config(&[rule("smb", "", "lan"), Rule { label: "caméra".into(), action: Action::Deny, ..rule("", "80,81", "10.0.0.0/8") }]);
    c.set(Refuse::Reject, 30).unwrap();
    assert_eq!(Config::read(&c.write()).unwrap(), c);
    assert!(Config::read("rule\t1\t1\tallow\tsmb\n").is_err());
    assert!(Config::read("rule\t1\t1\tallow\t\t80 } accept\tany\t\n").is_err());
    assert!(c.set(Refuse::Drop, 999_999).is_err());
}

#[test]
fn rules_are_numbered_moved_and_removed() {
    let mut c = config(&[rule("smb", "", "lan"), rule("nfs", "", "lan"), rule("s3", "", "lan")]);
    let ids = |c: &Config| c.rules.iter().map(|r| r.id).collect::<Vec<_>>();
    c.shift(3, true).unwrap();
    c.shift(1, true).unwrap();
    assert_eq!(ids(&c), [1, 3, 2]);
    c.shift(2, false).unwrap();
    c.remove(3).unwrap();
    assert_eq!(ids(&c), [1, 2]);
    assert!(c.remove(3).is_err() && c.shift(3, true).is_err() && c.enable(9, true).is_err());
    assert!(c.put(&Rule { id: 9, ..rule("smb", "", "lan") }).is_err());
    assert_eq!(c.put(&rule("smb", "", "any")).unwrap(), 3);
}

#[test]
fn the_ports_of_ssh_are_read_from_its_configuration() {
    assert_eq!(ssh_ports("#Port 22\nPort 2222\n port=2200\nListenAddress 0.0.0.0:2022\nListenAddress [::]:2023\nListenAddress ::\nListenAddress 10.0.0.1\nPortX 9\n"), [2222, 2200, 2022, 2023]);
}

#[test]
fn rules_nobody_confirms_are_taken_back_by_the_service() {
    let dir = tempfile::tempdir().unwrap();
    let runner = machine();
    let path = dir.path().join("config.toml");
    let f = Firewall::new(&runner, dir.path(), &path);
    f.apply_now().unwrap();
    let before = loaded(&runner).last().unwrap().clone();
    f.edit(|c| c.put(&rule("s3", "", "any"))).unwrap();
    f.apply(60).unwrap();
    assert!(loaded(&runner).last().unwrap().contains("dport { 9000 }"));
    assert!(f.apply(60).is_err(), "one at a time");
    let start = Instant::now();
    let mut seen = None;
    assert!(!watch(&f, &mut seen, start).unwrap());
    assert!(!watch(&f, &mut seen, start + Duration::from_secs(59)).unwrap());
    // what follows the addresses of the machine does not end the delay
    f.refresh().unwrap();
    assert!(f.pending().is_some());
    assert!(watch(&f, &mut seen, start + Duration::from_secs(60)).unwrap());
    assert_eq!(loaded(&runner).last().unwrap(), &before);
    assert!(f.pending().is_none());
    assert_eq!(f.config().unwrap().rules.len(), 7, "the rules being written are kept, to be corrected");
    assert!(!watch(&f, &mut seen, start + Duration::from_secs(120)).unwrap());
}

#[test]
fn the_first_rules_nobody_confirms_leave_no_firewall() {
    let dir = tempfile::tempdir().unwrap();
    let runner = machine();
    let path = dir.path().join("config.toml");
    let f = Firewall::new(&runner, dir.path(), &path);
    f.apply(15).unwrap();
    let mut seen = None;
    let start = Instant::now();
    watch(&f, &mut seen, start).unwrap();
    assert!(watch(&f, &mut seen, start + Duration::from_secs(15)).unwrap());
    assert_eq!(loaded(&runner).last().unwrap(), "table inet feroxd\ndelete table inet feroxd\n");
    assert!(f.active().unwrap().is_none() && !f.in_use());
}

#[test]
fn confirmed_rules_stay_and_only_the_right_number_confirms_them() {
    let dir = tempfile::tempdir().unwrap();
    let runner = machine();
    let path = dir.path().join("config.toml");
    let f = Firewall::new(&runner, dir.path(), &path);
    let pending = f.apply(60).unwrap();
    assert!(f.confirm("0000").is_err());
    f.confirm(&pending.id).unwrap();
    assert!(f.confirm(&pending.id).is_err() && f.revert().is_err());
    assert_eq!(f.active().unwrap(), Some(Config::default()));
    let mut seen = None;
    assert!(!watch(&f, &mut seen, Instant::now() + Duration::from_secs(999)).unwrap());
    // nothing changed: nothing is loaded again
    let n = loaded(&runner).len();
    f.refresh().unwrap();
    assert_eq!(loaded(&runner).len(), n);
    f.off().unwrap();
    assert!(loaded(&runner).last().unwrap().ends_with("delete table inet feroxd\n"));
    assert!(!f.in_use());
}

#[test]
fn a_service_that_starts_again_forgets_rules_nobody_confirmed() {
    let dir = tempfile::tempdir().unwrap();
    let runner = machine();
    let path = dir.path().join("config.toml");
    let f = Firewall::new(&runner, dir.path(), &path);
    f.apply_now().unwrap();
    let before = loaded(&runner).last().unwrap().clone();
    f.edit(|c| c.put(&rule("s3", "", "any"))).unwrap();
    f.apply(60).unwrap();
    let (waiting, done) = f.restart();
    done.unwrap();
    assert!(waiting && f.pending().is_none());
    assert_eq!(loaded(&runner).last().unwrap(), &before);
    // stopped just after the file was taken away: what the packet filter holds is not believed
    let n = loaded(&runner).len();
    f.restart().1.unwrap();
    assert_eq!(loaded(&runner).len(), n + 1);
}

#[test]
fn rules_that_do_not_load_change_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let runner = FakeRunner::new().on("nft -f", 1, "", "Error: no").on("nft", 0, "", "");
    let f = Firewall::new(&runner, dir.path(), &path);
    assert!(f.apply(60).unwrap_err().contains("Error: no"));
    assert!(f.pending().is_none());
    let none = FakeRunner::new();
    let f = Firewall::new(&none, dir.path(), &path);
    assert!(f.apply(60).unwrap_err().contains("nftables"));
    assert!(f.apply(5).is_err() && f.apply(9999).is_err());
}

#[test]
fn addresses_that_guess_are_banned_only_when_asked_and_never_private_ones() {
    let dir = tempfile::tempdir().unwrap();
    let runner = machine();
    let path = dir.path().join("config.toml");
    let f = Firewall::new(&runner, dir.path(), &path);
    let far: IpAddr = "203.0.113.9".parse().unwrap();
    assert_eq!(f.offender(far).unwrap(), None, "no firewall");
    f.apply_now().unwrap();
    assert_eq!(f.offender(far).unwrap(), None, "not asked for");
    f.edit(|c| c.set(Refuse::Drop, 30)).unwrap();
    f.apply_now().unwrap();
    assert_eq!(f.offender("192.168.1.7".parse().unwrap()).unwrap(), None);
    assert_eq!(f.offender(far).unwrap(), Some(30));
    assert!(runner.calls().contains(&"nft add element inet feroxd banned4 { 203.0.113.9 timeout 1800s }".to_owned()));
}

#[test]
fn ftp_opens_the_ports_of_its_transfers_and_the_ports_set_are_followed() {
    let env = Env { ftp: Some((2121, (40000, 40009))), s3: Some(9100), ..env() };
    let written = text(&env, &config(&[rule("ftp", "", "lan"), rule("s3", "", "lan")]));
    assert!(written.contains("40000-40009"), "{written}");
    assert!(written.contains("2121"), "{written}");
    assert!(written.contains("9100"), "{written}");
}
