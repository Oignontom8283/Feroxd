//! DLNA / UPnP media: the minidlna server (`minidlna` on Debian) shows the pictures, music and videos of the shares that
//! use it to TVs, consoles and phones of the network. Feroxd writes the folders into a block of the configuration of
//! minidlna, [`CONFIG`], between two marks; the rest of the file is not touched.
//!
//! DLNA has no accounts: whoever is on the network sees what a DLNA share holds. That is what turning it on for a share
//! means.

use crate::shares::ShareDef;
use feroxd_sys::exec::Runner;
use std::path::Path;
use std::time::Duration;

/// The configuration of minidlna.
pub const CONFIG: &str = "/etc/minidlna.conf";
const BEGIN: &str = "# BEGIN feroxd (written from shares.toml: changes made between the marks are lost)";
const END: &str = "# END feroxd";
const PROGRAM: &str = "/usr/sbin/minidlnad";

/// The block of the configuration: one folder per share.
#[must_use]
pub fn block(shares: &[ShareDef]) -> String {
    let mut out = String::new();
    for share in shares.iter().filter(|s| s.served_by("dlna")) {
        // one line per folder: a name with a line break would write another setting
        if !share.path.contains(['\n', '\r']) {
            out.push_str(&format!("media_dir={}\n", share.path));
        }
    }
    if out.is_empty() {
        return out;
    }
    format!("{BEGIN}\n{out}{END}\n")
}

/// The configuration with our block replaced by `block` (or removed when it is empty). What is outside the marks stays.
#[must_use]
pub fn merge(existing: &str, block: &str) -> String {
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
    if block.is_empty() {
        while kept.ends_with("\n\n") {
            kept.pop();
        }
        return kept;
    }
    if !kept.is_empty() && !kept.ends_with("\n\n") {
        kept.push('\n');
    }
    kept + block
}

/// Makes minidlna show what the shares say. `shares` are those served by DLNA whose folder was checked. Gives what the
/// journal should be told.
///
/// # Errors
/// When the configuration cannot be written or the server does not restart.
pub fn sync(runner: &dyn Runner, shares: &[ShareDef]) -> Result<Vec<String>, String> {
    let mut said = Vec::new();
    let path = Path::new(CONFIG);
    let wanted = shares.iter().any(|s| s.served_by("dlna"));
    let before = std::fs::read_to_string(path).ok();
    let had_block = before.as_deref().is_some_and(|t| t.contains(BEGIN));
    if !wanted && !had_block {
        return Ok(said);
    }
    let installed = if runner.is_real() {
        Path::new(PROGRAM).is_file()
    } else {
        runner.run("minidlnad", &["-V"], Duration::from_secs(5)).is_ok()
    };
    if !installed {
        if wanted {
            said.push("DLNA is not installed (Settings, or apt install minidlna): the DLNA shares are kept and will be served when it is".to_owned());
        }
        return Ok(said);
    }
    let existing = before.unwrap_or_default();
    let text = merge(&existing, &block(shares));
    if text == existing {
        return Ok(said);
    }
    crate::fsutil::write_atomic(path, &text, 0o644).map_err(|e| format!("cannot write {CONFIG}: {e}"))?;
    if wanted {
        // the server runs as its own account: it reads the folders as a member of the group of the shares
        let _ = runner.run("usermod", &["-aG", crate::shares::SHARE_GROUP, "minidlna"], Duration::from_secs(10));
    }
    let out = runner
        .run("systemctl", &["restart", "minidlna"], Duration::from_secs(60))
        .map_err(|e| format!("systemctl: {e}"))?;
    if !out.success() {
        return Err(format!("minidlna did not restart: {}", out.explanation()));
    }
    Ok(said)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn share(name: &str, path: &str, services: &[&str]) -> ShareDef {
        let mut s: ShareDef = toml::from_str(&format!(
            "path = {path:?}\nservices = [{}]\n",
            services.iter().map(|x| format!("{x:?}")).collect::<Vec<_>>().join(",")
        ))
        .unwrap();
        s.name = name.into();
        s
    }

    #[test]
    fn only_the_dlna_shares_are_listed() {
        let b = block(&[share("A", "/srv/volumes/data/Media", &["dlna"]), share("B", "/srv/volumes/data/Docs", &["smb"])]);
        assert!(b.contains("media_dir=/srv/volumes/data/Media\n") && !b.contains("Docs"), "{b}");
        assert!(block(&[share("B", "/x", &["smb"])]).is_empty());
        assert!(block(&[share("C", "/x\nuser=root", &["dlna"])]).is_empty());
    }

    #[test]
    fn our_block_is_replaced_and_the_rest_stays() {
        let original = "port=8200\nmedia_dir=/var/lib/minidlna\n";
        let one = merge(original, &block(&[share("A", "/m", &["dlna"])]));
        assert!(one.starts_with(original) && one.contains("media_dir=/m"));
        let two = merge(&one, &block(&[share("A", "/n", &["dlna"])]));
        assert!(two.contains("media_dir=/n") && !two.contains("media_dir=/m"), "{two}");
        assert_eq!(two.matches(BEGIN).count(), 1);
        assert_eq!(merge(&two, ""), original);
    }
}
