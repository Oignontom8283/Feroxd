//! Who is using a mounted file system: the processes that hold a file or a folder of it open (or have it as their
//! working folder). Read from `/proc`, as `fuser -m` does, so that nothing has to be installed.

use std::path::Path;

/// A process that keeps a mount busy.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Holder {
    pub pid: u32,
    /// Its name (`smbd`).
    pub name: String,
    /// The account it runs as (`root` or a number when the account is not known).
    pub user: String,
}

/// Does this link point into the mount? A file that was deleted still holds it (the link ends with ` (deleted)`).
fn inside(target: &Path, mount: &Path) -> bool {
    let text = target.to_string_lossy();
    let text = text.strip_suffix(" (deleted)").unwrap_or(&text);
    Path::new(text).starts_with(mount)
}

/// The processes of `proc_root` (`/proc`) that hold something inside `mount`, but `skip` (the caller's own).
#[must_use]
pub fn holders(proc_root: &Path, mount: &Path, skip: u32, passwd: &str) -> Vec<Holder> {
    let Ok(entries) = std::fs::read_dir(proc_root) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == skip {
            continue;
        }
        let dir = entry.path();
        let mut holds = ["cwd", "root"]
            .iter()
            .filter_map(|l| std::fs::read_link(dir.join(l)).ok())
            .any(|t| mount != Path::new("/") && inside(&t, mount));
        if !holds && let Ok(fds) = std::fs::read_dir(dir.join("fd")) {
            holds = fds
                .flatten()
                .filter_map(|f| std::fs::read_link(f.path()).ok())
                .any(|t| t.is_absolute() && inside(&t, mount));
        }
        if !holds {
            continue;
        }
        let name = std::fs::read_to_string(dir.join("comm"))
            .map(|c| c.trim().to_owned())
            .unwrap_or_default();
        let uid = uid_of(&dir.join("status"));
        found.push(Holder {
            pid,
            name,
            user: uid.map_or_else(String::new, |u| user_name(passwd, u)),
        });
    }
    found.sort_by_key(|h| h.pid);
    found
}

fn uid_of(status: &Path) -> Option<u32> {
    std::fs::read_to_string(status)
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix("Uid:"))
        .and_then(|rest| rest.split_whitespace().next().and_then(|n| n.parse().ok()))
}

fn user_name(passwd: &str, uid: u32) -> String {
    passwd
        .lines()
        .filter_map(|l| {
            let mut f = l.split(':');
            let name = f.next()?;
            let id: u32 = f.nth(1)?.parse().ok()?;
            (id == uid).then(|| name.to_owned())
        })
        .next()
        .unwrap_or_else(|| uid.to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_process_that_holds_a_file_or_a_folder_of_the_mount_is_found() {
        let dir = std::env::temp_dir().join(format!("feroxd-usage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let proc = dir.join("proc");
        for (pid, comm, cwd, fd) in [
            (10, "smbd", "/", Some("/srv/volumes/data/photos/a.jpg")),
            (11, "bash", "/srv/volumes/data/photos", None),
            (12, "cron", "/", Some("/srv/volumes/data2/x")),
            (13, "vim", "/", Some("/srv/volumes/data/old (deleted)")),
        ] {
            let p = proc.join(pid.to_string());
            std::fs::create_dir_all(p.join("fd")).unwrap();
            std::fs::write(p.join("comm"), format!("{comm}\n")).unwrap();
            std::fs::write(p.join("status"), "Name:\tx\nUid:\t1000\t1000\t1000\t1000\n").unwrap();
            symlink(cwd, p.join("cwd")).unwrap();
            if let Some(target) = fd {
                symlink(target, p.join("fd/3")).unwrap();
            }
        }
        std::fs::create_dir_all(proc.join("self")).unwrap();
        let found = holders(
            &proc,
            Path::new("/srv/volumes/data"),
            13,
            "anna:x:1000:1000::/h:/bin/sh\n",
        );
        let names: Vec<_> = found
            .iter()
            .map(|h| (h.pid, h.name.as_str(), h.user.as_str()))
            .collect();
        // data2 is another mount, 13 is the caller's own
        assert_eq!(names, vec![(10, "smbd", "anna"), (11, "bash", "anna")]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
