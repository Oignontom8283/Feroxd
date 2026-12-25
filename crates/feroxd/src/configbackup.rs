//! A copy of everything Feroxd was told, in one file: the settings, the shares, the accounts of the interface, the keys
//! and certificates, and the lists kept in the state folder. Only text files, at fixed places: what a copy says can
//! never be written anywhere else.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The files beside the configuration file (that one aside).
const BESIDE: &[&str] = &["shares.toml", "users.toml", "rsync.secrets"];
/// The files of the state folder. The rules of the firewall in force are left out on purpose: a restored machine
/// applies its rules again, with the way back that protects from a lockout.
const STATE: &[&str] = &["app-keys", "s3-keys", "backups", "schedule", "devices", "vpn", "iscsi", "firewall", "share-links", "names.toml", "updates.toml"];
const CONFIG: &str = "config/config.toml";
const FORMAT: u32 = 1;
/// The most a copy may weigh.
pub const MAX_SIZE: usize = 4 * 1024 * 1024;

/// Where the files are.
pub struct Places<'a> {
    pub config: &'a Path,
    pub state_dir: &'a Path,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Copy {
    feroxd_configuration: u32,
    version: String,
    files: BTreeMap<String, String>,
}

/// A name of a folder or a file of the certificates: nothing that leaves the folder, nothing hidden.
fn plain(name: &str) -> bool {
    !name.is_empty() && name.len() <= 100 && !name.starts_with('.') && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

impl Places<'_> {
    /// Where the file `name` of a copy goes; `None` when a copy has no such file.
    fn of(&self, name: &str) -> Option<PathBuf> {
        if name == CONFIG {
            return Some(self.config.to_owned());
        }
        match name.split('/').collect::<Vec<_>>()[..] {
            ["config", file] if BESIDE.contains(&file) => Some(self.config.with_file_name(file)),
            ["config", "certs", cert, file] if plain(cert) && plain(file) => Some(self.config.with_file_name("certs").join(cert).join(file)),
            ["state", file] if STATE.contains(&file) => Some(self.state_dir.join(file)),
            _ => None,
        }
    }

    fn names(&self) -> io::Result<Vec<String>> {
        let mut names: Vec<String> = std::iter::once(CONFIG.to_owned())
            .chain(BESIDE.iter().map(|f| format!("config/{f}")))
            .chain(STATE.iter().map(|f| format!("state/{f}")))
            .collect();
        let certs = self.config.with_file_name("certs");
        let list = |dir: &Path| -> io::Result<Vec<String>> {
            match fs::read_dir(dir) {
                Ok(entries) => Ok(entries.filter_map(Result::ok).filter_map(|e| e.file_name().into_string().ok()).filter(|n| plain(n)).collect()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
                Err(e) => Err(e),
            }
        };
        for cert in list(&certs)? {
            if certs.join(&cert).is_dir() {
                names.extend(list(&certs.join(&cert))?.into_iter().map(|file| format!("config/certs/{cert}/{file}")));
            }
        }
        Ok(names)
    }
}

/// The copy of what is there now. It holds every secret: passwords of the accounts (hashed), keys, private keys.
///
/// # Errors
/// If a file cannot be read, or they weigh too much.
pub fn export(places: &Places) -> Result<String, String> {
    let mut files = BTreeMap::new();
    for name in places.names().map_err(|e| format!("certificates: {e}"))? {
        let Some(path) = places.of(&name) else { continue };
        match fs::read_to_string(&path) {
            Ok(text) => {
                files.insert(name, text);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    let copy = Copy { feroxd_configuration: FORMAT, version: env!("CARGO_PKG_VERSION").to_owned(), files };
    let text = serde_json::to_string_pretty(&copy).map_err(|e| e.to_string())?;
    if text.len() > MAX_SIZE {
        return Err("the configuration is too large for one copy".to_owned());
    }
    Ok(text)
}

/// Puts the files of a copy in their places. Everything is checked before the first one is written, and what a file
/// replaces is kept beside it as `NAME.before-restore`. Gives the files written.
///
/// # Errors
/// If it is not a copy of this program, holds a file it should not, or settings that are not right.
pub fn restore(places: &Places, text: &str) -> Result<Vec<String>, String> {
    if text.len() > MAX_SIZE {
        return Err("this file is too large".to_owned());
    }
    let copy: Copy = serde_json::from_str(text).map_err(|e| format!("this is not a copy of a configuration of Feroxd: {e}"))?;
    if copy.feroxd_configuration != FORMAT {
        return Err("this copy was made by another version of Feroxd, which wrote it differently".to_owned());
    }
    // a machine set up anew: the state folder is the one the settings of the copy name
    let named = copy.files.get(CONFIG).and_then(|text| {
        let explicit = toml::from_str::<toml::Table>(text).ok()?.contains_key("state_dir");
        crate::config::Config::from_toml(text).ok().filter(|_| explicit).map(|c| c.state_dir)
    });
    let places = Places { config: places.config, state_dir: named.as_deref().unwrap_or(places.state_dir) };
    let mut writes = Vec::new();
    for (name, content) in &copy.files {
        let path = places.of(name).ok_or_else(|| format!("{name:?} is not a file of the configuration"))?;
        match name.as_str() {
            CONFIG => drop(crate::config::Config::from_toml(content).map_err(|e| format!("{name}: {e}"))?),
            "config/shares.toml" => drop(crate::shares::parse(content).map_err(|e| format!("{name}: {e}"))?),
            _ => {}
        }
        writes.push((name.clone(), path, content));
    }
    if writes.is_empty() {
        return Err("this copy is empty".to_owned());
    }
    for (name, path, content) in &writes {
        let failed = |e: io::Error| format!("{name} could not be written: {e}");
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(failed)?;
        }
        if let Ok(before) = fs::read_to_string(path) {
            let mut kept = path.file_name().unwrap_or_default().to_os_string();
            kept.push(".before-restore");
            crate::fsutil::write_private(&path.with_file_name(kept), &before).map_err(failed)?;
        }
        crate::fsutil::write_private(path, content).map_err(failed)?;
    }
    Ok(writes.into_iter().map(|(name, ..)| name).collect())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn a_copy_brings_everything_back_and_keeps_what_it_replaces() {
        let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let places = |d: &Path| (d.join("etc/config.toml"), d.join("state"));
        let (config, state) = places(from.path());
        write(&config, "auth = \"none\"\n");
        write(&config.with_file_name("shares.toml"), "");
        write(&config.with_file_name("certs").join("nas").join("key.pem"), "KEY");
        write(&state.join("schedule"), "a task");
        write(&state.join("sessions"), "not copied");
        write(&state.join("firewall-active"), "not copied");
        let copy = export(&Places { config: &config, state_dir: &state }).unwrap();
        assert!(!copy.contains("not copied"));
        let (config, state) = places(to.path());
        write(&config, "auth = \"password\"\npassword = \"old one\"\n");
        let written = restore(&Places { config: &config, state_dir: &state }, &copy).unwrap();
        assert_eq!(written.len(), 4, "{written:?}");
        assert_eq!(fs::read_to_string(&config).unwrap(), "auth = \"none\"\n");
        assert!(fs::read_to_string(config.with_file_name("config.toml.before-restore")).unwrap().contains("old one"));
        assert_eq!(fs::read_to_string(config.with_file_name("certs").join("nas").join("key.pem")).unwrap(), "KEY");
        assert_eq!(fs::read_to_string(state.join("schedule")).unwrap(), "a task");
    }

    #[test]
    fn the_state_folder_the_copy_names_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let (config, named) = (dir.path().join("etc/config.toml"), dir.path().join("named"));
        let settings = format!("auth = \"none\"\nstate_dir = {:?}\n", named.display().to_string());
        let files = [(CONFIG.to_owned(), settings), ("state/schedule".to_owned(), "a task".to_owned())].into_iter().collect();
        let copy = serde_json::to_string(&Copy { feroxd_configuration: FORMAT, version: String::new(), files }).unwrap();
        restore(&Places { config: &config, state_dir: &dir.path().join("elsewhere") }, &copy).unwrap();
        assert_eq!(fs::read_to_string(named.join("schedule")).unwrap(), "a task");
    }

    #[test]
    fn a_copy_writes_nowhere_else_and_nothing_when_it_is_wrong() {
        let dir = tempfile::tempdir().unwrap();
        let (config, state) = (dir.path().join("etc/config.toml"), dir.path().join("state"));
        let places = Places { config: &config, state_dir: &state };
        let copy = |files: &[(&str, &str)]| {
            let files = files.iter().map(|(n, c)| ((*n).to_owned(), (*c).to_owned())).collect();
            serde_json::to_string(&Copy { feroxd_configuration: FORMAT, version: String::new(), files }).unwrap()
        };
        for name in ["../x", "/etc/passwd", "config/../x", "config/certs/../x", "config/certs/a/.x", "config/passwd", "state/sessions", "state/firewall-active"] {
            let text = copy(&[("state/schedule", "kept out"), (name, "x")]);
            assert!(restore(&places, &text).is_err(), "{name}");
        }
        assert!(restore(&places, &copy(&[("state/schedule", "x"), (CONFIG, "nonsense = 1\n")])).is_err());
        assert!(restore(&places, "not json").is_err());
        assert!(restore(&places, &copy(&[])).is_err());
        assert!(!state.exists() && !config.exists());
    }
}
