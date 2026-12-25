#![allow(clippy::unwrap_used)]

use super::*;
use feroxd_sys::exec::fake::FakeRunner;

const PRIVATE: &str = "aFakePrivateKeyAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
const PUBLIC: &str = "aFakePublicKeyBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=";
const SHARED: &str = "aFakeSharedKeyCCCCCCCCCCCCCCCCCCCCCCCCCCCCC=";

fn machine() -> FakeRunner {
    FakeRunner::new()
        .on("wg genkey", 0, &format!("{PRIVATE}\n"), "")
        .on("wg pubkey", 0, &format!("{PUBLIC}\n"), "")
        .on("wg genpsk", 0, &format!("{SHARED}\n"), "")
        .on("wg", 0, "", "")
        .on("nft", 0, "", "")
        .on("systemctl", 0, "", "")
        .on("sysctl", 0, "", "")
        .on("ip -o addr", 0, "2: eth0    inet 192.168.1.200/24 scope global eth0\n", "")
}

fn on(vpn: &Vpn, change: impl FnOnce(&mut Change)) -> Result<Option<String>, String> {
    let mut c = Change::from(&vpn.state().unwrap().server);
    c.enabled = true;
    change(&mut c);
    vpn.set(&c)
}

#[test]
fn a_client_gets_its_file_once_and_its_key_is_not_kept() {
    let dir = tempfile::tempdir().unwrap();
    let runner = machine();
    let path = dir.path().join("config.toml");
    let vpn = Vpn::new(&runner, dir.path(), &path);
    assert!(vpn.add("phone", "", Scope::Nas).unwrap_err().contains("on first"));
    on(&vpn, |c| c.endpoint = "nas.example.org".into()).unwrap();
    assert!(runner.calls().contains(&"systemctl enable --now wg-quick@feroxd0".to_owned()));
    let made = vpn.add("phone", "anna", Scope::Nas).unwrap();
    assert_eq!(
        made.config,
        format!(
            "[Interface]\nPrivateKey = {PRIVATE}\nAddress = 10.88.0.2/32\n\n[Peer]\nPublicKey = {PUBLIC}\nPresharedKey = {SHARED}\n\
             AllowedIPs = 10.88.0.1/32\nEndpoint = nas.example.org:51820\nPersistentKeepalive = 25\n"
        )
    );
    // the only private key kept is the one of the server
    let kept = fs::read_to_string(dir.path().join("vpn")).unwrap();
    assert_eq!(kept.matches(PRIVATE).count(), 1);
    assert!(!vpn.config_of("phone").unwrap().contains(PRIVATE));
    let conf = fs::read_to_string(dir.path().join("feroxd0.conf")).unwrap();
    assert!(conf.contains("Address = 10.88.0.1/24\nListenPort = 51820\n") && conf.contains("AllowedIPs = 10.88.0.2/32"));
    // a client is added without cutting the others, and no key is ever in the arguments of a command
    let (_, synced) = runner.inputs().into_iter().find(|(c, _)| c == "wg syncconf feroxd0 /dev/stdin").unwrap();
    assert!(synced.contains(PUBLIC) && !synced.contains("Address"));
    for call in runner.calls() {
        assert!(![PRIVATE, PUBLIC, SHARED].iter().any(|k| call.contains(k)), "{call}");
    }
}

#[cfg(unix)]
#[test]
fn the_files_with_keys_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let runner = machine();
    let path = dir.path().join("config.toml");
    on(&Vpn::new(&runner, dir.path(), &path), |_| {}).unwrap();
    for name in ["vpn", "feroxd0.conf"] {
        let mode = fs::metadata(dir.path().join(name)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{name}");
    }
}

#[test]
fn clients_are_listed_shut_out_and_removed() {
    let dir = tempfile::tempdir().unwrap();
    let runner = machine();
    let path = dir.path().join("config.toml");
    let vpn = Vpn::new(&runner, dir.path(), &path);
    on(&vpn, |c| c.route = true).unwrap();
    assert!(runner.calls().contains(&"sysctl -w net.ipv4.ip_forward=1".to_owned()));
    let lan = vpn.add("a", "", Scope::Lan).unwrap();
    assert!(lan.config.contains("AllowedIPs = 10.88.0.0/24, 192.168.1.0/24\n"), "{}", lan.config);
    assert!(vpn.add("b", "", Scope::Full).unwrap().config.contains("AllowedIPs = 0.0.0.0/0, ::/0\n"));
    assert!(vpn.add("a", "", Scope::Nas).is_err(), "the name is taken");
    vpn.enable("a", false).unwrap();
    let conf = || fs::read_to_string(dir.path().join("feroxd0.conf")).unwrap();
    assert!(!conf().contains("10.88.0.2/32") && conf().contains("10.88.0.3/32"));
    vpn.enable("a", true).unwrap();
    assert!(conf().contains("10.88.0.2/32"));
    vpn.remove("a").unwrap();
    assert!(vpn.remove("a").is_err() && vpn.renew("a").is_err());
    // its address is free again
    assert_eq!(vpn.add("c", "", Scope::Nas).unwrap().address, Ipv4Addr::new(10, 88, 0, 2));
    // the packet filter follows, without a firewall
    let (_, rules) = runner.inputs().into_iter().rfind(|(c, _)| c == "nft -f -").unwrap();
    assert!(rules.contains("ip saddr { 10.88.0.2 } drop") && rules.contains("masquerade") && !rules.contains("chain input"));
    let state = vpn.state().unwrap();
    assert_eq!(State::read(&state.write()).unwrap(), state);
    on(&vpn, |c| c.enabled = false).unwrap();
    assert!(runner.calls().contains(&"systemctl disable --now wg-quick@feroxd0".to_owned()));
    assert!(!dir.path().join("feroxd0.conf").exists());
}

#[test]
fn settings_that_cannot_work_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let runner = machine();
    let path = dir.path().join("config.toml");
    let vpn = Vpn::new(&runner, dir.path(), &path);
    for subnet in ["8.8.8.0/24", "10.0.0.0/8", "10.88.0.0/30", "fd00::/64", "x", "192.168.0.0/16"] {
        assert!(on(&vpn, |c| c.subnet = subnet.into()).is_err(), "{subnet}");
    }
    for endpoint in ["a b", "nas:0", "nas:port", "nas\nPostUp = x", "-x", "[::1", "nas/24"] {
        assert!(on(&vpn, |c| c.endpoint = endpoint.into()).is_err(), "{endpoint}");
    }
    assert!(on(&vpn, |c| c.port = 0).is_err());
    assert!(on(&vpn, |c| c.dns = "1.1.1.1, dns.example.org".into()).is_err());
    assert!(!dir.path().join("vpn").exists(), "nothing was written");
    on(&vpn, |c| c.dns = "192.168.1.1 fd00::1".into()).unwrap();
    for name in ["", "Phone", "a b", "-a", "a\nb", "../a"] {
        assert!(vpn.add(name, "", Scope::Nas).is_err(), "{name:?}");
    }
    assert!(vpn.add("a", "x\ty", Scope::Nas).is_err());
    assert!(vpn.add("a", "", Scope::Full).is_err(), "the clients are not let further");
    let made = vpn.add("a", "", Scope::Nas).unwrap();
    assert!(made.config.contains("DNS = 192.168.1.1, fd00::1\n"));
    assert!(on(&vpn, |c| c.subnet = "10.99.0.0/24".into()).is_err(), "it has a client");
    assert!(on(&vpn, |c| c.port = 443).unwrap().is_some(), "the file of the client is out of date");
    assert!(runner.calls().contains(&"systemctl restart wg-quick@feroxd0".to_owned()));
    // without the program of the firewall, no routing
    let bare = FakeRunner::new().on("wg genkey", 0, PRIVATE, "").on("wg", 0, PUBLIC, "").on("systemctl", 0, "", "");
    let other = tempfile::tempdir().unwrap();
    let vpn = Vpn::new(&bare, other.path(), &path);
    assert!(on(&vpn, |c| c.route = true).unwrap_err().contains("nftables"));
    on(&vpn, |_| {}).unwrap();
    assert!(on(&Vpn::new(&FakeRunner::new(), other.path(), &path), |_| {}).unwrap_err().contains("wireguard-tools"));
}

#[test]
fn an_endpoint_is_written_as_the_clients_read_it() {
    for (text, same) in [
        ("nas.example.org", "nas.example.org:51820"),
        ("nas.example.org:443", "nas.example.org:443"),
        ("203.0.113.5", "203.0.113.5:51820"),
        ("2001:db8::1", "[2001:db8::1]:51820"),
        ("[2001:db8::1]:443", "[2001:db8::1]:443"),
    ] {
        assert_eq!(endpoint_of(text, 51820).unwrap(), same);
    }
}

#[test]
fn the_clients_are_read_from_wg() {
    let dump = format!(
        "{PRIVATE}\t{PUBLIC}\t51820\toff\n{PUBLIC}\t{SHARED}\t203.0.113.9:4242\t10.88.0.2/32\t1800000000\t1024\t2048\t25\n\
         {SHARED}\t(none)\t(none)\t10.88.0.3/32\t0\t0\t0\toff\n"
    );
    let live = parse_dump(&dump);
    assert_eq!(live.len(), 2);
    assert_eq!(live[0], Live { public: PUBLIC.into(), endpoint: Some("203.0.113.9:4242".into()), handshake: Some(1_800_000_000), received: 1024, sent: 2048 });
    assert_eq!((live[1].endpoint.clone(), live[1].handshake), (None, None));
}

#[test]
fn a_damaged_file_never_shows_a_key() {
    let e = State::read(&format!("private\t{PRIVATE}\textra\n")).unwrap_err();
    assert!(!e.contains(PRIVATE), "{e}");
    assert!(is_key(PRIVATE) && !is_key("short=") && !is_key(&PRIVATE.replace('A', "\n")));
}
