#![allow(clippy::unwrap_used)]

use super::testing::{Fake, fake, group, passwd, samba_db};
use super::*;
use crate::samba::Samba;
use crate::samba::testing::{include_in, main_in, samba_runner};

fn samba_of(f: &Fake) -> Samba<'_> {
    Samba::new(&f.runner, main_in(f.dir.path()), include_in(f.dir.path()))
}

fn accounts<'a>(f: &'a Fake, samba: &'a Samba<'a>) -> Accounts<'a> {
    Accounts::new(
        &f.runner,
        samba,
        &f.web,
        passwd(f.dir.path()),
        group(f.dir.path()),
    )
}

fn text(path: &std::path::Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

const PW: &str = "a good password";

#[test]
fn nothing_is_listed_at_first_and_the_system_accounts_never_are() {
    let f = fake("4.17.12");
    let samba = samba_of(&f);
    let o = accounts(&f, &samba).overview().unwrap();
    assert!(o.users.is_empty() && o.groups.is_empty(), "{o:?}");
}

#[test]
fn a_user_gets_a_linux_account_that_cannot_log_in_and_a_samba_password() {
    let f = fake("4.17.12");
    let samba = samba_of(&f);
    let acc = accounts(&f, &samba);
    acc.add_user("anna", PW, &[], false).unwrap();

    let passwd_text = text(&passwd(f.dir.path()));
    let line = passwd_text
        .lines()
        .find(|l| l.starts_with("anna:"))
        .unwrap();
    assert!(
        line.starts_with("anna:x:60514:60514:Feroxd:") && line.ends_with("nologin"),
        "{line}"
    );
    assert!(
        text(&group(f.dir.path()))
            .lines()
            .any(|l| l.starts_with("anna:x:60514:"))
    );
    assert!(text(&samba_db(f.dir.path())).lines().any(|l| l == "anna"));

    let o = acc.overview().unwrap();
    assert_eq!(o.users.len(), 1);
    assert_eq!(
        (o.users[0].name.as_str(), o.users[0].uid, o.users[0].samba),
        ("anna", 60514, Some(true))
    );
    assert!(
        o.groups.is_empty(),
        "the private group of a user is not a group to manage"
    );
}

#[test]
fn the_password_goes_to_the_standard_input_and_never_to_the_arguments() {
    let f = fake("4.17.12");
    let samba = samba_of(&f);
    accounts(&f, &samba)
        .add_user("anna", PW, &[], false)
        .unwrap();
    assert!(
        f.runner.calls().iter().all(|c| !c.contains(PW)),
        "{:?}",
        f.runner.calls()
    );
    let inputs = f.runner.inputs();
    assert_eq!(inputs.len(), 2, "{inputs:?}");
    assert!(inputs[0].0.starts_with("smbpasswd -a -s anna"));
    assert_eq!(inputs[0].1, format!("{PW}\n{PW}\n"));
    // the same password for SFTP, on the standard input too
    assert!(inputs[1].0.starts_with("chpasswd"));
    assert_eq!(inputs[1].1, format!("anna:{PW}\n"));
}

#[test]
fn numbers_are_taken_in_the_range_of_feroxd_one_after_the_other() {
    let f = fake("4.17.12");
    let samba = samba_of(&f);
    let acc = accounts(&f, &samba);
    acc.add_user("anna", PW, &[], false).unwrap();
    acc.add_group("family", false).unwrap();
    acc.add_user("paul", PW, &[], false).unwrap();
    let o = acc.overview().unwrap();
    assert_eq!(
        o.users.iter().map(|u| u.uid).collect::<Vec<_>>(),
        vec![60514, 60516]
    );
    assert_eq!(o.groups[0].gid, 60515);
}

#[test]
fn names_and_passwords_are_checked_before_anything_happens() {
    let f = fake("4.17.12");
    let samba = samba_of(&f);
    let acc = accounts(&f, &samba);
    let too_long = "a".repeat(33);
    for bad in [
        "", "Anna", "a b", "1abc", "-abc", "a.b", "a/b", "a:b", &too_long,
    ] {
        assert_eq!(
            acc.add_user(bad, PW, &[], false).unwrap_err().kind,
            ErrorKind::Invalid,
            "{bad:?}"
        );
    }
    assert_eq!(
        acc.add_user("anna", "tiny", &[], false).unwrap_err().kind,
        ErrorKind::Invalid
    );
    // a name used by the system, as a user or as a group
    for taken in ["root", "maman", "staff", "users"] {
        assert_eq!(
            acc.add_user(taken, PW, &[], false).unwrap_err().kind,
            ErrorKind::Conflict,
            "{taken}"
        );
        assert_eq!(
            acc.add_group(taken, false).unwrap_err().kind,
            ErrorKind::Conflict,
            "{taken}"
        );
    }
    assert_eq!(text(&passwd(f.dir.path())), super::testing::PASSWD);
    assert_eq!(text(&group(f.dir.path())), super::testing::GROUP);
    assert!(
        f.runner
            .calls()
            .iter()
            .all(|c| !c.starts_with("useradd") && !c.starts_with("groupadd"))
    );
}

#[test]
fn users_belong_to_groups_and_groups_list_their_members() {
    let f = fake("4.17.12");
    let samba = samba_of(&f);
    let acc = accounts(&f, &samba);
    acc.add_group("family", false).unwrap();
    acc.add_user("anna", PW, &["family".to_owned()], false)
        .unwrap();
    acc.add_user("paul", PW, &[], false).unwrap();
    acc.set_member("family", "paul", true, false).unwrap();
    acc.set_member("family", "paul", true, false).unwrap();
    let o = acc.overview().unwrap();
    assert_eq!(o.groups.len(), 1);
    assert_eq!(o.groups[0].members, vec!["anna", "paul"]);
    assert_eq!(o.users[0].groups, vec!["family"]);
    acc.set_member("family", "anna", false, false).unwrap();
    assert_eq!(acc.overview().unwrap().groups[0].members, vec!["paul"]);
    assert_eq!(
        acc.overview().unwrap().users[0].groups,
        Vec::<String>::new()
    );
}

#[test]
fn a_group_that_does_not_exist_stops_the_creation() {
    let f = fake("4.17.12");
    let samba = samba_of(&f);
    let e = accounts(&f, &samba)
        .add_user("anna", PW, &["nothing".to_owned()], false)
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::NotFound);
    assert_eq!(text(&passwd(f.dir.path())), super::testing::PASSWD);
}

#[test]
fn what_a_failed_creation_made_is_undone() {
    let f = fake("4.17.12");
    let samba = samba_of(&f);
    let acc = accounts(&f, &samba);
    // Samba refuses the password after the Linux account exists
    let e = acc.add_user("failsmb", PW, &[], false).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Failed);
    assert!(e.message.contains("nothing was created"), "{e}");
    assert_eq!(text(&passwd(f.dir.path())), super::testing::PASSWD);
    assert_eq!(text(&group(f.dir.path())), super::testing::GROUP);
    assert_eq!(text(&samba_db(f.dir.path())).trim(), "");
    // useradd itself refuses after the group exists
    assert!(acc.add_user("failadd", PW, &[], false).is_err());
    assert_eq!(text(&group(f.dir.path())), super::testing::GROUP);
    // and the next one still works with the first number
    acc.add_user("anna", PW, &[], false).unwrap();
    assert_eq!(acc.overview().unwrap().users[0].uid, 60514);
}

#[test]
fn the_password_of_a_user_can_be_changed_but_not_the_one_of_a_system_user() {
    let f = fake("4.17.12");
    let samba = samba_of(&f);
    let acc = accounts(&f, &samba);
    acc.add_user("anna", PW, &[], false).unwrap();
    acc.set_password("anna", "another password", false).unwrap();
    assert!(
        f.runner
            .inputs()
            .iter()
            .any(|(_, i)| i == "another password\nanother password\n")
    );
    assert_eq!(
        acc.set_password("anna", "tiny", false).unwrap_err().kind,
        ErrorKind::Invalid
    );
    assert_eq!(
        acc.set_password("maman", PW, false).unwrap_err().kind,
        ErrorKind::Conflict
    );
    assert_eq!(
        acc.set_password("root", PW, false).unwrap_err().kind,
        ErrorKind::Conflict
    );
    assert_eq!(
        acc.set_password("ghost", PW, false).unwrap_err().kind,
        ErrorKind::NotFound
    );
}

#[test]
fn a_user_goes_with_its_samba_password_and_its_private_group() {
    let f = fake("4.17.12");
    let samba = samba_of(&f);
    let acc = accounts(&f, &samba);
    acc.add_group("family", false).unwrap();
    acc.add_user("anna", PW, &["family".to_owned()], false)
        .unwrap();
    acc.remove_user("anna", false).unwrap();
    assert_eq!(text(&passwd(f.dir.path())), super::testing::PASSWD);
    assert!(!text(&group(f.dir.path())).contains("anna"));
    assert_eq!(text(&samba_db(f.dir.path())).trim(), "");
    assert_eq!(
        acc.overview().unwrap().groups[0].members,
        Vec::<String>::new()
    );
    assert!(
        text(&group(f.dir.path())).contains("family"),
        "the group stays"
    );
}

#[test]
fn the_accounts_of_the_system_are_left_alone() {
    let f = fake("4.17.12");
    let samba = samba_of(&f);
    let acc = accounts(&f, &samba);
    for system in ["root", "maman", "nobody"] {
        assert_eq!(
            acc.remove_user(system, false).unwrap_err().kind,
            ErrorKind::Conflict,
            "{system}"
        );
    }
    for system in ["staff", "users", "root"] {
        assert_eq!(
            acc.remove_group(system, false).unwrap_err().kind,
            ErrorKind::Conflict,
            "{system}"
        );
    }
    acc.add_user("anna", PW, &[], false).unwrap();
    assert_eq!(
        acc.set_member("staff", "anna", true, false)
            .unwrap_err()
            .kind,
        ErrorKind::Conflict
    );
    acc.add_group("family", false).unwrap();
    assert_eq!(
        acc.set_member("family", "maman", true, false)
            .unwrap_err()
            .kind,
        ErrorKind::Conflict
    );
    // the private group of a user is not a group to delete by hand
    assert_eq!(
        acc.remove_group("anna", false).unwrap_err().kind,
        ErrorKind::Conflict
    );
    assert_eq!(
        acc.remove_user("ghost", false).unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert!(
        f.runner
            .calls()
            .iter()
            .all(|c| !c.starts_with("userdel maman") && !c.starts_with("groupdel staff"))
    );
}

#[test]
fn a_user_or_a_group_named_by_a_share_cannot_be_removed() {
    let f = fake("4.17.12");
    let samba = samba_of(&f);
    let acc = accounts(&f, &samba);
    samba.enable(false).unwrap();
    acc.add_group("family", false).unwrap();
    acc.add_user("anna", PW, &[], false).unwrap();

    let file = crate::shares::ShareFile::new(f.dir.path().join("shares.toml"));
    let acc = acc.with_shares(&file);
    file.save(&[photos_for(&["anna", "@family"])]).unwrap();

    let e = acc.remove_user("anna", false).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Conflict);
    assert!(e.message.contains("Photos"), "{e}");
    let e = acc.remove_group("family", false).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Conflict);
    assert!(e.message.contains("Photos"), "{e}");

    file.save(&[]).unwrap();
    acc.remove_user("anna", false).unwrap();
    acc.remove_group("family", false).unwrap();
}

#[test]
fn a_samba_that_is_not_supported_stops_every_change() {
    let f = fake("5.0.1");
    let samba = samba_of(&f);
    let acc = accounts(&f, &samba);
    assert_eq!(
        acc.add_user("anna", PW, &[], false).unwrap_err().kind,
        ErrorKind::Unavailable
    );
    assert_eq!(
        acc.add_group("family", false).unwrap_err().kind,
        ErrorKind::Unavailable
    );
    assert_eq!(text(&passwd(f.dir.path())), super::testing::PASSWD);
    // listing is only reading the files of the system
    assert!(acc.overview().is_ok());
}

#[test]
fn a_machine_without_the_account_tools_says_so() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(passwd(dir.path()), super::testing::PASSWD).unwrap();
    std::fs::write(group(dir.path()), super::testing::GROUP).unwrap();
    std::fs::write(main_in(dir.path()), crate::samba::testing::SMB_CONF).unwrap();
    let runner = samba_runner(dir.path(), "4.17.12");
    let samba = Samba::new(&runner, main_in(dir.path()), include_in(dir.path()));
    let web = crate::webusers::WebUsers::new(dir.path().join("users.toml"));
    let acc = Accounts::new(&runner, &samba, &web, passwd(dir.path()), group(dir.path()));
    let e = acc.add_user("anna", PW, &[], false).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unavailable);
    assert!(e.message.contains("groupadd is not installed"), "{e}");
}

#[test]
fn an_unreadable_list_of_users_stops_everything() {
    let f = fake("4.17.12");
    std::fs::write(
        passwd(f.dir.path()),
        "root:x:0:0:root:/root:/bin/bash\nthis is not a line\n",
    )
    .unwrap();
    let samba = samba_of(&f);
    let acc = accounts(&f, &samba);
    assert!(acc.overview().is_err());
    assert!(acc.add_user("anna", PW, &[], false).is_err());
    assert!(
        f.runner.calls().iter().all(|c| !c.starts_with("groupadd")),
        "no id is chosen on a list that cannot be read"
    );
}

#[test]
fn the_accounts_people_use_are_listed_apart_from_the_services() {
    let f = fake("4.17.12");
    let samba = samba_of(&f);
    let acc = accounts(&f, &samba);
    let o = acc.overview().unwrap();
    // maman (1000) is a person; root, nobody and the users of Feroxd are not "other accounts"
    assert_eq!(o.others.len(), 1, "{:?}", o.others);
    assert_eq!(
        (
            o.others[0].name.as_str(),
            o.others[0].uid,
            o.others[0].login,
            o.others[0].samba
        ),
        ("maman", 1000, true, Some(false))
    );
    acc.add_user("anna", PW, &[], false).unwrap();
    assert_eq!(
        acc.overview().unwrap().others.len(),
        1,
        "an account of Feroxd is not an other account"
    );
}

#[test]
fn an_existing_account_can_be_given_and_refused_access_without_being_touched() {
    let f = fake("4.17.12");
    let samba = samba_of(&f);
    let acc = accounts(&f, &samba);
    acc.grant_access("maman", PW, false).unwrap();
    assert_eq!(acc.overview().unwrap().others[0].samba, Some(true));
    assert!(text(&samba_db(f.dir.path())).lines().any(|l| l == "maman"));
    // the password goes to the standard input
    assert!(
        f.runner
            .inputs()
            .iter()
            .any(|(l, i)| l.starts_with("smbpasswd -a -s maman") && i == &format!("{PW}\n{PW}\n"))
    );
    assert!(f.runner.calls().iter().all(|c| !c.contains(PW)));
    // the Linux account is exactly as it was
    assert_eq!(text(&passwd(f.dir.path())), super::testing::PASSWD);
    assert_eq!(text(&group(f.dir.path())), super::testing::GROUP);
    assert!(f.runner.calls().iter().all(|c| !c.starts_with("useradd")
        && !c.starts_with("usermod")
        && !c.starts_with("userdel")));

    acc.revoke_access("maman", false).unwrap();
    assert_eq!(acc.overview().unwrap().others[0].samba, Some(false));
    assert_eq!(text(&passwd(f.dir.path())), super::testing::PASSWD);
    assert_eq!(
        acc.revoke_access("maman", false).unwrap_err().kind,
        ErrorKind::NotFound,
        "nothing left to take"
    );
}

#[test]
fn the_administrator_and_the_services_never_get_a_password_for_the_shares() {
    let f = fake("4.17.12");
    let samba = samba_of(&f);
    let acc = accounts(&f, &samba);
    for name in ["root", "nobody"] {
        let e = acc.grant_access(name, PW, false).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Conflict, "{name}");
    }
    assert!(
        acc.grant_access("root", PW, false)
            .unwrap_err()
            .message
            .contains("administrator")
    );
    assert_eq!(
        acc.grant_access("ghost", PW, false).unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert_eq!(
        acc.grant_access("maman", "tiny", false).unwrap_err().kind,
        ErrorKind::Invalid
    );
    // an account of Feroxd has its own commands
    acc.add_user("anna", PW, &[], false).unwrap();
    assert_eq!(
        acc.grant_access("anna", PW, false).unwrap_err().kind,
        ErrorKind::Conflict
    );
    assert_eq!(
        acc.revoke_access("root", false).unwrap_err().kind,
        ErrorKind::Conflict
    );
    assert!(
        f.runner
            .inputs()
            .iter()
            .all(|(l, _)| !l.contains(" root") && !l.contains(" nobody")),
        "Samba was never asked about them"
    );
}

#[test]
fn access_cannot_be_taken_from_an_account_a_share_names() {
    let f = fake("4.17.12");
    let samba = samba_of(&f);
    let acc = accounts(&f, &samba);
    samba.enable(false).unwrap();
    acc.grant_access("maman", PW, false).unwrap();
    let file = crate::shares::ShareFile::new(f.dir.path().join("shares.toml"));
    let acc = acc.with_shares(&file);
    file.save(&[photos_for(&["maman"])]).unwrap();
    let e = acc.revoke_access("maman", false).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Conflict);
    assert!(e.message.contains("Photos"), "{e}");
}

#[test]
fn an_account_made_by_hand_is_never_taken_for_one_of_feroxd_even_with_a_number_of_its_range() {
    // a tool such as useradd can hand out any number; what Feroxd made also carries its description
    let f = fake("4.17.12");
    let mut users = super::testing::PASSWD.to_owned();
    users.push_str(&format!(
        "bob:x:{0}:{0}::/home/bob:/bin/bash\n",
        ID_START + 6
    ));
    std::fs::write(passwd(f.dir.path()), &users).unwrap();
    let mut groups = super::testing::GROUP.to_owned();
    groups.push_str(&format!("bob:x:{}:\n", ID_START + 6));
    std::fs::write(group(f.dir.path()), &groups).unwrap();
    let samba = samba_of(&f);
    let acc = accounts(&f, &samba);

    let o = acc.overview().unwrap();
    assert!(
        o.users.is_empty(),
        "bob is not a user of Feroxd: {:?}",
        o.users
    );
    assert!(o.others.iter().any(|x| x.name == "bob"), "{:?}", o.others);
    assert_eq!(
        acc.remove_user("bob", false).unwrap_err().kind,
        ErrorKind::Conflict
    );
    assert_eq!(
        acc.set_password("bob", PW, false).unwrap_err().kind,
        ErrorKind::Conflict
    );
    assert_eq!(
        acc.remove_group("bob", false).unwrap_err().kind,
        ErrorKind::Conflict
    );
    assert!(
        f.runner
            .calls()
            .iter()
            .all(|c| !c.starts_with("userdel") && !c.starts_with("groupdel"))
    );
    // like any person's account, it can be given access, and the number it has is not reused
    acc.grant_access("bob", PW, false).unwrap();
    acc.add_user("anna", PW, &[], false).unwrap();
    assert_eq!(acc.overview().unwrap().users[0].uid, ID_START);
}

#[test]
fn only_the_permissions_that_change_must_be_held_by_who_changes_them() {
    let f = fake("4.17.12");
    let samba = samba_of(&f);
    let acc = accounts(&f, &samba);
    acc.add_user("paul", PW, &[], false).unwrap();
    let all = vec!["*".to_owned()];
    let list = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    acc.set_permissions("admin", &all, "paul", &list(&["users.manage", "logs.view"]))
        .unwrap();

    // somebody who only holds users.manage can neither remove logs.view nor add shares.manage
    let helper = list(&["users.manage"]);
    let e = acc
        .set_permissions("anna", &helper, "paul", &list(&["users.manage"]))
        .unwrap_err();
    assert_eq!(
        e.kind,
        ErrorKind::Forbidden,
        "taking away what you do not hold: {e}"
    );
    let e = acc
        .set_permissions(
            "anna",
            &helper,
            "paul",
            &list(&["users.manage", "logs.view", "shares.manage"]),
        )
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Forbidden);
    // but the permissions that stay as they are do not have to be held: only what changes
    acc.set_permissions(
        "anna",
        &helper,
        "paul",
        &list(&["users.manage", "logs.view", "users.view"]),
    )
    .unwrap();
    assert_eq!(
        acc.overview().unwrap().users[0].permissions,
        vec!["logs.view", "users.manage", "users.view"]
    );
}

fn photos_for(names: &[&str]) -> crate::shares::ShareDef {
    crate::shares::ShareDef {
        name: "Photos".to_owned(),
        path: "/srv/photos".to_owned(),
        description: String::new(),
        services: vec!["smb".to_owned()],
        guest: false,
        access: names
            .iter()
            .map(|n| ((*n).to_owned(), crate::shares::Right::Write))
            .collect(),
        recycle: true,
        smb_encrypt: true,
        time_machine: false,
        nfs_clients: std::collections::BTreeMap::new(),
        nfs_squash: crate::nfs::Squash::Root,
        webdav_port: None,
        enabled: true,
        quota: None,
    }
}
