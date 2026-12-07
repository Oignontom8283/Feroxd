//! NFS: the kernel server of Linux (`nfs-kernel-server` on Debian) serves the shares that use it. Feroxd writes the
//! list of what is exported, [`EXPORTS`], and has it taken into account with `exportfs -ra`; the rest of the machine's
//! exports (`/etc/exports`) is not touched.
//!
//! NFS knows computers, not accounts: a share says which computers may mount it (an address, a network, a name), each
//! with its right, and what becomes of the accounts of those computers ([`Squash`]). Proxmox needs `none`: its root
//! stays root on the share.

use crate::shares::{Right, ShareDef};
use feroxd_sys::exec::Runner;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

/// The exports of Feroxd (the server reads every `*.exports` of the folder).
pub const EXPORTS: &str = "/etc/exports.d/feroxd.exports";

/// What becomes of the accounts of a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Squash {
    /// The root of a client is nobody here; the others keep their numbers (the usual way).
    #[default]
    Root,
    /// Every account keeps its number, root too (Proxmox, a client that is trusted).
    None,
    /// Every account of a client is nobody of the group of the shares ([`crate::shares::SHARE_GROUP`]): what they write
    /// can be used by the others.
    All,
}

impl Squash {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::None => "none",
            Self::All => "all",
        }
    }
}

/// Is this a client NFS understands: an address, a network (`192.168.1.0/24`), a name (`pve.lan`, `*.lan`) or `*`?
///
/// # Errors
/// What is wrong with it.
pub fn check_client(client: &str) -> Result<(), String> {
    let fine = !client.is_empty()
        && client.len() <= 253
        && !client.starts_with('-')
        && client
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".:/*?-_[]".contains(c));
    if fine {
        Ok(())
    } else {
        Err(format!(
            "{client:?} is not a computer for NFS: an address, a network such as 192.168.1.0/24, a name, or *"
        ))
    }
}

/// The line of a share in the exports, or None when no computer may mount it.
#[must_use]
pub fn export_line(share: &ShareDef, share_gid: Option<u32>) -> Option<String> {
    if share.nfs_clients.is_empty() {
        return None;
    }
    let squash = match share.nfs_squash {
        Squash::Root => "root_squash".to_owned(),
        Squash::None => "no_root_squash".to_owned(),
        Squash::All => match share_gid {
            Some(gid) => format!("all_squash,anonuid=65534,anongid={gid}"),
            None => "all_squash".to_owned(),
        },
    };
    let clients: Vec<String> = share
        .nfs_clients
        .iter()
        .map(|(who, right)| {
            let mode = if *right == Right::Write { "rw" } else { "ro" };
            format!("{who}({mode},sync,no_subtree_check,{squash})")
        })
        .collect();
    let path = share.path.replace('\\', "\\\\").replace('"', "\\\"");
    Some(format!("\"{path}\" {}", clients.join(" ")))
}

/// The whole file of the exports of Feroxd.
#[must_use]
pub fn exports(shares: &[ShareDef], share_gid: Option<u32>) -> String {
    let mut out =
        String::from("# Written by Feroxd from shares.toml: changes made here are lost.\n");
    for share in shares.iter().filter(|s| s.served_by("nfs")) {
        if let Some(line) = export_line(share, share_gid) {
            out.push_str(&format!("# {}\n{line}\n", share.name));
        }
    }
    out
}

/// Makes the server export what the shares say. `shares` are those served by NFS whose folder was checked. Gives what
/// the journal should be told.
///
/// # Errors
/// When the file cannot be written or the server refuses it.
pub fn sync(runner: &dyn Runner, shares: &[ShareDef]) -> Result<Vec<String>, String> {
    let mut said = Vec::new();
    let path = Path::new(EXPORTS);
    for share in shares
        .iter()
        .filter(|s| s.served_by("nfs") && s.nfs_clients.is_empty())
    {
        said.push(format!(
            "share {:?} is served by NFS but no computer may mount it: give it one",
            share.name
        ));
    }
    let wanted = shares
        .iter()
        .any(|s| s.served_by("nfs") && !s.nfs_clients.is_empty());
    let text = exports(shares, crate::shares::share_group_id());
    let before = std::fs::read_to_string(path).ok();
    if !wanted && before.is_none() {
        return Ok(said);
    }
    let installed = runner.is_real() && Path::new("/usr/sbin/exportfs").is_file()
        || !runner.is_real()
            && runner
                .run("exportfs", &["-h"], Duration::from_secs(5))
                .is_ok();
    if wanted && !installed {
        said.push("NFS is not installed (Settings, or apt install nfs-kernel-server): the NFS shares are kept and will be served when it is".to_owned());
        return Ok(said);
    }
    if before.as_deref() == Some(text.as_str()) {
        return Ok(said);
    }
    if wanted {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
        }
        crate::fsutil::write_atomic(path, &text, 0o644)
            .map_err(|e| format!("cannot write {EXPORTS}: {e}"))?;
    } else {
        std::fs::remove_file(path).map_err(|e| format!("cannot remove {EXPORTS}: {e}"))?;
    }
    if installed {
        let out = runner
            .run("exportfs", &["-ra"], Duration::from_secs(60))
            .map_err(|e| format!("exportfs: {e}"))?;
        if !out.success() {
            return Err(format!(
                "the NFS server refused the exports: {}",
                out.explanation()
            ));
        }
        // exportfs says what it did not like without failing
        said.extend(
            out.stderr
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| format!("NFS: {}", l.trim())),
        );
    }
    Ok(said)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn share(clients: &[(&str, Right)], squash: Squash) -> ShareDef {
        let mut s: ShareDef =
            toml::from_str("path = \"/srv/volumes/data/VM disks\"\nservices = [\"nfs\"]\n")
                .unwrap();
        s.name = "VMs".into();
        s.nfs_clients = clients.iter().map(|(w, r)| ((*w).to_owned(), *r)).collect();
        s.nfs_squash = squash;
        s
    }

    #[test]
    fn a_share_becomes_one_line_with_each_computer_and_its_right() {
        let s = share(
            &[("192.168.1.0/24", Right::Read), ("pve.lan", Right::Write)],
            Squash::None,
        );
        assert_eq!(
            export_line(&s, None).unwrap(),
            "\"/srv/volumes/data/VM disks\" 192.168.1.0/24(ro,sync,no_subtree_check,no_root_squash) pve.lan(rw,sync,no_subtree_check,no_root_squash)"
        );
        let s = share(&[("*", Right::Write)], Squash::All);
        assert!(
            export_line(&s, Some(990))
                .unwrap()
                .ends_with("*(rw,sync,no_subtree_check,all_squash,anonuid=65534,anongid=990)")
        );
        assert!(export_line(&share(&[], Squash::Root), None).is_none());
    }

    #[test]
    fn only_the_shares_served_by_nfs_are_exported() {
        let mut off = share(&[("*", Right::Read)], Squash::Root);
        off.enabled = false;
        let mut smb = share(&[("*", Right::Read)], Squash::Root);
        smb.services = vec!["smb".into()];
        let on = share(&[("10.0.0.0/8", Right::Write)], Squash::Root);
        let text = exports(&[off, smb, on], None);
        assert_eq!(
            text.lines().filter(|l| !l.starts_with('#')).count(),
            1,
            "{text}"
        );
        assert!(text.contains("10.0.0.0/8(rw,sync,no_subtree_check,root_squash)"));
    }

    #[test]
    fn clients_are_checked() {
        for good in [
            "192.168.1.10",
            "192.168.1.0/24",
            "fd00::/64",
            "pve.lan",
            "*.lan",
            "*",
        ] {
            assert!(check_client(good).is_ok(), "{good}");
        }
        for bad in ["", "a b", "x(rw)", "-o", "a,b", "\"x\""] {
            assert!(check_client(bad).is_err(), "{bad}");
        }
    }
}
