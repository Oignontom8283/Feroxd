#![allow(clippy::unwrap_used)]

use super::*;
use feroxd_sys::exec::Output;

/// A machine whose `targetcli` keeps its targets in a folder laid out like the one of the kernel.
struct Machine {
    dir: tempfile::TempDir,
    active: std::sync::atomic::AtomicBool,
    /// A command with this in it fails.
    breaks: Mutex<String>,
    scripts: Mutex<Vec<String>>,
    lines: Mutex<Vec<String>>,
}

const HOST: &str = "nas\n";
const PC: &str = "iqn.1991-05.com.microsoft:pc";

impl Machine {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("volumes/data")).unwrap();
        Self {
            dir,
            active: true.into(),
            breaks: Mutex::default(),
            scripts: Mutex::default(),
            lines: Mutex::default(),
        }
    }

    fn iscsi(&self) -> Iscsi<'_> {
        let at = |p: &str| self.dir.path().join(p);
        let mut i = Iscsi::new(self, &at("state"), &at("volumes"), "0.0.0.0".parse().unwrap());
        i.configfs = at("kernel");
        i
    }

    fn image(&self, name: &str) -> PathBuf {
        self.dir.path().join(format!("volumes/data/iscsi/{name}.img"))
    }

    fn set_active(&self, on: bool) {
        self.active.store(on, std::sync::atomic::Ordering::SeqCst);
    }

    fn command(&self, line: &str) -> Result<(), String> {
        let kernel = self.dir.path().join("kernel");
        let put = |path: PathBuf, text: &str| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let broken = self.breaks.lock().unwrap().clone();
        if !broken.is_empty() && line.contains(&broken) {
            return Err(format!("refused: {line}"));
        }
        let words: Vec<&str> = line.split(' ').collect();
        let value = |key: &str| words.iter().find_map(|w| w.strip_prefix(key)).unwrap_or_default();
        match words.as_slice() {
            ["set", ..] | ["exit"] => {}
            ["/backstores/fileio", "create", ..] => {
                assert!(Path::new(value("file_or_dev=")).is_file(), "targetcli would make the file itself");
                fs::create_dir_all(kernel.join("core/fileio_0").join(value("name="))).unwrap();
            }
            ["/backstores/fileio", "delete", name] => fs::remove_dir_all(kernel.join("core/fileio_0").join(name)).unwrap(),
            ["/iscsi", "create", iqn] => put(kernel.join("iscsi").join(iqn).join("tpgt_1/enable"), "0\n"),
            ["/iscsi", "delete", iqn] => fs::remove_dir_all(kernel.join("iscsi").join(iqn)).unwrap(),
            [path, rest @ ..] => {
                let tpg = kernel.join(path.trim_start_matches('/').replacen("/tpg1", "/tpgt_1", 1));
                match rest {
                    ["set", "auth", ..] => {
                        put(tpg.join("auth/userid"), value("userid="));
                        put(tpg.join("auth/password"), value("password="));
                    }
                    ["set", "attribute", all @ ..] => {
                        for (k, v) in all.iter().filter_map(|a| a.split_once('=')) {
                            put(tpg.join("attrib").join(k), v);
                        }
                    }
                    ["create", what, port] => {
                        fs::create_dir_all(tpg.with_file_name("np").join(format!("{what}:{port}"))).unwrap();
                    }
                    ["create", what] => fs::create_dir_all(tpg.join(what.trim_start_matches('/'))).unwrap(),
                    _ => panic!("{line}"),
                }
            }
            [] => {}
        }
        Ok(())
    }
}

impl Runner for Machine {
    fn run_with_input(&self, program: &str, args: &[&str], input: Option<&str>, _: Duration) -> io::Result<Output> {
        self.lines.lock().unwrap().push(format!("{program} {}", args.join(" ")));
        let mut out = Output { code: Some(0), stdout: String::new(), stderr: String::new() };
        match (program, input) {
            ("systemctl", _) => out.code = Some(if self.active.load(std::sync::atomic::Ordering::SeqCst) { 0 } else { 3 }),
            ("env", Some(script)) => {
                self.scripts.lock().unwrap().push(script.to_owned());
                for line in script.lines() {
                    if let Err(e) = self.command(line) {
                        out.stderr.push_str(&format!("Error: {e}\n"));
                    }
                }
            }
            _ => {}
        }
        Ok(out)
    }
}

fn wanted(name: &str) -> Request {
    Request {
        name: name.to_owned(),
        volume: "data".to_owned(),
        size: 64 * MIB,
        initiators: vec![PC.to_owned()],
        ..Request::default()
    }
}

#[test]
fn a_target_is_made_served_and_removed_and_its_image_stays() {
    let m = Machine::new();
    let i = m.iscsi();
    let made = i.create(&wanted("vm"), HOST).unwrap();
    assert_eq!((made.iqn.as_str(), made.user.as_str()), ("iqn.2026-12.local.nas:vm", "vm"));
    assert_eq!(made.secret.len(), SECRET_LENGTH);
    assert!(made.warning.is_none());

    let image = fs::metadata(m.image("vm")).unwrap();
    assert_eq!((image.len(), image.mode() & 0o777), (64 * MIB, 0o600));
    assert!(image.blocks() * 512 < MIB, "sparse");
    assert_eq!(fs::metadata(m.image("vm").parent().unwrap()).unwrap().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(m.dir.path().join("state/iscsi")).unwrap().mode() & 0o777, 0o600);

    let view = &i.views()[0];
    assert!(view.served && view.enabled && view.connected.is_empty());
    assert!(!serde_json::to_string(view).unwrap().contains(&made.secret));
    // the password is in no command line
    assert!(!m.lines.lock().unwrap().iter().any(|l| l.contains(&made.secret)));

    // nothing to do: nothing is run
    let runs = m.lines.lock().unwrap().len();
    assert!(i.sync().is_empty());
    assert_eq!(m.lines.lock().unwrap().len(), runs);

    i.remove("vm", false).unwrap();
    assert!(i.views().is_empty() && m.image("vm").is_file());
    assert!(!m.dir.path().join("kernel/iscsi/iqn.2026-12.local.nas:vm").exists());

    // the image is not replaced, but can be used again; it goes only when asked
    assert!(i.create(&wanted("vm"), HOST).is_err());
    assert!(m.image("vm").is_file());
    i.create(&Request { existing: true, size: 0, ..wanted("vm") }, HOST).unwrap();
    assert_eq!(i.views()[0].size, 64 * MIB);
    i.remove("vm", true).unwrap();
    assert!(!m.image("vm").exists());
    assert!(i.remove("vm", true).is_err());
}

#[test]
fn the_kernel_is_given_the_password_and_the_list_of_machines() {
    let m = Machine::new();
    let i = m.iscsi();
    let made = i.create(&wanted("a"), HOST).unwrap();
    let acl = m.dir.path().join(format!("kernel/iscsi/{}/tpgt_1/acls/{PC}/auth/password", made.iqn));
    assert_eq!(fs::read_to_string(acl).unwrap(), made.secret);
    let last = || m.scripts.lock().unwrap().last().unwrap().clone();
    assert!(last().contains("authentication=1 generate_node_acls=0"), "{}", last());
    let serial = i.targets()[0].serial.clone();
    assert!(serial.len() == 36 && last().contains(&format!("wwn={serial} ")));

    // open to any machine: still with the password, and the disk keeps its serial number
    i.allow("a", &[], true).unwrap();
    assert!(last().contains("authentication=1 generate_node_acls=1") && last().contains(&serial));
    assert!(last().contains(&made.secret) && !last().contains(PC));

    let again = i.renew_secret("a").unwrap();
    assert_ne!(again.secret, made.secret);
    assert!(last().contains(&again.secret));
}

#[test]
fn a_target_that_the_kernel_refuses_leaves_nothing_behind() {
    let m = Machine::new();
    let i = m.iscsi();
    for broken in ["portals create", "set auth", "set attribute", "luns create"] {
        *m.breaks.lock().unwrap() = broken.to_owned();
        let e = i.create(&wanted("vm"), HOST).unwrap_err();
        assert!(e.contains("refused"), "{e}");
        let secret = m.scripts.lock().unwrap().iter().find_map(|s| {
            s.split("password=").nth(1).and_then(|r| r.lines().next()).map(str::to_owned)
        });
        assert!(!e.contains(&secret.unwrap()), "{e}");
        assert!(i.targets().is_empty() && !m.image("vm").exists());
        assert!(!m.dir.path().join("kernel/iscsi/iqn.2026-12.local.nas:vm").exists());
    }
}

#[test]
fn the_targets_come_back_after_a_start_and_only_if_their_image_is_there() {
    let m = Machine::new();
    let i = m.iscsi();
    i.create(&wanted("vm"), HOST).unwrap();
    fs::remove_dir_all(m.dir.path().join("kernel")).unwrap();
    m.set_active(false);
    assert!(i.sync().is_empty());
    assert!(!i.views()[0].served, "the service is stopped");
    m.set_active(true);
    assert!(i.sync().is_empty());
    assert!(i.views()[0].served);

    // the volume is not mounted: no empty disk is made in its place
    fs::remove_dir_all(m.dir.path().join("kernel")).unwrap();
    let (volume, away) = (m.dir.path().join("volumes/data"), m.dir.path().join("away"));
    fs::rename(&volume, &away).unwrap();
    assert_eq!(i.sync().len(), 1);
    assert!(!volume.exists());
    fs::rename(&away, &volume).unwrap();
    assert!(i.sync().is_empty() && i.views()[0].served);

    i.enable("vm", false).unwrap();
    assert!(!i.views()[0].served && i.sync().is_empty());
    m.set_active(false);
    assert!(i.enable("vm", true).unwrap().unwrap().contains("stopped"));
}

#[test]
fn what_is_not_an_image_of_ours_is_never_served_nor_deleted() {
    let m = Machine::new();
    let i = m.iscsi();
    i.create(&wanted("vm"), HOST).unwrap();
    let outside = m.dir.path().join("outside");
    fs::write(&outside, "mine").unwrap();
    fs::remove_file(m.image("vm")).unwrap();
    std::os::unix::fs::symlink(&outside, m.image("vm")).unwrap();
    fs::remove_dir_all(m.dir.path().join("kernel")).unwrap();
    assert_eq!(i.sync().len(), 1);
    assert!(i.remove("vm", true).is_err());
    assert_eq!(fs::read_to_string(&outside).unwrap(), "mine");
    assert!(i.create(&Request { existing: true, ..wanted("other") }, HOST).is_err());

    // the folder of the images is a link to somewhere else
    fs::create_dir_all(m.dir.path().join("volumes/two")).unwrap();
    std::os::unix::fs::symlink(m.dir.path().join("state"), m.dir.path().join("volumes/two/iscsi")).unwrap();
    assert!(i.create(&Request { volume: "two".into(), ..wanted("x") }, HOST).is_err());
    assert!(!m.dir.path().join("state/x.img").exists());
}

#[test]
fn what_is_asked_is_checked() {
    let m = Machine::new();
    let i = m.iscsi();
    let bad = |edit: &dyn Fn(&mut Request)| {
        let mut r = wanted("ok");
        edit(&mut r);
        assert!(i.create(&r, HOST).is_err(), "{r:?}");
    };
    for name in ["", "-a", "a-", "A", "a b", "a/b", "../a", "a\n", "a\tb"] {
        bad(&|r| r.name = name.to_owned());
    }
    for volume in ["", "..", ".", "a/b", "nowhere", "a b"] {
        bad(&|r| r.volume = volume.to_owned());
    }
    for size in [0, 1, MIB + 1, MAX_SIZE + MIB, MAX_SIZE] {
        bad(&|r| r.size = size);
    }
    for user in ["a b", "a\nb", "a\tb", "é"] {
        bad(&|r| r.user = user.to_owned());
    }
    for iqn in ["pc", "iqn.2004-13.com.a:x", "iqn.2004-10.com", "iqn.2004-10.com.a:x y", "iqn.2004-10.com.a_b", "iqn.2004-10.com.a\nexit", "iqn.2004-10.com.a/b", "iqn.2004-10.com.a,b"] {
        bad(&|r| r.initiators = vec![iqn.to_owned()]);
    }
    // nobody in the list: only when it is said
    bad(&|r| r.initiators.clear());
    bad(&|r| r.allow_any = true);
    assert!(i.targets().is_empty());
    assert_eq!(check_initiator(" IQN.1994-05.com.RedHat:Host ").unwrap(), "iqn.1994-05.com.redhat:host");
}

#[test]
fn the_name_on_the_network_follows_the_name_of_the_machine() {
    assert_eq!(iqn_for("nas.home.lan", "vm"), "iqn.2026-12.lan.home.nas:vm");
    for host in ["", "nas", "My_NAS", "-.-", "x..y"] {
        check_initiator(&iqn_for(host, "vm")).unwrap();
    }
}
