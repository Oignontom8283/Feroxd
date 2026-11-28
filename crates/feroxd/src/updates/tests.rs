use super::*;
use feroxd_core::journal::Journal;
use feroxd_core::tasks::TaskRegistry;
use feroxd_sys::exec::fake::FakeRunner;
use std::sync::Mutex as TestMutex;

/// The tests that run an update share the "one at a time" lock of the program: they take turns.
static SERIAL: TestMutex<()> = TestMutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

const SIMULATION: &str = "Reading package lists...\n\
Inst libssl3 [3.0.11-1] (3.0.13-1 Debian:12.5/stable [amd64])\n\
Inst linux-image-6.1.0-18-amd64 (6.1.76-1 Debian-Security:12/stable-security [amd64])\n\
Inst openssh-server [1:9.2p1-2] (1:9.2p1-2+deb12u2 Debian-Security:12/stable-security [amd64])\n\
Inst linux-image-amd64 [6.1.76-1] (6.1.76-2 Debian:12/stable [amd64])\n\
Conf libssl3 (3.0.13-1 Debian:12.5/stable [amd64])\n";

fn apt(version: &str) -> FakeRunner {
    FakeRunner::new()
        .on(
            "apt-get --version",
            0,
            &format!("apt {version} (amd64)\nUsing ...\n"),
            "",
        )
        .on(
            "apt-get -q update",
            0,
            "Hit:1 http://deb.debian.org/debian bookworm InRelease\n",
            "",
        )
        .on("apt-get -q -s upgrade", 0, SIMULATION, "")
        .on("apt-get -q -y", 0, "Setting up libssl3 ...\n", "")
}

fn cfg() -> UpdatesConfig {
    UpdatesConfig::default()
}

fn task(name: &str) -> (TaskRegistry, TaskHandle) {
    let registry = TaskRegistry::new(Journal::memory_only());
    let handle = registry.start(name);
    (registry, handle)
}

#[test]
fn the_kernel_packages_are_recognised_and_the_others_are_not() {
    for kernel in [
        "linux-image-6.1.0-18-amd64",
        "linux-image-amd64",
        "linux-headers-6.1.0-18-common",
        "linux-modules-extra-6.5",
        "linux-kbuild-6.1",
    ] {
        assert!(is_kernel_package(kernel), "{kernel}");
    }
    for other in [
        "libssl3",
        "openssh-server",
        "linux-base",
        "linux-libc-dev",
        "util-linux",
        "firmware-linux-free",
        "samba",
    ] {
        assert!(!is_kernel_package(other), "{other}");
    }
}

#[test]
fn the_packages_to_upgrade_are_read_from_the_simulation() {
    assert_eq!(
        upgradable(SIMULATION),
        vec![
            "libssl3",
            "linux-image-6.1.0-18-amd64",
            "openssh-server",
            "linux-image-amd64"
        ]
    );
    assert!(upgradable("").is_empty() && upgradable("0 upgraded, 0 newly installed").is_empty());
}

#[test]
fn an_update_upgrades_everything_but_the_kernel_and_says_so() {
    let _s = serial();
    let dir = tempfile::tempdir().unwrap();
    let runner = apt("2.6.1");
    let updater = Updater::new(&runner, dir.path());
    let (registry, handle) = task("Package update");
    let run = updater.run(&cfg(), handle, 1_700_000_000).unwrap();
    assert!(run.ok, "{run:?}");
    assert_eq!(run.method, "apt");
    assert!(
        run.summary.contains("2 packages upgraded") && run.summary.contains("kernel left alone"),
        "{}",
        run.summary
    );

    let calls = runner.calls();
    let install = calls.iter().find(|c| c.contains("install")).unwrap();
    assert!(
        install.contains("--only-upgrade")
            && install.contains("libssl3")
            && install.contains("openssh-server"),
        "{install}"
    );
    assert!(
        !install.contains("linux-image"),
        "the kernel is never upgraded: {install}"
    );
    assert!(calls.iter().all(|c| !c.contains("dist-upgrade")
        && !c.contains("full-upgrade")
        && !c.contains("reboot")));

    assert_eq!(updater.last_run(), Some(run));
    let task = &registry.list()[0];
    assert!(
        task.lines
            .iter()
            .any(|l| l.contains("left alone, they carry the kernel")),
        "{:?}",
        task.lines
    );
}

#[test]
fn nothing_to_upgrade_is_a_good_result() {
    let _s = serial();
    let dir = tempfile::tempdir().unwrap();
    let runner = FakeRunner::new()
        .on("apt-get --version", 0, "apt 2.6.1 (amd64)\n", "")
        .on("apt-get -q update", 0, "", "")
        .on(
            "apt-get -q -s upgrade",
            0,
            "Reading package lists...\n0 upgraded, 0 newly installed\n",
            "",
        );
    let updater = Updater::new(&runner, dir.path());
    let run = updater.run(&cfg(), task("u").1, 5).unwrap();
    assert!(
        run.ok && run.summary == "everything is up to date",
        "{run:?}"
    );
    assert!(runner.calls().iter().all(|c| !c.contains("install")));
}

#[test]
fn a_failure_is_recorded_and_the_next_steps_are_not_run() {
    let _s = serial();
    let dir = tempfile::tempdir().unwrap();
    let runner = FakeRunner::new()
        .on("apt-get --version", 0, "apt 2.6.1 (amd64)\n", "")
        .on(
            "apt-get -q update",
            100,
            "",
            "E: Could not resolve 'deb.debian.org'\n",
        );
    let updater = Updater::new(&runner, dir.path());
    let (registry, handle) = task("u");
    let run = updater.run(&cfg(), handle, 7).unwrap();
    assert!(
        !run.ok && run.summary.contains("apt-get update failed") && run.summary.contains("resolve"),
        "{run:?}"
    );
    assert!(
        runner
            .calls()
            .iter()
            .all(|c| !c.contains("upgrade") && !c.contains("install"))
    );
    assert!(!updater.last_run().unwrap().ok);
    assert!(format!("{:?}", registry.list()[0].state).contains("Failed"));
}

#[test]
fn an_unsupported_or_missing_apt_changes_nothing() {
    let _s = serial();
    let dir = tempfile::tempdir().unwrap();
    for (runner, why) in [
        (apt("1.4.0"), "not supported"),
        (apt("4.0.0"), "not supported"),
        (FakeRunner::new(), "not installed"),
    ] {
        let updater = Updater::new(&runner, dir.path());
        let status = updater.status(&cfg());
        assert!(!status.capable, "{why}");
        assert!(
            status.problem.as_deref().unwrap().contains(why),
            "{:?}",
            status.problem
        );
        assert!(
            !updater.due(&cfg(), 3 * 3600),
            "an incapable machine is never due"
        );
        let run = updater.run(&cfg(), task("u").1, 9).unwrap();
        assert!(!run.ok);
        assert!(
            runner
                .calls()
                .iter()
                .all(|c| !c.contains("update") && !c.contains("install")),
            "{:?}",
            runner.calls()
        );
    }
}

#[test]
fn a_command_replaces_apt_and_nothing_else_is_run() {
    let _s = serial();
    let dir = tempfile::tempdir().unwrap();
    let runner = FakeRunner::new().on("/usr/local/bin/my-update --fast", 0, "done\n", "");
    let updater = Updater::new(&runner, dir.path());
    let custom = UpdatesConfig {
        command: vec!["/usr/local/bin/my-update".to_owned(), "--fast".to_owned()],
        ..cfg()
    };
    let status = updater.status(&custom);
    assert!(status.capable && status.method == "command" && status.problem.is_none());
    let run = updater.run(&custom, task("u").1, 11).unwrap();
    assert!(run.ok && run.method == "command", "{run:?}");
    assert_eq!(
        runner.calls(),
        vec!["/usr/local/bin/my-update --fast"],
        "apt was not involved"
    );

    let failing = FakeRunner::new().on("my-update", 3, "", "disk full\n");
    let run = Updater::new(&failing, dir.path())
        .run(
            &UpdatesConfig {
                command: vec!["my-update".to_owned()],
                ..cfg()
            },
            task("u").1,
            12,
        )
        .unwrap();
    assert!(!run.ok && run.summary.contains("disk full"), "{run:?}");
}

#[test]
fn an_update_is_due_once_a_week_at_the_chosen_hour() {
    let dir = tempfile::tempdir().unwrap();
    let runner = apt("2.6.1");
    let updater = Updater::new(&runner, dir.path());
    let day = 86_400;
    let at = |d: i64, hour: i64| d * day + hour * 3600 + 120;
    // never ran: waits for its hour (03:00 UTC), does not start the moment Feroxd starts
    assert!(!updater.due(&cfg(), at(100, 14)));
    assert!(updater.due(&cfg(), at(100, 3)));
    // it ran: not due before a week, due at the hour after a week
    updater
        .record(&LastRun {
            time: at(100, 3),
            ok: true,
            method: "apt".to_owned(),
            summary: String::new(),
        })
        .unwrap();
    assert!(!updater.due(&cfg(), at(103, 3)));
    assert!(
        !updater.due(&cfg(), at(107, 2)),
        "a week minus a few minutes is not a week"
    );
    assert!(updater.due(&cfg(), at(107, 3)));
    assert!(
        !updater.due(&cfg(), at(107, 15)),
        "the hour was missed today"
    );
    assert!(
        updater.due(&cfg(), at(108, 15)),
        "a day late it starts whatever the hour"
    );
    // turned off, it is never due
    assert!(!updater.due(
        &UpdatesConfig {
            enabled: false,
            ..cfg()
        },
        at(120, 3)
    ));
    // another interval
    assert!(updater.due(
        &UpdatesConfig {
            interval_days: 1,
            ..cfg()
        },
        at(101, 3)
    ));
}

#[test]
fn the_status_tells_everything_the_interface_shows() {
    let _s = serial();
    let dir = tempfile::tempdir().unwrap();
    let runner = apt("2.6.1");
    let updater = Updater::new(&runner, dir.path());
    let status = updater.status(&cfg());
    assert!(status.enabled && status.capable && status.last.is_none() && !status.running);
    assert_eq!(
        (status.method.as_str(), status.interval_days, status.hour),
        ("apt", 7, 3)
    );
    updater
        .record(&LastRun {
            time: 42,
            ok: true,
            method: "apt".to_owned(),
            summary: "3 packages upgraded".to_owned(),
        })
        .unwrap();
    assert_eq!(
        updater.status(&cfg()).last.unwrap().summary,
        "3 packages upgraded"
    );
}

#[test]
fn a_second_update_while_one_runs_is_refused() {
    let _s = serial();
    let dir = tempfile::tempdir().unwrap();
    let runner = apt("2.6.1");
    let updater = Updater::new(&runner, dir.path());
    let _busy = RUNNING.lock().unwrap();
    assert!(updater.status(&cfg()).running);
    let (registry, handle) = task("u");
    assert!(updater.run(&cfg(), handle, 1).is_err());
    assert!(
        runner.calls().iter().all(|c| !c.contains("update")),
        "nothing was started"
    );
    assert!(format!("{:?}", registry.list()[0].state).contains("Stopped"));
}
