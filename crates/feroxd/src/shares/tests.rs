use super::*;

fn share(name: &str, access: &[(&str, Right)]) -> ShareDef {
    ShareDef {
        name: name.to_owned(),
        path: format!("/srv/{}", name.to_lowercase()),
        description: String::new(),
        services: vec!["smb".to_owned()],
        guest: false,
        access: access.iter().map(|(w, r)| ((*w).to_owned(), *r)).collect(),
        // the recycle bin has its own test
        recycle: false,
        smb_encrypt: false,
        time_machine: false,
        nfs_clients: std::collections::BTreeMap::new(),
        nfs_squash: crate::nfs::Squash::Root,
        webdav_port: None,
        enabled: true,
        quota: None,
    }
}

fn params(section: &Section) -> Vec<(String, String)> {
    section.params.clone()
}

fn p(k: &str, v: &str) -> (String, String) {
    (k.to_owned(), v.to_owned())
}

#[test]
fn the_file_is_read_with_its_rights() {
    let shares = parse(
        "[share.Photos]\npath = \"/srv/photos\"\nservices = [\"smb\"]\n[share.Photos.access]\nanna = \"rw\"\n\"@family\" = \"r\"\n\"*\" = \"r\"\n",
    )
    .unwrap();
    assert_eq!(shares.len(), 1);
    let photos = &shares[0];
    assert_eq!(photos.name, "Photos");
    assert_eq!(photos.access.get("anna"), Some(&Right::Write));
    assert_eq!(photos.right_of("anna", &[]), Some(Right::Write));
    assert_eq!(
        photos.right_of("bob", &["family".to_owned()]),
        Some(Right::Read)
    );
    assert_eq!(
        photos.right_of("bob", &[]),
        Some(Right::Read),
        "everybody may read"
    );
    let nobody = parse("[share.Box]\npath = \"/srv/box\"\n").unwrap();
    assert_eq!(nobody[0].right_of("anna", &[]), None);
    assert_eq!(
        nobody[0].services,
        vec!["smb"],
        "Samba unless said otherwise"
    );
}

#[test]
fn the_groups_of_a_user_are_read_from_the_group_file() {
    let text = "root:x:0:\nfamille:x:60600:anna,bob\nanna:x:60514:\nkids:x:60601:bob\n";
    assert_eq!(groups_of(text, "anna"), vec!["famille", "anna"]);
    assert_eq!(groups_of(text, "bob"), vec!["famille", "kids"]);
    assert!(groups_of(text, "zoe").is_empty());
}

#[test]
fn what_is_wrong_in_the_file_is_said() {
    for (text, why) in [
        ("[share.Photos]\n", "path"),
        ("[share.Photos]\npath = \"srv\"\n", "absolute"),
        (
            "[share.Photos]\npath = \"/srv\"\nservices = [\"gopher\"]\n",
            "gopher",
        ),
        (
            "[share.Photos]\npath = \"/srv\"\n[share.Photos.access]\nanna = \"x\"\n",
            "unknown variant",
        ),
        (
            "[share.Photos]\npath = \"/srv\"\n[share.Photos.access]\n\"a b\" = \"r\"\n",
            "not a user",
        ),
        ("[share.global]\npath = \"/srv\"\n", "Samba keeps"),
        (
            "[share.photos]\npath = \"/a\"\n[share.Photos]\npath = \"/b\"\n",
            "two shares",
        ),
        ("share = 3\n", "invalid type"),
    ] {
        let e = parse(text).unwrap_err();
        assert!(e.contains(why), "{text:?}: {e}");
    }
}

#[test]
fn rights_become_samba_lists() {
    // only named people: they are the valid users; who may only read is in the read list
    let s = samba_section(&share(
        "A",
        &[("anna", Right::Write), ("@family", Right::Read)],
    ));
    assert_eq!(
        params(&s),
        vec![
            p("path", "/srv/a"),
            p("valid users", "@family anna"),
            p("read only", "no"),
            p("read list", "@family"),
            // anna may be in the family: the write list has the last word, as she has rw
            p("write list", "anna"),
            p("guest ok", "no")
        ]
    );
    // everybody reads, some write
    let s = samba_section(&share("B", &[("*", Right::Read), ("anna", Right::Write)]));
    assert_eq!(
        params(&s),
        vec![
            p("path", "/srv/b"),
            p("read only", "yes"),
            p("write list", "anna"),
            p("guest ok", "no")
        ]
    );
    // everybody writes
    let s = samba_section(&share("C", &[("*", Right::Write)]));
    assert_eq!(
        params(&s),
        vec![
            p("path", "/srv/c"),
            p("read only", "no"),
            p("guest ok", "no")
        ]
    );
    // only readers
    let s = samba_section(&share("D", &[("bob", Right::Read)]));
    assert!(params(&s).contains(&p("read only", "yes")));
    // nobody: not served at all (an empty `valid users` would mean everybody)
    let s = samba_section(&share("E", &[]));
    assert!(params(&s).contains(&p("available", "no")));
    assert!(!params(&s).iter().any(|(k, _)| k == "valid users"));
}

#[test]
fn the_shares_made_before_are_imported_with_their_access() {
    let sections = crate::samba::parse_conf(
        "[Photos]\n\tpath = /srv/photos\n\tcomment = Family\n\tread only = no\n\tvalid users = anna @family\n[Public]\n\tpath = /srv/public\n\tread only = yes\n[Closed]\n\tpath = /srv/closed\n\tavailable = no\n",
    )
    .unwrap();
    let shares = import_from_samba(&sections);
    assert_eq!(shares.len(), 3);
    assert_eq!(shares[0].description, "Family");
    assert_eq!(shares[0].access.get("@family"), Some(&Right::Write));
    assert_eq!(shares[1].access.get("*"), Some(&Right::Read));
    assert!(shares[2].access.is_empty());
    check_all(&shares).unwrap();
}

#[test]
fn the_file_keeps_what_was_written_by_hand_and_is_read_again_only_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shares.toml");
    std::fs::write(
        &path,
        "# my notes\n[share.Photos]\npath = \"/srv/photos\" # the family\n",
    )
    .unwrap();
    let file = ShareFile::new(&path);
    let mut shares = file.all().unwrap();
    shares[0].access.insert("anna".to_owned(), Right::Write);
    shares.push(share("Music", &[("*", Right::Read)]));
    file.save(&shares).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("# my notes") && text.contains("# the family"),
        "{text}"
    );
    shares.sort_by(|a, b| a.name.cmp(&b.name));
    assert_eq!(parse(&text).unwrap(), shares);
    assert_eq!(file.all().unwrap(), shares);

    // a change by hand is not seen until a reload
    std::fs::write(&path, "[share.Other]\npath = \"/srv/other\"\n").unwrap();
    assert_eq!(file.all().unwrap().len(), 2, "still the old list");
    assert_eq!(file.reload().unwrap()[0].name, "Other");
    // a broken file is refused and what was in memory stays
    std::fs::write(&path, "[share.Other\n").unwrap();
    assert!(file.reload().is_err());
    assert_eq!(file.all().unwrap()[0].name, "Other");
}

#[test]
fn a_new_file_starts_with_an_explanation() {
    let dir = tempfile::tempdir().unwrap();
    let file = ShareFile::new(dir.path().join("shares.toml"));
    assert!(file.all().unwrap().is_empty());
    file.save(&[share("Photos", &[("anna", Right::Read)])])
        .unwrap();
    let text = std::fs::read_to_string(file.path()).unwrap();
    assert!(text.starts_with("# The shares of Feroxd"), "{text}");
    assert!(
        text.contains("[share.Photos]") && text.contains("[share.Photos.access]"),
        "{text}"
    );
    assert!(file.save(&[share("bad/name", &[])]).is_err());
}

// ----------------------------------------------------------------------------------------------- the manager

use crate::samba::Samba;
use crate::samba::testing::{SMB_CONF, include_in, main_in, samba_runner};

struct Bench {
    dir: tempfile::TempDir,
    runner: feroxd_sys::exec::fake::FakeRunner,
}

impl Bench {
    fn new(prepared: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let include = include_in(dir.path());
        let main = if prepared {
            SMB_CONF.replace(
                "[global]\n",
                &format!("[global]\n\tinclude = {}\n", include.display()),
            )
        } else {
            SMB_CONF.to_owned()
        };
        std::fs::write(main_in(dir.path()), main).unwrap();
        if prepared {
            std::fs::write(&include, "").unwrap();
        }
        let runner = samba_runner(dir.path(), "4.17.12");
        Self { dir, runner }
    }

    fn samba(&self) -> Samba<'_> {
        Samba::new(
            &self.runner,
            main_in(self.dir.path()),
            include_in(self.dir.path()),
        )
    }

    fn file(&self) -> ShareFile {
        ShareFile::new(self.dir.path().join("shares.toml"))
    }

    fn include(&self) -> String {
        std::fs::read_to_string(include_in(self.dir.path())).unwrap_or_default()
    }
}

fn allow_all(path: &str) -> Result<String, String> {
    if path.starts_with("/etc") {
        Err("the running system".to_owned())
    } else {
        Ok(path.to_owned())
    }
}

#[test]
fn a_change_writes_the_file_and_the_configuration_of_samba() {
    let bench = Bench::new(true);
    let (file, samba) = (bench.file(), bench.samba());
    let manager = Manager::new(&file, &samba, &allow_all);
    let outcome = manager
        .change(false, |list| {
            list.push(share(
                "Photos",
                &[("anna", Right::Write), ("*", Right::Read)],
            ));
            Ok(())
        })
        .unwrap();
    assert!(outcome.warnings.is_empty(), "{outcome:?}");
    assert!(
        bench.include().contains("[Photos]") && bench.include().contains("write list = anna"),
        "{}",
        bench.include()
    );
    assert_eq!(file.reload().unwrap()[0].name, "Photos");
    // a share of the same name as one written by hand in smb.conf is refused, and nothing is written
    let err = manager
        .change(false, |list| {
            list.push(share("public", &[]));
            Ok(())
        })
        .unwrap_err();
    assert!(err.message.contains("already defined"), "{err}");
    assert_eq!(file.reload().unwrap().len(), 1);
}

#[test]
fn a_folder_the_guard_refuses_is_not_served_but_said() {
    let bench = Bench::new(true);
    let (file, samba) = (bench.file(), bench.samba());
    let manager = Manager::new(&file, &samba, &allow_all);
    let mut bad = share("Config", &[("*", Right::Read)]);
    bad.path = "/etc".to_owned();
    let outcome = manager.apply(&[bad, share("Ok", &[])], false).unwrap();
    assert_eq!(outcome.warnings.len(), 1, "{outcome:?}");
    assert!(outcome.warnings[0].contains("running system"));
    assert!(!bench.include().contains("[Config]") && bench.include().contains("[Ok]"));
}

#[test]
fn without_samba_ready_the_shares_are_kept_for_later() {
    let bench = Bench::new(false);
    let (file, samba) = (bench.file(), bench.samba());
    let manager = Manager::new(&file, &samba, &allow_all);
    let outcome = manager
        .change(false, |list| {
            list.push(share("Photos", &[]));
            Ok(())
        })
        .unwrap();
    assert!(outcome.warnings[0].contains("not prepared"), "{outcome:?}");
    assert_eq!(file.reload().unwrap().len(), 1, "kept in the file");
}

#[test]
fn the_shares_made_before_are_imported_once() {
    let bench = Bench::new(true);
    std::fs::write(
        include_in(bench.dir.path()),
        "[Old]\n\tpath = /srv/old\n\tread only = no\n\tvalid users = anna\n",
    )
    .unwrap();
    let (file, samba) = (bench.file(), bench.samba());
    let manager = Manager::new(&file, &samba, &allow_all);
    assert_eq!(manager.import_if_new().unwrap(), 1);
    assert_eq!(
        file.all().unwrap()[0].access.get("anna"),
        Some(&Right::Write)
    );
    assert_eq!(
        manager.import_if_new().unwrap(),
        0,
        "only when there is no file yet"
    );
    // applying the file again writes the same share, in the form Feroxd writes now
    manager.apply_file(false).unwrap();
    assert!(bench.include().contains("[Old]"));
}

#[test]
fn in_a_prepared_folder_samba_works_as_the_group_of_the_shares() {
    let s = samba_section_in(&share("A", &[("anna", Right::Write)]), true, false, false);
    for (k, v) in [
        ("force group", "feroxd"),
        ("create mask", "0664"),
        ("directory mask", "2775"),
    ] {
        assert!(params(&s).contains(&p(k, v)), "{k}");
    }
    assert!(
        !params(&samba_section(&share("A", &[])))
            .iter()
            .any(|(k, _)| k == "force group")
    );
    assert!(!folder_prepared("/nonexistent/folder"));
}

#[test]
fn preparing_a_folder_makes_the_group_then_gives_it_the_folder() {
    let runner = feroxd_sys::exec::fake::FakeRunner::new()
        .on("groupadd", 0, "", "")
        .on("chgrp", 0, "", "")
        .on("chmod", 0, "", "")
        .on("find", 0, "", "");
    prepare_folder(&runner, "/srv/photos", &|_| {}).unwrap();
    let calls = runner.calls();
    assert!(
        calls.contains(&"chgrp -R feroxd -- /srv/photos".to_owned()),
        "{calls:?}"
    );
    assert!(calls.contains(&"chmod -R g+rwX -- /srv/photos".to_owned()));
    assert!(
        calls
            .iter()
            .any(|c| c.starts_with("find /srv/photos -type d -exec chmod g+s"))
    );
    let failing = feroxd_sys::exec::fake::FakeRunner::new()
        .on("groupadd", 0, "", "")
        .on("chgrp", 1, "", "no\n");
    assert!(prepare_folder(&failing, "/srv/photos", &|_| {}).is_err());
}

#[test]
fn the_recycle_bin_is_samba_s_own_and_needs_its_module() {
    let with_bin = ShareDef {
        recycle: true,
        smb_encrypt: false,
        time_machine: false,
        nfs_clients: std::collections::BTreeMap::new(),
        nfs_squash: crate::nfs::Squash::Root,
        ..share("Docs", &[("anna", Right::Write)])
    };
    // without the module: served, without a bin, and said
    let bench = Bench::new(true);
    let (file, samba) = (bench.file(), bench.samba());
    let outcome = Manager::new(&file, &samba, &allow_all)
        .change(false, |list| {
            list.push(with_bin.clone());
            Ok(())
        })
        .unwrap();
    assert!(
        outcome
            .warnings
            .iter()
            .any(|w| w.contains("samba-vfs-modules")),
        "{outcome:?}"
    );
    assert!(
        bench.include().contains("[Docs]") && !bench.include().contains("recycle"),
        "{}",
        bench.include()
    );
    // with it: each account its bin, kept as the folders were, hidden
    let s = samba_section_in(&with_bin, true, true, false);
    let p = params(&s);
    let get = |k: &str| p.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone());
    assert_eq!(get("vfs objects").as_deref(), Some("recycle"));
    assert_eq!(get("recycle:repository").as_deref(), Some(".recycle/%U"));
    assert_eq!(get("recycle:keeptree").as_deref(), Some("yes"));
    assert_eq!(get("hide files").as_deref(), Some("/.recycle/"));
    // a share without a bin keeps none, module or not
    assert!(
        params(&samba_section_in(
            &share("Tmp", &[("anna", Right::Write)]),
            true,
            true,
            false
        ))
        .iter()
        .all(|(k, _)| !k.starts_with("recycle"))
    );
    // the file says `recycle = false` only when it is off
    let bench = Bench::new(true);
    let file = bench.file();
    file.save(&[with_bin.clone(), share("Tmp", &[("anna", Right::Read)])])
        .unwrap();
    let text = std::fs::read_to_string(bench.dir.path().join("shares.toml")).unwrap();
    assert_eq!(text.matches("recycle = false").count(), 1, "{text}");
    let back = file.reload().unwrap();
    assert!(back.iter().find(|s| s.name == "Docs").unwrap().recycle);
    assert!(!back.iter().find(|s| s.name == "Tmp").unwrap().recycle);
}

#[test]
fn smb3_signing_and_encryption_are_written_and_a_guest_share_is_spared() {
    let mut photos = share("Photos", &[("anna", Right::Write)]);
    photos.smb_encrypt = true;
    let section = samba_section_in(&photos, false, false, false);
    assert_eq!(section.get("server smb encrypt"), Some("required"));
    photos.guest = true;
    let section = samba_section_in(&photos, false, false, false);
    assert_eq!(
        section.get("server smb encrypt"),
        None,
        "a guest has no key"
    );
    let on = SmbSettings { signing: true };
    let g = samba_globals(on, false, false);
    assert!(g.contains(&("server min protocol".to_owned(), "SMB3".to_owned())));
    assert!(g.contains(&("server signing".to_owned(), "mandatory".to_owned())));
    let g = samba_globals(on, true, false);
    assert!(
        g.contains(&("server signing".to_owned(), "auto".to_owned())),
        "a guest share is served"
    );
    let g = samba_globals(SmbSettings { signing: false }, false, false);
    assert!(
        g.contains(&("server min protocol".to_owned(), "SMB3".to_owned())),
        "SMB 3 always"
    );
    assert!(g.contains(&("server signing".to_owned(), "auto".to_owned())));
}

#[test]
fn the_settings_of_samba_are_kept_beside_the_shares() {
    let dir = tempfile::tempdir().unwrap();
    let file = ShareFile::new(dir.path().join("shares.toml"));
    assert_eq!(file.smb().unwrap(), SmbSettings::default());
    file.save(&[share("Photos", &[("anna", Right::Write)])])
        .unwrap();
    file.set_smb(SmbSettings { signing: false }).unwrap();
    assert_eq!(file.smb().unwrap(), SmbSettings { signing: false });
    // a change of the shares keeps [smb], and [smb] keeps the shares
    file.save(&[share("Photos", &[("anna", Right::Read)])])
        .unwrap();
    assert_eq!(file.smb().unwrap(), SmbSettings { signing: false });
    assert_eq!(file.reload().unwrap().len(), 1);
    let text = std::fs::read_to_string(dir.path().join("shares.toml")).unwrap();
    assert!(
        text.contains("[smb]") && text.contains("signing = false"),
        "{text}"
    );
    file.set_smb(SmbSettings::default()).unwrap();
    let text = std::fs::read_to_string(dir.path().join("shares.toml")).unwrap();
    assert!(
        !text.lines().any(|l| l.trim() == "[smb]"),
        "the default is not written: {text}"
    );
}

#[test]
fn the_administrator_and_the_users_with_every_permission_open_every_share() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), "bind = \"0.0.0.0:80\"\n").unwrap();
    std::fs::write(
        dir.path().join("users.toml"),
        "[users.boss]\npermissions = [\"*\"]\n[users.ann]\npermissions = [\"files.browse\"]\n",
    )
    .unwrap();
    let file = ShareFile::new(dir.path().join("shares.toml"));
    let passwd = "admin:x:995:100::/:/usr/sbin/nologin\nboss:x:1001:1001::/:/bin/false\nann:x:1002:1002::/:/bin/false\n";
    assert_eq!(file.superusers_among(passwd), ["admin", "boss"]);
    // an account the machine does not have cannot be let in
    assert_eq!(
        file.superusers_among("boss:x:1001:1::/:/bin/false\n"),
        ["boss"]
    );
    // the administrator turned off
    std::fs::write(dir.path().join("config.toml"), "admin_enabled = false\n").unwrap();
    assert_eq!(file.superusers_among(passwd), ["boss"]);

    let mut open = share("S", &[("ann", Right::Read)]);
    open.let_in(&["boss".to_owned()]);
    assert_eq!(open.right_of("boss", &[]), Some(Right::Write));
    assert_eq!(open.right_of("ann", &[]), Some(Right::Read));
    // a share nobody may use stays closed
    let mut closed = share("C", &[]);
    closed.let_in(&["boss".to_owned()]);
    assert!(closed.access.is_empty());
}

#[test]
fn a_share_open_to_visitors_is_read_only_for_them_and_the_list_names_who_writes() {
    let mut s = share("V", &[("ann", Right::Write), ("bob", Right::Read)]);
    s.guest = true;
    let text = samba_section(&s)
        .params
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!text.contains("valid users"), "{text}");
    assert!(
        text.contains("read only=yes") && text.contains("write list=ann"),
        "{text}"
    );
}

#[test]
fn a_webdav_port_is_checked_and_kept_in_the_file() {
    let mut a = share("Photos", &[]);
    a.services = vec!["webdav".to_owned()];
    a.webdav_port = Some(8443);
    assert_eq!(a.own_webdav_port(), Some(8443));
    // a port without WebDAV serves nothing
    a.services = vec!["smb".to_owned()];
    assert_eq!(a.own_webdav_port(), None);
    a.services = vec!["webdav".to_owned()];
    assert!(check(&a).is_ok());
    a.webdav_port = Some(0);
    assert!(check(&a).is_err());
    // two shares cannot be on the same port
    let mut b = share("Music", &[]);
    b.webdav_port = Some(8443);
    a.webdav_port = Some(8443);
    assert!(check_all(&[a.clone(), b]).unwrap_err().contains("8443"));
    let parsed = parse(
        "[share.Photos]\npath = \"/srv/photos\"\nservices = [\"webdav\"]\nwebdav_port = 9000\n",
    )
    .unwrap();
    assert_eq!(parsed[0].webdav_port, Some(9000));
}

#[test]
fn the_folder_of_a_share_is_made_in_its_volume() {
    let dir = std::env::temp_dir().join(format!("feroxd-volfolder-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("data1")).unwrap();
    let path = volume_folder(&dir, "data1", "Main").unwrap();
    assert_eq!(path, format!("{}/data1/Main", dir.display()));
    assert!(dir.join("data1/Main").is_dir());
    // again: the folder is kept as it is
    assert_eq!(volume_folder(&dir, "data1", "Main").unwrap(), path);
    assert!(volume_folder(&dir, "absent", "Main").is_err());
    assert!(volume_folder(&dir, "data1", "..").is_err());
    assert!(volume_folder(&dir, "data1", "a/b").is_err());
    assert!(volume_folder(&dir, "../data1", "Main").is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_disabled_share_is_kept_but_served_by_nobody() {
    let bench = Bench::new(true);
    let (file, samba) = (bench.file(), bench.samba());
    let manager = Manager::new(&file, &samba, &allow_all);
    manager
        .change(false, |list| {
            let mut a = share("Photos", &[("anna", Right::Write)]);
            a.services = vec!["smb".to_owned(), "webdav".to_owned()];
            list.push(a);
            Ok(())
        })
        .unwrap();
    assert!(bench.include().contains("[Photos]"));
    manager
        .change(false, |list| {
            list[0].enabled = false;
            Ok(())
        })
        .unwrap();
    assert!(!bench.include().contains("[Photos]"), "{}", bench.include());
    let kept = file.reload().unwrap();
    assert_eq!(kept.len(), 1);
    assert!(!kept[0].enabled && !kept[0].served_by("smb") && !kept[0].served_by("webdav"));
    let written = |text: &str| text.lines().any(|l| l.trim() == "enabled = false");
    assert!(written(&std::fs::read_to_string(file.path()).unwrap()));
    manager
        .change(false, |list| {
            list[0].enabled = true;
            Ok(())
        })
        .unwrap();
    assert!(bench.include().contains("[Photos]"));
    assert!(!written(&std::fs::read_to_string(file.path()).unwrap()));
}

#[test]
fn a_size_that_cannot_be_given_refuses_the_change_and_writes_nothing() {
    let bench = Bench::new(true);
    let (file, samba) = (bench.file(), bench.samba());
    let manager = Manager::new(&file, &samba, &allow_all);
    let err = manager
        .change(false, |list| {
            let mut a = share("Photos", &[("anna", Right::Write)]);
            a.quota = Some(1 << 30);
            list.push(a);
            Ok(())
        })
        .unwrap_err();
    assert!(err.message.contains("Photos"), "{err}");
    assert!(file.reload().unwrap().is_empty());
    assert!(!bench.include().contains("[Photos]"));
}

#[test]
fn the_size_of_a_share_is_written_as_a_short_text_and_read_back() {
    let parsed = parse("[share.Photos]\npath = \"/srv/photos\"\nquota = \"100G\"\n").unwrap();
    assert_eq!(parsed[0].quota, Some(100 << 30));
    let parsed = parse("[share.Photos]\npath = \"/srv/photos\"\nquota = 1048576\n").unwrap();
    assert_eq!(parsed[0].quota, Some(1 << 20));
    assert!(parse("[share.Photos]\npath = \"/srv/photos\"\nquota = \"lots\"\n").is_err());
    let bench = Bench::new(true);
    let file = bench.file();
    let mut a = share("Photos", &[]);
    a.quota = Some(500 << 20);
    file.save(&[a]).unwrap();
    let text = std::fs::read_to_string(file.path()).unwrap();
    assert!(
        text.lines().any(|l| l.trim() == "quota = \"500M\""),
        "{text}"
    );
    assert_eq!(file.reload().unwrap()[0].quota, Some(500 << 20));
}

#[test]
fn time_machine_loads_the_apple_extensions_on_every_share_and_spares_its_bin() {
    let mut backups = share("Backups", &[("anna", Right::Write)]);
    backups.time_machine = true;
    backups.recycle = true;
    backups.quota = Some(500 << 30);
    let s = samba_section_in(&backups, false, true, true);
    assert_eq!(
        s.get("vfs objects"),
        Some("catia fruit streams_xattr"),
        "no bin: Time Machine deletes all the time"
    );
    assert_eq!(s.get("fruit:time machine"), Some("yes"));
    assert_eq!(s.get("fruit:time machine max size"), Some("500G"));
    // the other shares get the extensions too, with their bin
    let mut docs = share("Docs", &[("anna", Right::Write)]);
    docs.recycle = true;
    let s = samba_section_in(&docs, false, true, true);
    assert_eq!(
        s.get("vfs objects"),
        Some("catia fruit streams_xattr recycle")
    );
    assert_eq!(s.get("fruit:time machine"), None);
    // without the modules: nothing of Apple
    let s = samba_section_in(&backups, false, true, false);
    assert_eq!(s.get("vfs objects"), Some("recycle"));
    assert_eq!(s.get("fruit:time machine"), None);
    let g = samba_globals(SmbSettings { signing: true }, false, true);
    assert!(g.contains(&("fruit:metadata".to_owned(), "stream".to_owned())));
    assert!(
        !samba_globals(SmbSettings { signing: true }, false, false)
            .iter()
            .any(|(k, _)| k.starts_with("fruit:"))
    );
    // the file says it only when it is on
    let bench = Bench::new(true);
    let file = bench.file();
    file.save(&[backups, docs]).unwrap();
    let text = std::fs::read_to_string(bench.dir.path().join("shares.toml")).unwrap();
    assert_eq!(text.matches("time_machine = true").count(), 1, "{text}");
    assert!(
        file.reload()
            .unwrap()
            .iter()
            .find(|s| s.name == "Backups")
            .unwrap()
            .time_machine
    );
}

#[test]
fn the_folder_of_a_share_can_be_renamed_inside_its_volume_only() {
    let dir = tempfile::tempdir().unwrap();
    let volumes = dir.path();
    std::fs::create_dir_all(volumes.join("data/Photos/inner")).unwrap();
    std::fs::create_dir_all(volumes.join("data/Taken")).unwrap();
    let share = |name: &str, path: &std::path::Path| {
        let mut s: ShareDef = toml::from_str("path = \"/x\"").unwrap();
        s.name = name.into();
        s.path = path.display().to_string();
        s
    };
    let photos = share("Photos", &volumes.join("data/Photos"));
    let inner = share("Inner", &volumes.join("data/Photos/inner"));
    let rename = |list: &[ShareDef], to: &str| rename_folder(volumes, list, "photos", to);
    let alone = std::slice::from_ref(&photos);
    assert!(rename(&[photos.clone(), inner], "Pictures").is_err());
    assert!(rename(alone, "Taken").is_err());
    assert!(rename(alone, "a/b").is_err());
    assert!(rename(alone, "..").is_err());
    assert!(rename(&[share("Photos", &volumes.join("data"))], "other").is_err());
    assert_eq!(rename(alone, "Photos").unwrap(), None);
    let (_, new) = rename(alone, "Pictures").unwrap().unwrap();
    assert_eq!(new, volumes.join("data/Pictures"));
    assert!(new.join("inner").is_dir() && !volumes.join("data/Photos").exists());
}

#[test]
fn a_name_a_description_or_a_path_cannot_break_a_line_of_a_file() {
    assert!(check_name("..").is_err() && check_name(".hidden").is_err());
    assert!(check_name("Photos 2024.old").is_ok());
    let mut s = share("Photos", &[]);
    s.description = "Photos \\".to_owned();
    assert!(check(&s).is_err(), "a line that goes on in the next one");
    s.description = "two\rlines".to_owned();
    assert!(check(&s).is_err());
    s.description = "Photos of the family".to_owned();
    assert!(check(&s).is_ok());
    s.path = "/srv/photos\\".to_owned();
    assert!(check(&s).is_err());
}
