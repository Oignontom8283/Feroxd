#![allow(clippy::unwrap_used)]

//! A pretend system for the tests: `/etc/passwd`, `/etc/group` and a Samba password list in a folder, and the
//! tools that change them (`useradd`, `groupadd`, `gpasswd`, `userdel`, `groupdel`, `smbpasswd`, `pdbedit`,
//! `chpasswd`).

use crate::samba::testing::{SMB_CONF, main_in, samba_runner};
use feroxd_sys::exec::Output;
use feroxd_sys::exec::fake::FakeRunner;
use std::fs;
use std::path::{Path, PathBuf};

pub const PASSWD: &str = "root:x:0:0:root:/root:/bin/bash\nnobody:x:65534:65534:nobody:/nonexistent:/usr/sbin/nologin\nmaman:x:1000:1000:Maman:/home/maman:/bin/bash\n";
pub const GROUP: &str = "root:x:0:\nusers:x:100:\nmaman:x:1000:\nstaff:x:50:maman\n";

pub struct Fake {
    pub dir: tempfile::TempDir,
    pub runner: FakeRunner,
    /// The users of the interface, in the same folder.
    pub web: crate::webusers::WebUsers,
}

pub fn passwd(dir: &Path) -> PathBuf {
    dir.join("passwd")
}

pub fn group(dir: &Path) -> PathBuf {
    dir.join("group")
}

pub fn samba_db(dir: &Path) -> PathBuf {
    dir.join("smbpasswd.db")
}

fn ok() -> Output {
    Output {
        code: Some(0),
        stdout: String::new(),
        stderr: String::new(),
    }
}

fn refuse(why: &str) -> Output {
    Output {
        code: Some(1),
        stdout: String::new(),
        stderr: format!("{why}\n"),
    }
}

fn read_lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn write_lines(path: &Path, lines: &[String]) {
    fs::write(path, lines.join("\n") + "\n").unwrap();
}

/// The words of a command line after the program name.
fn words(line: &str) -> Vec<&str> {
    line.split(' ').skip(1).collect()
}

fn value_of<'a>(args: &[&'a str], flag: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| *a == flag)
        .and_then(|i| args.get(i + 1))
        .copied()
}

/// A machine with Samba 4.17 and the tools. A user named `failsmb` makes `smbpasswd` refuse, and a user named
/// `failadd` makes `useradd` refuse, to try what happens then.
pub fn fake(version: &str) -> Fake {
    let dir = tempfile::tempdir().unwrap();
    fs::write(passwd(dir.path()), PASSWD).unwrap();
    fs::write(group(dir.path()), GROUP).unwrap();
    fs::write(main_in(dir.path()), SMB_CONF).unwrap();
    fs::write(samba_db(dir.path()), "").unwrap();
    let d = dir.path().to_owned();
    let (d1, d2, d3, d4, d5, d6, d7) = (
        d.clone(),
        d.clone(),
        d.clone(),
        d.clone(),
        d.clone(),
        d.clone(),
        d.clone(),
    );
    let runner = samba_runner(dir.path(), version)
        .on_with("groupadd ", move |line| {
            let a = words(line);
            let (Some(gid), Some(name)) = (value_of(&a, "-g"), a.last()) else {
                return refuse("usage");
            };
            let mut lines = read_lines(&group(&d1));
            if lines.iter().any(|l| l.split(':').next() == Some(name)) {
                return refuse("group already exists");
            }
            lines.push(format!("{name}:x:{gid}:"));
            write_lines(&group(&d1), &lines);
            ok()
        })
        .on_with("useradd ", move |line| {
            let a = words(line);
            let (Some(uid), Some(gid), Some(name)) =
                (value_of(&a, "-u"), value_of(&a, "-g"), a.last())
            else {
                return refuse("usage");
            };
            if *name == "failadd" {
                return refuse("cannot lock /etc/passwd");
            }
            let shell = value_of(&a, "-s").unwrap_or("/bin/sh");
            let comment = value_of(&a, "-c").unwrap_or("");
            let mut lines = read_lines(&passwd(&d2));
            lines.push(
                format!("{name}:x:{uid}:{gid}:{comment}::{shell}").replace("::", ":/nonexistent:"),
            );
            write_lines(&passwd(&d2), &lines);
            ok()
        })
        .on_with("gpasswd ", move |line| {
            let a = words(line);
            let (flag, user, group_name) = (a[0], a[1], a[2]);
            let mut lines = read_lines(&group(&d3));
            for l in &mut lines {
                let mut f: Vec<String> = l.split(':').map(str::to_owned).collect();
                if f[0] == group_name {
                    let mut members: Vec<String> = f[3]
                        .split(',')
                        .filter(|m| !m.is_empty())
                        .map(str::to_owned)
                        .collect();
                    if flag == "-a" {
                        members.push(user.to_owned());
                    } else {
                        members.retain(|m| m != user);
                    }
                    f[3] = members.join(",");
                    *l = f.join(":");
                }
            }
            write_lines(&group(&d3), &lines);
            ok()
        })
        .on_with("userdel ", move |line| {
            let name = *words(line).last().unwrap();
            let mut lines = read_lines(&passwd(&d4));
            let before = lines.len();
            lines.retain(|l| l.split(':').next() != Some(name));
            if lines.len() == before {
                return refuse("user does not exist");
            }
            write_lines(&passwd(&d4), &lines);
            // like the real tool: the private group goes too, and the user leaves the other groups
            let mut groups = read_lines(&group(&d4));
            groups.retain(|l| {
                l.split(':').next() != Some(name)
                    || l.split(':')
                        .nth(2)
                        .and_then(|g| g.parse::<u32>().ok())
                        .is_some_and(|g| {
                            !(crate::accounts::ID_START..=crate::accounts::ID_END).contains(&g)
                        })
            });
            for l in &mut groups {
                let mut f: Vec<String> = l.split(':').map(str::to_owned).collect();
                f[3] = f[3]
                    .split(',')
                    .filter(|m| *m != name && !m.is_empty())
                    .collect::<Vec<_>>()
                    .join(",");
                *l = f.join(":");
            }
            write_lines(&group(&d4), &groups);
            ok()
        })
        .on_with("groupdel ", move |line| {
            let name = *words(line).last().unwrap();
            let mut lines = read_lines(&group(&d5));
            let before = lines.len();
            lines.retain(|l| l.split(':').next() != Some(name));
            if lines.len() == before {
                return refuse("group does not exist");
            }
            write_lines(&group(&d5), &lines);
            ok()
        })
        .on_with("smbpasswd ", move |line| {
            let a = words(line);
            let name = *a.last().unwrap();
            if name == "failsmb" {
                return refuse("Failed to add entry for user failsmb.");
            }
            let mut db = read_lines(&samba_db(&d6));
            if a.contains(&"-x") {
                db.retain(|n| n != name);
            } else if a.contains(&"-a") && !db.iter().any(|n| n == name) {
                db.push(name.to_owned());
            }
            write_lines(&samba_db(&d6), &db);
            ok()
        })
        // the Linux password (for SFTP): read on the standard input, nothing to keep here
        .on_with("chpasswd", move |_| ok())
        .on_with("pdbedit -L", move |_| {
            let db = read_lines(&samba_db(&d7));
            Output {
                code: Some(0),
                stdout: db.iter().map(|n| format!("{n}:1000:\n")).collect(),
                stderr: String::new(),
            }
        });
    let web = crate::webusers::WebUsers::new(dir.path().join("users.toml"));
    Fake { dir, runner, web }
}
