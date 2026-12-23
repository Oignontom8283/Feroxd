use super::*;
use std::io::{Read, Write};

const NOBODY: Owner = Owner { uid: None };

fn share() -> (tempfile::TempDir, Share) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("photos/2024")).unwrap();
    std::fs::write(dir.path().join("photos/a.txt"), "hello").unwrap();
    std::fs::write(dir.path().join("readme.md"), "# r").unwrap();
    let s = Share::open(dir.path().to_str().unwrap()).unwrap();
    (dir, s)
}

#[test]
fn a_folder_is_listed_folders_first() {
    let (_d, s) = share();
    let root: Vec<(String, &str)> = s
        .list("")
        .unwrap()
        .into_iter()
        .map(|e| (e.name, e.kind))
        .collect();
    assert_eq!(
        root,
        vec![
            ("photos".to_owned(), "dir"),
            ("readme.md".to_owned(), "file")
        ]
    );
    let photos = s.list("/photos/").unwrap();
    assert_eq!(photos[0].name, "2024");
    assert_eq!(photos[1].size, 5);
    assert!(matches!(s.list("nothing"), Err(FileError::NotFound(_))));
}

#[test]
fn nothing_leaves_the_share_whatever_the_path_or_the_links() {
    let (d, s) = share();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret"), "no").unwrap();
    std::os::unix::fs::symlink(outside.path(), d.path().join("escape")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("secret"), d.path().join("secret-link"))
        .unwrap();
    for bad in ["..", "../x", "photos/../..", "/etc/passwd", "a\0b"] {
        assert!(s.list(bad).is_err(), "{bad}");
        assert!(s.open_file(bad).is_err(), "{bad}");
    }
    assert!(
        s.list("escape").is_err(),
        "a link to a folder is not followed"
    );
    assert!(
        s.open_file("secret-link").is_err(),
        "a link to a file is not followed"
    );
    assert!(s.open_file("escape/secret").is_err());
    assert!(s.create_file("escape/new", false, NOBODY).is_err());
    let kinds: Vec<&str> = s.list("").unwrap().iter().map(|e| e.kind).collect();
    assert!(kinds.contains(&"link"));
    // deleting a link deletes the link, not what it points to
    s.delete("escape").unwrap();
    assert!(outside.path().join("secret").exists());
}

#[test]
fn files_are_written_read_renamed_copied_and_deleted() {
    let (d, s) = share();
    let mut f = s.create_file("photos/new.txt", false, NOBODY).unwrap();
    f.write_all(b"made").unwrap();
    drop(f);
    assert!(matches!(
        s.create_file("photos/new.txt", false, NOBODY),
        Err(FileError::Exists(_))
    ));
    let mut text = String::new();
    s.open_file("photos/new.txt")
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    assert_eq!(text, "made");
    s.make_dir("docs", NOBODY).unwrap();
    s.rename("photos/new.txt", "docs/moved.txt").unwrap();
    assert!(s.exists("docs/moved.txt") && !s.exists("photos/new.txt"));
    assert!(
        matches!(
            s.rename("readme.md", "docs/moved.txt"),
            Err(FileError::Exists(_))
        ),
        "nothing is replaced"
    );
    s.copy_replacing("photos", &s, "photos-copy", NOBODY, false)
        .unwrap();
    assert!(
        d.path().join("photos-copy/a.txt").exists() && d.path().join("photos-copy/2024").is_dir()
    );
    s.delete("photos").unwrap();
    assert!(!d.path().join("photos").exists());
    assert!(s.delete("").is_err(), "not the share itself");
}

#[test]
fn names_and_text_are_checked() {
    assert!(check_name("ok name.txt").is_ok());
    for bad in ["", ".", "..", "a/b", "x\0"] {
        assert!(check_name(bad).is_err(), "{bad:?}");
    }
    assert!(check_name(&"a".repeat(256)).is_err());
    assert_eq!(
        uid_of(
            "root:x:0:0::/root:/bin/sh\nanna:x:60514:60514:Feroxd:/:/usr/sbin/nologin\n",
            "anna"
        ),
        Some(60514)
    );
}

#[test]
fn big_files_and_dates_after_2038_are_listed_as_they_are() {
    let (dir, share) = share();
    let file = std::fs::File::create(dir.path().join("big.bin")).unwrap();
    // a sparse file of 5 GiB: more than 32 bits can count
    file.set_len(5 << 30).unwrap();
    let later = rustix::fs::Timespec {
        tv_sec: 4_300_000_000,
        tv_nsec: 0,
    };
    rustix::fs::futimens(
        &file,
        &rustix::fs::Timestamps {
            last_access: later,
            last_modification: later,
        },
    )
    .unwrap();
    let listed = share.list("").unwrap();
    let big = listed.iter().find(|e| e.name == "big.bin").unwrap();
    assert_eq!(big.size, 5 << 30);
    assert_eq!(big.modified, 4_300_000_000);
}

#[test]
fn a_conflict_replaces_a_file_merges_a_folder_and_never_mixes_them() {
    let (dir, share) = share();
    let root = dir.path();
    let owner = Owner { uid: None };
    std::fs::create_dir_all(root.join("a/sub")).unwrap();
    std::fs::write(root.join("a/sub/x.txt"), "new x").unwrap();
    std::fs::write(root.join("a/y.txt"), "y").unwrap();
    std::fs::create_dir_all(root.join("b/a/sub")).unwrap();
    std::fs::write(root.join("b/a/sub/x.txt"), "old x").unwrap();
    std::fs::write(root.join("b/a/keep.txt"), "kept").unwrap();
    // without replace: refused, nothing touched
    assert!(matches!(
        share.copy_replacing("a", &share, "b/a", owner, false),
        Err(FileError::Exists(_))
    ));
    assert_eq!(
        std::fs::read_to_string(root.join("b/a/sub/x.txt")).unwrap(),
        "old x"
    );
    // merge by copying: the file inside is replaced, what was only there stays
    share
        .copy_replacing("a", &share, "b/a", owner, true)
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(root.join("b/a/sub/x.txt")).unwrap(),
        "new x"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("b/a/keep.txt")).unwrap(),
        "kept"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("b/a/y.txt")).unwrap(),
        "y"
    );
    assert!(root.join("a/y.txt").exists(), "a copy leaves the source");
    assert!(
        std::fs::read_dir(root.join("b/a/sub")).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("feroxd")),
        "no temporary file left"
    );
    // merge by moving: the source folder is gone at the end
    std::fs::write(root.join("a/sub/x.txt"), "newer x").unwrap();
    share.move_to("a", "b/a", true).unwrap();
    assert!(!root.join("a").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("b/a/sub/x.txt")).unwrap(),
        "newer x"
    );
    // a file and a folder never replace each other
    std::fs::write(root.join("f"), "file").unwrap();
    std::fs::create_dir(root.join("d")).unwrap();
    std::fs::create_dir(root.join("d/f")).unwrap();
    assert!(share.move_to("f", "d/f", true).is_err());
    assert!(
        share
            .copy_replacing("f", &share, "d/f", owner, true)
            .is_err()
    );
    assert!(root.join("d/f").is_dir() && root.join("f").is_file());
    // a folder is not merged into itself
    assert!(share.move_to("b", "b/a", true).is_err());
    // a copy that is stopped leaves nothing at the destination
    std::fs::write(root.join("big"), vec![7_u8; 9 << 20]).unwrap();
    assert_eq!(share.bytes_of("big").unwrap(), 9 << 20);
    let stopped = share.copy_watched("big", &share, "d/big", owner, false, &mut |_| false);
    assert!(stopped.is_err());
    assert_eq!(std::fs::read_dir(root.join("d")).unwrap().count(), 1);
    let mut seen = 0;
    share
        .copy_watched("big", &share, "d/big", owner, false, &mut |n| {
            seen += n;
            true
        })
        .unwrap();
    assert_eq!(seen, 9 << 20);
    // a move without conflict is a plain rename
    share.move_to("f", "d/g", false).unwrap();
    assert_eq!(std::fs::read_to_string(root.join("d/g")).unwrap(), "file");
}

#[test]
fn the_recycle_bin_keeps_the_tree_gives_back_and_keeps_its_owner_out_of_the_others() {
    let (dir, _) = share();
    let root = dir.path();
    let anna = Share::open_as(root.to_str().unwrap(), "anna").unwrap();
    // put in the bin where it was, a second one of the same name kept apart
    let went = anna.to_bin("photos/a.txt", "anna", NOBODY).unwrap();
    assert_eq!(went, ".recycle/anna/photos/a.txt");
    std::fs::write(root.join("photos/a.txt"), "again").unwrap();
    assert_eq!(
        anna.to_bin("photos/a.txt", "anna", NOBODY).unwrap(),
        ".recycle/anna/photos/Copy #1 of a.txt"
    );
    assert!(!root.join("photos/a.txt").exists());
    // a folder goes whole
    assert_eq!(
        anna.to_bin("photos/2024", "anna", NOBODY).unwrap(),
        ".recycle/anna/photos/2024"
    );
    // put back where it was; its place taken: under a free name
    std::fs::write(root.join("photos/a.txt"), "new").unwrap();
    assert_eq!(
        anna.restore(".recycle/anna/photos/a.txt", "anna", NOBODY)
            .unwrap(),
        "photos/a (2).txt"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("photos/a (2).txt")).unwrap(),
        "hello"
    );
    // its folder gone meanwhile: made again
    std::fs::remove_dir_all(root.join("photos")).unwrap();
    assert_eq!(
        anna.restore(".recycle/anna/photos/2024", "anna", NOBODY)
            .unwrap(),
        "photos/2024"
    );
    assert!(root.join("photos/2024").is_dir());
    // the bin of another account cannot be reached, by any way
    std::fs::create_dir_all(root.join(".recycle/bob")).unwrap();
    std::fs::write(root.join(".recycle/bob/secret.txt"), "bob's").unwrap();
    assert!(anna.list(".recycle/bob").is_err());
    assert!(anna.list(".recycle").is_err());
    assert!(anna.open_file(".recycle/bob/secret.txt").is_err());
    assert!(anna.delete(".recycle/bob/secret.txt").is_err());
    assert!(anna.rename(".recycle/bob/secret.txt", "mine.txt").is_err());
    assert!(
        anna.restore(".recycle/bob/secret.txt", "anna", NOBODY)
            .is_err()
    );
    assert!(anna.list(".recycle/anna").is_ok());
    // the purge: nothing is old enough, then everything is (the moment of deletion is when the entry changed)
    let all = Share::open(root.to_str().unwrap()).unwrap();
    assert_eq!(all.purge_bins(0).unwrap().0, 0);
    let (files, _) = all.purge_bins(i64::MAX).unwrap();
    assert_eq!(files, 2, "anna's copy and bob's file");
    assert!(
        root.join(".recycle").is_dir()
            && std::fs::read_dir(root.join(".recycle")).unwrap().count() == 0,
        "empty folders go"
    );
    assert!(
        root.join("photos/2024").is_dir() && root.join("readme.md").exists(),
        "nothing outside the bins is touched"
    );
}

#[test]
fn what_feroxd_makes_the_group_may_write_whatever_the_umask() {
    let (dir, share) = share();
    let root = dir.path();
    share.make_dir("made", NOBODY).unwrap();
    drop(share.create_file("made/new.txt", false, NOBODY).unwrap());
    let mode = |p: &str| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(root.join(p))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777
    };
    assert_eq!(mode("made"), 0o2775);
    assert_eq!(mode("made/new.txt"), 0o664);
    // what a program made with umask 022 is opened up, the execution bits kept
    std::fs::create_dir_all(root.join("x/y")).unwrap();
    std::fs::write(root.join("x/y/run.sh"), "#!/bin/sh").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root.join("x/y"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(
            root.join("x/y/run.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    share.open_to_group("x");
    assert_eq!(mode("x/y"), 0o2775);
    assert_eq!(mode("x/y/run.sh"), 0o775);
}

#[test]
fn search_by_words_or_wildcards_and_walk_the_tree() {
    assert!(matches("Facture Janvier 2025.pdf", "janvier 2025"));
    assert!(matches("Facture Janvier 2025.pdf", "*.PDF"));
    assert!(matches("a1.txt", "a?.txt"));
    assert!(!matches("a12.txt", "a?.txt"));
    assert!(!matches("notes.txt", "facture"));
    assert!(!matches("x", "  "));
    let (dir, share) = share();
    std::fs::write(dir.path().join("photos/2024/b.txt"), "x").unwrap();
    let mut seen = Vec::new();
    let whole = share.walk(
        "",
        std::time::Instant::now() + std::time::Duration::from_secs(5),
        &mut |d, e| {
            seen.push(format!("{d}|{}", e.name));
            true
        },
    );
    assert!(whole);
    assert!(seen.contains(&"photos/2024|b.txt".to_owned()), "{seen:?}");
    let mut n = 0;
    assert!(
        !share.walk(
            "",
            std::time::Instant::now() + std::time::Duration::from_secs(5),
            &mut |_, _| {
                n += 1;
                n < 2
            }
        ),
        "stops when asked"
    );
}

#[test]
fn a_rename_the_disk_keeps_apart_is_told_from_a_path_out_of_the_share() {
    assert!(matches!(
        from_rename("a", rustix::io::Errno::XDEV),
        FileError::Apart(_)
    ));
    assert!(matches!(
        from_rename("a", rustix::io::Errno::LOOP),
        FileError::Invalid(_)
    ));
    assert!(matches!(
        from_rename("a", rustix::io::Errno::NOENT),
        FileError::NotFound(_)
    ));
}

#[test]
fn a_link_in_the_middle_of_a_path_hides_what_is_behind_it() {
    let (d, s) = share();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret"), "x").unwrap();
    std::os::unix::fs::symlink(outside.path(), d.path().join("x")).unwrap();
    std::os::unix::fs::symlink("photos", d.path().join("inside")).unwrap();
    assert!(!s.exists_at("x/secret"), "behind a link out of the share");
    assert!(!s.exists_at("inside/a.txt"), "behind any link");
    assert!(s.exists_at("x"), "the link itself is there");
    assert!(s.exists_at("photos/a.txt"));
    assert!(!s.exists_at("photos/nothing/at/all"));
    assert!(s.is_plain_dir("") && s.is_plain_dir("photos/2024"));
    assert!(!s.is_plain_dir("x") && !s.is_plain_dir("inside"));
    assert!(!s.is_plain_dir("photos/a.txt"));
}

#[test]
fn a_pipe_is_refused_at_once_and_a_wildcard_search_stays_fast() {
    let (d, s) = share();
    rustix::fs::mknodat(
        rustix::fs::CWD,
        d.path().join("pipe"),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o644),
        0,
    )
    .unwrap();
    assert!(matches!(s.open_file("pipe"), Err(FileError::Invalid(_))));
    assert!(s.open_write("pipe").is_err());
    let name = "a".repeat(60);
    let started = std::time::Instant::now();
    assert!(!matches(&name, "*a*a*a*a*a*a*a*a*a*b"));
    assert!(matches(&name, "*a*a*a*a*a*a*a*a*a*a"));
    assert!(matches("abc", "a*c") && matches("abc", "*") && !matches("abc", "a*d"));
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
}

#[test]
fn what_a_person_can_cause_is_an_answer_and_not_a_fault() {
    let (_d, s) = share();
    // a file where a folder is expected
    assert!(matches!(
        s.make_dir("readme.md/inside", NOBODY),
        Err(FileError::NotFound(_))
    ));
    assert!(matches!(
        s.delete("readme.md/inside"),
        Err(FileError::NotFound(_))
    ));
    // a name that is too long
    let long = "n".repeat(300);
    assert!(s.make_dir(&long, NOBODY).is_err());
    assert!(!matches!(
        s.make_dir(&long, NOBODY),
        Err(FileError::Failed(_))
    ));
}
