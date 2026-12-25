use super::*;
use feroxd_core::tasks::{TaskRegistry, TaskState};
use feroxd_sys::exec::fake::FakeRunner;
use feroxd_sys::source::FakeFs;

/// Friday 15 January 2027, midnight.
const FRIDAY: i64 = 1_799_971_200;

fn entry(action: Action, every: &str, at: &str) -> Entry {
    Entry {
        name: "job".into(),
        action,
        target: String::new(),
        test: String::new(),
        older_than: 7,
        every: Every::parse(every).unwrap(),
        at: parse_at(at).unwrap(),
        enabled: true,
        since: FRIDAY,
    }
}

struct Bench {
    dir: tempfile::TempDir,
    runner: FakeRunner,
    source: FakeFs,
    registry: TaskRegistry,
}

impl Bench {
    fn new(runner: FakeRunner, source: FakeFs) -> Self {
        Self { dir: tempfile::tempdir().unwrap(), runner, source, registry: TaskRegistry::new(Journal::memory_only()) }
    }

    fn run(&self, entry: Entry) -> Run {
        let journal = Journal::memory_only();
        let shares = crate::shares::ShareFile::new(self.dir.path().join("shares.toml"));
        let machine = Machine {
            runner: &self.runner,
            source: &self.source,
            journal: &journal,
            shares: &shares,
            updates: &crate::config::UpdatesConfig::default(),
            notify: crate::notify::Settings {
                url: "https://ntfy.sh/t".into(),
                format: "ntfy".into(),
                events: crate::notify::default_events(),
                ..Default::default()
            },
            state_dir: self.dir.path(),
            poll: Duration::from_millis(1),
        };
        machine.run(&entry.checked().unwrap(), self.registry.start("test"), FRIDAY)
    }

    fn told(&self) -> usize {
        self.runner.calls().iter().filter(|c| c.starts_with("curl")).count()
    }
}

#[test]
fn the_interval_is_read_and_written_the_same_way() {
    for text in ["5m", "90m", "6h", "1d", "mon", "mon,thu,sun"] {
        assert_eq!(Every::parse(text).unwrap().text(), text);
    }
    assert_eq!(Every::parse("sun, mon").unwrap().text(), "mon,sun");
    for bad in ["", "4m", "0h", "366d", "1w", "monday", "mon,", "-5m", "* * * * *"] {
        assert!(Every::parse(bad).is_err(), "{bad}");
    }
    assert_eq!(parse_at("03:30").unwrap(), 210);
    assert_eq!(at_text(210), "03:30");
    for bad in ["24:00", "3:60", "3", "+3:00", "03:5", ""] {
        assert!(parse_at(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_time_of_the_day_is_waited_for_and_a_late_run_does_not_shift_the_next() {
    let daily = entry(Action::SmartCheck, "1d", "03:30");
    let slot = FRIDAY + 210 * 60;
    assert!(!daily.due(0, slot - 1));
    assert!(daily.due(0, slot));
    // the machine was off until 9:00
    let nine = FRIDAY + 9 * 3600;
    assert_eq!(daily.slot(nine), slot);
    assert_eq!(daily.next(daily.slot(nine), nine), Some(slot + DAY));
    // off over midnight: the time of the day before is what is written down
    let next_morning = FRIDAY + DAY + 60;
    assert_eq!(daily.next(daily.slot(next_morning), next_morning), Some(slot + DAY));
    let third = entry(Action::SmartCheck, "3d", "03:30");
    assert_eq!(third.next(slot, slot), Some(slot + 3 * DAY));
    // saved after the time of the day: tomorrow, and what ran before it was saved does not count
    let late = Entry { since: nine, ..third };
    assert_eq!(late.next(slot, nine), Some(slot + DAY));
}

#[test]
fn days_of_the_week_and_intervals() {
    let weekly = entry(Action::SmartCheck, "mon,fri", "02:00");
    let friday = FRIDAY + 2 * 3600;
    assert_eq!(weekly.next(0, FRIDAY), Some(friday));
    assert_eq!(weekly.next(friday, friday), Some(friday + 3 * DAY));
    assert_eq!(weekly.next(friday + 3 * DAY, friday + 3 * DAY), Some(friday + 7 * DAY));
    let often = entry(Action::SmartCheck, "30m", "00:00");
    assert!(!often.due(0, FRIDAY + 1799) && often.due(0, FRIDAY + 1800));
    assert!(!often.due(FRIDAY + 1800, FRIDAY + 1860));
    assert!(!Entry { enabled: false, ..often.clone() }.due(0, FRIDAY + DAY));
    // a clock that is not set, and one that was years ahead
    assert!(!often.due(0, 1000));
    assert!(!often.due(FRIDAY + 900 * DAY, FRIDAY + 60), "only what was saved counts");
    let ahead = Entry { since: FRIDAY + 900 * DAY, ..often };
    assert!(ahead.due(0, FRIDAY + 60) && !ahead.due(ahead.slot(FRIDAY + 60), FRIDAY + 120));
}

#[test]
fn what_is_due_is_given_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::in_dir(dir.path());
    let job = entry(Action::SmartCheck, "1d", "03:30");
    store.save(job.clone(), FRIDAY).unwrap();
    assert_eq!(store.list(), [job.checked().unwrap()]);
    assert!(store.take_due(FRIDAY + 60).unwrap().is_empty());
    let slot = FRIDAY + 210 * 60;
    assert_eq!(store.take_due(slot + 30).unwrap().len(), 1);
    assert!(store.take_due(slot + 90).unwrap().is_empty());
    assert_eq!(store.take_due(slot + DAY).unwrap().len(), 1);
    store.remove("job").unwrap();
    assert!(store.runs().is_empty() && store.remove("job").is_err());
}

#[test]
fn a_task_that_makes_no_sense_is_refused() {
    let ok = entry(Action::SmartTest, "1d", "03:30");
    let clean = ok.clone().checked().unwrap();
    assert_eq!((clean.target.as_str(), clean.test.as_str(), clean.older_than), ("all", "short", 0));
    for bad in [
        Entry { name: "A b".into(), ..ok.clone() },
        Entry { target: "sda1".into(), ..ok.clone() },
        Entry { target: "../sda".into(), ..ok.clone() },
        Entry { test: "weird".into(), ..ok.clone() },
        Entry { action: Action::Backup, ..ok.clone() },
        Entry { action: Action::Backup, target: "a\tb".into(), ..ok.clone() },
        Entry { action: Action::ScrubRaid, target: "sda".into(), ..ok.clone() },
        Entry { action: Action::EmptyRecycle, older_than: 0, ..ok.clone() },
    ] {
        assert!(bad.clone().checked().is_err(), "{bad:?}");
    }
}

#[test]
fn a_self_test_of_all_the_disks_leaves_out_what_has_no_smart() {
    let runner = FakeRunner::new()
        .on("smartctl -j -a /dev/sda", 0, r#"{"model_name":"M","smart_status":{"passed":true}}"#, "")
        .on("smartctl -j -a /dev/sdb", 0, r#"{"smartctl":{"messages":[{"string":"no device"}]}}"#, "")
        .on("smartctl -t long /dev/sda", 0, "Test has begun", "");
    let source = FakeFs::new().with("/sys/block/sda/size", "1").with("/sys/block/sdb/size", "1").with("/sys/block/md0/size", "1");
    let bench = Bench::new(runner, source);
    let run = bench.run(Entry { test: "long".into(), ..entry(Action::SmartTest, "1d", "03:30") });
    assert!(run.ok && run.summary == "long self-test started on sda", "{}", run.summary);
    assert_eq!(Store::in_dir(bench.dir.path()).last("job").summary, run.summary);
}

#[test]
fn a_failure_is_recorded_and_told_once() {
    let bench = Bench::new(FakeRunner::new().on("curl", 0, "", ""), FakeFs::new());
    let run = bench.run(Entry { target: "docs".into(), ..entry(Action::Backup, "1d", "03:30") });
    assert!(!run.ok && run.summary.contains("no backup called docs"));
    assert_eq!(bench.told(), 1);
    assert!(matches!(bench.registry.list()[0].state, TaskState::Failed(_)));
    // a backup that ran and failed tells it itself, and nothing more is said
    let job = crate::backup::Job {
        name: "gone".into(),
        source: "/srv/volumes/none-xyz/a".into(),
        dest: "/srv/volumes/none-xyz/b".into(),
        days: 1,
        hour: 3,
        keep: 1,
        enabled: false,
    };
    crate::backup::Store::in_dir(bench.dir.path()).save(&job).unwrap();
    assert!(!bench.run(Entry { target: "gone".into(), ..entry(Action::Backup, "1d", "03:30") }).ok);
    assert_eq!(bench.told(), 2);
    assert!(bench.run(entry(Action::NotifyTest, "1d", "03:30")).ok);
    assert!(bench.run(entry(Action::CleanupLinks, "1d", "03:30")).ok);
    assert!(bench.run(entry(Action::EmptyRecycle, "1d", "03:30")).ok);
}

fn array(level: &str, degraded: &str, action: &str, differ: &str) -> FakeFs {
    FakeFs::new()
        .with("/sys/block/md0/md/level", level)
        .with("/sys/block/md0/md/array_state", "clean\n")
        .with("/sys/block/md0/md/degraded", degraded)
        .with("/sys/block/md0/md/sync_action", action)
        .with("/sys/block/md0/md/mismatch_cnt", differ)
}

#[test]
fn an_array_is_checked_only_when_it_is_complete_and_at_rest() {
    let scrub = || Entry { target: "md0".into(), ..entry(Action::ScrubRaid, "1d", "03:30") };
    let mdadm = || FakeRunner::new().on("mdadm", 0, "", "").on("curl", 0, "", "");
    for (source, why) in [
        (array("raid1\n", "1\n", "idle\n", "0\n"), "not complete"),
        (array("raid1\n", "0\n", "recover\n", "0\n"), "busy (recover)"),
        (array("raid0\n", "0\n", "idle\n", "0\n"), "nothing to check"),
        (FakeFs::new(), "no array called md0"),
    ] {
        let bench = Bench::new(mdadm(), source);
        let run = bench.run(scrub());
        assert!(!run.ok && run.summary.contains(why), "{}", run.summary);
        assert!(!bench.runner.calls().iter().any(|c| c.starts_with("mdadm")), "{why}");
    }
    let bench = Bench::new(mdadm(), array("raid1\n", "0\n", "idle\n", "128\n"));
    let run = bench.run(scrub());
    assert!(run.ok && run.summary.contains("128 sectors differ"), "{}", run.summary);
    assert_eq!(bench.runner.calls(), ["mdadm --action=check /dev/md0"]);
    let bench = Bench::new(mdadm(), array("raid5\n", "0\n", "idle\n", "8\n"));
    assert!(!bench.run(scrub()).ok);
    assert_eq!(bench.told(), 1);
}
