use super::*;
use crate::machine::collect_summary;
use feroxd_core::journal::Journal;
use feroxd_core::tasks::TaskRegistry;
use feroxd_sys::exec::fake::FakeRunner;
use feroxd_sys::guard::Anchor;
use feroxd_sys::source::FakeFs;

/// sda and sdb carry the system on a RAID 1 array (md0); sdc and sdd are blank; sde has a partition that is mounted;
/// md1 is an array nothing uses.
fn machine() -> FakeFs {
    let mut fs = FakeFs::new()
        .with(
            "/proc/self/mountinfo",
            "22 1 9:0 / / rw - ext4 /dev/md0 rw\n40 22 8:65 / /mnt/usb rw - vfat /dev/sde1 rw\n",
        )
        .with("/sys/block/md0/size", "4188160\n")
        .with("/sys/block/md0/dev", "9:0\n")
        .with("/sys/block/md1/size", "2097152\n")
        .with("/sys/block/md1/dev", "9:1\n");
    for (disk, minor) in [("sda", 0_u32), ("sdb", 16)] {
        let b = format!("/sys/block/{disk}");
        fs = fs
            .with(&format!("{b}/size"), "8388608\n")
            .with(&format!("{b}/dev"), &format!("8:{minor}\n"));
        let p = format!("{b}/{disk}1");
        fs = fs
            .with(&format!("{p}/partition"), "1\n")
            .with(&format!("{p}/dev"), &format!("8:{}\n", minor + 1))
            .with(&format!("{p}/start"), "2048\n")
            .with(&format!("{p}/size"), "4190000\n")
            .with(&format!("{p}/holders/md0"), "");
    }
    for (disk, minor) in [("sdc", 32_u32), ("sdd", 48)] {
        let b = format!("/sys/block/{disk}");
        fs = fs
            .with(&format!("{b}/size"), "2097152\n")
            .with(&format!("{b}/dev"), &format!("8:{minor}\n"));
    }
    fs.with("/sys/block/sde/size", "2097152\n")
        .with("/sys/block/sde/dev", "8:64\n")
        .with("/sys/block/sde/sde1/partition", "1\n")
        .with("/sys/block/sde/sde1/dev", "8:65\n")
        .with("/sys/block/sde/sde1/start", "2048\n")
        .with("/sys/block/sde/sde1/size", "2000000\n")
}

fn summary() -> Summary {
    collect_summary(
        &machine(),
        Duration::ZERO,
        &[Anchor::system("/", "the running system")],
    )
}

fn task() -> (TaskRegistry, TaskHandle) {
    let registry = TaskRegistry::new(Journal::memory_only());
    let handle = registry.start("test");
    (registry, handle)
}

fn tools() -> FakeRunner {
    FakeRunner::new()
        .on("sfdisk --version", 0, "sfdisk from util-linux 2.38.1\n", "")
        .on("mdadm --version", 0, "", "mdadm - v4.2 - 2021-12-30\n")
        .on("mkfs.ext4 -V", 0, "", "mke2fs 1.47.0 (5-Feb-2023)\n")
        .on("sfdisk --wipe", 0, "", "")
        .on("mdadm --create", 0, "mdadm: array /dev/md2 started.\n", "")
        .on("mdadm /dev", 0, "mdadm: added /dev/sdd\n", "")
        .on("mdadm --stop", 0, "", "")
        .on("mkfs.ext4 -F", 0, "", "")
        .on(
            "tune2fs -l",
            0,
            "Filesystem features:      has_journal extent quota project\n",
            "",
        )
        .on("blkid", 0, "1c3d6b8e-0a52-4d58-9f1b-3c7a1f0e9d11\n", "")
        .on("mount", 0, "", "")
        .on("umount", 0, "", "")
        .on("udevadm", 0, "", "")
}

fn storage<'a>(runner: &'a FakeRunner, dir: &std::path::Path) -> Storage<'a> {
    Storage::new(
        runner,
        dir.join("fstab"),
        dir.join("volumes"),
        Duration::ZERO,
    )
}

fn free(name: &str) -> Free {
    free_device(&summary(), name).unwrap()
}

// -------------------------------------------------------------------------------------------- what is free

#[test]
fn only_what_nothing_uses_is_free() {
    let s = summary();
    for ok in ["sdc", "sdd", "md1"] {
        assert!(free_device(&s, ok).is_ok(), "{ok}");
    }
    for (busy, why) in [
        ("md0", "the running system"),
        ("sda", "in use"),
        ("sda1", "used by md0"),
        ("sdb1", "used by md0"),
    ] {
        let e = free_device(&s, busy).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Forbidden, "{busy}");
        assert!(e.message.contains(why), "{busy}: {e}");
    }
    // a mount alone protects nothing: the device is free, and what is mounted is unmounted first
    assert_eq!(
        free_device(&s, "sde1").unwrap().mounted_at,
        vec!["/mnt/usb".to_owned()]
    );
    assert_eq!(
        free_device(&s, "sde").unwrap().mounted_at,
        vec!["/mnt/usb".to_owned()]
    );
    assert_eq!(
        free_device(&s, "sdz").unwrap_err().kind,
        ErrorKind::NotFound
    );
    for bad in ["", "../sda", "sda;reboot", "sd a"] {
        assert_eq!(
            free_device(&s, bad).unwrap_err().kind,
            ErrorKind::Invalid,
            "{bad:?}"
        );
    }
}

// ------------------------------------------------------------------------------------------- partitioning

#[test]
fn a_disk_is_wiped_and_given_a_partition_table_from_a_script() {
    let (_r, t) = task();
    let runner = tools();
    let dir = tempfile::tempdir().unwrap();
    let specs = [
        PartitionSpec {
            size_mib: Some(100),
        },
        PartitionSpec { size_mib: None },
    ];
    storage(&runner, dir.path())
        .partition(&free("sdc"), &specs, &t)
        .unwrap();
    let inputs = runner.inputs();
    assert_eq!(inputs.len(), 1);
    assert!(
        inputs[0]
            .0
            .starts_with("sfdisk --wipe always --wipe-partitions always /dev/sdc"),
        "{:?}",
        inputs[0]
    );
    assert_eq!(inputs[0].1, "label: gpt\nsize=100MiB, type=L\ntype=L\n");
}

#[test]
fn bad_partition_requests_are_refused_before_any_tool_runs() {
    let (_r, t) = task();
    let runner = tools();
    let dir = tempfile::tempdir().unwrap();
    let st = storage(&runner, dir.path());
    let rest = PartitionSpec { size_mib: None };
    let mib = |n| PartitionSpec { size_mib: Some(n) };
    // a partition is not a disk; nothing, too many, the rest in the middle, zero, too big
    let a_partition = Free {
        name: "sdc1".to_owned(),
        whole_disk: false,
        size_bytes: 1 << 30,
        mounted_at: Vec::new(),
    };
    assert_eq!(
        st.partition(&a_partition, &[rest], &t).unwrap_err().kind,
        ErrorKind::Invalid
    );
    let disk = free("sdc");
    assert!(st.partition(&disk, &[], &t).is_err());
    assert!(st.partition(&disk, &[rest, mib(10)], &t).is_err());
    assert!(st.partition(&disk, &[mib(0), rest], &t).is_err());
    assert!(
        st.partition(&disk, &[mib(2000)], &t).is_err(),
        "the disk has 1024 MiB"
    );
    assert!(st.partition(&disk, &vec![mib(1); 129], &t).is_err());
    assert!(runner.calls().is_empty(), "{:?}", runner.calls());
}

#[test]
fn a_tool_that_is_missing_or_not_tested_changes_nothing() {
    let (_r, t) = task();
    let dir = tempfile::tempdir().unwrap();
    let specs = [PartitionSpec { size_mib: None }];
    let missing = FakeRunner::new();
    let e = storage(&missing, dir.path())
        .partition(&free("sdc"), &specs, &t)
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unavailable);
    let old = FakeRunner::new().on("sfdisk --version", 0, "sfdisk from util-linux 1.5\n", "");
    let e = storage(&old, dir.path())
        .partition(&free("sdc"), &specs, &t)
        .unwrap_err();
    assert!(e.message.contains("not supported"), "{e}");
    assert!(
        old.calls().iter().all(|c| !c.contains("--wipe")),
        "{:?}",
        old.calls()
    );
    let strange = FakeRunner::new().on("sfdisk --version", 0, "something odd\n", "");
    assert!(
        storage(&strange, dir.path())
            .partition(&free("sdc"), &specs, &t)
            .is_err()
    );
}

// ---------------------------------------------------------------------------------------------- formatting

#[test]
fn a_device_is_formatted_with_a_label() {
    let (_r, t) = task();
    let runner = tools();
    let dir = tempfile::tempdir().unwrap();
    let st = storage(&runner, dir.path());
    st.format(&free("sdc"), "data", &t).unwrap();
    assert!(
        runner
            .calls()
            .iter()
            .any(|c| c == "mkfs.ext4 -F -q -L data /dev/sdc"),
        "{:?}",
        runner.calls()
    );
    st.format(&free("sdd"), "", &t).unwrap();
    assert!(
        runner
            .calls()
            .iter()
            .any(|c| c == "mkfs.ext4 -F -q /dev/sdd")
    );
    for bad in ["has space", "semi;colon", "-dash", "x".repeat(17).as_str()] {
        assert!(st.format(&free("sdc"), bad, &t).is_err(), "{bad:?}");
    }
    let old = FakeRunner::new().on("mkfs.ext4 -V", 0, "", "mke2fs 1.20.0 (1-Jan-2000)\n");
    assert!(
        storage(&old, dir.path())
            .format(&free("sdc"), "x", &t)
            .is_err()
    );
}

// ------------------------------------------------------------------------------------------------- RAID

#[test]
fn a_raid_array_is_created_from_free_disks_only() {
    let (_r, t) = task();
    let runner = tools();
    let dir = tempfile::tempdir().unwrap();
    let st = storage(&runner, dir.path());
    st.raid_create("md2", "1", &[free("sdc"), free("sdd")], &t)
        .unwrap();
    assert!(
        runner.calls().iter().any(|c| c == "mdadm --create /dev/md2 --run --level=1 --raid-devices 2 --metadata=1.2 /dev/sdc /dev/sdd"),
        "{:?}",
        runner.calls()
    );
    // a disk that carries the system cannot even become a Free proof
    assert!(free_device(&summary(), "sda1").is_err());
}

#[test]
fn bad_raid_requests_are_refused() {
    let (_r, t) = task();
    let runner = tools();
    let dir = tempfile::tempdir().unwrap();
    let st = storage(&runner, dir.path());
    assert!(
        st.raid_create("md2", "3", &[free("sdc"), free("sdd")], &t)
            .is_err(),
        "no such level"
    );
    assert!(
        st.raid_create("md2", "5", &[free("sdc"), free("sdd")], &t)
            .is_err(),
        "RAID 5 needs three"
    );
    assert!(st.raid_create("md2", "1", &[free("sdc")], &t).is_err());
    assert!(
        st.raid_create("md2", "1", &[free("sdc"), free("sdc")], &t)
            .is_err(),
        "twice the same"
    );
    for name in ["sda", "md", "mdx", "md0;x", "../md0"] {
        assert!(
            st.raid_create(name, "1", &[free("sdc"), free("sdd")], &t)
                .is_err(),
            "{name}"
        );
    }
    let old = FakeRunner::new().on(
        "mdadm --version",
        0,
        "mdadm - v2.6.3 - 20th August 2007\n",
        "",
    );
    assert!(
        storage(&old, dir.path())
            .raid_create("md2", "1", &[free("sdc"), free("sdd")], &t)
            .is_err()
    );
    assert!(
        runner.calls().iter().all(|c| !c.contains("--create")),
        "{:?}",
        runner.calls()
    );
}

#[test]
fn a_disk_can_be_added_to_any_array_and_an_unused_array_can_be_stopped() {
    let (_r, t) = task();
    let runner = tools();
    let dir = tempfile::tempdir().unwrap();
    let st = storage(&runner, dir.path());
    // adding a free disk to the array of the system is how a failed disk is replaced
    st.raid_add("md0", &free("sdd"), &t).unwrap();
    assert!(
        runner
            .calls()
            .iter()
            .any(|c| c == "mdadm /dev/md0 --add /dev/sdd"),
        "{:?}",
        runner.calls()
    );
    assert!(st.raid_add("sda", &free("sdc"), &t).is_err());
    st.raid_stop(&free("md1"), &t).unwrap();
    assert!(runner.calls().iter().any(|c| c == "mdadm --stop /dev/md1"));
    // the array of the system cannot be stopped: it is not free
    assert!(free_device(&summary(), "md0").is_err());
}

// ----------------------------------------------------------------------------------------------- volumes

#[test]
fn a_volume_is_formatted_mounted_now_and_listed_for_the_next_boot() {
    let (_r, t) = task();
    let runner = tools();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("fstab"),
        "# system\nUUID=abc / ext4 errors=remount-ro 0 1",
    )
    .unwrap();
    let st = storage(&runner, dir.path());
    let mount = st.volume_create("data", &free("sdc"), false, &t).unwrap();
    assert_eq!(mount, dir.path().join("volumes").join("data"));
    assert!(mount.is_dir());
    let fstab = std::fs::read_to_string(dir.path().join("fstab")).unwrap();
    assert!(
        fstab.starts_with("# system\nUUID=abc / ext4 errors=remount-ro 0 1\n"),
        "the system lines are kept:\n{fstab}"
    );
    assert!(
        fstab.contains("# feroxd:volume data\nUUID=1c3d6b8e-0a52-4d58-9f1b-3c7a1f0e9d11 "),
        "{fstab}"
    );
    assert!(
        fstab.contains("ext4 defaults,nofail,prjquota 0 2"),
        "a volume that is missing must not stop the boot, and its shares can have a size:\n{fstab}"
    );
    assert!(
        runner
            .calls()
            .iter()
            .any(|c| c == "mkfs.ext4 -F -q -L data -O quota,project -E quotatype=prjquota /dev/sdc")
    );
    assert!(
        runner
            .calls()
            .iter()
            .any(|c| c.starts_with("mount ") && c.ends_with("data"))
    );
    let volumes = st.volumes().unwrap();
    assert_eq!(volumes.len(), 1);
    assert_eq!(
        (volumes[0].0.as_str(), volumes[0].1.starts_with("UUID=")),
        ("data", true)
    );
    // the same name twice, or a bad name
    assert_eq!(
        st.volume_create("data", &free("sdd"), false, &t)
            .unwrap_err()
            .kind,
        ErrorKind::Conflict
    );
    for bad in ["", "a b", "x;y", "../x", "-x"] {
        assert!(
            st.volume_create(bad, &free("sdd"), false, &t).is_err(),
            "{bad:?}"
        );
    }
}

#[test]
fn a_volume_can_keep_the_file_system_a_partition_holds_and_nothing_is_formatted() {
    let (_r, t) = task();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("fstab"), "# system\n").unwrap();
    let runner = FakeRunner::new()
        .on("blkid -s TYPE", 0, "ext4\n", "")
        .on("blkid", 0, "1c3d6b8e-0a52-4d58-9f1b-3c7a1f0e9d11\n", "")
        .on("mount", 0, "", "");
    let st = storage(&runner, dir.path());
    st.volume_create("data", &free("sdc"), true, &t).unwrap();
    assert!(
        !runner
            .calls()
            .iter()
            .any(|c| c.starts_with("mkfs") || c.starts_with("wipefs")),
        "{:?}",
        runner.calls()
    );
    assert!(
        std::fs::read_to_string(dir.path().join("fstab"))
            .unwrap()
            .contains("# feroxd:volume data\n")
    );
    // something else than ext: refused, nothing written
    for (kind, said) in [("xfs\n", "xfs"), ("", "no file system")] {
        let other = FakeRunner::new().on("blkid -s TYPE", 0, kind, "");
        let e = storage(&other, dir.path())
            .volume_create("other", &free("sdd"), true, &t)
            .unwrap_err();
        assert!(e.message.contains(said), "{e}");
    }
    assert!(!dir.path().join("volumes").join("other").exists());
}

#[test]
fn a_volume_that_cannot_be_mounted_leaves_nothing_behind() {
    let (_r, t) = task();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("fstab"), "# system\n").unwrap();
    let runner = FakeRunner::new()
        .on("mkfs.ext4 -V", 0, "", "mke2fs 1.47.0 (5-Feb-2023)\n")
        .on("mkfs.ext4 -F", 0, "", "")
        .on("blkid", 0, "1c3d6b8e-0a52-4d58-9f1b-3c7a1f0e9d11\n", "")
        .on("umount", 0, "", "")
        .on("mount", 32, "", "mount: wrong fs type\n");
    let e = storage(&runner, dir.path())
        .volume_create("data", &free("sdc"), false, &t)
        .unwrap_err();
    assert!(e.message.contains("nothing is left half done"), "{e}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("fstab"))
            .unwrap()
            .trim(),
        "# system"
    );
    assert!(!dir.path().join("volumes").join("data").exists());
    // no identifier: nothing is written either
    let no_uuid = FakeRunner::new()
        .on("mkfs.ext4 -V", 0, "", "mke2fs 1.47.0 (5-Feb-2023)\n")
        .on("mkfs.ext4 -F", 0, "", "")
        .on("blkid", 2, "", "");
    assert!(
        storage(&no_uuid, dir.path())
            .volume_create("data", &free("sdc"), false, &t)
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("fstab"))
            .unwrap()
            .trim(),
        "# system"
    );
}

#[test]
fn removing_a_volume_unmounts_it_and_forgets_it_but_keeps_the_data_and_the_other_lines() {
    let (_r, t) = task();
    let runner = tools();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("fstab"),
        "# system\nUUID=abc / ext4 defaults 0 1\n",
    )
    .unwrap();
    let st = storage(&runner, dir.path());
    st.volume_create("data", &free("sdc"), false, &t).unwrap();
    st.volume_create("backup", &free("sdd"), false, &t).unwrap();
    st.volume_remove("data", &t).unwrap();
    assert!(
        runner
            .calls()
            .iter()
            .any(|c| c.starts_with("umount ") && c.ends_with("data"))
    );
    let fstab = std::fs::read_to_string(dir.path().join("fstab")).unwrap();
    assert!(
        !fstab.contains("feroxd:volume data") && fstab.contains("feroxd:volume backup"),
        "{fstab}"
    );
    assert!(fstab.contains("# system\nUUID=abc / ext4 defaults 0 1\n"));
    assert_eq!(st.volumes().unwrap().len(), 1);
    assert_eq!(
        st.volume_remove("data", &t).unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert_eq!(
        st.volume_remove("nothing", &t).unwrap_err().kind,
        ErrorKind::NotFound
    );
    // a volume that is in use cannot be unmounted: the list is left as it is
    let busy = FakeRunner::new().on("umount", 32, "", "umount: target is busy\n");
    let e = storage(&busy, dir.path())
        .volume_remove("backup", &t)
        .unwrap_err();
    assert!(e.message.contains("busy"), "{e}");
    assert!(
        std::fs::read_to_string(dir.path().join("fstab"))
            .unwrap()
            .contains("feroxd:volume backup")
    );
}

// ----------------------------------------------------------------------------- partitions in unallocated space

fn table_json(disk: &str, partitions: &[(u32, u64, u64)]) -> String {
    let list: Vec<String> = partitions
        .iter()
        .map(|(n, start, size)| {
            format!(
                "{{\"node\":\"/dev/{disk}{n}\",\"start\":{start},\"size\":{size},\"type\":\"0FC63DAF-8483-4772-8E79-3D69D8477DE4\"}}"
            )
        })
        .collect();
    format!(
        "{{\"partitiontable\":{{\"label\":\"gpt\",\"id\":\"A\",\"device\":\"/dev/{disk}\",\"unit\":\"sectors\",\"partitions\":[{}]}}}}",
        list.join(",")
    )
}

/// A fake `sfdisk` whose table is `before` until it is told to append, and `after` from then on.
fn tools_with_table(before: String, after: String, sfdisk_code: i32) -> FakeRunner {
    use std::sync::{Arc, Mutex};
    let changed = Arc::new(Mutex::new(false));
    let flag = changed.clone();
    let seen = changed;
    tools()
        .on_with("sfdisk --append", move |_| {
            *flag.lock().unwrap() = true;
            feroxd_sys::exec::Output {
                code: Some(sfdisk_code),
                stdout: String::new(),
                stderr: if sfdisk_code == 0 {
                    String::new()
                } else {
                    "Re-reading the partition table failed\n".to_owned()
                },
            }
        })
        .on(
            "sfdisk --dump",
            0,
            "label: gpt\n\n/dev/sda1 : start=2048, size=4190000\n",
            "",
        )
        .on("partx", 0, "", "")
        .on_with("sfdisk --json", move |_| feroxd_sys::exec::Output {
            code: Some(0),
            stdout: if *seen.lock().unwrap() {
                after.clone()
            } else {
                before.clone()
            },
            stderr: String::new(),
        })
}

#[test]
fn the_room_after_the_system_partition_can_take_a_partition() {
    let summary = summary();
    let sda = summary.disks.iter().find(|d| d.name == "sda").unwrap();
    assert_eq!(
        sda.add_partition_blocked, None,
        "the disk carries the system, but only existing partitions are in use"
    );
    assert_eq!(sda.free_regions.len(), 1);
    let room = free_room(&summary, "sda", sda.free_regions[0].start_sector).unwrap();
    assert_eq!(room.start_sector, 4_192_256);
    // a blank disk is prepared as a whole instead
    assert_eq!(
        free_room(&summary, "sdc", 2048).unwrap_err().kind,
        ErrorKind::Forbidden
    );
    // a guess at a start is refused
    assert_eq!(
        free_room(&summary, "sda", 4096).unwrap_err().kind,
        ErrorKind::Conflict
    );
    assert_eq!(
        free_room(&summary, "nope", 2048).unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert_eq!(
        free_room(&summary, "../sda", 2048).unwrap_err().kind,
        ErrorKind::Invalid
    );
}

#[test]
fn a_partition_is_added_to_the_system_disk_and_the_others_are_compared_before_and_after() {
    let dir = tempfile::tempdir().unwrap();
    let before = table_json("sda", &[(1, 2048, 4_190_000)]);
    let after = table_json("sda", &[(1, 2048, 4_190_000), (2, 4_192_256, 409_600)]);
    let runner = tools_with_table(before, after, 0);
    let (_r, t) = task();
    let room = free_room(&summary(), "sda", 4_192_256).unwrap();
    storage(&runner, dir.path())
        .with_backups(dir.path().join("backups"))
        .add_partition(&room, Some(200), &t)
        .unwrap();
    let inputs = runner.inputs();
    assert_eq!(inputs[0].1, "start=4192256, size=409600, type=L\n");
    assert!(
        runner
            .calls()
            .iter()
            .any(|c| c == "sfdisk --append --no-reread /dev/sda")
    );
    assert!(
        runner
            .calls()
            .iter()
            .all(|c| !c.contains("--wipe") && !c.contains("--delete")),
        "{:?}",
        runner.calls()
    );
    let copies: Vec<_> = std::fs::read_dir(dir.path().join("backups"))
        .unwrap()
        .collect();
    assert_eq!(copies.len(), 1, "a copy of the table was kept");
}

#[test]
fn a_change_to_an_existing_partition_is_reported_with_the_copy_to_restore() {
    let dir = tempfile::tempdir().unwrap();
    let before = table_json("sda", &[(1, 2048, 4_190_000)]);
    // the existing partition came out smaller: something went wrong
    let after = table_json("sda", &[(1, 2048, 1_000), (2, 4_192_256, 409_600)]);
    let runner = tools_with_table(before, after, 0);
    let (_r, t) = task();
    let room = free_room(&summary(), "sda", 4_192_256).unwrap();
    let err = storage(&runner, dir.path())
        .with_backups(dir.path().join("backups"))
        .add_partition(&room, None, &t)
        .unwrap_err();
    assert!(
        err.message.contains("/dev/sda1 was changed") && err.message.contains("sfdisk /dev/sda <"),
        "{err}"
    );
}

#[test]
fn a_kernel_that_keeps_the_old_table_is_not_an_error_when_the_table_on_the_disk_is_right() {
    let dir = tempfile::tempdir().unwrap();
    let before = table_json("sda", &[(1, 2048, 4_190_000)]);
    let after = table_json("sda", &[(1, 2048, 4_190_000), (2, 4_192_256, 4_194_304)]);
    let runner = tools_with_table(before, after, 1);
    let (_r, t) = task();
    let room = free_room(&summary(), "sda", 4_192_256).unwrap();
    storage(&runner, dir.path())
        .add_partition(&room, None, &t)
        .unwrap();
    assert!(
        runner
            .calls()
            .iter()
            .any(|c| c == "partx --add --nr 2 /dev/sda"),
        "{:?}",
        runner.calls()
    );
}

#[test]
fn a_partition_that_does_not_fit_or_a_failed_backup_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let table = table_json("sda", &[(1, 2048, 4_190_000)]);
    let runner = tools_with_table(table.clone(), table, 0);
    let (_r, t) = task();
    let room = free_room(&summary(), "sda", 4_192_256).unwrap();
    let too_big = storage(&runner, dir.path())
        .add_partition(&room, Some(999_999), &t)
        .unwrap_err();
    assert_eq!(too_big.kind, ErrorKind::Invalid);
    assert_eq!(
        storage(&runner, dir.path())
            .add_partition(&room, Some(0), &t)
            .unwrap_err()
            .kind,
        ErrorKind::Invalid
    );
    // the copy cannot be written (the "directory" is a file): the table is not touched
    let blocked = dir.path().join("not-a-dir");
    std::fs::write(&blocked, "x").unwrap();
    let err = storage(&runner, dir.path())
        .with_backups(blocked)
        .add_partition(&room, None, &t)
        .unwrap_err();
    assert!(err.message.contains("cannot save a copy"), "{err}");
    assert!(
        runner
            .calls()
            .iter()
            .all(|c| !c.starts_with("sfdisk --append")),
        "{:?}",
        runner.calls()
    );
}

#[test]
fn a_partition_in_use_cannot_be_deleted_and_a_free_one_is_deleted_alone() {
    let summary = summary();
    assert_eq!(
        free_partition(&summary, "sda1").unwrap_err().kind,
        ErrorKind::Forbidden,
        "a member of the array of the system"
    );
    assert!(
        free_partition(&summary, "sde1").is_ok(),
        "a mount only has to be released"
    );
    assert_eq!(
        free_partition(&summary, "sdc").unwrap_err().kind,
        ErrorKind::Invalid,
        "a whole disk is not a partition"
    );
    assert_eq!(
        free_partition(&summary, "nope").unwrap_err().kind,
        ErrorKind::NotFound
    );

    let fs = machine()
        .with("/sys/block/sdf/size", "2097152\n")
        .with("/sys/block/sdf/dev", "8:80\n")
        .with("/sys/block/sdf/sdf1/partition", "1\n")
        .with("/sys/block/sdf/sdf1/dev", "8:81\n")
        .with("/sys/block/sdf/sdf1/start", "2048\n")
        .with("/sys/block/sdf/sdf1/size", "1000000\n")
        .with("/sys/block/sdf/sdf2/partition", "2\n")
        .with("/sys/block/sdf/sdf2/dev", "8:82\n")
        .with("/sys/block/sdf/sdf2/start", "1003520\n")
        .with("/sys/block/sdf/sdf2/size", "1000000\n");
    let s = collect_summary(
        &fs,
        Duration::ZERO,
        &[Anchor::system("/", "the running system")],
    );
    let victim = free_partition(&s, "sdf2").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let before = table_json("sdf", &[(1, 2048, 1_000_000), (2, 1_003_520, 1_000_000)]);
    let after = table_json("sdf", &[(1, 2048, 1_000_000)]);
    use std::sync::{Arc, Mutex};
    let changed = Arc::new(Mutex::new(false));
    let (flag, seen) = (changed.clone(), changed);
    let runner = tools()
        .on_with("sfdisk --delete", move |_| {
            *flag.lock().unwrap() = true;
            feroxd_sys::exec::Output {
                code: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            }
        })
        .on("sfdisk --dump", 0, "label: gpt\n", "")
        .on("partx", 0, "", "")
        .on_with("sfdisk --json", move |_| feroxd_sys::exec::Output {
            code: Some(0),
            stdout: if *seen.lock().unwrap() {
                after.clone()
            } else {
                before.clone()
            },
            stderr: String::new(),
        });
    let (_r, t) = task();
    storage(&runner, dir.path())
        .with_backups(dir.path().join("b"))
        .delete_partition(&victim, &t)
        .unwrap();
    assert!(
        runner
            .calls()
            .iter()
            .any(|c| c == "sfdisk --delete --no-reread /dev/sdf 2"),
        "{:?}",
        runner.calls()
    );
    assert!(
        runner
            .calls()
            .iter()
            .any(|c| c == "partx --delete --nr 2 /dev/sdf")
    );
}

#[test]
fn an_array_is_taken_apart_by_stopping_it_and_erasing_the_signature_of_its_members() {
    let dir = tempfile::tempdir().unwrap();
    let runner = tools().on("mdadm --zero-superblock", 0, "", "");
    let (_r, t) = task();
    let md1 = free("md1");
    storage(&runner, dir.path())
        .raid_dissolve(&md1, &["sdc1".to_owned(), "sdd1".to_owned()], &t)
        .unwrap();
    let calls = runner.calls();
    let stop = calls
        .iter()
        .position(|c| c == "mdadm --stop /dev/md1")
        .unwrap();
    let wipe = calls
        .iter()
        .position(|c| c == "mdadm --zero-superblock /dev/sdc1")
        .unwrap();
    assert!(stop < wipe, "stopped first: {calls:?}");
    assert!(
        calls
            .iter()
            .any(|c| c == "mdadm --zero-superblock /dev/sdd1")
    );
    let bad = storage(&runner, dir.path())
        .raid_dissolve(&md1, &["../sda".to_owned()], &t)
        .unwrap_err();
    assert_eq!(bad.kind, ErrorKind::Invalid);
    // the array of the system cannot even be proven free
    assert_eq!(
        free_device(&summary(), "md0").unwrap_err().kind,
        ErrorKind::Forbidden
    );
}

#[test]
fn a_full_mbr_table_is_refused_with_a_clear_message_before_anything_is_changed() {
    let dir = tempfile::tempdir().unwrap();
    let full = table_json(
        "sda",
        &[
            (1, 2048, 1000),
            (2, 4096, 1000),
            (3, 8192, 1000),
            (4, 12288, 1000),
        ],
    )
    .replace("\"label\":\"gpt\"", "\"label\":\"dos\"");
    let runner = tools_with_table(full.clone(), full, 0);
    let (_r, t) = task();
    let room = free_room(&summary(), "sda", 4_192_256).unwrap();
    let err = storage(&runner, dir.path())
        .add_partition(&room, Some(100), &t)
        .unwrap_err();
    assert!(err.message.contains("four primary partitions"), "{err}");
    assert!(
        runner
            .calls()
            .iter()
            .all(|c| !c.starts_with("sfdisk --append")),
        "{:?}",
        runner.calls()
    );
}

#[test]
fn what_is_mounted_is_unmounted_before_it_is_changed() {
    let dir = tempfile::tempdir().unwrap();
    let runner = tools();
    let (_r, t) = task();
    // a mount somebody wrote by hand: unmounted, its line left alone
    std::fs::write(
        dir.path().join("fstab"),
        "# system
/dev/sde1 /mnt/usb vfat defaults 0 0
",
    )
    .unwrap();
    storage(&runner, dir.path())
        .format(&free("sde1"), "usb", &t)
        .unwrap();
    let calls = runner.calls();
    let umount = calls.iter().position(|c| c == "umount /mnt/usb").unwrap();
    let mkfs = calls
        .iter()
        .position(|c| c.starts_with("mkfs.ext4 -F"))
        .unwrap();
    assert!(umount < mkfs, "{calls:?}");
    assert!(
        std::fs::read_to_string(dir.path().join("fstab"))
            .unwrap()
            .contains("/dev/sde1 /mnt/usb")
    );
}

#[test]
fn a_volume_of_feroxd_is_removed_when_its_device_is_changed() {
    let dir = tempfile::tempdir().unwrap();
    let runner = tools();
    let (_r, t) = task();
    std::fs::write(
        dir.path().join("fstab"),
        "# system
# feroxd:volume usb
UUID=aaaa-bbbb /mnt/usb ext4 defaults,nofail 0 2
",
    )
    .unwrap();
    storage(&runner, dir.path())
        .format(&free("sde1"), "", &t)
        .unwrap();
    assert!(runner.calls().iter().any(|c| c == "umount /mnt/usb"));
    assert!(
        !std::fs::read_to_string(dir.path().join("fstab"))
            .unwrap()
            .contains("feroxd:volume"),
        "the line of the volume is gone"
    );
}

#[test]
fn what_can_be_resized_is_decided_before_anything_runs() {
    // sdf1 has room after it on its disk; md0 (the system) is made of sda1 and sdb1, with room after each
    let fs = machine()
        .with("/proc/mdstat", "Personalities : [raid1]\nmd0 : active raid1 sdb1[1] sda1[0]\n      2094080 blocks [2/2] [UU]\n\nunused devices: <none>\n")
        .with("/sys/block/sdf/size", "4194304\n")
        .with("/sys/block/sdf/dev", "8:80\n")
        .with("/sys/block/sdf/sdf1/partition", "1\n")
        .with("/sys/block/sdf/sdf1/dev", "8:81\n")
        .with("/sys/block/sdf/sdf1/start", "2048\n")
        .with("/sys/block/sdf/sdf1/size", "1048576\n");
    let s = collect_summary(
        &fs,
        Duration::ZERO,
        &[Anchor::system("/", "the running system")],
    );
    // a free partition grows into the room after it, or shrinks
    let grow = plan_resize(&s, "sdf1", 1024).unwrap();
    assert!(grow.grow && grow.array.is_none());
    assert_eq!(grow.partitions[0].new_size, 1024 * 2048);
    assert_eq!(grow.partitions[0].start, 2048);
    let shrink = plan_resize(&s, "sdf1", 256).unwrap();
    assert!(!shrink.grow);
    assert!(
        plan_resize(&s, "sdf1", 4096)
            .unwrap_err()
            .message
            .contains("at most"),
        "beyond the disk"
    );
    assert!(plan_resize(&s, "sdf1", 8).is_err(), "too small");
    assert!(plan_resize(&s, "sdf1", 512).is_err(), "the same size");
    // a member is resized through its array
    assert!(
        plan_resize(&s, "sda1", 3000)
            .unwrap_err()
            .message
            .contains("md0")
    );
    // vfat is not resized here
    assert!(
        plan_resize(&s, "sde1", 900)
            .unwrap_err()
            .message
            .contains("not ext4")
    );
    assert!(plan_resize(&s, "nothing", 10).is_err());
    // the system's array grows, both members together, its ext4 online; it never shrinks
    if s.raids.iter().any(|r| r.name == "md0") {
        let p = plan_resize(&s, "md0", 2100).unwrap();
        assert_eq!(p.array.as_deref(), Some("md0"));
        assert_eq!(p.partitions.len(), 2);
        assert_eq!(p.ext4, Some(true));
        assert!(
            plan_resize(&s, "md0", 1000)
                .unwrap_err()
                .message
                .contains("only grow")
        );
    }
}

#[test]
fn a_resize_changes_one_partition_and_checks_the_table() {
    let before = Table::parse(r#"{"partitiontable":{"label":"dos","partitions":[{"node":"/dev/sdf1","start":2048,"size":1048576,"type":"83"},{"node":"/dev/sdf2","start":2000000,"size":1000,"type":"83"}]}}"#).unwrap();
    let good = Table::parse(r#"{"partitiontable":{"label":"dos","partitions":[{"node":"/dev/sdf1","start":2048,"size":1900000,"type":"83"},{"node":"/dev/sdf2","start":2000000,"size":1000,"type":"83"}]}}"#).unwrap();
    assert!(
        before
            .check_after(&good, &Change::Resize("/dev/sdf1", 1_900_000))
            .is_ok()
    );
    assert!(
        before
            .check_after(&good, &Change::Resize("/dev/sdf1", 1_800_000))
            .is_err(),
        "not the size asked"
    );
    let moved = Table::parse(r#"{"partitiontable":{"label":"dos","partitions":[{"node":"/dev/sdf1","start":4096,"size":1900000,"type":"83"},{"node":"/dev/sdf2","start":2000000,"size":1000,"type":"83"}]}}"#).unwrap();
    assert!(
        before
            .check_after(&moved, &Change::Resize("/dev/sdf1", 1_900_000))
            .is_err(),
        "its start moved"
    );
    let other = Table::parse(r#"{"partitiontable":{"label":"dos","partitions":[{"node":"/dev/sdf1","start":2048,"size":1900000,"type":"83"},{"node":"/dev/sdf2","start":2000000,"size":999,"type":"83"}]}}"#).unwrap();
    assert!(
        before
            .check_after(&other, &Change::Resize("/dev/sdf1", 1_900_000))
            .is_err(),
        "another one changed"
    );
}

#[test]
fn a_new_array_is_written_where_mdadm_reads_the_arrays_to_assemble_at_start() {
    let (_r, t) = task();
    let line = "ARRAY /dev/md2 metadata=1.2 name=nas:2 UUID=11111111:22222222:33333333:44444444\n";
    let runner = tools().on("mdadm --detail --brief", 0, line, "");
    let dir = tempfile::tempdir().unwrap();
    let conf = dir.path().join("mdadm.conf");
    std::fs::write(
        &conf,
        "AUTO -all\nARRAY /dev/md0 UUID=a5343cc1:2f6a5345:b5692897:c33288cd",
    )
    .unwrap();
    let st = storage(&runner, dir.path()).with_mdadm_conf(conf.clone());
    st.raid_create("md2", "1", &[free("sdc"), free("sdd")], &t)
        .unwrap();
    let text = std::fs::read_to_string(&conf).unwrap();
    assert!(
        text.contains("UUID=a5343cc1"),
        "what was there stays: {text}"
    );
    assert_eq!(text.matches("UUID=11111111").count(), 1, "{text}");
    // once is enough
    st.remember_array("/dev/md2", &t).unwrap();
    assert_eq!(
        std::fs::read_to_string(&conf)
            .unwrap()
            .matches("UUID=11111111")
            .count(),
        1
    );
    // dissolving takes it out again, and only it
    st.forget_array("/dev/md2", &t);
    let text = std::fs::read_to_string(&conf).unwrap();
    assert!(
        !text.contains("UUID=11111111") && text.contains("UUID=a5343cc1"),
        "{text}"
    );
}

#[test]
fn a_volume_is_unmounted_and_mounted_again_without_being_forgotten() {
    let (_r, t) = task();
    let runner = tools();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("fstab"), "# system\n").unwrap();
    let st = storage(&runner, dir.path());
    st.volume_create("data", &free("sdc"), false, &t).unwrap();
    // a device that is not mounted has nothing to unmount
    assert_eq!(
        st.unmount(&free("sdd"), &t).unwrap_err().kind,
        ErrorKind::Invalid
    );
    let mounted = Free {
        mounted_at: vec!["/srv/volumes/data".to_owned()],
        ..free("sdc")
    };
    st.unmount(&mounted, &t).unwrap();
    assert!(
        runner
            .calls()
            .iter()
            .any(|c| c == "umount /srv/volumes/data")
    );
    // its line is still in the list
    assert_eq!(st.volumes().unwrap().len(), 1);
    st.volume_mount("data", &t).unwrap();
    assert!(
        runner
            .calls()
            .iter()
            .any(|c| c.starts_with("mount ") && c.ends_with("data"))
    );
    assert_eq!(
        st.volume_mount("nothing", &t).unwrap_err().kind,
        ErrorKind::NotFound
    );
}
