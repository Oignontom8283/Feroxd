//! The rsync daemon (`rsync` on Debian, port 873) serves the shares that use it as modules: `rsync -a files
//! anna@nas::Photos/`. Feroxd writes the modules in a file of its own, [`INCLUDED`], and adds one line that reads it to
//! the configuration of the daemon, [`CONFIG`], between two marks; the rest of that file is not touched. The daemon
//! reads its configuration again at each connection: it is only started, never restarted.
//!
//! The daemon knows neither the accounts of the machine nor those of Samba: it wants its secrets in clear text in a file.
//! An account therefore never uses its password here but an *rsync key* ([`Keys`]), a long random secret made for this
//! alone, kept in a file only root reads. The daemon looks at the first line of an account only: one key per account.

use crate::shares::{EVERYONE, Right, SHARE_GROUP, ShareDef};
use feroxd_sys::exec::Runner;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// The configuration of the daemon.
pub const CONFIG: &str = "/etc/rsyncd.conf";
/// The modules of Feroxd.
pub const INCLUDED: &str = "/etc/rsyncd.feroxd.conf";
const BEGIN: &str = "# BEGIN feroxd (changes made between the marks are lost)";
const END: &str = "# END feroxd";
const PROGRAM: &str = "/usr/bin/rsync";
const UNIT: &str = "rsync";
const SHORT: Duration = Duration::from_secs(30);

/// Who may connect when nothing else is said: this machine and the private networks.
pub const LOCAL_NETWORKS: &[&str] = &[
    "127.0.0.0/8",
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "169.254.0.0/16",
    "::1",
    "fc00::/7",
    "fe80::/10",
];

// ------------------------------------------------------------------------------------------------------ the settings

/// The rsync daemon as a whole (`[rsync]` of shares.toml).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RsyncSettings {
    /// The addresses and networks that may connect; empty: [`LOCAL_NETWORKS`].
    pub networks: Vec<String>,
}

impl RsyncSettings {
    /// The networks that may connect.
    #[must_use]
    pub fn allowed(&self) -> Vec<String> {
        if self.networks.is_empty() {
            LOCAL_NETWORKS.iter().map(|n| (*n).to_owned()).collect()
        } else {
            self.networks.clone()
        }
    }

    /// Checks each network: an address, `address/bits`, or `*` for every computer.
    ///
    /// # Errors
    /// The first one that is wrong.
    pub fn check(&self) -> Result<(), String> {
        for n in &self.networks {
            let (address, bits) = n.split_once('/').map_or((n.as_str(), None), |(a, b)| (a, Some(b)));
            let fine = n == "*"
                || address.parse::<IpAddr>().is_ok_and(|ip| {
                    let most = if ip.is_ipv4() { 32 } else { 128 };
                    bits.is_none_or(|b| {
                        b.bytes().all(|c| c.is_ascii_digit()) && b.parse::<u8>().is_ok_and(|b| b <= most)
                    })
                });
            if !fine {
                return Err(format!(
                    "{n:?} is not a network: an address, a network such as 192.168.1.0/24, or *"
                ));
            }
        }
        Ok(())
    }
}

/// What the interface shows of the daemon.
#[derive(Debug, Clone, Serialize)]
pub struct Overview {
    pub installed: bool,
    /// The networks that may connect.
    pub networks: Vec<String>,
    /// They are those by default.
    pub default: bool,
}

/// The daemon as it is on this machine.
#[must_use]
pub fn overview(settings: &RsyncSettings) -> Overview {
    Overview {
        installed: Path::new(PROGRAM).is_file(),
        networks: settings.allowed(),
        default: settings.networks.is_empty(),
    }
}

// ---------------------------------------------------------------------------------------------------------- the keys

/// Length of a key, in random bytes (160 bits: 32 letters and digits).
const KEY_BYTES: usize = 20;
const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
const KEYS_HEADER: &str = "# The rsync keys of the accounts, written by Feroxd. Only root may read this file.\n";

/// One change at a time (the file is read, changed and written back whole).
static LOCK: Mutex<()> = Mutex::new(());

/// The rsync keys: the secrets file of the daemon (`NAME:KEY`), each line after a comment that says when it was made.
pub struct Keys {
    path: PathBuf,
}

struct Line {
    user: String,
    secret: String,
    created: u64,
}

fn new_key() -> Result<String, String> {
    let mut raw = [0_u8; KEY_BYTES];
    crate::random::fill(&mut raw)?;
    // five bytes are eight symbols of five bits
    Ok(raw
        .chunks(5)
        .flat_map(|c| {
            let n = c.iter().fold(0_u64, |n, b| (n << 8) | u64::from(*b));
            (0..8).rev().map(move |i| char::from(ALPHABET[((n >> (i * 5)) & 31) as usize]))
        })
        .collect())
}

impl Keys {
    /// The keys that go with a `shares.toml`: `rsync.secrets`, in the same folder.
    #[must_use]
    pub fn beside(shares_path: &Path) -> Self {
        Self {
            path: shares_path.with_file_name("rsync.secrets"),
        }
    }

    /// Where they are.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn read(&self) -> Result<Vec<Line>, String> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("cannot read {}: {e}", self.path.display())),
        };
        let (mut out, mut created) = (Vec::new(), 0);
        for line in text.lines() {
            if let Some(when) = line.strip_prefix("# made ") {
                created = when.trim().parse().unwrap_or(0);
            } else if let Some((user, secret)) = line.split_once(':')
                && !line.starts_with('#')
            {
                out.push(Line {
                    user: user.to_owned(),
                    secret: secret.to_owned(),
                    created: std::mem::take(&mut created),
                });
            }
        }
        Ok(out)
    }

    fn write(&self, lines: &[Line]) -> Result<(), String> {
        let mut text = KEYS_HEADER.to_owned();
        for l in lines {
            text.push_str(&format!("# made {}\n{}:{}\n", l.created, l.user, l.secret));
        }
        crate::fsutil::write_private(&self.path, &text)
            .map_err(|e| format!("cannot write {}: {e}", self.path.display()))
    }

    /// Makes the file when it is not there: the daemon refuses everybody without it, and says so at each connection.
    fn ensure(&self) -> Result<(), String> {
        let _g = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.path.exists() { Ok(()) } else { self.write(&[]) }
    }

    /// When the key of an account was made (seconds since 1970), if it has one.
    #[must_use]
    pub fn created(&self, user: &str) -> Option<u64> {
        self.read().ok()?.into_iter().find(|l| l.user == user).map(|l| l.created)
    }

    /// Makes the key of an account, in the place of the one it had. Gives it: it is shown this once.
    ///
    /// # Errors
    /// The name cannot be written in the file, or the file cannot be read or written.
    pub fn make(&self, user: &str, now: u64) -> Result<String, String> {
        if user.is_empty()
            || !user
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        {
            return Err(format!("{user:?} is not an account rsync can take"));
        }
        let secret = new_key()?;
        let _g = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut lines = self.read()?;
        lines.retain(|l| l.user != user);
        lines.push(Line {
            user: user.to_owned(),
            secret: secret.clone(),
            created: now,
        });
        self.write(&lines)?;
        Ok(secret)
    }

    /// Takes the key of an account back. Whether it had one.
    ///
    /// # Errors
    /// If the file cannot be read or written.
    pub fn revoke(&self, user: &str) -> Result<bool, String> {
        let _g = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut lines = self.read()?;
        let before = lines.len();
        lines.retain(|l| l.user != user);
        let found = lines.len() != before;
        if found {
            self.write(&lines)?;
        }
        Ok(found)
    }
}

/// Is this an account the daemon can work as: one of the machine, other than root?
#[must_use]
pub fn can_have_key(passwd: &str, user: &str) -> bool {
    passwd.lines().any(|l| {
        let mut f = l.split(':');
        f.next() == Some(user) && f.nth(1).and_then(|uid| uid.parse::<u32>().ok()).is_some_and(|uid| uid != 0)
    })
}

// ------------------------------------------------------------------------------------------------------- the modules

/// Why a share cannot be a module, if it cannot.
fn refusal(share: &ShareDef) -> Option<&'static str> {
    // the daemon makes one space of several, and would not find the module by its name
    if share.name.contains("  ") || share.name.contains(['/', ']', '\n', '\r']) {
        return Some("rsync cannot serve this name (two spaces in a row)");
    }
    // `%NAME%` in a path is replaced by a variable; a "\" at the end continues the line
    let path = &share.path;
    let variable = path.split('%').skip(1).any(|p| p.starts_with(|c: char| c.is_ascii_uppercase()));
    if variable || path.chars().any(char::is_control) || path.ends_with(['\\', ' ']) {
        return Some("rsync cannot serve a folder with this path");
    }
    if share.access.is_empty() {
        return Some("nobody may use it");
    }
    None
}

/// Who may log in to a module. The daemon takes the first rule that fits: those who may write come first, so that a
/// person gets the most of what their name, their groups and `*` give.
fn auth_users(share: &ShareDef) -> String {
    let rules = |right: Right, word: &str| -> Vec<String> {
        // names, then groups, then everybody
        let mut who: Vec<&String> = share.access.iter().filter(|(_, r)| **r == right).map(|(w, _)| w).collect();
        who.sort_by_key(|w| (w.as_str() == EVERYONE, w.starts_with('@')));
        who.iter().map(|w| format!("{w}:{word}")).collect()
    };
    let mut all = rules(Right::Write, "rw");
    all.extend(rules(Right::Read, "ro"));
    all.join(" ")
}

/// The module of a share. Everything that decides who comes in and what they reach is written, so that a default set by
/// hand in the main file changes nothing here. In a `prepared` folder what is written belongs to the group of the shares
/// and can be changed by the others who may write, as with Samba.
fn module(share: &ShareDef, prepared: bool, settings: &RsyncSettings, secrets: &Path) -> String {
    let mut out = format!("\n[{}]\npath = {}\n", share.name, share.path);
    if !share.description.is_empty() {
        out.push_str(&format!("comment = {}\n", share.description));
    }
    let lines = [
        ("list", "yes".to_owned()),
        // the daemon is shut in the folder: no link leads out of it. Links are stored harmless for the other services too
        ("use chroot", "yes".to_owned()),
        ("munge symlinks", "yes".to_owned()),
        ("numeric ids", "yes".to_owned()),
        ("fake super", "no".to_owned()),
        // it works as the person who logged in
        ("uid", "%RSYNC_USER_NAME%".to_owned()),
        ("gid", if prepared { SHARE_GROUP } else { "*" }.to_owned()),
        ("read only", "yes".to_owned()),
        ("write only", "no".to_owned()),
        ("auth users", auth_users(share)),
        ("secrets file", secrets.display().to_string()),
        ("strict modes", "yes".to_owned()),
        ("hosts allow", settings.allowed().join(" ")),
        ("hosts deny", "*".to_owned()),
        ("reverse lookup", "no".to_owned()),
        ("max connections", "8".to_owned()),
        ("lock file", "/run/rsyncd.feroxd.lock".to_owned()),
        ("timeout", "3600".to_owned()),
        ("exclude", format!("/{}/ /{}/ /rsyncd-munged/", crate::shares::RECYCLE_DIR, crate::s3::WORK)),
        (
            "incoming chmod",
            if prepared { "Fug-s,Dg+s,ug+rwX" } else { "Fug-s" }.to_owned(),
        ),
    ];
    for (key, value) in lines {
        out.push_str(&format!("{key} = {value}\n"));
    }
    out
}

/// The names of the modules written by hand in the main file.
fn modules_of(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| l.trim().strip_prefix('[')?.split_once(']').map(|(n, _)| n.trim().to_owned()))
        .filter(|n| !n.eq_ignore_ascii_case("global"))
        .collect()
}

/// The main file without our lines, and with them at the end when `included` is given. What is outside the marks stays.
#[must_use]
pub fn merge(existing: &str, included: Option<&Path>) -> String {
    let mut kept = String::new();
    let mut inside = false;
    for line in existing.lines() {
        if line.trim_end() == BEGIN {
            inside = true;
        } else if inside && line.trim_end() == END {
            inside = false;
        } else if !inside {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    while kept.ends_with("\n\n") || kept == "\n" {
        kept.pop();
    }
    if let Some(path) = included {
        if !kept.is_empty() {
            kept.push('\n');
        }
        kept.push_str(&format!("{BEGIN}\n&include {}\n{END}\n", path.display()));
    }
    kept
}

/// Makes the daemon serve what the shares say. `shares` are those served by rsync whose folder was checked. Gives what
/// the journal should be told.
///
/// # Errors
/// When a file cannot be written or the daemon does not start.
pub fn sync(runner: &dyn Runner, keys: &Keys, settings: &RsyncSettings, shares: &[ShareDef]) -> Result<Vec<String>, String> {
    sync_in(runner, Path::new(CONFIG), Path::new(INCLUDED), keys, settings, shares)
}

fn sync_in(
    runner: &dyn Runner,
    config: &Path,
    included: &Path,
    keys: &Keys,
    settings: &RsyncSettings,
    shares: &[ShareDef],
) -> Result<Vec<String>, String> {
    let mut said = Vec::new();
    let main = match std::fs::read_to_string(config) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read {}: {e}", config.display())),
    };
    let had = main.contains(BEGIN);
    let wanted: Vec<&ShareDef> = shares.iter().filter(|s| s.served_by("rsync")).collect();
    if wanted.is_empty() && !had && !included.exists() {
        return Ok(said);
    }
    let installed = if runner.is_real() {
        Path::new(PROGRAM).is_file()
    } else {
        runner.run("rsync", &["--version"], SHORT).is_ok()
    };
    if !wanted.is_empty() && !installed {
        said.push("rsync is not installed (Settings, or apt install rsync): the rsync shares are kept and will be served when it is".to_owned());
        return Ok(said);
    }
    let by_hand = modules_of(&merge(&main, None));
    let mut modules = String::new();
    for share in wanted {
        let why = refusal(share).or_else(|| {
            by_hand
                .contains(&share.name)
                .then_some("a module of this name is written by hand in rsyncd.conf")
        });
        match why {
            Some(why) => said.push(format!("share {:?} is not served by rsync: {why}", share.name)),
            None => modules.push_str(&module(
                share,
                crate::shares::folder_prepared(&share.path),
                settings,
                keys.path(),
            )),
        }
    }
    let write = |path: &Path, text: &str| {
        crate::fsutil::write_atomic(path, text, 0o644).map_err(|e| format!("cannot write {}: {e}", path.display()))
    };
    let remove = |path: &Path| match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("cannot remove {}: {e}", path.display()))
        }
        _ => Ok(()),
    };
    if modules.is_empty() {
        // the line goes before the file it reads: the daemon refuses a configuration that names a missing file
        let rest = merge(&main, None);
        if had && rest.trim().is_empty() {
            remove(config)?;
            if installed {
                // it has nothing left to serve; it stays as it is set to start or not with the machine
                let _ = runner.run("systemctl", &["stop", UNIT], SHORT);
            }
        } else if had {
            write(config, &rest)?;
        }
        remove(included)?;
        return Ok(said);
    }
    keys.ensure()?;
    let modules = format!("# Written by Feroxd from shares.toml: changes made here are lost.\n{modules}");
    let whole = merge(&main, Some(included));
    let same = std::fs::read_to_string(included).is_ok_and(|t| t == modules);
    if same && whole == main {
        return Ok(said);
    }
    if !same {
        write(included, &modules)?;
    }
    if whole != main {
        write(config, &whole)?;
    }
    // Debian does not start the daemon while there is no configuration. One that was turned off stays off
    if !runner
        .run("systemctl", &["is-enabled", "--quiet", UNIT], SHORT)
        .is_ok_and(|o| o.success())
    {
        said.push("the rsync service is off (Settings, Services): the rsync shares will be served when it is turned on".to_owned());
        return Ok(said);
    }
    let out = runner
        .run("systemctl", &["start", UNIT], SHORT)
        .map_err(|e| format!("systemctl: {e}"))?;
    if !out.success() {
        return Err(format!("the rsync service did not start: {}", out.explanation()));
    }
    Ok(said)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use feroxd_sys::exec::fake::FakeRunner;

    fn share(name: &str, path: &str, access: &[(&str, Right)]) -> ShareDef {
        let mut s: ShareDef = toml::from_str(&format!("path = {path:?}\nservices = [\"rsync\"]\n")).unwrap();
        s.name = name.into();
        s.access = access.iter().map(|(w, r)| ((*w).to_owned(), *r)).collect();
        s
    }

    #[test]
    fn a_module_is_shut_in_its_folder_and_asks_for_a_key() {
        let s = share(
            "Photos",
            "/srv/volumes/data/My photos",
            &[("*", Right::Read), ("@family", Right::Write), ("anna", Right::Read), ("bob", Right::Write)],
        );
        let secrets = Path::new("/etc/feroxd/rsync.secrets");
        let text = module(&s, true, &RsyncSettings::default(), secrets);
        for line in [
            "[Photos]",
            "path = /srv/volumes/data/My photos",
            "use chroot = yes",
            "munge symlinks = yes",
            "read only = yes",
            "uid = %RSYNC_USER_NAME%",
            "gid = feroxd",
            // the strongest right first: the daemon stops at the first rule that fits
            "auth users = bob:rw @family:rw anna:ro *:ro",
            "secrets file = /etc/feroxd/rsync.secrets",
            "hosts deny = *",
            "exclude = /.recycle/ /.feroxd-s3/ /rsyncd-munged/",
        ] {
            assert!(text.lines().any(|l| l == line), "{line}\n{text}");
        }
        assert!(text.contains("192.168.0.0/16"));
        let plain = module(&s, false, &RsyncSettings { networks: vec!["10.1.0.0/16".into()] }, secrets);
        assert!(plain.contains("\ngid = *\n") && plain.contains("\nhosts allow = 10.1.0.0/16\n"), "{plain}");
    }

    #[test]
    fn a_share_for_nobody_or_that_rsync_misreads_is_refused() {
        let all = &[("*", Right::Read)];
        assert!(refusal(&share("A", "/srv/a", all)).is_none());
        assert!(refusal(&share("A b", "/srv/100% a", all)).is_none());
        // an empty list of accounts would open the module to everybody
        assert!(refusal(&share("A", "/srv/a", &[])).is_some());
        assert!(refusal(&share("A  b", "/srv/a", all)).is_some());
        assert!(refusal(&share("A", "/srv/%HOME%", all)).is_some());
        assert!(refusal(&share("A", "/srv/a\nuid = root", all)).is_some());
        assert!(refusal(&share("A", "/srv/a\\", all)).is_some());
    }

    #[test]
    fn the_networks_are_checked() {
        let check = |n: &str| RsyncSettings { networks: vec![n.into()] }.check().is_ok();
        for good in ["192.168.1.10", "192.168.1.0/24", "fd00::/64", "*"] {
            assert!(check(good), "{good}");
        }
        for bad in ["", "nas", "10.0.0.0/33", "10.0.0.0/", "10.0.0.0/+8", "10.0.0.0/8 *", "fd00::/129"] {
            assert!(!check(bad), "{bad}");
        }
    }

    #[test]
    fn a_key_is_replaced_and_taken_back_and_only_root_reads_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let keys = Keys::beside(&dir.path().join("shares.toml"));
        let first = keys.make("anna", 5).unwrap();
        assert_eq!(first.len(), 32);
        let bob = keys.make("bob", 6).unwrap();
        let second = keys.make("anna", 7).unwrap();
        assert_ne!(first, second);
        let text = std::fs::read_to_string(keys.path()).unwrap();
        assert!(!text.contains(&first));
        assert!(text.contains(&format!("\nanna:{second}\n")) && text.contains(&format!("\nbob:{bob}\n")));
        assert_eq!((keys.created("anna"), keys.created("bob")), (Some(7), Some(6)));
        assert!(keys.revoke("anna").unwrap() && !keys.revoke("anna").unwrap());
        assert_eq!((keys.created("anna"), keys.created("bob")), (None, Some(6)));
        for bad in ["", "a:b", "@family", "a\nb", "*"] {
            assert!(keys.make(bad, 1).is_err(), "{bad}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(keys.path()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn only_an_account_of_the_machine_other_than_root_has_a_key() {
        let passwd = "root:x:0:0::/root:/bin/sh\nanna:x:1001:1001::/:/bin/false\ntoor:x:0:0::/:/bin/sh\n";
        assert!(can_have_key(passwd, "anna"));
        for no in ["root", "toor", "bob", ""] {
            assert!(!can_have_key(passwd, no), "{no}");
        }
    }

    #[test]
    fn our_line_is_added_once_and_the_rest_stays() {
        let original = "max connections = 4\n[mine]\npath = /x\n";
        let inc = Path::new("/etc/inc");
        let one = merge(original, Some(inc));
        assert!(one.starts_with(original) && one.contains("\n&include /etc/inc\n"), "{one}");
        assert_eq!(merge(&one, Some(inc)), one);
        assert_eq!(merge(&one, None), original);
        assert_eq!(merge(&merge("", Some(inc)), None), "");
        assert_eq!(modules_of("[global]\n[mine]\n # [no]\n"), ["mine"]);
    }

    #[test]
    fn the_files_follow_the_shares_and_the_daemon_is_started_only_when_it_is_on() {
        let dir = tempfile::tempdir().unwrap();
        let (config, included) = (dir.path().join("rsyncd.conf"), dir.path().join("inc.conf"));
        let keys = Keys::beside(&dir.path().join("shares.toml"));
        let settings = RsyncSettings::default();
        let a = share("A", "/srv/a", &[("anna", Right::Write)]);
        let go = |runner: &FakeRunner, shares: &[ShareDef]| {
            sync_in(runner, &config, &included, &keys, &settings, shares).unwrap()
        };
        // nothing to do, nothing asked
        let none = FakeRunner::new();
        assert!(go(&none, &[]).is_empty() && none.calls().is_empty());
        // not installed: said, nothing written
        assert_eq!(go(&none, std::slice::from_ref(&a)).len(), 1);
        assert!(!config.exists());
        // turned off: written, and said
        let off = FakeRunner::new().on("rsync --version", 0, "", "").on("is-enabled", 1, "", "");
        assert!(go(&off, std::slice::from_ref(&a))[0].contains("off"));
        assert!(included.exists() && keys.path().exists());
        std::fs::remove_file(&included).unwrap();
        let on = FakeRunner::new().on("rsync --version", 0, "", "").on("systemctl", 0, "", "");
        assert!(go(&on, std::slice::from_ref(&a)).is_empty());
        assert!(on.calls().contains(&"systemctl start rsync".to_owned()));
        // the same again: the daemon is left alone
        let again = FakeRunner::new().on("rsync --version", 0, "", "");
        assert!(go(&again, std::slice::from_ref(&a)).is_empty());
        assert!(!again.calls().iter().any(|c| c.starts_with("systemctl")));
        // no share any more: nothing of Feroxd is left, and the daemon stops
        assert!(go(&on, &[]).is_empty());
        assert!(!config.exists() && !included.exists());
        assert!(on.calls().contains(&"systemctl stop rsync".to_owned()));
        // a module written by hand is never replaced, and its file stays
        std::fs::write(&config, "[A]\npath = /mine\n").unwrap();
        assert!(go(&on, std::slice::from_ref(&a))[0].contains("by hand"));
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "[A]\npath = /mine\n");
    }
}
