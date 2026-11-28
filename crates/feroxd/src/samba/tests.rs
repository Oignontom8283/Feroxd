#![allow(clippy::unwrap_used)]

use super::testing::{SMB_CONF, include_in, main_in, samba_runner};
use super::*;
use feroxd_sys::exec::Output;
use feroxd_sys::exec::fake::FakeRunner;
use feroxd_sys::guard::{Anchor, Guard};
use feroxd_sys::mounts::parse_mountinfo;
use std::fs;

struct Setup {
    dir: tempfile::TempDir,
    runner: FakeRunner,
}

fn setup(version: &str) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    fs::write(main_in(dir.path()), SMB_CONF).unwrap();
    let runner = samba_runner(dir.path(), version);
    Setup { dir, runner }
}

impl Setup {
    fn samba(&self) -> Samba<'_> {
        Samba::new(
            &self.runner,
            main_in(self.dir.path()),
            include_in(self.dir.path()),
        )
    }
}

/// Only the guard can build an authorization; a plain server with `/srv` free.
fn allowed(path: &str) -> PathAuthorization {
    let mounts = parse_mountinfo("22 1 9:0 / / rw - ext4 /dev/md0 rw\n").unwrap();
    let guard = Guard::new(&mounts, &[], &[Anchor::system("/", "the running system")]);
    guard.authorize_path(&mounts, path).unwrap()
}

fn photos() -> NewShare {
    NewShare {
        name: "Photos".to_owned(),
        comment: Some("Family photos".to_owned()),
        read_only: false,
        guest_ok: false,
        valid_users: vec!["maman".to_owned(), "@family".to_owned()],
        everyone: false,
    }
}

// ----------------------------------------------------------------------------------------------- parsing

#[test]
fn the_output_of_testparm_is_read_section_by_section() {
    let text = "# Global parameters\n[global]\n\tserver string = NAS\n\n[Public]\n\tpath = /srv/public\n\tRead  Only = No\n";
    let sections = parse_conf(text).unwrap();
    assert_eq!(sections.len(), 2);
    assert_eq!(sections[0].name, "global");
    assert_eq!(
        sections[1].get("read only"),
        Some("No"),
        "keys are normalized"
    );
    assert_eq!(sections[1].get("path"), Some("/srv/public"));
}

#[test]
fn continued_lines_and_comments_are_understood() {
    let text = "[a]\n; a comment\n\tvalid users = alice \\\n\t  bob\n\tpath = /x # not a comment\n";
    let s = &parse_conf(text).unwrap()[0];
    assert_eq!(s.get("valid users"), Some("alice bob"));
    assert_eq!(s.get("path"), Some("/x # not a comment"));
}

#[test]
fn a_file_that_cannot_be_read_is_an_error_not_a_guess() {
    assert!(
        parse_conf("path = /x\n").is_err(),
        "parameter before any section"
    );
    assert!(parse_conf("[open\npath = /x\n").is_err());
    assert!(parse_conf("[a]\nthis is nonsense\n").is_err());
    assert!(parse_conf("").unwrap().is_empty());
}

#[test]
fn shares_are_extracted_with_samba_defaults() {
    let sections = parse_conf(
        "[global]\n\tworkgroup = X\n[printers]\n\tpath = /var/spool/samba\n[nopath]\n\tcomment = x\n\
         [Docs]\n\tpath = /srv/docs\n\tcomment = Papers\n\twritable = yes\n\tpublic = yes\n\
         \tvalid users = alice, \"Carol Smith\" @staff\n[Plain]\n\tpath = /srv/plain\n",
    )
    .unwrap();
    let shares: Vec<Share> = sections.iter().filter_map(|s| share_of(s, false)).collect();
    assert_eq!(
        shares.len(),
        2,
        "global, printers and path-less sections are not shares"
    );
    let docs = &shares[0];
    assert_eq!(docs.name, "Docs");
    assert!(!docs.read_only, "writable = yes means not read only");
    assert!(docs.guest_ok, "public is guest ok");
    assert_eq!(docs.valid_users, vec!["alice", "Carol Smith", "@staff"]);
    assert_eq!(docs.comment.as_deref(), Some("Papers"));
    let plain = &shares[1];
    assert!(plain.read_only && !plain.guest_ok && plain.valid_users.is_empty());
}

// ---------------------------------------------------------------------------------------------- checking

#[test]
fn share_names_are_checked() {
    for good in [
        "Photos",
        "Maman",
        "Family photos",
        "backup-2024",
        "a.b_c",
        "Données",
    ] {
        assert!(validate_share_name(good).is_ok(), "{good}");
    }
    let too_long = "x".repeat(81);
    for bad in [
        "",
        " lead",
        "trail ",
        "two  spaces",
        "a/b",
        "a\\b",
        "a]b",
        "a[b",
        "a;b",
        "a=b",
        "a\nb",
        "a%U",
        "Global",
        "HOMES",
        "printers",
        "print$",
        "IPC$",
        &too_long,
    ] {
        assert!(validate_share_name(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn texts_users_and_paths_are_checked() {
    assert!(validate_text("c", "A comment, with punctuation.", 200).is_ok());
    for bad in [
        "new\nline",
        "tab\there",
        "100% sure",
        "back\\slash",
        " padded",
    ] {
        assert!(validate_text("c", bad, 200).is_err(), "{bad:?}");
    }
    assert!(validate_text("c", &"x".repeat(201), 200).is_err());
    for good in ["alice", "@family", "svc-backup", "a.b_c", "pc$"] {
        assert!(validate_user(good).is_ok(), "{good}");
    }
    for bad in ["", "@", "a b", "a,b", "a\"b", "dom\\user", &"x".repeat(65)] {
        assert!(validate_user(bad).is_err(), "{bad:?}");
    }
    assert!(validate_path("/srv/photos").is_ok());
    for bad in [
        "srv/photos",
        "/srv/../etc",
        "/srv/./x",
        "/srv/%U",
        "",
        "/srv/a\nb",
    ] {
        assert!(validate_path(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn the_managed_file_is_written_and_read_back_identically() {
    let section = section_of(&photos(), "/srv/photos");
    let text = render(std::slice::from_ref(&section));
    assert!(text.starts_with("# Shares managed by Feroxd"));
    assert!(text.contains("[Photos]\n\tpath = /srv/photos\n\tcomment = Family photos\n"));
    assert!(text.contains("\tvalid users = maman @family\n"));
    assert_eq!(parse_conf(&text).unwrap(), vec![section]);
    assert_eq!(parse_conf(&render(&[])).unwrap(), Vec::new());
}

#[test]
fn the_include_line_goes_at_the_end_of_global_and_nowhere_else() {
    let file = Path::new("/etc/samba/feroxd.conf");
    let edited = add_include(SMB_CONF, file).unwrap();
    let lines: Vec<&str> = edited.lines().collect();
    let include = lines
        .iter()
        .position(|l| l.trim() == "include = /etc/samba/feroxd.conf")
        .unwrap();
    let global = lines.iter().position(|l| *l == "[global]").unwrap();
    let public = lines.iter().position(|l| *l == "[Public]").unwrap();
    assert!(global < include && include < public, "{edited}");
    assert!(
        lines[public - 1].starts_with("# the public"),
        "the comment of the next section stays with it:\n{edited}"
    );
    assert!(has_include(&edited, file));
    // nothing else changed
    let without: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| !l.contains("include = ") && !l.contains("Shares created by Feroxd"))
        .collect();
    assert_eq!(without.join("\n") + "\n", SMB_CONF);
}

#[test]
fn the_include_line_works_when_global_is_the_last_section_or_there_is_none() {
    let file = Path::new("/etc/samba/feroxd.conf");
    let only_global = add_include("[GLOBAL]\n\tworkgroup = X\n", file).unwrap();
    assert!(
        only_global
            .trim_end()
            .ends_with("include = /etc/samba/feroxd.conf")
    );
    assert!(add_include("[Public]\n\tpath = /srv\n", file).is_none());
    assert!(add_include("", file).is_none());
}

#[test]
fn a_commented_or_different_include_does_not_count() {
    let file = Path::new("/etc/samba/feroxd.conf");
    assert!(!has_include(
        "[global]\n# include = /etc/samba/feroxd.conf\n",
        file
    ));
    assert!(!has_include(
        "[global]\n; include = /etc/samba/feroxd.conf\n",
        file
    ));
    assert!(!has_include(
        "[global]\ninclude = /etc/samba/other.conf\n",
        file
    ));
    assert!(has_include(
        "[global]\n  Include=/etc/samba/feroxd.conf\n",
        file
    ));
}

// ------------------------------------------------------------------------------------------- the service

#[test]
fn the_status_tells_what_is_installed() {
    let s = setup("4.17.12-Debian");
    let st = s.samba().status();
    assert!(st.installed);
    assert_eq!(st.version.as_deref(), Some("4.17.12"));
    assert_eq!(st.support, "full");
    assert!(!st.include_enabled);

    let empty = FakeRunner::new();
    let nothing = Samba::new(&empty, main_in(s.dir.path()), include_in(s.dir.path()));
    let st = nothing.status();
    assert!(!st.installed);
    assert_eq!(st.support, "unknown");
    assert!(st.explanation.contains("not installed"));
}

#[test]
fn shares_of_the_main_configuration_are_listed_as_not_managed() {
    let s = setup("4.17.12");
    let shares = s.samba().shares().unwrap();
    assert_eq!(shares.len(), 1);
    assert_eq!(shares[0].name, "Public");
    assert!(!shares[0].managed && shares[0].guest_ok && !shares[0].read_only);
}

#[test]
fn enabling_adds_one_line_after_a_backup_and_is_repeatable() {
    let s = setup("4.17.12");
    let samba = s.samba();
    assert!(samba.enable(false).unwrap().warning.is_none());
    let main = fs::read_to_string(main_in(s.dir.path())).unwrap();
    assert!(has_include(&main, &include_in(s.dir.path())));
    assert!(samba.include_enabled().unwrap());
    assert_eq!(
        fs::read_to_string(s.dir.path().join("smb.conf.feroxd-backup")).unwrap(),
        SMB_CONF
    );
    assert!(include_in(s.dir.path()).exists());
    // twice changes nothing, and the backup is still the original
    samba.enable(false).unwrap();
    assert_eq!(fs::read_to_string(main_in(s.dir.path())).unwrap(), main);
    assert_eq!(
        fs::read_to_string(s.dir.path().join("smb.conf.feroxd-backup")).unwrap(),
        SMB_CONF
    );
    assert_eq!(samba.shares().unwrap().len(), 1);
}

#[test]
fn enabling_is_undone_when_samba_refuses_the_result() {
    let s = setup("4.17.12");
    // the managed file is already there and broken: Samba will refuse the include
    fs::write(include_in(s.dir.path()), "[x]\n\tBROKEN = 1\n").unwrap();
    let e = s.samba().enable(false).unwrap_err();
    assert!(e.message.contains("undone"), "{e}");
    assert_eq!(fs::read_to_string(main_in(s.dir.path())).unwrap(), SMB_CONF);
}

#[test]
fn enabling_needs_a_global_section() {
    let s = setup("4.17.12");
    fs::write(main_in(s.dir.path()), "[Public]\n\tpath = /srv\n").unwrap();
    let e = s.samba().enable(false).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unavailable);
    assert!(e.message.contains("by hand"));
}

#[test]
fn a_share_can_be_added_listed_and_removed() {
    let s = setup("4.17.12");
    let samba = s.samba();
    samba.enable(false).unwrap();

    let applied = samba
        .add_share(&allowed("/srv/photos"), &photos(), false)
        .unwrap();
    assert!(applied.warning.is_none());
    assert!(
        s.runner
            .calls()
            .iter()
            .any(|c| c == "smbcontrol all reload-config")
    );
    let shares = samba.shares().unwrap();
    let photos = shares.iter().find(|x| x.name == "Photos").unwrap();
    assert!(photos.managed && !photos.read_only && !photos.guest_ok);
    assert_eq!(photos.path, "/srv/photos");
    assert_eq!(photos.valid_users, vec!["maman", "@family"]);
    assert_eq!(photos.comment.as_deref(), Some("Family photos"));
    assert!(!shares.iter().find(|x| x.name == "Public").unwrap().managed);

    samba.remove_share("photos", false).unwrap();
    let shares = samba.shares().unwrap();
    assert_eq!(shares.len(), 1);
    assert_eq!(shares[0].name, "Public");
    assert!(
        parse_conf(&fs::read_to_string(include_in(s.dir.path())).unwrap())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn adding_needs_the_preparation_first() {
    let s = setup("4.17.12");
    let e = s
        .samba()
        .add_share(&allowed("/srv/photos"), &photos(), false)
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unavailable);
    assert!(e.message.contains("feroxd samba enable"), "{e}");
    assert!(!include_in(s.dir.path()).exists());
}

#[test]
fn a_name_already_used_anywhere_is_refused() {
    let s = setup("4.17.12");
    let samba = s.samba();
    samba.enable(false).unwrap();
    let clash = NewShare {
        name: "public".to_owned(),
        ..photos()
    };
    let e = samba
        .add_share(&allowed("/srv/other"), &clash, false)
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Conflict);
    samba
        .add_share(&allowed("/srv/photos"), &photos(), false)
        .unwrap();
    let e = samba
        .add_share(&allowed("/srv/photos2"), &photos(), false)
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Conflict);
}

#[test]
fn bad_requests_are_refused_before_anything_is_touched() {
    let s = setup("4.17.12");
    let samba = s.samba();
    samba.enable(false).unwrap();
    let before = fs::read_to_string(include_in(s.dir.path())).unwrap();
    for bad in [
        NewShare {
            name: "a/b".to_owned(),
            ..photos()
        },
        NewShare {
            comment: Some("line\nbreak".to_owned()),
            ..photos()
        },
        NewShare {
            valid_users: vec!["a b".to_owned()],
            ..photos()
        },
    ] {
        assert_eq!(
            samba
                .add_share(&allowed("/srv/photos"), &bad, false)
                .unwrap_err()
                .kind,
            ErrorKind::Invalid
        );
    }
    assert_eq!(
        fs::read_to_string(include_in(s.dir.path())).unwrap(),
        before
    );
}

#[test]
fn only_what_feroxd_created_can_be_removed() {
    let s = setup("4.17.12");
    let samba = s.samba();
    samba.enable(false).unwrap();
    let e = samba.remove_share("Public", false).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Conflict);
    assert!(e.message.contains("leaves it alone"), "{e}");
    assert_eq!(
        samba.remove_share("Nothing", false).unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert_eq!(
        fs::read_to_string(main_in(s.dir.path()))
            .unwrap()
            .matches("[Public]")
            .count(),
        1
    );
}

#[test]
fn a_change_that_samba_refuses_is_rolled_back() {
    let s = setup("4.17.12");
    let samba = s.samba();
    samba.enable(false).unwrap();
    samba
        .add_share(&allowed("/srv/photos"), &photos(), false)
        .unwrap();
    let before = fs::read_to_string(include_in(s.dir.path())).unwrap();
    // a comment that makes the fake Samba choke, standing for any refusal by the real one
    let poisoned = NewShare {
        name: "Second".to_owned(),
        comment: Some("BROKEN".to_owned()),
        ..photos()
    };
    let e = samba
        .add_share(&allowed("/srv/second"), &poisoned, false)
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Failed);
    assert!(e.message.contains("nothing was changed"), "{e}");
    assert_eq!(
        fs::read_to_string(include_in(s.dir.path())).unwrap(),
        before
    );
    assert_eq!(samba.shares().unwrap().len(), 2);
}

#[test]
fn unknown_parameters_in_the_managed_file_survive_a_change() {
    let s = setup("4.17.12");
    let samba = s.samba();
    samba.enable(false).unwrap();
    fs::write(
        include_in(s.dir.path()),
        "[Archive]\n\tpath = /srv/archive\n\tread only = yes\n\tvfs objects = recycle\n",
    )
    .unwrap();
    samba
        .add_share(&allowed("/srv/photos"), &photos(), false)
        .unwrap();
    let text = fs::read_to_string(include_in(s.dir.path())).unwrap();
    assert!(text.contains("vfs objects = recycle"), "{text}");
    samba.remove_share("Photos", false).unwrap();
    let text = fs::read_to_string(include_in(s.dir.path())).unwrap();
    assert!(
        text.contains("[Archive]") && text.contains("vfs objects = recycle"),
        "{text}"
    );
}

#[test]
fn a_samba_that_is_not_reloaded_is_reported_but_the_change_stays() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(main_in(dir.path()), SMB_CONF).unwrap();
    // like samba_runner, but smbcontrol fails (Samba is not running)
    let runner = {
        let main = main_in(dir.path());
        let include = include_in(dir.path());
        FakeRunner::new()
            .on("smbcontrol", 1, "", "Failed to connect\n")
            .on("smbd --version", 0, "Version 4.17.12\n", "")
            .on_with("testparm", move |_| {
                let text = fs::read_to_string(&main).unwrap_or_default();
                let line = format!("include = {}", include.display());
                let mut shown = String::new();
                for l in text.lines() {
                    if l.trim() == line {
                        shown.push_str(&fs::read_to_string(&include).unwrap_or_default());
                    } else {
                        shown.push_str(l);
                    }
                    shown.push('\n');
                }
                Output {
                    code: Some(0),
                    stdout: shown,
                    stderr: String::new(),
                }
            })
    };
    let samba = Samba::new(&runner, main_in(dir.path()), include_in(dir.path()));
    let applied = samba.enable(false).unwrap();
    assert!(applied.warning.unwrap().contains("restart Samba"));
    let applied = samba
        .add_share(&allowed("/srv/photos"), &photos(), false)
        .unwrap();
    assert!(applied.warning.is_some());
    assert!(samba.shares().unwrap().iter().any(|s| s.name == "Photos"));
}

#[test]
fn the_version_decides_what_is_allowed() {
    // a major that is not tested: nothing, not even reading
    let s = setup("5.0.1");
    let e = s.samba().shares().unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unavailable);
    assert!(e.message.contains("not supported"), "{e}");
    assert_eq!(s.samba().status().support, "refused");
    assert!(
        s.samba().enable(true).is_err(),
        "confirmation does not unlock an unsupported major"
    );

    // too old
    let s = setup("4.9.5");
    assert!(s.samba().shares().is_err());

    // a newer minor of the tested major: reading yes, changing only when confirmed
    let s = setup("4.23.0");
    let samba = s.samba();
    assert_eq!(samba.status().support, "cautious");
    assert_eq!(samba.shares().unwrap().len(), 1);
    let e = samba.enable(false).unwrap_err();
    assert!(e.message.contains("--confirm"), "{e}");
    assert!(!has_include(
        &fs::read_to_string(main_in(s.dir.path())).unwrap(),
        &include_in(s.dir.path())
    ));
    samba.enable(true).unwrap();
    samba
        .add_share(&allowed("/srv/photos"), &photos(), true)
        .unwrap();

    // a version nobody could read
    let dir = tempfile::tempdir().unwrap();
    fs::write(main_in(dir.path()), SMB_CONF).unwrap();
    let runner = FakeRunner::new().on("smbd --version", 0, "something odd\n", "");
    let samba = Samba::new(&runner, main_in(dir.path()), include_in(dir.path()));
    assert_eq!(samba.status().support, "unknown");
    assert!(samba.shares().is_err());
}

#[test]
fn a_missing_samba_is_reported_clearly() {
    let dir = tempfile::tempdir().unwrap();
    let runner = FakeRunner::new();
    let samba = Samba::new(&runner, main_in(dir.path()), include_in(dir.path()));
    let e = samba.shares().unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unavailable);
    assert!(e.message.contains("not installed"));
    assert!(samba.remove_share("x", false).is_err());
    assert!(samba.enable(false).is_err());
}

#[test]
fn a_share_can_be_changed_in_place() {
    let s = setup("4.17.12");
    let samba = s.samba();
    samba.enable(false).unwrap();
    samba
        .add_share(&allowed("/srv/photos"), &photos(), false)
        .unwrap();

    let changes = ShareChanges {
        everyone: None,
        comment: Some(String::new()),
        read_only: Some(true),
        guest_ok: Some(true),
        valid_users: Some(vec!["paul".to_owned(), "@family".to_owned()]),
    };
    samba.update_share("photos", &changes, false).unwrap();
    let share = samba
        .shares()
        .unwrap()
        .into_iter()
        .find(|x| x.name == "Photos")
        .unwrap();
    assert_eq!(share.comment, None, "an empty comment removes it");
    assert!(share.read_only && share.guest_ok);
    assert_eq!(share.valid_users, vec!["paul", "@family"]);
    assert_eq!(share.path, "/srv/photos", "the folder does not change");

    // nothing else is touched, and an empty list of users means everybody
    let only_users = ShareChanges {
        valid_users: Some(vec![]),
        ..ShareChanges::default()
    };
    samba.update_share("Photos", &only_users, false).unwrap();
    let share = samba
        .shares()
        .unwrap()
        .into_iter()
        .find(|x| x.name == "Photos")
        .unwrap();
    assert!(share.valid_users.is_empty() && share.read_only && share.guest_ok);
    let text = fs::read_to_string(include_in(s.dir.path())).unwrap();
    assert!(!text.contains("valid users"), "{text}");
}

#[test]
fn only_what_feroxd_created_can_be_changed_and_only_with_acceptable_values() {
    let s = setup("4.17.12");
    let samba = s.samba();
    samba.enable(false).unwrap();
    samba
        .add_share(&allowed("/srv/photos"), &photos(), false)
        .unwrap();
    let change = ShareChanges {
        read_only: Some(true),
        ..ShareChanges::default()
    };
    assert_eq!(
        samba
            .update_share("Public", &change, false)
            .unwrap_err()
            .kind,
        ErrorKind::Conflict
    );
    assert_eq!(
        samba
            .update_share("Nothing", &change, false)
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );
    let bad_user = ShareChanges {
        valid_users: Some(vec!["a b".to_owned()]),
        ..ShareChanges::default()
    };
    assert_eq!(
        samba
            .update_share("Photos", &bad_user, false)
            .unwrap_err()
            .kind,
        ErrorKind::Invalid
    );
    let bad_comment = ShareChanges {
        comment: Some(
            "a
b"
            .to_owned(),
        ),
        ..ShareChanges::default()
    };
    assert_eq!(
        samba
            .update_share("Photos", &bad_comment, false)
            .unwrap_err()
            .kind,
        ErrorKind::Invalid
    );
    let public = samba
        .shares()
        .unwrap()
        .into_iter()
        .find(|x| x.name == "Public")
        .unwrap();
    assert!(!public.read_only, "the share of smb.conf is untouched");
}

#[test]
fn a_change_that_samba_refuses_is_rolled_back_too() {
    let s = setup("4.17.12");
    let samba = s.samba();
    samba.enable(false).unwrap();
    samba
        .add_share(&allowed("/srv/photos"), &photos(), false)
        .unwrap();
    let before = fs::read_to_string(include_in(s.dir.path())).unwrap();
    let poisoned = ShareChanges {
        comment: Some("BROKEN".to_owned()),
        ..ShareChanges::default()
    };
    let e = samba.update_share("Photos", &poisoned, false).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Failed);
    assert_eq!(
        fs::read_to_string(include_in(s.dir.path())).unwrap(),
        before
    );
}

fn only(samba: &Samba<'_>, name: &str) -> Share {
    samba
        .shares()
        .unwrap()
        .into_iter()
        .find(|s| s.name == name)
        .unwrap()
}

#[test]
fn a_new_share_is_open_to_nobody_until_somebody_is_named() {
    let s = setup("4.17.12");
    let samba = s.samba();
    samba.enable(false).unwrap();
    let nobody = NewShare {
        name: "Photos".to_owned(),
        ..NewShare::default()
    };
    samba
        .add_share(&allowed("/srv/photos"), &nobody, false)
        .unwrap();
    let share = only(&samba, "Photos");
    assert!(
        !share.available && !share.everyone && share.valid_users.is_empty(),
        "{share:?}"
    );
    let text = fs::read_to_string(include_in(s.dir.path())).unwrap();
    assert!(
        text.contains("available = no") && !text.contains("valid users"),
        "{text}"
    );
    // the other shares are not affected
    assert!(only(&samba, "Public").everyone);
}

#[test]
fn a_share_can_be_open_to_everybody() {
    let s = setup("4.17.12");
    let samba = s.samba();
    samba.enable(false).unwrap();
    let all = NewShare {
        name: "Photos".to_owned(),
        everyone: true,
        ..NewShare::default()
    };
    samba
        .add_share(&allowed("/srv/photos"), &all, false)
        .unwrap();
    let share = only(&samba, "Photos");
    assert!(share.everyone && share.available && share.valid_users.is_empty());
    let text = fs::read_to_string(include_in(s.dir.path())).unwrap();
    assert!(
        !text.contains("available") && !text.contains("valid users"),
        "{text}"
    );
}

#[test]
fn everybody_and_some_users_at_the_same_time_is_refused() {
    let s = setup("4.17.12");
    let samba = s.samba();
    samba.enable(false).unwrap();
    let both = NewShare {
        everyone: true,
        valid_users: vec!["anna".to_owned()],
        ..photos()
    };
    assert_eq!(
        samba
            .add_share(&allowed("/srv/photos"), &both, false)
            .unwrap_err()
            .kind,
        ErrorKind::Invalid
    );
    samba
        .add_share(&allowed("/srv/photos"), &photos(), false)
        .unwrap();
    let change = ShareChanges {
        everyone: Some(true),
        valid_users: Some(vec!["anna".to_owned()]),
        ..ShareChanges::default()
    };
    assert_eq!(
        samba
            .update_share("Photos", &change, false)
            .unwrap_err()
            .kind,
        ErrorKind::Invalid
    );
}

#[test]
fn the_access_of_a_share_moves_between_nobody_everybody_and_some_users() {
    let s = setup("4.17.12");
    let samba = s.samba();
    samba.enable(false).unwrap();
    samba
        .add_share(&allowed("/srv/photos"), &photos(), false)
        .unwrap();
    let share = only(&samba, "Photos");
    assert!(share.available && !share.everyone);
    assert_eq!(share.valid_users, vec!["maman", "@family"]);

    // to everybody: the users go away
    let everybody = ShareChanges {
        everyone: Some(true),
        ..ShareChanges::default()
    };
    samba.update_share("Photos", &everybody, false).unwrap();
    let share = only(&samba, "Photos");
    assert!(share.everyone && share.valid_users.is_empty());

    // to some users again
    let some = ShareChanges {
        valid_users: Some(vec!["paul".to_owned()]),
        everyone: Some(false),
        ..ShareChanges::default()
    };
    samba.update_share("Photos", &some, false).unwrap();
    let share = only(&samba, "Photos");
    assert!(!share.everyone && share.available && share.valid_users == vec!["paul"]);

    // to nobody: the share is not served
    let nobody = ShareChanges {
        valid_users: Some(vec![]),
        everyone: Some(false),
        ..ShareChanges::default()
    };
    samba.update_share("Photos", &nobody, false).unwrap();
    let share = only(&samba, "Photos");
    assert!(!share.available && !share.everyone && share.valid_users.is_empty());
    let text = fs::read_to_string(include_in(s.dir.path())).unwrap();
    assert!(
        text.contains("available = no") && !text.contains("valid users"),
        "{text}"
    );

    // naming a user alone is enough to serve it again
    let back = ShareChanges {
        valid_users: Some(vec!["maman".to_owned()]),
        ..ShareChanges::default()
    };
    samba.update_share("Photos", &back, false).unwrap();
    assert!(only(&samba, "Photos").available);
    let text = fs::read_to_string(include_in(s.dir.path())).unwrap();
    assert!(!text.contains("available"), "{text}");
}

#[test]
fn a_share_of_smb_conf_that_is_not_available_is_read_as_such() {
    let sections = parse_conf("[Old]\n\tpath = /srv/old\n\tavailable = no\n[Open]\n\tpath = /srv/open\n[Some]\n\tpath = /srv/some\n\tvalid users = anna\n").unwrap();
    let shares: Vec<Share> = sections.iter().filter_map(|s| share_of(s, false)).collect();
    assert!(!shares[0].available && !shares[0].everyone);
    assert!(shares[1].available && shares[1].everyone);
    assert!(shares[2].available && !shares[2].everyone);
}
