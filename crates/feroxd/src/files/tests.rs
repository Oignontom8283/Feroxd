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
    // a move without conflict is a plain rename
    share.move_to("f", "d/g", false).unwrap();
    assert_eq!(std::fs::read_to_string(root.join("d/g")).unwrap(), "file");
}
