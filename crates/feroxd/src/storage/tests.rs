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
        ("sde1", "mounted at /mnt/usb"),
        ("sde", "in use"),
    ] {
        let e = free_device(&s, busy).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Forbidden, "{busy}");
        assert!(e.message.contains(why), "{busy}: {e}");
    }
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
    let mount = st.volume_create("data", &free("sdc"), &t).unwrap();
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
        fstab.contains("ext4 defaults,nofail 0 2"),
        "a volume that is missing must not stop the boot:\n{fstab}"
    );
    assert!(
        runner
            .calls()
            .iter()
            .any(|c| c.starts_with("mkfs.ext4 -F -q -L data /dev/sdc"))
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
        st.volume_create("data", &free("sdd"), &t).unwrap_err().kind,
        ErrorKind::Conflict
    );
    for bad in ["", "a b", "x;y", "../x", "-x"] {
        assert!(st.volume_create(bad, &free("sdd"), &t).is_err(), "{bad:?}");
    }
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
        .volume_create("data", &free("sdc"), &t)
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
            .volume_create("data", &free("sdc"), &t)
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
    st.volume_create("data", &free("sdc"), &t).unwrap();
    st.volume_create("backup", &free("sdd"), &t).unwrap();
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
