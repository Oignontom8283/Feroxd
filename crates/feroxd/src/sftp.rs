//! SFTP: the accounts of the shares reach their shares through OpenSSH, and nothing else.
//!
//! OpenSSH does the work (`internal-sftp`, the most audited SSH server there is); Feroxd writes its configuration and
//! prepares what each account sees:
//!
//! - every account Feroxd created is in the group [`GROUP`]; a `Match Group` block of `sshd` (the file [`DROP_IN`])
//!   locks them in a folder of their own, [`ROOT`]`/NAME`, with SFTP only: no shell, no forwarding, no tunnel. The
//!   other accounts of the machine (the administrator's) are not touched;
//! - in that folder, each share served by SFTP that the account may use is a bind mount of the folder of the share,
//!   read only when the account may only read it. Mounts do not survive a restart: Feroxd makes them again when it
//!   starts, and each time the shares or the accounts change;
//! - the password is the one of the account (Feroxd sets the Linux password with the Samba one), or a key of
//!   [`KEYS_DIR`]`/NAME` (the format of `authorized_keys`).
//!
//! When no share is served by SFTP, the file is removed and nothing is mounted.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use feroxd_sys::exec::Runner;

/// The group of the accounts that use SFTP (all the accounts Feroxd created).
pub const GROUP: &str = "feroxd-sftp";
/// Where the folder of each account is.
pub const ROOT: &str = "/srv/feroxd-sftp";
/// The configuration of `sshd` written by Feroxd.
pub const DROP_IN: &str = "/etc/ssh/sshd_config.d/feroxd-sftp.conf";
/// The main configuration of `sshd`.
pub const MAIN_CONFIG: &str = "/etc/ssh/sshd_config";
/// The public keys of each account (`authorized_keys` format), one file a name.
pub const KEYS_DIR: &str = "/etc/feroxd/ssh-keys";

const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// SFTP as a whole (`[sftp]` of shares.toml).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SftpSettings {
    /// Accounts may log in with their password (else with a key only).
    pub passwords: bool,
}

impl Default for SftpSettings {
    fn default() -> Self {
        Self { passwords: true }
    }
}

/// The configuration of `sshd` for the accounts of the shares.
#[must_use]
pub fn drop_in_text(settings: SftpSettings) -> String {
    let yes_no = |b: bool| if b { "yes" } else { "no" };
    format!(
        "# Written by Feroxd: the accounts of the shares (group {GROUP}) reach their shares over SFTP, and nothing\n\
         # else. Feroxd rewrites this file; its settings are in /etc/feroxd/shares.toml ([sftp]).\n\
         Match Group {GROUP}\n\
         \tChrootDirectory {ROOT}/%u\n\
         \tForceCommand internal-sftp -u 0002\n\
         \tAuthorizedKeysFile {KEYS_DIR}/%u\n\
         \tPasswordAuthentication {}\n\
         \tKbdInteractiveAuthentication no\n\
         \tAllowTcpForwarding no\n\
         \tAllowAgentForwarding no\n\
         \tAllowStreamLocalForwarding no\n\
         \tPermitTunnel no\n\
         \tGatewayPorts no\n\
         \tX11Forwarding no\n\
         \tPermitTTY no\n\
         \tPermitUserRC no\n",
        yes_no(settings.passwords)
    )
}

/// Whether the main configuration reads the file of Feroxd: its own `Include` of `sshd_config.d`, or ours.
#[must_use]
pub fn includes_drop_in(main: &str) -> bool {
    main.lines().any(|l| {
        let mut words = l.split_whitespace();
        words
            .next()
            .is_some_and(|w| w.eq_ignore_ascii_case("include"))
            && words.any(|w| {
                w == DROP_IN || w == "/etc/ssh/sshd_config.d/*.conf" || w == "sshd_config.d/*.conf"
            })
    })
}

/// The main configuration with a line that reads the file of Feroxd, at its top: the settings of `sshd` are taken
/// from their first appearance, and a `Match` block of an included file ends with that file.
#[must_use]
pub fn with_include(main: &str) -> String {
    format!("# added by Feroxd (SFTP for the accounts of the shares)\nInclude {DROP_IN}\n{main}")
}

/// Whether `AllowGroups` or `AllowUsers` of the main configuration would keep the accounts of the shares out.
#[must_use]
pub fn shut_out_by(main: &str) -> Option<String> {
    for l in main.lines() {
        let mut words = l.split_whitespace();
        let Some(key) = words.next() else { continue };
        if key.eq_ignore_ascii_case("match") {
            break;
        }
        if key.eq_ignore_ascii_case("allowgroups") {
            let groups: Vec<&str> = words.collect();
            if !groups.contains(&GROUP) {
                return Some(format!(
                    "{MAIN_CONFIG} lets in only the groups {}: add {GROUP} to its AllowGroups line for SFTP to work",
                    groups.join(" ")
                ));
            }
        }
        if key.eq_ignore_ascii_case("allowusers") {
            return Some(format!(
                "{MAIN_CONFIG} lets in only some users (AllowUsers): SFTP accounts are refused until they are added"
            ));
        }
    }
    None
}

/// A folder of a share in the folder of an account.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Mount {
    /// The folder of the share.
    pub source: PathBuf,
    /// Where the account sees it.
    pub target: PathBuf,
    pub read_only: bool,
}

/// What each account sees: `users` are the accounts (name, groups), `shares` the shares served by SFTP with their
/// checked folder.
#[must_use]
pub fn plan(users: &[(String, Vec<String>)], shares: &[crate::shares::ShareDef]) -> Vec<Mount> {
    let mut out = Vec::new();
    for (user, groups) in users {
        for share in shares.iter().filter(|s| s.served_by("sftp")) {
            if let Some(right) = share.right_of(user, groups) {
                out.push(Mount {
                    source: PathBuf::from(&share.path),
                    target: Path::new(ROOT).join(user).join(&share.name),
                    read_only: right == crate::shares::Right::Read,
                });
            }
        }
    }
    out.sort_by(|a, b| a.target.cmp(&b.target));
    out
}

/// The mount points under [`ROOT`], from `/proc/self/mountinfo` (field 5; spaces and the like are written `\040`).
#[must_use]
pub fn mounted_under_root(mountinfo: &str) -> Vec<(PathBuf, bool)> {
    let unescape = |s: &str| {
        let mut out = Vec::new();
        let b = s.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(u8::is_ascii_digit) {
                let n = (b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0');
                out.push(n);
                i += 4;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    };
    mountinfo
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(' ').collect();
            let point = unescape(f.get(4)?);
            let options = f.get(5)?;
            Path::new(&point)
                .starts_with(ROOT)
                .then(|| (PathBuf::from(point), options.split(',').any(|o| o == "ro")))
        })
        .collect()
}

/// Makes SFTP match the shares: the file of `sshd`, the group, the folders and the mounts. Returns what should be
/// told (a configuration that keeps the accounts out, a share that could not be mounted).
///
/// # Errors
/// If `sshd` refuses the configuration (the previous one is then put back), or a tool fails.
pub fn sync(
    runner: &dyn Runner,
    settings: SftpSettings,
    users: &[(String, Vec<String>)],
    shares: &[crate::shares::ShareDef],
) -> Result<Vec<String>, String> {
    let mut said = Vec::new();
    let wanted = shares.iter().any(|s| s.served_by("sftp"));
    let installed = Path::new("/usr/sbin/sshd").exists();
    let mounts = if wanted && installed {
        plan(users, shares)
    } else {
        Vec::new()
    };
    sync_mounts(&mounts, &mut said);
    // the folders of accounts that are gone (left only when something is still in them)
    if let Ok(dirs) = std::fs::read_dir(ROOT) {
        for d in dirs.flatten() {
            if !users
                .iter()
                .any(|(n, _)| d.file_name().to_string_lossy() == n.as_str())
            {
                let _ = std::fs::remove_dir(d.path());
            }
        }
    }
    if !wanted {
        if Path::new(DROP_IN).exists() {
            std::fs::remove_file(DROP_IN).map_err(|e| format!("cannot remove {DROP_IN}: {e}"))?;
            reload_sshd(runner)?;
        }
        return Ok(said);
    }
    if !installed {
        said.push("SFTP needs OpenSSH (package openssh-server): the shares will be served once it is installed".to_owned());
        return Ok(said);
    }
    // the group, and its members: the accounts Feroxd created
    if !group_exists(GROUP) {
        run(runner, "groupadd", &["--system", GROUP], None)?;
    }
    let names: Vec<&str> = users.iter().map(|(n, _)| n.as_str()).collect();
    run(runner, "gpasswd", &["-M", &names.join(","), GROUP], None)?;
    // to write in a prepared folder, as Samba does with its forced group
    if group_exists(crate::shares::SHARE_GROUP) {
        for (name, groups) in users {
            if !groups.iter().any(|g| g == crate::shares::SHARE_GROUP) {
                run(
                    runner,
                    "gpasswd",
                    &["-a", name, crate::shares::SHARE_GROUP],
                    None,
                )?;
            }
        }
    }
    // a folder for each account, belonging to root (sshd refuses a chroot anyone else could change)
    make_root_dir(Path::new(ROOT))?;
    make_root_dir(Path::new(KEYS_DIR))?;
    for name in &names {
        make_root_dir(&Path::new(ROOT).join(name))?;
    }
    // the configuration of sshd, checked by sshd before it is used
    let text = drop_in_text(settings);
    let previous = std::fs::read_to_string(DROP_IN).ok();
    let main_before = std::fs::read_to_string(MAIN_CONFIG)
        .map_err(|e| format!("cannot read {MAIN_CONFIG}: {e}"))?;
    let changed_main = !includes_drop_in(&main_before);
    if previous.as_deref() != Some(text.as_str()) || changed_main {
        if let Some(dir) = Path::new(DROP_IN).parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
        }
        crate::fsutil::write_atomic(Path::new(DROP_IN), &text, 0o644)
            .map_err(|e| format!("cannot write {DROP_IN}: {e}"))?;
        if changed_main {
            let backup = format!("{MAIN_CONFIG}.feroxd-backup");
            if !Path::new(&backup).exists() {
                std::fs::write(&backup, &main_before)
                    .map_err(|e| format!("cannot write {backup}: {e}"))?;
            }
            crate::fsutil::write_atomic(Path::new(MAIN_CONFIG), &with_include(&main_before), 0o644)
                .map_err(|e| format!("cannot write {MAIN_CONFIG}: {e}"))?;
        }
        if let Err(e) = run(runner, "sshd", &["-t"], None) {
            // what sshd refuses is not kept: the machine must stay reachable
            match &previous {
                Some(p) => {
                    let _ = crate::fsutil::write_atomic(Path::new(DROP_IN), p, 0o644);
                }
                None => {
                    let _ = std::fs::remove_file(DROP_IN);
                }
            }
            if changed_main {
                let _ = crate::fsutil::write_atomic(Path::new(MAIN_CONFIG), &main_before, 0o644);
            }
            return Err(format!(
                "sshd refused the configuration of SFTP, nothing was changed: {e}"
            ));
        }
        reload_sshd(runner)?;
    }
    if let Some(why) = shut_out_by(&main_before) {
        said.push(why);
    }
    Ok(said)
}

fn run(
    runner: &dyn Runner,
    program: &str,
    args: &[&str],
    input: Option<&str>,
) -> Result<(), String> {
    match runner.run_with_input(program, args, input, TIMEOUT) {
        Ok(out) if out.success() => Ok(()),
        Ok(out) => Err(format!("{program} refused: {}", out.explanation())),
        Err(e) => Err(format!("{program}: {e}")),
    }
}

fn reload_sshd(runner: &dyn Runner) -> Result<(), String> {
    // Debian names the unit "ssh"; others "sshd"
    run(runner, "systemctl", &["reload-or-restart", "ssh"], None)
        .or_else(|_| run(runner, "systemctl", &["reload-or-restart", "sshd"], None))
}

fn group_exists(name: &str) -> bool {
    std::fs::read_to_string("/etc/group")
        .is_ok_and(|t| t.lines().any(|l| l.split(':').next() == Some(name)))
}

/// A folder of root that nobody else may change (sshd checks each folder of a chroot).
fn make_root_dir(path: &Path) -> Result<(), String> {
    use rustix::fs::{Mode, chmod, chown};
    std::fs::create_dir_all(path).map_err(|e| format!("cannot make {}: {e}", path.display()))?;
    chown(
        path,
        Some(rustix::fs::Uid::ROOT),
        Some(rustix::fs::Gid::ROOT),
    )
    .map_err(|e| format!("cannot give {} to root: {e}", path.display()))?;
    chmod(path, Mode::from_raw_mode(0o755))
        .map_err(|e| format!("cannot set the mode of {}: {e}", path.display()))
}

/// Makes the mounts under [`ROOT`] exactly `wanted`: the others are taken away, the missing ones made, the ones of
/// the wrong kind (read only or not) changed.
fn sync_mounts(wanted: &[Mount], said: &mut Vec<String>) {
    use rustix::mount::{MountFlags, UnmountFlags, mount_bind, mount_remount, unmount};
    let now = std::fs::read_to_string("/proc/self/mountinfo")
        .map(|t| mounted_under_root(&t))
        .unwrap_or_default();
    let wanted_targets: BTreeSet<&Path> = wanted.iter().map(|m| m.target.as_path()).collect();
    // the deepest first
    let mut gone: Vec<&PathBuf> = now
        .iter()
        .map(|(p, _)| p)
        .filter(|p| !wanted_targets.contains(p.as_path()))
        .collect();
    gone.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for p in gone {
        if let Err(e) = unmount(p.as_path(), UnmountFlags::DETACH) {
            said.push(format!("cannot take {} away: {e}", p.display()));
        } else {
            let _ = std::fs::remove_dir(p);
        }
    }
    for m in wanted {
        let here = now.iter().find(|(p, _)| p == &m.target);
        let result = (|| -> std::io::Result<()> {
            if here.is_none() {
                std::fs::create_dir_all(&m.target)?;
                mount_bind(&m.source, &m.target)?;
            }
            if here.is_none_or(|(_, ro)| *ro != m.read_only) {
                let mut flags = MountFlags::BIND;
                if m.read_only {
                    flags |= MountFlags::RDONLY;
                }
                mount_remount(&m.target, flags, "")?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            said.push(format!(
                "SFTP: {} could not be shown in {}: {e}",
                m.source.display(),
                m.target.display()
            ));
        }
    }
    // the folders of shares that are no longer there, left empty
    if let Ok(users) = std::fs::read_dir(ROOT) {
        for u in users.flatten() {
            if let Ok(entries) = std::fs::read_dir(u.path()) {
                for e in entries.flatten() {
                    let p = e.path();
                    if !wanted_targets.contains(p.as_path()) {
                        let _ = std::fs::remove_dir(&p);
                    }
                }
            }
        }
    }
}

// ------------------------------------------------------------------------------------------------- the keys

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Reads base64 (the standard alphabet, padding or not).
#[must_use]
pub fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let text = text.trim_end_matches('=');
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes() {
        let v = u32::try_from(B64.iter().position(|&b| b == c)?).ok()?;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((acc >> bits) & 0xff).ok()?);
        }
    }
    Some(out)
}

pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |a, &b| (a << 8) | u32::from(b)) << (8 * (3 - chunk.len()));
        for i in 0..=chunk.len() {
            out.push(B64[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// Base64 of bytes (for the tests of other modules).
#[cfg(test)]
#[must_use]
pub fn encode_base64_for_tests(bytes: &[u8]) -> String {
    base64_encode(bytes)
}

/// The kinds of public keys accepted (what current OpenSSH accepts by default).
const KEY_TYPES: [&str; 6] = [
    "ssh-ed25519",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "ssh-rsa",
    "sk-ssh-ed25519@openssh.com",
];

/// A public key: its kind, its SHA-256 fingerprint as OpenSSH writes it, its comment.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PublicKey {
    pub kind: String,
    pub fingerprint: String,
    pub comment: String,
}

/// Reads one line of `authorized_keys` (without options): `KIND BASE64 [COMMENT]`, the kind written inside the key
/// matching the one in front of it.
///
/// # Errors
/// What is wrong with the line.
pub fn read_key(line: &str) -> Result<PublicKey, String> {
    use sha2::Digest;
    let mut words = line.split_whitespace();
    let kind = words.next().ok_or("an empty line")?;
    if !KEY_TYPES.contains(&kind) {
        return Err(format!(
            "{kind:?} is not a kind of public key OpenSSH accepts ({})",
            KEY_TYPES.join(", ")
        ));
    }
    let blob = words
        .next()
        .and_then(decode_base64)
        .ok_or("the key is not readable (it is written in base64 after its kind)")?;
    let inner_len = blob
        .get(..4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
        .ok_or("the key is too short")?;
    if blob.get(4..4 + inner_len) != Some(kind.as_bytes()) {
        return Err("the key does not say the kind written in front of it".to_owned());
    }
    let digest = sha2::Sha256::digest(&blob);
    Ok(PublicKey {
        kind: kind.to_owned(),
        fingerprint: format!("SHA256:{}", base64_encode(&digest)),
        comment: words.collect::<Vec<_>>().join(" "),
    })
}

/// Checks a list of public keys (one a line, `#` comments and empty lines kept out) and gives it back clean.
///
/// # Errors
/// The first line that is not a key, with its number.
pub fn clean_keys(text: &str) -> Result<String, String> {
    let mut out = String::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        read_key(line).map_err(|e| format!("line {}: {e}", i + 1))?;
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}

/// The public keys of an account (empty when it has none).
#[must_use]
pub fn keys_of(name: &str) -> String {
    std::fs::read_to_string(Path::new(KEYS_DIR).join(name)).unwrap_or_default()
}

/// Replaces the public keys of an account (checked first). An empty list removes the file.
///
/// # Errors
/// A line that is not a key, or the file cannot be written.
pub fn set_keys(name: &str, text: &str) -> Result<usize, String> {
    let clean = clean_keys(text)?;
    let path = Path::new(KEYS_DIR).join(name);
    if clean.is_empty() {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot remove {}: {e}", path.display())),
        }
        return Ok(0);
    }
    make_root_dir(Path::new(KEYS_DIR))?;
    crate::fsutil::write_atomic(&path, &clean, 0o644)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(clean.lines().count())
}

/// The keys of this machine, to check the first connection of a client.
#[must_use]
pub fn host_keys() -> Vec<PublicKey> {
    let mut out: Vec<PublicKey> = std::fs::read_dir("/etc/ssh")
        .map(|d| {
            d.flatten()
                .filter(|e| {
                    let n = e.file_name().to_string_lossy().into_owned();
                    n.starts_with("ssh_host_") && n.ends_with("_key.pub")
                })
                .filter_map(|e| std::fs::read_to_string(e.path()).ok())
                .filter_map(|t| read_key(t.trim()).ok())
                .map(|mut k| {
                    k.comment.clear();
                    k
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by(|a, b| a.kind.cmp(&b.kind));
    out
}

/// What the interface shows of SFTP.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Overview {
    pub installed: bool,
    pub settings: SftpSettings,
    pub host_keys: Vec<PublicKey>,
    /// Why the accounts could not log in, if the main configuration keeps them out.
    pub problem: Option<String>,
}

/// SFTP as it is on this machine.
#[must_use]
pub fn overview(settings: SftpSettings) -> Overview {
    Overview {
        installed: Path::new("/usr/sbin/sshd").exists(),
        settings,
        host_keys: host_keys(),
        problem: std::fs::read_to_string(MAIN_CONFIG)
            .ok()
            .and_then(|t| shut_out_by(&t)),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::shares::{Right, ShareDef};

    fn share(name: &str, services: &[&str], access: &[(&str, Right)]) -> ShareDef {
        ShareDef {
            name: name.to_owned(),
            path: format!("/srv/{}", name.to_lowercase()),
            description: String::new(),
            services: services.iter().map(|s| (*s).to_owned()).collect(),
            guest: false,
            access: access.iter().map(|(w, r)| ((*w).to_owned(), *r)).collect(),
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

    #[test]
    fn each_account_sees_its_sftp_shares_with_its_right() {
        let shares = [
            share(
                "Docs",
                &["smb", "sftp"],
                &[("anna", Right::Write), ("@family", Right::Read)],
            ),
            share("Photos", &["sftp"], &[("*", Right::Read)]),
            share("Secret", &["smb"], &[("anna", Right::Write)]),
        ];
        let users = vec![
            ("anna".to_owned(), vec![]),
            ("bob".to_owned(), vec!["family".to_owned()]),
            ("carla".to_owned(), vec![]),
        ];
        let p = plan(&users, &shares);
        let seen: Vec<(String, bool)> = p
            .iter()
            .map(|m| (m.target.display().to_string(), m.read_only))
            .collect();
        assert_eq!(
            seen,
            [
                ("/srv/feroxd-sftp/anna/Docs".to_owned(), false),
                ("/srv/feroxd-sftp/anna/Photos".to_owned(), true),
                ("/srv/feroxd-sftp/bob/Docs".to_owned(), true),
                ("/srv/feroxd-sftp/bob/Photos".to_owned(), true),
                ("/srv/feroxd-sftp/carla/Photos".to_owned(), true),
            ]
        );
        assert_eq!(p[0].source, PathBuf::from("/srv/docs"));
    }

    #[test]
    fn the_configuration_of_sshd_locks_the_accounts_in() {
        let t = drop_in_text(SftpSettings::default());
        assert!(t.contains("Match Group feroxd-sftp\n"));
        for must in [
            "ChrootDirectory /srv/feroxd-sftp/%u",
            "ForceCommand internal-sftp -u 0002",
            "AllowTcpForwarding no",
            "PermitTTY no",
            "PermitTunnel no",
            "PasswordAuthentication yes",
        ] {
            assert!(t.contains(must), "{must}");
        }
        assert!(
            drop_in_text(SftpSettings { passwords: false }).contains("PasswordAuthentication no")
        );
        // Debian reads sshd_config.d by itself; a configuration rewritten by someone else may not
        assert!(includes_drop_in(
            "Include /etc/ssh/sshd_config.d/*.conf\nPort 22\n"
        ));
        assert!(!includes_drop_in(
            "Port 22\n# Include /etc/ssh/sshd_config.d/*.conf\n"
        ));
        let added = with_include("Port 22\n");
        assert!(includes_drop_in(&added) && added.ends_with("Port 22\n"));
        assert!(
            added.lines().nth(1).unwrap().starts_with("Include "),
            "at the top"
        );
        assert!(
            shut_out_by("AllowGroups root _ssh\n")
                .unwrap()
                .contains("feroxd-sftp")
        );
        assert_eq!(shut_out_by("AllowGroups root feroxd-sftp\n"), None);
        assert_eq!(
            shut_out_by("Port 22\nMatch User x\n  AllowGroups y\n"),
            None
        );
    }

    #[test]
    fn the_mounts_are_read_from_mountinfo() {
        let info = "36 25 0:31 / / rw,relatime shared:1 - ext4 /dev/md0 rw\n\
                    90 36 9:0 /srv/docs /srv/feroxd-sftp/anna/Docs rw,relatime shared:1 - ext4 /dev/md0 rw\n\
                    91 36 9:0 /srv/photos /srv/feroxd-sftp/anna/Mes\\040photos ro,relatime shared:1 - ext4 /dev/md0 rw\n";
        assert_eq!(
            mounted_under_root(info),
            [
                (PathBuf::from("/srv/feroxd-sftp/anna/Docs"), false),
                (PathBuf::from("/srv/feroxd-sftp/anna/Mes photos"), true),
            ]
        );
    }

    #[test]
    fn a_public_key_is_checked_and_its_fingerprint_is_the_one_of_openssh() {
        // what ssh-keygen -lf says of this key
        let line = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOxPJkrSwOMfLs2X7DxbTyqv3sSrc6Hp6S6RuXJqFlaj anna@pc";
        let k = read_key(line).unwrap();
        assert_eq!(k.kind, "ssh-ed25519");
        assert_eq!(k.comment, "anna@pc");
        assert_eq!(
            k.fingerprint,
            "SHA256:c5d8hlG1mneGRGUuiYX8jk+t7ivWIfy2qRn+NPaCySI"
        );
        assert!(
            read_key(
                "ssh-rsa AAAAC3NzaC1lZDI1NTE5AAAAIOxPJkrSwOMfLs2X7DxbTyqv3sSrc6Hp6S6RuXJqFlaj"
            )
            .is_err(),
            "kind inside differs"
        );
        assert!(read_key("ssh-dss AAAA").is_err());
        assert!(read_key("ssh-ed25519 !!!").is_err());
        let clean = clean_keys(&format!("# mine\n\n  {line}  \n")).unwrap();
        assert_eq!(clean, format!("{line}\n"));
        assert!(
            clean_keys("ssh-ed25519 AAAA\n")
                .unwrap_err()
                .starts_with("line 1")
        );
        assert_eq!(base64_encode(b"Man"), "TWFu");
        assert_eq!(decode_base64("TWE=").unwrap(), b"Ma");
    }
}
