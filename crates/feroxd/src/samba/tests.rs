#![allow(clippy::unwrap_used)]

use super::testing::{SMB_CONF, include_in, main_in, samba_runner};
use super::*;
use feroxd_sys::exec::fake::FakeRunner;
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
    // before any section: global (the file of Feroxd is included inside [global])
    let g = parse_conf("server min protocol = SMB3\n[Photos]\npath = /x\n").unwrap();
    assert_eq!(g[0].name, "global");
    assert_eq!(g[0].get("server min protocol"), Some("SMB3"));
    assert_eq!(g[1].name, "Photos");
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
fn the_managed_file_is_written_and_read_back_identically() {
    let section = photos_section();
    let text = render(&[], std::slice::from_ref(&section));
    assert!(text.starts_with("# Shares managed by Feroxd"));
    assert!(text.contains("[Photos]\n\tpath = /srv/photos\n"));
    assert!(text.contains("\tvalid users = maman @family\n"));
    assert_eq!(parse_conf(&text).unwrap(), vec![section]);
    assert_eq!(parse_conf(&render(&[], &[])).unwrap(), Vec::new());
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
        .apply_generated(&[], &[photos_section()], true)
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
    assert!(samba.apply_generated(&[], &[], false).is_err());
    assert!(samba.enable(false).is_err());
}

#[test]
fn a_share_of_smb_conf_that_is_not_available_is_read_as_such() {
    let sections = parse_conf("[Old]\n\tpath = /srv/old\n\tavailable = no\n[Open]\n\tpath = /srv/open\n[Some]\n\tpath = /srv/some\n\tvalid users = anna\n").unwrap();
    let shares: Vec<Share> = sections.iter().filter_map(|s| share_of(s, false)).collect();
    assert!(!shares[0].available && !shares[0].everyone);
    assert!(shares[1].available && shares[1].everyone);
    assert!(shares[2].available && !shares[2].everyone);
}

// -------------------------------------------------------------------------------------- the generated file

fn photos_section() -> Section {
    Section {
        name: "Photos".to_owned(),
        params: vec![
            ("path".to_owned(), "/srv/photos".to_owned()),
            ("valid users".to_owned(), "maman @family".to_owned()),
        ],
    }
}

#[test]
fn the_generated_file_is_written_checked_and_put_back_when_samba_refuses_it() {
    let s = setup("4.17.12");
    let samba = s.samba();
    let e = samba
        .apply_generated(&[], &[photos_section()], false)
        .unwrap_err();
    assert!(
        e.message.contains("feroxd samba enable"),
        "not prepared yet: {e}"
    );
    samba.enable(false).unwrap();
    samba
        .apply_generated(&[], &[photos_section()], false)
        .unwrap();
    let names: Vec<String> = samba
        .shares()
        .unwrap()
        .into_iter()
        .map(|x| x.name)
        .collect();
    assert_eq!(
        names,
        ["Photos", "Public"],
        "the include line is at the end of [global]"
    );
    let foreign: Vec<String> = samba
        .foreign_shares()
        .unwrap()
        .into_iter()
        .map(|x| x.name)
        .collect();
    assert_eq!(foreign, ["Public"]);
    // Samba refuses: the file goes back to what it was
    let mut broken = photos_section();
    broken.params.push(("BROKEN".to_owned(), "yes".to_owned()));
    assert!(samba.apply_generated(&[], &[broken], false).is_err());
    let text = fs::read_to_string(include_in(s.dir.path())).unwrap();
    assert!(
        !text.contains("BROKEN") && text.contains("[Photos]"),
        "{text}"
    );
    // nothing to do: nothing is written and Samba is not told again
    let reloads = || {
        s.runner
            .calls()
            .iter()
            .filter(|c| c.starts_with("smbcontrol"))
            .count()
    };
    let before = reloads();
    samba
        .apply_generated(&[], &[photos_section()], false)
        .unwrap();
    assert_eq!(reloads(), before);
    // the name of a share of smb.conf is refused
    let mut clash = photos_section();
    clash.name = "public".to_owned();
    let e = samba.apply_generated(&[], &[clash], false).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Conflict);
}

#[test]
fn a_samba_that_is_not_reloaded_is_said_but_the_file_stays() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(main_in(dir.path()), SMB_CONF).unwrap();
    let runner = super::testing::samba_runner_reloading(dir.path(), "4.17.12", false);
    let samba = Samba::new(&runner, main_in(dir.path()), include_in(dir.path()));
    let _ = samba.enable(false);
    let applied = samba
        .apply_generated(&[], &[photos_section()], false)
        .unwrap();
    assert!(applied.warning.unwrap().contains("restart Samba"));
    assert!(
        fs::read_to_string(include_in(dir.path()))
            .unwrap()
            .contains("[Photos]")
    );
}
