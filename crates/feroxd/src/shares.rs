//! The shares of Feroxd: `shares.toml`, beside the configuration file.
//!
//! This file is where the shares are decided: which folder, which services serve it (Samba today, SFTP later), and who
//! may read or write it. It can be written by hand like any configuration file. Feroxd reads it when it starts and when
//! it is told to reload, and writes from it the configuration of each service (for Samba, the file that `smb.conf`
//! includes). What is written there by hand is replaced.
//!
//! ```toml
//! [share.Photos]
//! path = "/srv/volumes/data/photos"
//! description = "Photos of the family"
//! services = ["smb"]
//!
//! [share.Photos.access]
//! anna = "rw"          # read and write
//! "@family" = "r"      # a group: read only
//! "*" = "r"            # every account; no "*" and no name means nobody
//! ```

use crate::samba::Section;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use toml_edit::{Array, DocumentMut, Item, Table, value};

/// The services a share can be served by.
pub const SERVICES: &[&str] = &["smb", "sftp", "webdav", "ftp", "nfs", "dlna", "rsync", "s3"];

/// Everybody who has an account for the shares.
pub const EVERYONE: &str = "*";

const HEADER: &str = "\
# The shares of Feroxd. This file decides which folders are shared, by which services, and who may read or write
# them. Feroxd writes the configuration of the services from it (the file that smb.conf includes, for Samba).
# It can be changed by hand: run `feroxd reload` (or restart Feroxd) afterwards.
#
# [share.NAME]
# path = \"/srv/volumes/data/photos\"   # an existing folder
# description = \"\"                   # optional
# services = [\"smb\"]                  # smb, sftp, webdav, ftp, nfs, dlna, rsync, s3
# guest = false                       # true: no password needed (Samba)
# smb_encrypt = true                  # Samba: the traffic is encrypted (slow on an old processor)
# time_machine = false                # Samba: Macs may back up into it with Time Machine (quota = its most)
# nfs_squash = \"root\"                # NFS: root (client's root is nobody), none (Proxmox), all
# webdav_port = 8443                  # WebDAV: this share alone on its own port (else under /dav/ of the interface)
# quota = \"100G\"                    # the most the folder may hold (the volume needs project quotas)
# enabled = false                     # the share is kept but nothing serves it (the default is true)
#
# [smb]                               # Samba as a whole (SMB 3 at least, always)
# signing = true                      # every exchange signed (slower on an old processor; no guest share then)
#
# [rsync]                             # the rsync daemon as a whole
# networks = [\"192.168.1.0/24\"]     # who may connect (the private networks by default)
#
# [share.NAME.access]                 # r = read only, rw = read and write
# anna = \"rw\"
# \"@family\" = \"r\"                     # @ = a group
# \"*\" = \"r\"                           # every account; nothing here means nobody
#
# [share.NAME.nfs_clients]            # NFS: the computers that may mount it, r or rw
# \"192.168.1.0/24\" = \"rw\"
";

/// What an account may do in a share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Right {
    /// Read only.
    #[serde(rename = "r")]
    Read,
    /// Read and write.
    #[serde(rename = "rw")]
    Write,
}

impl Right {
    fn as_str(self) -> &'static str {
        match self {
            Self::Read => "r",
            Self::Write => "rw",
        }
    }
}

/// One share, as the file says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareDef {
    /// The name clients see.
    #[serde(skip_deserializing)]
    pub name: String,
    /// The shared folder.
    pub path: String,
    /// A description.
    #[serde(default)]
    pub description: String,
    /// The services that serve it.
    #[serde(default = "default_services")]
    pub services: Vec<String>,
    /// No password needed (Samba's guest access).
    #[serde(default)]
    pub guest: bool,
    /// Who may do what: user names, `@group`, or `*` for everybody.
    #[serde(default)]
    pub access: BTreeMap<String, Right>,
    /// What is deleted goes to a recycle bin (Samba's, which the explorer uses too) rather than away at once.
    #[serde(default = "yes")]
    pub recycle: bool,
    /// Samba: the traffic is encrypted (clients that cannot are refused). Not for a guest share, which has no key.
    #[serde(default = "yes")]
    pub smb_encrypt: bool,
    /// WebDAV: a port of its own, where this share alone is served (at the root of the address). Without it, the
    /// share is one of those the interface's port serves under `/dav/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webdav_port: Option<u16>,
    /// Is it served. A disabled share stays in the file with all its settings, but no service serves it: its folder
    /// is closed to everybody and is free to be unmounted.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// The most its folder may hold, in bytes (a project quota of the file system, see `quota.rs`). Without it, only
    /// the room of the volume limits it. In the file: `quota = "100G"`.
    #[serde(default, deserialize_with = "quota_from_file")]
    pub quota: Option<u64>,
    /// Samba: Macs may back up into it with Time Machine (its size, if any, is the most a backup may take).
    #[serde(default)]
    pub time_machine: bool,
    /// NFS: the computers that may mount it (an address, a network such as `192.168.1.0/24`, a name, `*`), each with
    /// its right.
    #[serde(default)]
    pub nfs_clients: BTreeMap<String, Right>,
    /// NFS: what becomes of the accounts of those computers.
    #[serde(default)]
    pub nfs_squash: crate::nfs::Squash,
}

/// A size in the file is a number of bytes or a text such as `100G`.
fn quota_from_file<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Size {
        Bytes(u64),
        Text(String),
    }
    match Option::<Size>::deserialize(d)? {
        None => Ok(None),
        Some(Size::Bytes(n)) => Ok(Some(n)),
        Some(Size::Text(t)) => crate::quota::parse_size(&t)
            .map(Some)
            .map_err(serde::de::Error::custom),
    }
}

/// Samba as a whole, beside the shares (`[smb]` of the file).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SmbSettings {
    /// Every exchange is signed (it cannot be changed on the way). Costs about 40 % of the speed on an old
    /// processor; a guest share cannot be signed, so it is not mandatory while one is served.
    pub signing: bool,
}

impl Default for SmbSettings {
    fn default() -> Self {
        Self { signing: true }
    }
}

/// The lines of the global part of Samba that Feroxd decides: SMB 3 at least, the signing, and the Apple extensions
/// when a share serves Time Machine (`apple`).
#[must_use]
pub fn samba_globals(settings: SmbSettings, any_guest: bool, apple: bool) -> Vec<(String, String)> {
    let mut g = vec![("server min protocol".to_owned(), "SMB3".to_owned())];
    let mandatory = settings.signing && !any_guest;
    g.push((
        "server signing".to_owned(),
        if mandatory { "mandatory" } else { "auto" }.to_owned(),
    ));
    if apple {
        // what macOS expects of a server (the defaults of the Samba wiki for Time Machine)
        for (k, v) in [
            ("fruit:metadata", "stream"),
            ("fruit:model", "MacSamba"),
            ("fruit:posix_rename", "yes"),
            ("fruit:veto_appledouble", "no"),
            ("fruit:nfs_aces", "no"),
            ("fruit:wipe_intentionally_left_blank_rfork", "yes"),
            ("fruit:delete_empty_adfiles", "yes"),
        ] {
            g.push((k.to_owned(), v.to_owned()));
        }
    }
    g
}

fn default_services() -> Vec<String> {
    vec!["smb".to_owned()]
}

const fn yes() -> bool {
    true
}

/// The folder of the recycle bins at the root of a share; each account has its own inside (`.recycle/NAME`).
pub const RECYCLE_DIR: &str = ".recycle";

impl ShareDef {
    /// Is it served by this service?
    #[must_use]
    pub fn served_by(&self, service: &str) -> bool {
        self.enabled && self.services.iter().any(|s| s == service)
    }

    /// The port its WebDAV is served on, when it has one of its own and WebDAV serves it.
    #[must_use]
    pub fn own_webdav_port(&self) -> Option<u16> {
        self.webdav_port.filter(|_| self.served_by("webdav"))
    }

    /// Lets accounts that may open everything in, with the right to write. A share that nobody may use stays closed.
    pub fn let_in(&mut self, supers: &[String]) {
        if !self.access.is_empty() {
            for name in supers {
                self.access.insert(name.clone(), Right::Write);
            }
        }
    }

    /// What `user`, member of `groups`, may do here: the most of what their name, their groups and `*` give.
    #[must_use]
    pub fn right_of(&self, user: &str, groups: &[String]) -> Option<Right> {
        let mut keys = vec![user.to_owned(), EVERYONE.to_owned()];
        keys.extend(groups.iter().map(|g| format!("@{g}")));
        keys.iter()
            .filter_map(|k| self.access.get(k))
            .copied()
            .max()
    }
}

/// The groups `user` is a member of, from the text of `/etc/group` (as a secondary member, or by its own group).
#[must_use]
pub fn groups_of(group_file: &str, user: &str) -> Vec<String> {
    group_file
        .lines()
        .filter_map(|line| {
            let mut f = line.split(':');
            let name = f.next()?;
            let members = f.nth(2)?;
            (name == user || members.split(',').any(|m| m == user)).then(|| name.to_owned())
        })
        .collect()
}

#[derive(Deserialize)]
struct FileContent {
    #[serde(default)]
    share: BTreeMap<String, ShareDef>,
    #[serde(default)]
    smb: SmbSettings,
    #[serde(default)]
    sftp: crate::sftp::SftpSettings,
    #[serde(default)]
    rsync: crate::rsync::RsyncSettings,
}

/// Checks the name of a share: what Samba accepts, and what is safe in a file name.
///
/// # Errors
/// What is wrong with it.
pub fn check_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.chars().count() <= 80
        && !name.starts_with([' ', '.'])
        && !name.ends_with(' ')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || " -_.".contains(c));
    if !ok {
        return Err(format!(
            "{name:?} is not a share name: letters, digits, space, - _ and ., at most 80"
        ));
    }
    if ["global", "homes", "printers", "print$", "ipc$"].contains(&name.to_lowercase().as_str()) {
        return Err(format!("{name:?} is a name Samba keeps for itself"));
    }
    Ok(())
}

/// The folder of a share that lives in a volume: `VOLUMES/volume/name/`. The folder is made when it is not there yet.
///
/// # Errors
/// The volume is not mounted, or the name cannot be a folder name.
pub fn volume_folder(volumes_dir: &Path, volume: &str, name: &str) -> Result<String, String> {
    check_name(name)?;
    if name.starts_with('.') {
        return Err(format!(
            "{name:?} cannot start with a dot: it is the name of a folder"
        ));
    }
    crate::storage::check_volume_name(volume).map_err(|e| e.to_string())?;
    let root = volumes_dir.join(volume);
    if !root.is_dir() {
        return Err(format!("there is no mounted volume named {volume:?}"));
    }
    let folder = root.join(name);
    std::fs::create_dir_all(&folder)
        .map_err(|e| format!("cannot make {}: {e}", folder.display()))?;
    folder
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| "the folder name is not valid text".to_owned())
}

/// Gives another name to the folder of the share `name`, where it is: the files stay, and so does its size limit.
/// Only for a folder inside a volume, that no other share uses. Gives the old and the new path, or None when the folder
/// already has this name.
///
/// # Errors
/// The folder cannot take this name, or cannot be renamed.
pub fn rename_folder(
    volumes_dir: &Path,
    shares: &[ShareDef],
    name: &str,
    folder: &str,
) -> Result<Option<(PathBuf, PathBuf)>, String> {
    let Some(share) = shares.iter().find(|s| s.name.eq_ignore_ascii_case(name)) else {
        return Err(format!("there is no share named {name:?}"));
    };
    let old = PathBuf::from(&share.path);
    if old.file_name().is_some_and(|n| n == folder) {
        return Ok(None);
    }
    check_name(folder)?;
    if folder.starts_with('.') {
        return Err(format!(
            "{folder:?} cannot start with a dot: it is the name of a folder"
        ));
    }
    // inside a volume: never the volume itself, nor a folder of the system
    let inside = old
        .strip_prefix(volumes_dir)
        .is_ok_and(|rest| rest.components().count() >= 2);
    if !inside {
        return Err(format!(
            "only a folder inside a volume can be renamed here, not {}",
            old.display()
        ));
    }
    if let Some(other) = shares
        .iter()
        .find(|s| !s.name.eq_ignore_ascii_case(name) && Path::new(&s.path).starts_with(&old))
    {
        return Err(format!(
            "the share {:?} uses this folder too: it cannot be renamed",
            other.name
        ));
    }
    let new = old.with_file_name(folder);
    if new.symlink_metadata().is_ok() {
        return Err(format!("there is already something named {folder:?} there"));
    }
    std::fs::rename(&old, &new).map_err(|e| format!("cannot rename {}: {e}", old.display()))?;
    Ok(Some((old, new)))
}

/// Checks a name in the access list: a user, `@group` or `*`.
fn check_who(who: &str) -> Result<(), String> {
    let name = who.strip_prefix('@').unwrap_or(who);
    let ok = who == EVERYONE
        || (!name.is_empty()
            && name.len() <= 32
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)));
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{who:?} is not a user, a group (@name) or everybody (*)"
        ))
    }
}

/// Checks one share before it is kept. The folder itself is checked by the guard elsewhere.
///
/// # Errors
/// What is wrong with it.
pub fn check(share: &ShareDef) -> Result<(), String> {
    check_name(&share.name)?;
    if !share.path.starts_with('/')
        || share.path.chars().any(char::is_control)
        || share.path.ends_with('\\')
    {
        return Err(format!(
            "share {:?}: the folder must be an absolute path",
            share.name
        ));
    }
    // no control character, and no "\" at the end: Samba would take the next line of the file for its continuation
    if share.description.chars().count() > 200
        || share.description.chars().any(char::is_control)
        || share.description.ends_with('\\')
    {
        return Err(format!(
            "share {:?}: the description is one line of at most 200 characters",
            share.name
        ));
    }
    if let Some(bad) = share
        .services
        .iter()
        .find(|s| !SERVICES.contains(&s.as_str()))
    {
        return Err(format!(
            "share {:?}: {bad:?} is not a service Feroxd knows ({})",
            share.name,
            SERVICES.join(", ")
        ));
    }
    if share.quota == Some(0) {
        return Err(format!("share {:?}: a size cannot be zero", share.name));
    }
    if share.webdav_port == Some(0) {
        return Err(format!(
            "share {:?}: the WebDAV port is a number from 1 to 65535",
            share.name
        ));
    }
    if share.services.iter().any(|s| s == "s3") {
        crate::s3::bucket_name(&share.name).map_err(|e| format!("share {:?}: {e}", share.name))?;
    }
    for who in share.access.keys() {
        check_who(who).map_err(|e| format!("share {:?}: {e}", share.name))?;
    }
    for client in share.nfs_clients.keys() {
        crate::nfs::check_client(client).map_err(|e| format!("share {:?}: {e}", share.name))?;
    }
    Ok(())
}

/// Checks the whole list: each share, and no two with the same name (Samba does not tell case apart).
///
/// # Errors
/// The first thing that is wrong.
pub fn check_all(shares: &[ShareDef]) -> Result<(), String> {
    for (i, share) in shares.iter().enumerate() {
        check(share)?;
        if shares[..i]
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case(&share.name))
        {
            return Err(format!("two shares are called {:?}", share.name));
        }
        let bucket = |s: &ShareDef| {
            s.services
                .iter()
                .any(|n| n == "s3")
                .then(|| crate::s3::bucket_name(&s.name).ok())
                .flatten()
        };
        if let Some(name) = bucket(share)
            && let Some(other) = shares[..i].iter().find(|s| bucket(s).as_ref() == Some(&name))
        {
            return Err(format!(
                "the shares {:?} and {:?} would both be the bucket {name:?} of S3",
                other.name, share.name
            ));
        }
        if let Some(port) = share.webdav_port
            && let Some(other) = shares[..i].iter().find(|s| s.webdav_port == Some(port))
        {
            return Err(format!(
                "the shares {:?} and {:?} cannot both be served by WebDAV on port {port}",
                other.name, share.name
            ));
        }
    }
    Ok(())
}

/// Reads the shares from the text of the file.
///
/// # Errors
/// If it is not valid TOML, not in the expected form, or a share is not acceptable.
pub fn parse(text: &str) -> Result<Vec<ShareDef>, String> {
    let content: FileContent = toml::from_str(text).map_err(|e| e.to_string())?;
    let shares: Vec<ShareDef> = content
        .share
        .into_iter()
        .map(|(name, mut s)| {
            s.name = name;
            s
        })
        .collect();
    check_all(&shares)?;
    Ok(shares)
}

// -------------------------------------------------------------------------------------------------------- Samba

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

/// The group that the folders of the shares belong to once they are prepared: Samba (and the explorer) work in the
/// folder as this group, so that the rights of `shares.toml` are the ones that count, not who made each file.
pub const SHARE_GROUP: &str = "feroxd";

/// The number of [`SHARE_GROUP`] on this machine, if it exists.
#[must_use]
pub fn share_group_id() -> Option<u32> {
    let text = std::fs::read_to_string("/etc/group").ok()?;
    text.lines().find_map(|line| {
        let mut fields = line.split(':');
        (fields.next()? == SHARE_GROUP).then_some(())?;
        fields.nth(1)?.parse().ok()
    })
}

/// Is the folder prepared: it belongs to [`SHARE_GROUP`], which may read, write and enter it, and what is made in it
/// keeps that group?
#[must_use]
pub fn folder_prepared(path: &str) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Some(gid) = share_group_id() else {
            return false;
        };
        std::fs::metadata(path)
            .is_ok_and(|m| m.is_dir() && m.gid() == gid && m.mode() & 0o2070 == 0o2070)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

/// Prepares the folder of a share: makes [`SHARE_GROUP`] if needed (a system group, so that no account is changed),
/// gives the folder and what is in it to that group with the right to read and write, and makes what is created in it
/// keep the group. Who may do what is still decided by `shares.toml`.
///
/// # Errors
/// If a tool fails.
pub fn prepare_folder(
    runner: &dyn feroxd_sys::exec::Runner,
    path: &str,
    log: &dyn Fn(&str),
) -> Result<(), String> {
    let long = std::time::Duration::from_secs(3600);
    let run = |program: &str, args: &[&str]| -> Result<(), String> {
        log(&format!("$ {program} {}", args.join(" ")));
        let out = runner
            .run(program, args, long)
            .map_err(|e| format!("{program}: {e}"))?;
        if out.success() {
            Ok(())
        } else {
            Err(format!("{program} failed: {}", out.explanation()))
        }
    };
    if share_group_id().is_none() {
        run("groupadd", &["--system", SHARE_GROUP])?;
    }
    run("chgrp", &["-R", SHARE_GROUP, "--", path])?;
    run("chmod", &["-R", "g+rwX", "--", path])?;
    run(
        "find",
        &[path, "-type", "d", "-exec", "chmod", "g+s", "{}", "+"],
    )?;
    Ok(())
}

/// The Samba section of a share. The list of who may use it becomes `valid users`, and the rights become `read only`
/// with `read list` or `write list`: Samba then checks the same thing as the file says. In a prepared folder Samba works
/// as [`SHARE_GROUP`], and what it creates can be changed by the others who may write.
#[must_use]
#[cfg(test)]
pub fn samba_section(share: &ShareDef) -> Section {
    samba_section_in(share, false, false, false)
}

/// The Samba section of a share, for a folder that is prepared (`prepared`) or not, with the recycle bin when the
/// share wants one and Samba has the module for it (`recycle`), and the Apple extensions (`apple`). These go on every
/// share as soon as one serves Time Machine: a Mac agrees on them at the first share it opens, and loses them for
/// all if that one has not got them.
#[must_use]
pub fn samba_section_in(share: &ShareDef, prepared: bool, recycle: bool, apple: bool) -> Section {
    let mut params = vec![("path".to_owned(), share.path.clone())];
    if !share.description.is_empty() {
        params.push(("comment".to_owned(), share.description.clone()));
    }
    let names = |right: Right| -> Vec<String> {
        share
            .access
            .iter()
            .filter(|(who, r)| **r == right && who.as_str() != EVERYONE)
            .map(|(who, _)| who.clone())
            .collect()
    };
    let (readers, writers) = (names(Right::Read), names(Right::Write));
    let mut add = |k: &str, v: String| params.push((k.to_owned(), v));
    if share.access.is_empty() {
        // Samba reads an empty `valid users` as everybody: a share for nobody is a share that is not served
        add("available", "no".to_owned());
        add("read only", "yes".to_owned());
    } else {
        // a person in a group of the read list and named in the write list may write: Samba gives the write list
        // the last word ("a user in both lists is given write access"), as shares.toml gives the strongest right
        match share.access.get(EVERYONE) {
            Some(Right::Write) => {
                add("read only", "no".to_owned());
                if !readers.is_empty() {
                    add("read list", readers.join(" "));
                    if !writers.is_empty() {
                        add("write list", writers.join(" "));
                    }
                }
            }
            Some(Right::Read) => {
                add("read only", "yes".to_owned());
                if !writers.is_empty() {
                    add("write list", writers.join(" "));
                }
            }
            None => {
                // a share open to visitors does not keep them out with a list of names: the list gives the rights
                if !share.guest {
                    let all: Vec<String> = share.access.keys().cloned().collect();
                    add("valid users", all.join(" "));
                }
                if share.guest {
                    // the visitors read; only those named in the write list write
                    add("read only", "yes".to_owned());
                    if !writers.is_empty() {
                        add("write list", writers.join(" "));
                    }
                } else if writers.is_empty() {
                    add("read only", "yes".to_owned());
                } else {
                    add("read only", "no".to_owned());
                    if !readers.is_empty() {
                        add("read list", readers.join(" "));
                        add("write list", writers.join(" "));
                    }
                }
            }
        }
    }
    add("guest ok", yes_no(share.guest).to_owned());
    if prepared {
        add("force group", SHARE_GROUP.to_owned());
        add("create mask", "0664".to_owned());
        add("directory mask", "2775".to_owned());
    }
    // a guest has no key to encrypt with: the share would be closed to it
    if share.smb_encrypt && !share.guest {
        add("server smb encrypt", "required".to_owned());
    }
    // Time Machine deletes old parts of its backups all the time: they would fill the bin
    let bin = share.recycle && recycle && !(apple && share.time_machine);
    let mut modules: Vec<&str> = Vec::new();
    if apple {
        modules.extend(["catia", "fruit", "streams_xattr"]);
    }
    if bin {
        modules.push("recycle");
    }
    if !modules.is_empty() {
        add("vfs objects", modules.join(" "));
    }
    if apple && share.time_machine {
        add("fruit:time machine", "yes".to_owned());
        if let Some(most) = share.quota {
            add(
                "fruit:time machine max size",
                crate::quota::format_size(most),
            );
        }
    }
    if bin {
        // each account its bin, the folders kept as they were (to put things back), a second deletion of the same
        // name kept as "Copy #1 of …"; the files Office and LibreOffice leave while working are not kept
        add("recycle:repository", format!("{RECYCLE_DIR}/%U"));
        add("recycle:keeptree", "yes".to_owned());
        add("recycle:versions", "yes".to_owned());
        add("recycle:directory_mode", "0770".to_owned());
        add("recycle:exclude", "~$*,*.tmp,.~lock.*#".to_owned());
        add("hide files", format!("/{RECYCLE_DIR}/"));
    }
    Section {
        name: share.name.clone(),
        params,
    }
}

/// The shares Feroxd created before `shares.toml` existed, read back from the file Samba includes.
#[must_use]
pub fn import_from_samba(sections: &[Section]) -> Vec<ShareDef> {
    sections
        .iter()
        .filter_map(|s| {
            let path = s.get("path")?.to_owned();
            let read_only = s.get("read only").is_none_or(|v| truth(v, true));
            let right = if read_only { Right::Read } else { Right::Write };
            let available = s.get("available").is_none_or(|v| truth(v, true));
            let users: Vec<String> = s
                .get("valid users")
                .map(|v| {
                    v.split([' ', ','])
                        .filter(|n| !n.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let mut access = BTreeMap::new();
            if available {
                if users.is_empty() {
                    access.insert(EVERYONE.to_owned(), right);
                }
                for user in users {
                    access.insert(user, right);
                }
            }
            Some(ShareDef {
                name: s.name.clone(),
                path,
                description: s.get("comment").unwrap_or("").to_owned(),
                services: default_services(),
                guest: s.get("guest ok").is_some_and(|v| truth(v, false)),
                access,
                recycle: true,
                smb_encrypt: true,
                time_machine: false,
                nfs_clients: std::collections::BTreeMap::new(),
                nfs_squash: crate::nfs::Squash::Root,
                webdav_port: None,
                enabled: true,
                quota: None,
            })
        })
        .collect()
}

fn truth(value: &str, default: bool) -> bool {
    match value.trim().to_ascii_lowercase().as_str() {
        "yes" | "true" | "1" | "on" => true,
        "no" | "false" | "0" | "off" => false,
        _ => default,
    }
}

// ----------------------------------------------------------------------------------------------------- the file

/// `shares.toml`, kept in memory once read. It is read again only when asked ([`ShareFile::reload`]); what Feroxd
/// changes is written to the file and to memory together.
pub struct ShareFile {
    path: PathBuf,
    shares: Mutex<Option<Vec<ShareDef>>>,
}

impl ShareFile {
    /// The file at `path`; it does not have to exist (there are no shares then).
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            shares: Mutex::new(None),
        }
    }

    /// The accounts that may open every share, whatever its list says: the administrator of the interface (unless it is
    /// turned off) and the users that have the permission `*`, read from `config.toml` and `users.toml` beside this
    /// file. Only those that exist on the machine as accounts can be let in.
    #[must_use]
    pub fn superusers(&self) -> Vec<String> {
        self.superusers_among(
            &std::fs::read_to_string(crate::accounts::DEFAULT_PASSWD).unwrap_or_default(),
        )
    }

    /// [`ShareFile::superusers`], with the accounts of the machine given as the text of `/etc/passwd`.
    #[must_use]
    pub fn superusers_among(&self, passwd: &str) -> Vec<String> {
        let Some(dir) = self.path.parent() else {
            return Vec::new();
        };
        let read = |name: &str| {
            std::fs::read_to_string(dir.join(name))
                .ok()
                .and_then(|t| t.parse::<toml::Table>().ok())
        };
        let mut out = Vec::new();
        if read("config.toml")
            .is_some_and(|c| c.get("admin_enabled").and_then(toml::Value::as_bool) != Some(false))
        {
            out.push(crate::webusers::ADMIN.to_owned());
        }
        if let Some(users) = read("users.toml")
            && let Some(table) = users.get("users").and_then(toml::Value::as_table)
        {
            for (name, record) in table {
                let all = record
                    .get("permissions")
                    .and_then(toml::Value::as_array)
                    .is_some_and(|p| p.iter().any(|x| x.as_str() == Some("*")));
                if all && !out.contains(name) {
                    out.push(name.clone());
                }
            }
        }
        out.retain(|n| {
            passwd
                .lines()
                .any(|l| l.split(':').next() == Some(n.as_str()))
        });
        out
    }

    /// The file that goes with a configuration file: `shares.toml` in the same folder.
    #[must_use]
    pub fn beside(config_path: &Path) -> PathBuf {
        config_path.with_file_name("shares.toml")
    }

    /// Where it is.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Does the file exist?
    #[must_use]
    pub fn exists(&self) -> bool {
        self.path.exists()
    }

    fn read_file(&self) -> Result<Vec<ShareDef>, String> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => parse(&text).map_err(|e| format!("{}: {e}", self.path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(format!("cannot read {}: {e}", self.path.display())),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Vec<ShareDef>>> {
        self.shares
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The shares, as they were last read.
    ///
    /// # Errors
    /// If the file has never been read and cannot be read now.
    pub fn all(&self) -> Result<Vec<ShareDef>, String> {
        let mut cache = self.lock();
        if let Some(shares) = cache.as_ref() {
            return Ok(shares.clone());
        }
        let shares = self.read_file()?;
        *cache = Some(shares.clone());
        Ok(shares)
    }

    /// The settings of Samba as a whole (`[smb]`), read from the file now.
    ///
    /// # Errors
    /// What is wrong with the file.
    pub fn smb(&self) -> Result<SmbSettings, String> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => toml::from_str::<FileContent>(&text)
                .map(|c| c.smb)
                .map_err(|e| format!("{}: {e}", self.path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SmbSettings::default()),
            Err(e) => Err(format!("cannot read {}: {e}", self.path.display())),
        }
    }

    /// The settings of SFTP (`[sftp]`), read from the file now.
    ///
    /// # Errors
    /// What is wrong with the file.
    pub fn sftp(&self) -> Result<crate::sftp::SftpSettings, String> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => toml::from_str::<FileContent>(&text)
                .map(|c| c.sftp)
                .map_err(|e| format!("{}: {e}", self.path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Ok(crate::sftp::SftpSettings::default())
            }
            Err(e) => Err(format!("cannot read {}: {e}", self.path.display())),
        }
    }

    /// Writes the settings of SFTP (`[sftp]`), keeping the rest of the file.
    ///
    /// # Errors
    /// If the file cannot be read or written.
    pub fn set_sftp(&self, settings: crate::sftp::SftpSettings) -> Result<(), String> {
        self.edit_table(
            "sftp",
            settings == crate::sftp::SftpSettings::default(),
            |t| {
                t["passwords"] = value(settings.passwords);
            },
        )
    }

    /// The settings of the rsync daemon (`[rsync]`), read from the file now.
    ///
    /// # Errors
    /// What is wrong with the file.
    pub fn rsync(&self) -> Result<crate::rsync::RsyncSettings, String> {
        let settings = match std::fs::read_to_string(&self.path) {
            Ok(text) => toml::from_str::<FileContent>(&text)
                .map(|c| c.rsync)
                .map_err(|e| format!("{}: {e}", self.path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                crate::rsync::RsyncSettings::default()
            }
            Err(e) => return Err(format!("cannot read {}: {e}", self.path.display())),
        };
        settings.check()?;
        Ok(settings)
    }

    /// Writes the settings of the rsync daemon (`[rsync]`), keeping the rest of the file.
    ///
    /// # Errors
    /// If a network is not one, or the file cannot be read or written.
    pub fn set_rsync(&self, settings: &crate::rsync::RsyncSettings) -> Result<(), String> {
        settings.check()?;
        self.edit_table("rsync", settings.networks.is_empty(), |t| {
            t["networks"] = value(settings.networks.iter().collect::<Array>());
        })
    }

    fn edit_table(
        &self,
        name: &str,
        default: bool,
        fill: impl FnOnce(&mut Table),
    ) -> Result<(), String> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HEADER.to_owned(),
            Err(e) => return Err(format!("cannot read {}: {e}", self.path.display())),
        };
        let mut doc: DocumentMut = text
            .parse()
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        if default {
            doc.remove(name);
        } else {
            let mut t = Table::new();
            fill(&mut t);
            doc[name] = Item::Table(t);
        }
        crate::fsutil::write_atomic(&self.path, &doc.to_string(), 0o644)
            .map_err(|e| format!("cannot write {}: {e}", self.path.display()))
    }

    /// Writes the settings of Samba as a whole (`[smb]`), keeping the rest of the file.
    ///
    /// # Errors
    /// If the file cannot be read or written.
    pub fn set_smb(&self, settings: SmbSettings) -> Result<(), String> {
        self.edit_table("smb", settings == SmbSettings::default(), |t| {
            t["signing"] = value(settings.signing);
        })
    }

    /// Reads the file again. When it is not acceptable, what was in memory stays.
    ///
    /// # Errors
    /// What is wrong with the file.
    pub fn reload(&self) -> Result<Vec<ShareDef>, String> {
        let shares = self.read_file()?;
        *self.lock() = Some(shares.clone());
        Ok(shares)
    }

    /// Replaces the list: checks it, writes it (comments and the order of the file are kept as far as possible), and
    /// keeps it in memory.
    ///
    /// # Errors
    /// If a share is not acceptable, or the file cannot be written.
    pub fn save(&self, shares: &[ShareDef]) -> Result<(), String> {
        check_all(shares)?;
        let mut cache = self.lock();
        let (text, created) = match std::fs::read_to_string(&self.path) {
            Ok(t) => (t, false),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (String::new(), true),
            Err(e) => return Err(format!("cannot read {}: {e}", self.path.display())),
        };
        let mut doc: DocumentMut = text
            .parse()
            .map_err(|e: toml_edit::TomlError| format!("{}: {e}", self.path.display()))?;
        let table = doc
            .entry("share")
            .or_insert_with(|| {
                let mut t = Table::new();
                t.set_implicit(true);
                Item::Table(t)
            })
            .as_table_mut()
            .ok_or_else(|| format!("{}: `share` is not a table", self.path.display()))?;
        table.set_implicit(true);
        let gone: Vec<String> = table
            .iter()
            .map(|(k, _)| k.to_owned())
            .filter(|k| !shares.iter().any(|s| &s.name == k))
            .collect();
        for name in gone {
            table.remove(&name);
        }
        for share in shares {
            let entry = table
                .entry(&share.name)
                .or_insert_with(|| Item::Table(Table::new()))
                .as_table_mut()
                .ok_or_else(|| format!("share {:?} is not a table", share.name))?;
            set_kept(entry, "path", share.path.as_str().into());
            if share.description.is_empty() {
                entry.remove("description");
            } else {
                set_kept(entry, "description", share.description.as_str().into());
            }
            let mut services = Array::new();
            for s in &share.services {
                services.push(s.as_str());
            }
            set_kept(entry, "services", services.into());
            if share.recycle {
                entry.remove("recycle");
            } else {
                set_kept(entry, "recycle", false.into());
            }
            if share.guest {
                set_kept(entry, "guest", true.into());
            } else {
                entry.remove("guest");
            }
            if share.smb_encrypt {
                entry.remove("smb_encrypt");
            } else {
                set_kept(entry, "smb_encrypt", false.into());
            }
            if share.time_machine {
                set_kept(entry, "time_machine", true.into());
            } else {
                entry.remove("time_machine");
            }
            if share.enabled {
                entry.remove("enabled");
            } else {
                set_kept(entry, "enabled", false.into());
            }
            match share.quota {
                Some(bytes) => set_kept(
                    entry,
                    "quota",
                    crate::quota::format_size(bytes).as_str().into(),
                ),
                None => {
                    entry.remove("quota");
                }
            }
            match share.webdav_port {
                Some(port) => set_kept(entry, "webdav_port", i64::from(port).into()),
                None => {
                    entry.remove("webdav_port");
                }
            }
            if share.nfs_squash == crate::nfs::Squash::default() {
                entry.remove("nfs_squash");
            } else {
                set_kept(entry, "nfs_squash", share.nfs_squash.as_str().into());
            }
            if share.nfs_clients.is_empty() {
                entry.remove("nfs_clients");
            } else {
                let clients = entry
                    .entry("nfs_clients")
                    .or_insert_with(|| Item::Table(Table::new()))
                    .as_table_mut()
                    .ok_or_else(|| {
                        format!("share {:?}: `nfs_clients` is not a table", share.name)
                    })?;
                let gone: Vec<String> = clients
                    .iter()
                    .map(|(k, _)| k.to_owned())
                    .filter(|k| !share.nfs_clients.contains_key(k))
                    .collect();
                for who in gone {
                    clients.remove(&who);
                }
                for (who, right) in &share.nfs_clients {
                    set_kept(clients, who, right.as_str().into());
                }
            }
            let access = entry
                .entry("access")
                .or_insert_with(|| Item::Table(Table::new()))
                .as_table_mut()
                .ok_or_else(|| format!("share {:?}: `access` is not a table", share.name))?;
            let gone: Vec<String> = access
                .iter()
                .map(|(k, _)| k.to_owned())
                .filter(|k| !share.access.contains_key(k))
                .collect();
            for who in gone {
                access.remove(&who);
            }
            for (who, right) in &share.access {
                set_kept(access, who, right.as_str().into());
            }
        }
        let out = if created {
            format!("{HEADER}\n{doc}")
        } else {
            doc.to_string()
        };
        crate::fsutil::write_atomic(&self.path, &out, 0o644)
            .map_err(|e| format!("cannot write {}: {e}", self.path.display()))?;
        // in memory as the file reads back: in the order of the names
        let mut kept = shares.to_vec();
        kept.sort_by(|a, b| a.name.cmp(&b.name));
        *cache = Some(kept);
        Ok(())
    }
}

// -------------------------------------------------------------------------------------------- the manager

/// Checks a folder before it is shared: the guard's word (the system and Feroxd are never shared). Gives back the
/// folder as it will be written (links resolved), or why not.
pub type FolderCheck<'a> = &'a (dyn Fn(&str) -> Result<String, String> + Sync);

/// What happened when the shares were applied.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Something to tell (Samba is missing, a share was left out...).
    pub warnings: Vec<String>,
}

/// Changes the shares: the file first, then the services that serve them.
pub struct Manager<'a> {
    file: &'a ShareFile,
    samba: &'a crate::samba::Samba<'a>,
    check_folder: FolderCheck<'a>,
}

impl<'a> Manager<'a> {
    /// The manager of `file`, served by `samba`, with the guard's check for folders.
    #[must_use]
    pub fn new(
        file: &'a ShareFile,
        samba: &'a crate::samba::Samba<'a>,
        check_folder: FolderCheck<'a>,
    ) -> Self {
        Self {
            file,
            samba,
            check_folder,
        }
    }

    /// When there is no `shares.toml` yet, writes one with the shares Feroxd made before it existed. Returns how many.
    ///
    /// # Errors
    /// If the file cannot be written.
    pub fn import_if_new(&self) -> Result<usize, String> {
        if self.file.exists() {
            return Ok(0);
        }
        let found = self
            .samba
            .managed_sections()
            .map(|s| import_from_samba(&s))
            .unwrap_or_default();
        if found.is_empty() {
            return Ok(0);
        }
        self.file.save(&found)?;
        Ok(found.len())
    }

    /// Makes the services serve exactly what the list says. A share whose folder the guard refuses is left out (and
    /// said); a service that is missing or not prepared is said too, and the list is kept for when it is there.
    ///
    /// # Errors
    /// If the service refuses the result (it is then left as it was).
    pub fn apply(
        &self,
        shares: &[ShareDef],
        confirmed: bool,
    ) -> Result<Outcome, crate::samba::SambaError> {
        let mut outcome = Outcome::default();
        let mut sections = Vec::new();
        let wants_bin = shares.iter().any(|s| s.served_by("smb") && s.recycle);
        let recycle = wants_bin && self.samba.has_recycle_module();
        if wants_bin && !recycle && self.samba.status().installed {
            outcome.warnings.push(
                "the recycle bin needs the Samba module vfs_recycle (package samba-vfs-modules): until it is installed, what is deleted through Samba goes away at once".to_owned(),
            );
        }
        let wants_apple = shares.iter().any(|s| s.served_by("smb") && s.time_machine);
        let apple = wants_apple && self.samba.has_apple_modules();
        if wants_apple && !apple && self.samba.status().installed {
            outcome.warnings.push(
                "Time Machine needs the Samba modules vfs_fruit, catia and streams_xattr (package samba-vfs-modules): until they are installed, Macs do not see the share as a backup disk".to_owned(),
            );
        }
        let mut any_guest = false;
        let supers = self.file.superusers();
        self.sync_sftp(shares, &supers, &mut outcome);
        self.sync_nfs(shares, &mut outcome);
        self.sync_dlna(shares, &mut outcome);
        self.sync_rsync(shares, &supers, &mut outcome);
        for share in shares.iter().filter(|s| s.served_by("smb")) {
            match (self.check_folder)(&share.path) {
                Ok(path) => {
                    let mut kept = share.clone();
                    let prepared = folder_prepared(&path);
                    kept.path = path;
                    kept.let_in(&supers);
                    sections.push(samba_section_in(&kept, prepared, recycle, apple));
                    any_guest |= share.guest;
                }
                Err(why) => outcome
                    .warnings
                    .push(format!("share {:?} is not served: {why}", share.name)),
            }
        }
        let status = self.samba.status();
        if !status.installed {
            if !sections.is_empty() {
                outcome.warnings.push(
                    "Samba is not installed: the shares are kept and will be served when it is"
                        .to_owned(),
                );
            }
            return Ok(outcome);
        }
        if !status.include_enabled {
            if !sections.is_empty() {
                outcome.warnings.push(
                    "Samba is not prepared for Feroxd yet: the shares are kept and will be served once it is".to_owned(),
                );
            }
            return Ok(outcome);
        }
        let settings = self.file.smb().unwrap_or_default();
        if settings.signing && any_guest {
            outcome.warnings.push(
                "a guest share cannot be signed: signing is not mandatory while one is served"
                    .to_owned(),
            );
        }
        let globals = samba_globals(settings, any_guest, apple);
        let applied = self.samba.apply_generated(&globals, &sections, confirmed)?;
        outcome.warnings.extend(applied.warning);
        Ok(outcome)
    }

    /// DLNA follows the shares too (only when a share uses it, or used it).
    fn sync_dlna(&self, shares: &[ShareDef], outcome: &mut Outcome) {
        let mut checked = Vec::new();
        for share in shares.iter().filter(|s| s.served_by("dlna")) {
            match (self.check_folder)(&share.path) {
                Ok(path) => {
                    let mut kept = share.clone();
                    kept.path = path;
                    checked.push(kept);
                }
                Err(why) => outcome.warnings.push(format!(
                    "share {:?} is not served by DLNA: {why}",
                    share.name
                )),
            }
        }
        match crate::dlna::sync(self.samba.runner(), &checked) {
            Ok(said) => outcome.warnings.extend(said),
            Err(e) => outcome.warnings.push(e),
        }
    }

    /// The rsync daemon follows the shares too (only when a share uses it, or used it).
    fn sync_rsync(&self, shares: &[ShareDef], supers: &[String], outcome: &mut Outcome) {
        let mut checked = Vec::new();
        for share in shares.iter().filter(|s| s.served_by("rsync")) {
            match (self.check_folder)(&share.path) {
                Ok(path) => {
                    let mut kept = share.clone();
                    kept.path = path;
                    kept.let_in(supers);
                    checked.push(kept);
                }
                Err(why) => outcome.warnings.push(format!(
                    "share {:?} is not served by rsync: {why}",
                    share.name
                )),
            }
        }
        let keys = crate::rsync::Keys::beside(self.file.path());
        let done = self.file.rsync().and_then(|settings| {
            crate::rsync::sync(self.samba.runner(), &keys, &settings, &checked)
        });
        match done {
            Ok(said) => outcome.warnings.extend(said),
            Err(e) => outcome.warnings.push(e),
        }
    }

    /// NFS follows the shares too (only when a share uses it, or used it).
    fn sync_nfs(&self, shares: &[ShareDef], outcome: &mut Outcome) {
        let wanted = shares.iter().any(|s| s.served_by("nfs"));
        if !wanted && !Path::new(crate::nfs::EXPORTS).exists() {
            return;
        }
        let mut checked = Vec::new();
        for share in shares.iter().filter(|s| s.served_by("nfs")) {
            match (self.check_folder)(&share.path) {
                Ok(path) => {
                    let mut kept = share.clone();
                    kept.path = path;
                    checked.push(kept);
                }
                Err(why) => outcome.warnings.push(format!(
                    "share {:?} is not served by NFS: {why}",
                    share.name
                )),
            }
        }
        match crate::nfs::sync(self.samba.runner(), &checked) {
            Ok(said) => outcome.warnings.extend(said),
            Err(e) => outcome.warnings.push(e),
        }
    }

    /// SFTP follows the shares too (only when a share uses it, or used it: else nothing is looked at).
    fn sync_sftp(&self, shares: &[ShareDef], supers: &[String], outcome: &mut Outcome) {
        let wanted = shares.iter().any(|s| s.served_by("sftp"));
        if !wanted && !Path::new(crate::sftp::DROP_IN).exists() {
            return;
        }
        let mut checked = Vec::new();
        for share in shares.iter().filter(|s| s.served_by("sftp")) {
            match (self.check_folder)(&share.path) {
                Ok(path) => {
                    let mut kept = share.clone();
                    kept.path = path;
                    kept.let_in(supers);
                    checked.push(kept);
                }
                Err(why) => outcome.warnings.push(format!(
                    "share {:?} is not served by SFTP: {why}",
                    share.name
                )),
            }
        }
        let users = std::fs::read_to_string(crate::accounts::DEFAULT_PASSWD)
            .ok()
            .zip(std::fs::read_to_string(crate::accounts::DEFAULT_GROUP).ok())
            .and_then(|(p, g)| crate::accounts::feroxd_accounts(&p, &g).ok())
            .unwrap_or_default();
        // the accounts that open everything have their folder too (their account is the one of the system)
        let mut users = users;
        if let Ok(groups) = std::fs::read_to_string(crate::accounts::DEFAULT_GROUP) {
            for name in supers {
                if !users.iter().any(|(n, _)| n == name) {
                    users.push((name.clone(), groups_of(&groups, name)));
                }
            }
        }
        let settings = self.file.sftp().unwrap_or_default();
        match crate::sftp::sync(self.samba.runner(), settings, &users, &checked) {
            Ok(said) => outcome.warnings.extend(said),
            Err(e) => outcome.warnings.push(e),
        }
    }

    /// Gives the folders of the shares whose size changed (or that are new with a size) their limit. The limit lives in
    /// the file system, so nothing is done again at the next start.
    fn set_sizes(
        &self,
        before: &[ShareDef],
        after: &[ShareDef],
    ) -> Result<(), crate::samba::SambaError> {
        let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        for share in after {
            let old = before
                .iter()
                .find(|b| b.name == share.name)
                .and_then(|b| b.quota);
            if share.quota == old {
                continue;
            }
            let path =
                (self.check_folder)(&share.path).map_err(crate::samba::SambaError::invalid)?;
            crate::quota::apply(
                self.samba.runner(),
                &mountinfo,
                Path::new(&path),
                share.quota,
            )
            .map_err(|e| {
                crate::samba::SambaError::invalid(format!("share {:?}: {e}", share.name))
            })?;
        }
        Ok(())
    }

    /// Applies what the file says now (after it was read again, or when Feroxd starts).
    ///
    /// # Errors
    /// If the file cannot be read or the service refuses the result.
    pub fn apply_file(&self, confirmed: bool) -> Result<Outcome, String> {
        let shares = self.file.all()?;
        self.apply(&shares, confirmed).map_err(|e| e.to_string())
    }

    /// Changes the list with `change`, makes the services follow, and writes the file. When the services refuse,
    /// nothing is written.
    ///
    /// # Errors
    /// What `change` says, what is wrong with the result, or what the service refuses.
    pub fn change(
        &self,
        confirmed: bool,
        change: impl FnOnce(&mut Vec<ShareDef>) -> Result<(), crate::samba::SambaError>,
    ) -> Result<Outcome, crate::samba::SambaError> {
        let before = self.file.all().map_err(crate::samba::SambaError::failed)?;
        let mut after = before.clone();
        change(&mut after)?;
        check_all(&after).map_err(crate::samba::SambaError::invalid)?;
        self.set_sizes(&before, &after)?;
        let outcome = self.apply(&after, confirmed)?;
        if let Err(e) = self.file.save(&after) {
            // the services already serve the new list: put them back as the file says
            let _ = self.apply(&before, confirmed);
            return Err(crate::samba::SambaError::failed(e));
        }
        Ok(outcome)
    }
}

/// Sets a value of a table, keeping the comments around it when it was there already, and leaving it alone when it
/// does not change.
fn set_kept(table: &mut Table, key: &str, new: toml_edit::Value) {
    match table.get_mut(key).and_then(Item::as_value_mut) {
        Some(old) if old.to_string().trim() == new.to_string().trim() => {}
        Some(old) => {
            let decor = old.decor().clone();
            *old = new;
            *old.decor_mut() = decor;
        }
        None => {
            table.insert(key, value(new));
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
