//! The services that serve the shares (Samba for now): whether they are installed and running, and installing,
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

fn has_program(runner: &dyn Runner, program: &str) -> bool {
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
    if !has_program(runner, "systemctl") {
        return Err(
            "this machine has no systemd: start or stop the service with its own service manager"
                .to_owned(),
        );
    }
    let mut units: Vec<&str> = service.units.to_vec();
    match action {
        Action::Install => {
            run("apt-get", &["update"], LONG)?;
            let mut args = vec!["install", "-y", "--no-install-recommends"];
            args.extend(service.packages);
            run("apt-get", &args, LONG)?;
            let mut start = vec!["enable", "--now"];
            start.append(&mut units);
            run("systemctl", &start, SHORT)
        }
        Action::Start => {
            let mut start = vec!["enable", "--now"];
            start.append(&mut units);
            run("systemctl", &start, SHORT)
        }
        Action::Stop => {
            let mut stop = vec!["disable", "--now"];
            stop.append(&mut units);
            run("systemctl", &stop, SHORT)
        }
        Action::Remove => {
            let mut args = vec!["remove", "-y"];
            args.extend(service.packages);
            run("apt-get", &args, LONG)
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use feroxd_sys::exec::fake::FakeRunner;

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
    fn a_machine_without_apt_is_told_what_to_do() {
        let runner = FakeRunner::new().on("systemctl", 0, "", "");
        let e = act(&runner, find("smb").unwrap(), Action::Install, &|_| {}).unwrap_err();
        assert!(e.contains("samba") && e.contains("package manager"), "{e}");
        assert!(find("ftp").is_none());
    }
}
