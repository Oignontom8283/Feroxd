//! The size of a share: a project quota of the file system (ext4 `prjquota`). The folder of the share carries a project
//! number (`chattr +P` on the folders, inherited by what is made in them) and the kernel refuses to write more than the limit. It costs
//! nothing while nobody writes, and it lives in the file system: it survives a restart of Feroxd. The accounts that
//! write (Samba, SFTP) are limited; `root` is not, as with every quota of Linux.

use feroxd_sys::exec::Runner;
use std::path::Path;
use std::time::Duration;

const SHORT: Duration = Duration::from_secs(20);
/// Giving a number to what a share already holds can take a long time on a big folder.
const LONG: Duration = Duration::from_secs(3600);

/// The first project number Feroxd hands out.
const FIRST_ID: u64 = 1000;

/// Reads a size such as `100G`, `1.5T`, `500M`, `2048K` or a number of bytes (the units are binary).
///
/// # Errors
/// If it is not a size, or is zero.
pub fn parse_size(text: &str) -> Result<u64, String> {
    let text = text.trim();
    let bad = || format!("{text:?} is not a size (for example 500M, 100G or 1.5T)");
    let upper = text.to_ascii_uppercase();
    let upper = upper
        .strip_suffix("IB")
        .or(upper.strip_suffix('B'))
        .unwrap_or(&upper);
    let (number, factor) = match upper.chars().last() {
        Some('K') => (&upper[..upper.len() - 1], 1u64 << 10),
        Some('M') => (&upper[..upper.len() - 1], 1 << 20),
        Some('G') => (&upper[..upper.len() - 1], 1 << 30),
        Some('T') => (&upper[..upper.len() - 1], 1 << 40),
        Some(c) if c.is_ascii_digit() => (upper, 1),
        _ => return Err(bad()),
    };
    let number = number.trim();
    let bytes = if let Ok(whole) = number.parse::<u64>() {
        whole.checked_mul(factor).ok_or_else(bad)?
    } else {
        let value: f64 = number.parse().map_err(|_| bad())?;
        if !value.is_finite() || value < 0.0 {
            return Err(bad());
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss
        )]
        let bytes = (value * factor as f64) as u64;
        bytes
    };
    if bytes == 0 {
        return Err(bad());
    }
    Ok(bytes)
}

/// A size as written in `shares.toml`: `100G` when it is a whole number of GiB, else MiB, else KiB, else bytes.
#[must_use]
pub fn format_size(bytes: u64) -> String {
    for (unit, name) in [
        (1u64 << 40, "T"),
        (1 << 30, "G"),
        (1 << 20, "M"),
        (1 << 10, "K"),
    ] {
        if bytes >= unit && bytes % unit == 0 {
            return format!("{}{name}", bytes / unit);
        }
    }
    bytes.to_string()
}

/// The mount that holds `path` (the longest mount point that is a parent of it) and the options of its file system.
#[must_use]
pub fn mount_of(mountinfo: &str, path: &Path) -> Option<(String, String)> {
    feroxd_sys::mounts::parse_mountinfo(mountinfo)
        .ok()?
        .into_iter()
        .filter(|m| path.starts_with(&m.mount_point))
        .max_by_key(|m| m.mount_point.len())
        .map(|m| (m.mount_point, m.super_options))
}

/// The project number of a folder (0 when it has none).
fn project_of(runner: &dyn Runner, path: &Path) -> Result<u64, String> {
    let out = runner
        .run("lsattr", &["-dp", &path.to_string_lossy()], SHORT)
        .map_err(|e| format!("lsattr: {e}"))?;
    if !out.success() {
        return Err(format!("lsattr failed: {}", out.explanation()));
    }
    out.stdout
        .split_whitespace()
        .next()
        .and_then(|n| n.parse().ok())
        .ok_or_else(|| "lsattr gave no project number".to_owned())
}

/// What `repquota -Pn` says: the project number, what it uses (KiB) and its hard limit (KiB).
fn report(runner: &dyn Runner, mount: &str) -> Vec<(u64, u64, u64)> {
    let Ok(out) = runner.run("repquota", &["-Pn", mount], SHORT) else {
        return Vec::new();
    };
    out.stdout
        .lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let id = f.next()?.strip_prefix('#')?.parse().ok()?;
            f.next()?;
            let used = f.next()?.parse().ok()?;
            let _soft = f.next()?;
            let hard = f.next()?.parse().ok()?;
            Some((id, used, hard))
        })
        .collect()
}

/// A project number for a folder that has none: stable from its path, and not one already in use on the file system.
fn new_id(runner: &dyn Runner, mount: &str, path: &Path) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in path.to_string_lossy().bytes() {
        hash = (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    let taken: Vec<u64> = report(runner, mount)
        .into_iter()
        .map(|(id, _, _)| id)
        .collect();
    let mut id = FIRST_ID + hash % 900_000;
    while taken.contains(&id) {
        id += 1;
    }
    id
}

/// Gives the folder and everything in it the project number `id`, and makes the folders pass it on to what is made in
/// them. The file system refuses that second part for a file, so it is asked of the folders only.
fn tag(runner: &dyn Runner, id: u64, path: &Path) -> Result<(), String> {
    let place = path.to_string_lossy();
    let out = runner
        .run("chattr", &["-R", "-p", &id.to_string(), &place], LONG)
        .map_err(|e| format!("chattr: {e}"))?;
    if !out.success() {
        return Err(format!("chattr failed: {}", out.explanation()));
    }
    let out = runner
        .run(
            "find",
            &[&place, "-type", "d", "-exec", "chattr", "+P", "{}", "+"],
            LONG,
        )
        .map_err(|e| format!("find: {e}"))?;
    if out.success() {
        Ok(())
    } else {
        Err(format!("chattr +P failed: {}", out.explanation()))
    }
}

/// Gives the folder of a share a size limit (`None` takes the limit away). With a limit, the folder and what it holds
/// are given its project number each time (a folder that has none gets one); lifting it only removes the limit.
///
/// # Errors
/// If the file system has no project quotas, or a program fails.
pub fn apply(
    runner: &dyn Runner,
    mountinfo: &str,
    path: &Path,
    limit: Option<u64>,
) -> Result<(), String> {
    let Some((mount, options)) = mount_of(mountinfo, path) else {
        return Err(format!("{} is on no known file system", path.display()));
    };
    let mut id = project_of(runner, path)?;
    if id == 0 && limit.is_none() {
        return Ok(());
    }
    if !options.split(',').any(|o| o == "prjquota") {
        return Err(format!(
            "the file system mounted at {mount} has no project quotas, so a share cannot have a size there (see storage.md: volumes made by Feroxd have them)"
        ));
    }
    if id == 0 && limit.is_some() {
        id = new_id(runner, &mount, path);
    }
    if limit.is_some() {
        // everything in the folder takes the number (what was put there since, or moved in, has none or another one)
        tag(runner, id, path)?;
    }
    let hard_kib = limit.map_or(0, |b| b.div_ceil(1024));
    let out = runner
        .run(
            "setquota",
            &[
                "-P",
                &id.to_string(),
                "0",
                &hard_kib.to_string(),
                "0",
                "0",
                &mount,
            ],
            SHORT,
        )
        .map_err(|e| format!("setquota: {e}"))?;
    if out.success() {
        Ok(())
    } else {
        Err(format!("setquota failed: {}", out.explanation()))
    }
}

/// What the folder of a share uses, in bytes, when it has a project number (that is, a size).
#[must_use]
pub fn used(runner: &dyn Runner, mountinfo: &str, path: &Path) -> Option<u64> {
    let (mount, _) = mount_of(mountinfo, path)?;
    let id = project_of(runner, path).ok().filter(|id| *id != 0)?;
    report(runner, &mount)
        .into_iter()
        .find(|(i, _, _)| *i == id)
        .map(|(_, kib, _)| kib.saturating_mul(1024))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use feroxd_sys::exec::fake::FakeRunner;

    const MOUNTINFO: &str = "\
25 1 9:0 / / rw,relatime shared:1 - ext4 /dev/md0 rw
40 25 259:1 / /srv/volumes/data rw,relatime shared:2 - ext4 /dev/md1p1 rw,prjquota
41 25 259:2 / /srv/volumes/plain rw,relatime shared:3 - ext4 /dev/md1p2 rw
";

    #[test]
    fn sizes_are_read_and_written_back() {
        assert_eq!(parse_size("100G").unwrap(), 100 << 30);
        assert_eq!(parse_size("500m").unwrap(), 500 << 20);
        assert_eq!(parse_size("1.5T").unwrap(), 3 << 39);
        assert_eq!(parse_size("2 GiB").unwrap(), 2 << 30);
        assert_eq!(parse_size("4096").unwrap(), 4096);
        for bad in ["", "0", "G", "-1G", "ten", "1X"] {
            assert!(parse_size(bad).is_err(), "{bad:?}");
        }
        assert_eq!(format_size(100 << 30), "100G");
        assert_eq!(format_size(1536 << 20), "1536M");
        assert_eq!(format_size(1500), "1500");
    }

    #[test]
    fn the_longest_mount_that_holds_the_folder_is_found() {
        let (mount, options) = mount_of(MOUNTINFO, Path::new("/srv/volumes/data/photos")).unwrap();
        assert_eq!(mount, "/srv/volumes/data");
        assert!(options.contains("prjquota"));
        assert_eq!(mount_of(MOUNTINFO, Path::new("/etc")).unwrap().0, "/");
    }

    #[test]
    fn a_folder_gets_a_number_then_a_limit() {
        let runner = FakeRunner::new()
            .on(
                "lsattr",
                0,
                "      0 --------------e------- /srv/volumes/data/photos\n",
                "",
            )
            .on(
                "repquota",
                0,
                "*** Report\n#1005  --  4  0  0  1  0  0\n",
                "",
            )
            .on("chattr", 0, "", "")
            .on("find", 0, "", "")
            .on("setquota", 0, "", "");
        apply(
            &runner,
            MOUNTINFO,
            Path::new("/srv/volumes/data/photos"),
            Some(10 << 30),
        )
        .unwrap();
        let calls = runner.calls();
        let chattr = calls.iter().find(|c| c.starts_with("chattr")).unwrap();
        assert!(
            chattr.contains("-R -p ") && chattr.ends_with(" /srv/volumes/data/photos"),
            "{chattr}"
        );
        assert!(
            !chattr.contains("+P"),
            "the flag is for folders only: {chattr}"
        );
        let id: u64 = chattr.split_whitespace().nth(3).unwrap().parse().unwrap();
        assert!(id >= FIRST_ID && id != 1005);
        assert!(
            calls
                .iter()
                .any(|c| c == "find /srv/volumes/data/photos -type d -exec chattr +P {} +"),
            "{calls:?}"
        );
        let set = calls.iter().find(|c| c.starts_with("setquota")).unwrap();
        assert_eq!(
            set,
            &format!("setquota -P {id} 0 10485760 0 0 /srv/volumes/data")
        );
    }

    #[test]
    fn a_folder_that_has_a_number_only_changes_its_limit_and_it_can_be_lifted() {
        let runner = FakeRunner::new()
            .on(
                "lsattr",
                0,
                "   4242 --------------e----P-- /srv/volumes/data/photos\n",
                "",
            )
            .on("setquota", 0, "", "");
        apply(
            &runner,
            MOUNTINFO,
            Path::new("/srv/volumes/data/photos"),
            None,
        )
        .unwrap();
        assert!(!runner.calls().iter().any(|c| c.starts_with("chattr")));
        assert!(
            runner
                .calls()
                .iter()
                .any(|c| c == "setquota -P 4242 0 0 0 0 /srv/volumes/data")
        );
    }

    #[test]
    fn a_folder_that_has_a_number_gives_it_again_to_what_it_holds_when_a_limit_is_set() {
        let runner = FakeRunner::new()
            .on(
                "lsattr",
                0,
                "   4242 --------------e----P-- /srv/volumes/data/photos\n",
                "",
            )
            .on("chattr", 0, "", "")
            .on("find", 0, "", "")
            .on("setquota", 0, "", "");
        apply(
            &runner,
            MOUNTINFO,
            Path::new("/srv/volumes/data/photos"),
            Some(5 << 30),
        )
        .unwrap();
        let calls = runner.calls();
        assert!(
            calls
                .iter()
                .any(|c| c == "chattr -R -p 4242 /srv/volumes/data/photos"),
            "{calls:?}"
        );
        assert!(calls.iter().any(|c| c.starts_with("find ")));
    }

    #[test]
    fn no_limit_on_a_folder_that_never_had_one_does_nothing_and_a_file_system_without_quotas_is_refused()
     {
        let runner =
            FakeRunner::new().on("lsattr", 0, "      0 ---e--- /srv/volumes/plain/x\n", "");
        apply(&runner, MOUNTINFO, Path::new("/srv/volumes/plain/x"), None).unwrap();
        let err = apply(
            &runner,
            MOUNTINFO,
            Path::new("/srv/volumes/plain/x"),
            Some(1 << 30),
        )
        .unwrap_err();
        assert!(err.contains("no project quotas"), "{err}");
    }

    #[test]
    fn what_a_share_uses_is_read_from_the_report() {
        let runner = FakeRunner::new()
            .on("lsattr", 0, "   4242 ---P--- /srv/volumes/data/photos\n", "")
            .on("repquota", 0, "*** Report for project quotas on device /dev/md1p1\nProject used soft hard grace used soft hard grace\n#4242 -+ 20484 0 10240 2 0 0\n", "");
        assert_eq!(
            used(&runner, MOUNTINFO, Path::new("/srv/volumes/data/photos")),
            Some(20484 * 1024)
        );
    }
}
