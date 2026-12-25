//! The services that serve the shares (Samba, NFS, rsync...): whether they are installed and running, and installing,
//! stopping, starting and removing them. The package manager and the service manager of the machine do the work
//! (`apt-get` and `systemctl` on Debian); a machine without them is told what to do by hand.

use feroxd_sys::exec::Runner;
use serde::Serialize;
use std::path::Path;
use std::time::Duration;

const SHORT: Duration = Duration::from_secs(30);
const LONG: Duration = Duration::from_secs(30 * 60);

/// A service Feroxd knows.
pub struct Service {
    /// Its word in `shares.toml` (`smb`), or of a tool.
    pub id: &'static str,
    /// A tool the explorer uses (installed or removed, never started or stopped), not a service of the shares.
    pub tool: bool,
    /// Its name for people.
    pub label: &'static str,
    /// The programs that show it is installed (any of them: names differ between versions of Debian).
    pub programs: &'static [&'static str],
    /// The packages to install it (Debian).
    pub packages: &'static [&'static str],
    /// The units of the service manager that run it.
    pub units: &'static [&'static str],
    /// Feroxd may remove it (not OpenSSH: the administrator reaches the machine through it).
    pub removable: bool,
}

/// The services Feroxd knows.
pub const SERVICES: &[Service] = &[
    Service {
        id: "smb",
        tool: false,
        label: "SMB (Samba)",
        programs: &["smbd"],
        // with its modules: the recycle bin of the shares is one
        packages: &["samba", "samba-vfs-modules"],
        units: &["smbd"],
        removable: true,
    },
    Service {
        id: "nfs",
        tool: false,
        label: "NFS (kernel server)",
        programs: &["exportfs", "/usr/sbin/exportfs"],
        packages: &["nfs-kernel-server"],
        units: &["nfs-server"],
        removable: true,
    },
    Service {
        id: "dlna",
        tool: false,
        label: "DLNA (minidlna)",
        programs: &["minidlnad", "/usr/sbin/minidlnad"],
        packages: &["minidlna"],
        units: &["minidlna"],
        removable: true,
    },
    Service {
        id: "rsync",
        tool: false,
        label: "rsync (daemon)",
        programs: &["rsync"],
        packages: &["rsync"],
        units: &["rsync"],
        removable: true,
    },
    Service {
        // a tool: its own unit would load /etc/nftables.conf, which starts by emptying every table of the machine
        id: "nftables",
        tool: true,
        label: "Firewall (nftables)",
        programs: &["nft"],
        packages: &["nftables"],
        units: &[],
        removable: true,
    },
    Service {
        id: "wireguard",
        tool: true,
        label: "VPN (WireGuard)",
        programs: &["wg"],
        packages: &["wireguard-tools"],
        units: &[],
        removable: true,
    },
    Service {
        id: "nut",
        tool: false,
        label: "UPS (Network UPS Tools)",
        programs: &["upsd", "/sbin/upsd"],
        packages: &["nut-server", "nut-client"],
        units: &["nut-server", "nut-monitor"],
        removable: true,
    },
    Service {
        id: "snmp",
        tool: false,
        label: "SNMP (net-snmp)",
        programs: &["snmpd", "/usr/sbin/snmpd"],
        packages: &["snmpd"],
        units: &["snmpd"],
        removable: true,
    },
    Service {
        id: "ntp",
        // installed only: whether the clock follows the network is a setting of the clock
        tool: true,
        label: "NTP (chrony)",
        programs: &["chronyd", "/usr/sbin/chronyd"],
        packages: &["chrony"],
        units: &[],
        removable: false,
    },
    Service {
        id: "iscsi",
        tool: false,
        label: "iSCSI (LIO, targetcli)",
        programs: &["targetcli"],
        // the unit that holds the targets comes with the library
        packages: &["targetcli-fb", "python3-rtslib-fb"],
        units: &["rtslib-fb-targetctl"],
        removable: true,
    },
    Service {
        id: "archives",
        tool: true,
        label: "Archives (libarchive: zip, tar, 7z, rar)",
        programs: &["bsdtar"],
        packages: &["libarchive-tools"],
        units: &[],
        removable: true,
    },
    Service {
        id: "previews",
        tool: true,
        label: "PDF previews (poppler)",
        programs: &["pdftoppm"],
        packages: &["poppler-utils"],
        units: &[],
        removable: true,
    },
    Service {
        id: "sevenzip",
        tool: true,
        label: "7-Zip (7z with a password, encrypted 7z)",
        // `7z` on Debian 13, `7zz` on Debian 12
        programs: &["7z", "7zz"],
        packages: &["7zip"],
        units: &[],
        removable: true,
    },
    Service {
        id: "wol",
        tool: true,
        label: "Wake-on-LAN (ethtool)",
        programs: &["ethtool", "/usr/sbin/ethtool"],
        packages: &["ethtool"],
        units: &[],
        removable: true,
    },
    Service {
        id: "sftp",
        // installed only: SFTP is served as soon as a share uses it, and OpenSSH is never stopped by Feroxd
        tool: true,
        label: "SFTP (OpenSSH)",
        programs: &["sshd", "/usr/sbin/sshd"],
        packages: &["openssh-server"],
        units: &[],
        removable: false,
    },
];

/// What is known about a service on this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct State {
    /// Its word (`smb`).
    pub id: &'static str,
    /// Its name.
    pub label: &'static str,
    /// A tool (installed or removed only).
    pub tool: bool,
    /// Is it installed?
    pub installed: bool,
    /// Is it running?
    pub active: bool,
    /// Does it start with the machine?
    pub enabled: bool,
    /// Can Feroxd install and remove it here (apt is there)?
    pub can_install: bool,
    /// May Feroxd remove it at all?
    pub removable: bool,
}

/// The service of this word.
#[must_use]
pub fn find(id: &str) -> Option<&'static Service> {
    SERVICES.iter().find(|s| s.id == id)
}

fn ok(runner: &dyn Runner, program: &str, args: &[&str]) -> bool {
    runner.run(program, args, SHORT).is_ok_and(|o| o.success())
}

/// What can be asked of the service manager about one unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    /// Start it, now and with the machine.
    Enable,
    /// Stop it, now and with the machine.
    Disable,
    /// Stop it for a moment.
    Stop,
    /// Start it again with its new configuration.
    Restart,
    /// The same, but only if it runs.
    RestartIfRunning,
}

/// The name the BSDs give to a service that systemd calls `unit`.
fn rc_name(unit: &str) -> &str {
    match unit {
        "nut-server" => "nut",
        "nut-monitor" => "nut_upsmon",
        "chrony" => "chronyd",
        other => other,
    }
}

/// Asks the service manager for something: systemd where it is, the `service` command elsewhere (BSD, other Linux).
///
/// # Errors
/// If there is no service manager, or it refuses.
pub fn control(runner: &dyn Runner, verb: Verb, unit: &str) -> Result<(), String> {
    let run = |program: &str, args: &[&str]| -> Result<bool, String> {
        match runner.run(program, args, Duration::from_secs(120)) {
            Ok(o) if o.success() => Ok(true),
            Ok(o) => Err(format!("{program} {}: {}", args.join(" "), o.explanation())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(format!("{program}: {e}")),
        }
    };
    let words: &[&str] = match verb {
        Verb::Enable => &["enable", "--now", unit],
        Verb::Disable => &["disable", "--now", unit],
        Verb::Stop => &["stop", unit],
        Verb::Restart => &["restart", unit],
        Verb::RestartIfRunning => &["try-restart", unit],
    };
    if run("systemctl", words)? {
        return Ok(());
    }
    let name = rc_name(unit);
    let steps: &[&str] = match verb {
        Verb::Enable => &["enable", "start"],
        Verb::Disable => &["stop", "disable"],
        Verb::Stop => &["stop"],
        Verb::Restart => &["restart"],
        Verb::RestartIfRunning if ok(runner, "service", &[name, "status"]) => &["restart"],
        Verb::RestartIfRunning => &[],
    };
    for step in steps {
        if !run("service", &[name, step])? {
            return Err(format!("this machine has no known service manager: {step} {name} by hand"));
        }
    }
    Ok(())
}

/// Does the service run?
pub fn is_active(runner: &dyn Runner, unit: &str) -> bool {
    match runner.run("systemctl", &["is-active", "--quiet", unit], SHORT) {
        Ok(o) => o.success(),
        Err(_) => ok(runner, "service", &[rc_name(unit), "status"]),
    }
}

/// Is one of the programs of this service there?
pub fn is_installed(runner: &dyn Runner, id: &str) -> bool {
    find(id).is_some_and(|s| s.programs.iter().any(|p| has_program(runner, p)))
}

/// Is this program installed?
pub fn has_program(runner: &dyn Runner, program: &str) -> bool {
    // a real machine: looked for in the folders of programs (running smbd only to see it is there takes seconds on
    // a small processor); otherwise (the tests) the runner is asked
    if runner.is_real() {
        return program.starts_with('/') && Path::new(program).is_file()
            || [
                "/usr/local/sbin",
                "/usr/local/bin",
                "/usr/sbin",
                "/usr/bin",
                "/sbin",
                "/bin",
            ]
            .iter()
            .any(|d| Path::new(d).join(program).is_file());
    }
    runner.run(program, &["--version"], SHORT).is_ok()
}

/// The state of every service.
#[must_use]
pub fn states(runner: &dyn Runner) -> Vec<State> {
    let can_install = has_program(runner, "apt-get");
    SERVICES
        .iter()
        .map(|s| {
            let installed = s.programs.iter().any(|p| has_program(runner, p));
            let active = installed
                && s.units
                    .iter()
                    .all(|u| ok(runner, "systemctl", &["is-active", "--quiet", u]));
            let enabled = installed
                && s.units
                    .iter()
                    .all(|u| ok(runner, "systemctl", &["is-enabled", "--quiet", u]));
            State {
                id: s.id,
                label: s.label,
                tool: s.tool,
                installed,
                active,
                enabled,
                can_install,
                removable: s.removable,
            }
        })
        .collect()
}

/// What can be done to a service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// Install its packages (and start it).
    Install,
    /// Start it and make it start with the machine.
    Start,
    /// Stop it and keep it from starting with the machine.
    Stop,
    /// Remove its packages (its configuration and the shared folders stay).
    Remove,
}

/// Only one package operation at a time on the machine: two `apt-get` at once fight over the same lists and caches (one
/// fails on the lock, and a cache can end up half written).
static APT: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Takes the turn for a package operation. When another one is running it waits for it to end (`wait` is told once),
/// and goes on after: nothing fails for having come second.
pub fn apt_turn(wait: &dyn Fn()) -> std::sync::MutexGuard<'static, ()> {
    take_turn(&APT, wait)
}

fn take_turn<'a>(lock: &'a std::sync::Mutex<()>, wait: &dyn Fn()) -> std::sync::MutexGuard<'a, ()> {
    match lock.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            wait();
            lock.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }
    }
}

/// Does `action` to `service`, writing each command and its output with `log`.
///
/// # Errors
/// If the machine has no apt or systemd, or a command fails.
pub fn act(
    runner: &dyn Runner,
    service: &Service,
    action: Action,
    log: &dyn Fn(&str),
) -> Result<(), String> {
    let run = |program: &str, args: &[&str], timeout: Duration| -> Result<(), String> {
        log(&format!("$ {program} {}", args.join(" ")));
        let out = runner
            .run_with_input(program, args, None, timeout)
            .map_err(|e| format!("{program}: {e}"))?;
        let all = format!("{}{}", out.stdout, out.stderr);
        let lines: Vec<&str> = all.lines().filter(|l| !l.trim().is_empty()).collect();
        for line in lines.iter().skip(lines.len().saturating_sub(15)) {
            log(line);
        }
        if out.success() {
            Ok(())
        } else {
            Err(format!("{program} failed: {}", out.explanation()))
        }
    };
    if !service.removable && matches!(action, Action::Remove | Action::Stop) {
        return Err(format!(
            "{} is not removed or stopped by Feroxd: the machine is reached through it",
            service.label
        ));
    }
    let needs_apt = matches!(action, Action::Install | Action::Remove);
    if needs_apt && !has_program(runner, "apt-get") {
        return Err(format!(
            "this machine has no apt: install or remove the package(s) {} with its own package manager",
            service.packages.join(" ")
        ));
    }
    if !service.units.is_empty() && !has_program(runner, "systemctl") {
        return Err(
            "this machine has no systemd: start or stop the service with its own service manager"
                .to_owned(),
        );
    }
    // a tool has no unit to start or stop: `systemctl enable --now` with nothing after it is an error
    let units: Vec<&str> = service.units.to_vec();
    let systemctl = |verb: &[&str]| -> Result<(), String> {
        if units.is_empty() {
            return Ok(());
        }
        let mut args = verb.to_vec();
        args.extend(&units);
        run("systemctl", &args, SHORT)
    };
    let _turn = needs_apt
        .then(|| apt_turn(&|| log("another package operation is running: waiting for it to end")));
    // the caches of apt are rebuilt from the lists: a half written one is removed and the command tried again once
    let apt = |args: &[&str]| -> Result<(), String> {
        run("apt-get", args, LONG).or_else(|e| {
            if runner.is_real() && e.contains("cache file is corrupted") {
                log("the cache of apt is corrupted: it is removed and rebuilt");
                for f in ["pkgcache.bin", "srcpkgcache.bin"] {
                    let _ = std::fs::remove_file(Path::new("/var/cache/apt").join(f));
                }
                run("apt-get", args, LONG)
            } else {
                Err(e)
            }
        })
    };
    match action {
        Action::Install => {
            apt(&["update"])?;
            let mut args = vec!["install", "-y", "--no-install-recommends"];
            args.extend(service.packages);
            apt(&args)?;
            systemctl(&["enable", "--now"])
        }
        Action::Start => systemctl(&["enable", "--now"]),
        Action::Stop => systemctl(&["disable", "--now"]),
        Action::Remove => {
            let mut args = vec!["remove", "-y"];
            args.extend(service.packages);
            apt(&args)
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use feroxd_sys::exec::fake::FakeRunner;

    #[test]
    fn a_tool_without_units_is_installed_without_calling_systemctl_and_only_one_package_operation_runs()
     {
        let runner = FakeRunner::new()
            .on("apt-get --version", 0, "apt 2.6\n", "")
            .on("apt-get", 0, "", "");
        let tool = find("sevenzip").unwrap();
        act(&runner, tool, Action::Install, &|_| {}).unwrap();
        assert!(
            !runner.calls().iter().any(|c| c.starts_with("systemctl")),
            "{:?}",
            runner.calls()
        );
        // the turn is taken: a second operation is told to wait
        let lock = std::sync::Mutex::new(());
        let told = std::sync::atomic::AtomicBool::new(false);
        {
            let _first = take_turn(&lock, &|| {});
            std::thread::scope(|scope| {
                let waiting = scope.spawn(|| {
                    let _second = take_turn(&lock, &|| {
                        told.store(true, std::sync::atomic::Ordering::SeqCst)
                    });
                });
                while !told.load(std::sync::atomic::Ordering::SeqCst) {
                    std::thread::yield_now();
                }
                // the first lets go: the second goes on
                drop(_first);
                waiting.join().unwrap();
            });
        }
    }

    #[test]
    fn the_state_is_read_from_the_program_and_the_service_manager() {
        let none = FakeRunner::new().on("apt-get --version", 0, "apt 2.6\n", "");
        let s = &states(&none)[0];
        assert!(!s.installed && !s.active && s.can_install);
        let running = FakeRunner::new()
            .on("smbd --version", 0, "Version 4.17\n", "")
            .on("systemctl is-active", 0, "", "")
            .on("systemctl is-enabled", 1, "", "");
        let s = &states(&running)[0];
        assert!(s.installed && s.active && !s.enabled && !s.can_install);
    }

    #[test]
    fn installing_uses_apt_then_starts_the_service() {
        let runner = FakeRunner::new()
            .on("apt-get", 0, "", "")
            .on("systemctl", 0, "", "");
        act(&runner, find("smb").unwrap(), Action::Install, &|_| {}).unwrap();
        let calls = runner.calls();
        assert!(
            calls.contains(
                &"apt-get install -y --no-install-recommends samba samba-vfs-modules".to_owned()
            ),
            "{calls:?}"
        );
        assert!(calls.contains(&"systemctl enable --now smbd".to_owned()));
        act(&runner, find("smb").unwrap(), Action::Stop, &|_| {}).unwrap();
        assert!(
            runner
                .calls()
                .contains(&"systemctl disable --now smbd".to_owned())
        );
        act(&runner, find("smb").unwrap(), Action::Remove, &|_| {}).unwrap();
        assert!(
            runner
                .calls()
                .contains(&"apt-get remove -y samba samba-vfs-modules".to_owned()),
            "not purge: the configuration stays"
        );
    }

    #[test]
    fn the_service_manager_is_systemd_or_the_service_command() {
        let systemd = FakeRunner::new().on("systemctl", 0, "", "");
        control(&systemd, Verb::RestartIfRunning, "chrony").unwrap();
        assert_eq!(systemd.calls(), ["systemctl try-restart chrony"]);
        let bsd = FakeRunner::new().on("service", 0, "", "");
        control(&bsd, Verb::Enable, "nut-monitor").unwrap();
        assert_eq!(bsd.calls()[1..], ["service nut_upsmon enable", "service nut_upsmon start"]);
        assert!(is_active(&bsd, "snmpd"));
        let refused = FakeRunner::new().on("systemctl", 1, "", "Unit x not found.");
        assert!(control(&refused, Verb::Restart, "x").unwrap_err().contains("not found"));
        assert!(control(&FakeRunner::new(), Verb::Stop, "x").is_err());
    }

    #[test]
    fn a_machine_without_apt_is_told_what_to_do() {
        let runner = FakeRunner::new().on("systemctl", 0, "", "");
        let e = act(&runner, find("smb").unwrap(), Action::Install, &|_| {}).unwrap_err();
        assert!(e.contains("samba") && e.contains("package manager"), "{e}");
        assert!(find("ftp").is_none());
    }
}
