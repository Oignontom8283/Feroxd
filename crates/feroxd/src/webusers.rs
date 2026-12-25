//! The users who can log in to the interface, and what they may do.
//!
//! This is the one thing Feroxd keeps for itself, because Linux and Samba know nothing about it: a password for the
//! interface and a list of permissions for each user, in `users.toml` beside the configuration file (readable by
//! root only). The file is the truth: it is read again whenever it changes, so the commands and the running service
//! always agree.
//!
//! The administrator, `admin`, is not in this file: its password is in the configuration file and it holds every
//! permission.

use crate::permissions;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, value};

/// The name of the administrator, which is not an account of Linux or Samba.
pub const ADMIN: &str = "admin";

const HEADER: &str = "# The users of the interface of Feroxd: their password and their permissions.\n# Written by Feroxd (feroxd user ...); read again by the service when it changes.\n";

/// What is kept for one user.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Record {
    /// The password for the interface, as an Argon2id hash.
    pub hashed_password: String,
    /// What the user may do.
    pub permissions: Vec<String>,
    /// What this account asks of its password, beside the global level (not a permission).
    pub password_level: Option<crate::auth::LevelRule>,
    /// What this account is asked about the second step of the login (not a permission).
    pub totp: Option<TotpRule>,
    /// The secret of the authenticator application, once the person has proved they have it (base32).
    pub totp_secret: String,
    /// A secret being set up: not used until a code of it is typed.
    pub totp_pending: String,
    /// Fingerprints of the recovery codes that were not used yet.
    pub totp_recovery: Vec<String>,
    /// The last step (30 seconds since 1970) of a code accepted: a code is never accepted twice.
    pub totp_last: u64,
    /// The account may not use the web interface (Samba, SFTP, WebDAV and FTP are not concerned). Not a permission.
    pub web_disabled: bool,
}

/// What an account is asked about the one-time code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TotpRule {
    /// The account must have it, whatever the global setting says.
    Required,
    /// The account does not need it, though the global setting asks for it.
    Exempt,
}

impl Record {
    /// Has the person set up an authenticator application?
    #[must_use]
    pub fn has_totp(&self) -> bool {
        !self.totp_secret.is_empty()
    }
}

/// The second step of a login, as it is kept for an account.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SecondStep {
    /// The secret in use (base32; empty: none).
    pub secret: String,
    /// A secret being set up.
    pub pending: String,
    /// Fingerprints of the recovery codes not used yet.
    pub recovery: Vec<String>,
    /// The last step of a code accepted.
    pub last: u64,
}

/// What a person chose to see, kept apart from their permissions.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Prefs {
    /// The widgets of the home page, in order. Empty means the person never chose: the default set is shown.
    pub home: Vec<String>,
    /// How the person left the file explorer.
    pub explorer: Option<ExplorerPrefs>,
}

/// How a person left the file explorer: the view, the columns and their widths, the order, what is shown.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExplorerPrefs {
    pub view: String,
    pub columns: Vec<ExplorerColumn>,
    pub sort: String,
    pub desc: bool,
    pub hidden: bool,
    pub extensions: bool,
    pub compact: bool,
    /// The preview pane is open.
    #[serde(default)]
    pub preview: bool,
    /// The view of "This NAS", the list of the shares.
    #[serde(default = "default_drives_view")]
    pub drives_view: String,
    /// The folders with a view or an order of their own, the one changed last at the end.
    #[serde(default)]
    pub folders: Vec<FolderView>,
}

/// A folder with a view or an order of its own: its place is the share, then the path in it (`Docs/Factures`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FolderView {
    pub place: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desc: Option<bool>,
}

/// How many folders may keep a view of their own (the explorer forgets the oldest beyond).
pub const FOLDER_VIEWS_LIMIT: usize = 500;

fn default_drives_view() -> String {
    "tiles".to_owned()
}

/// A column of the details view of the explorer, and its width in pixels.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExplorerColumn {
    pub id: String,
    pub width: u32,
}

/// The views and the columns the explorer knows (see ui/explorer/model.js).
pub const EXPLORER_VIEWS: [&str; 6] = [
    "details",
    "tiles",
    "list",
    "icons-small",
    "icons-medium",
    "icons-large",
];
pub const EXPLORER_COLUMNS: [&str; 5] = ["name", "modified", "type", "size", "extension"];

impl ExplorerPrefs {
    /// Refuses what the explorer would not know what to do with.
    ///
    /// # Errors
    /// A view, a column or a sort that does not exist, a column twice, a width out of 40–2000 pixels.
    pub fn check(&self) -> Result<(), String> {
        if !EXPLORER_VIEWS.contains(&self.view.as_str()) {
            return Err(format!("{:?} is not a view of the explorer", self.view));
        }
        if !EXPLORER_VIEWS.contains(&self.drives_view.as_str()) {
            return Err(format!(
                "{:?} is not a view of the explorer",
                self.drives_view
            ));
        }
        if !EXPLORER_COLUMNS.contains(&self.sort.as_str()) {
            return Err(format!("{:?} is not a column of the explorer", self.sort));
        }
        if self.columns.is_empty() || self.columns.len() > EXPLORER_COLUMNS.len() {
            return Err("the explorer needs between one column and all of them".to_owned());
        }
        for (i, c) in self.columns.iter().enumerate() {
            if !EXPLORER_COLUMNS.contains(&c.id.as_str()) {
                return Err(format!("{:?} is not a column of the explorer", c.id));
            }
            if self.columns[..i].iter().any(|o| o.id == c.id) {
                return Err(format!("the column {:?} is given twice", c.id));
            }
            if !(40..=2000).contains(&c.width) {
                return Err(format!(
                    "the column {:?} must be 40 to 2000 pixels wide",
                    c.id
                ));
            }
        }
        if self.folders.len() > FOLDER_VIEWS_LIMIT {
            return Err(format!(
                "at most {FOLDER_VIEWS_LIMIT} folders keep a view of their own"
            ));
        }
        for f in &self.folders {
            if f.place.is_empty() || f.place.len() > 4096 {
                return Err("the place of a folder is empty or too long".to_owned());
            }
            if let Some(v) = &f.view
                && !EXPLORER_VIEWS.contains(&v.as_str())
            {
                return Err(format!("{v:?} is not a view of the explorer"));
            }
            if let Some(c) = &f.sort
                && !EXPLORER_COLUMNS.contains(&c.as_str())
            {
                return Err(format!("{c:?} is not a column of the explorer"));
            }
        }
        Ok(())
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FileContent {
    #[serde(default)]
    users: BTreeMap<String, Record>,
    #[serde(default)]
    prefs: BTreeMap<String, Prefs>,
}

/// The widgets the home page can show, in the order of the default layout.
pub const HOME_WIDGETS: [&str; 15] = [
    "my_shares",
    "uptime",
    "load",
    "cpu_graph",
    "memory_graph",
    "cpu_bar",
    "memory_bar",
    "storage_bars",
    "raid",
    "disks",
    "temperatures",
    "fans",
    "last_alert",
    "last_update",
    "ups",
];

/// The widgets shown to somebody who never chose.
pub const DEFAULT_HOME: [&str; 10] = [
    "my_shares",
    "uptime",
    "cpu_graph",
    "memory_graph",
    "storage_bars",
    "raid",
    "temperatures",
    "fans",
    "last_alert",
    "ups",
];

/// Checks a list of widgets somebody wants to see.
///
/// # Errors
/// If a word is not a widget, or one is given twice.
pub fn validate_widgets(list: &[String]) -> Result<(), String> {
    let ids: Vec<&str> = list
        .iter()
        .map(|w| w.split_once(':').map_or(w.as_str(), |(id, _)| id))
        .collect();
    for (i, w) in list.iter().enumerate() {
        // a widget is its name, or its name and how many columns it takes: `cpu_graph:2`
        let id = ids[i];
        if !HOME_WIDGETS.contains(&id) {
            return Err(format!("{w:?} is not something the home page can show"));
        }
        if let Some((_, width)) = w.split_once(':') {
            if !["1", "2", "3"].contains(&width) {
                return Err(format!("{w:?}: a widget is 1, 2 or 3 columns wide"));
            }
        }
        if ids[..i].contains(&id) {
            return Err(format!("{id:?} is given twice"));
        }
    }
    Ok(())
}

/// A top-level table of the document, created if it is not there, and written without its own header.
fn implicit_table<'d>(doc: &'d mut DocumentMut, name: &str) -> Result<&'d mut Table, String> {
    let table = doc
        .entry(name)
        .or_insert_with(|| {
            let mut t = Table::new();
            t.set_implicit(true);
            Item::Table(t)
        })
        .as_table_mut()
        .ok_or_else(|| format!("the file has a {name:?} that is not a table"))?;
    table.set_implicit(true);
    Ok(table)
}

type Cache = Option<BTreeMap<String, Record>>;

/// The file of the users of the interface.
pub struct WebUsers {
    path: PathBuf,
    cache: Mutex<Cache>,
    write: Mutex<()>,
}

impl WebUsers {
    /// The file at `path` (it does not have to exist: nobody has a login then).
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            cache: Mutex::new(None),
            write: Mutex::new(()),
        }
    }

    /// The file that goes with a configuration file: `users.toml` in the same folder.
    #[must_use]
    pub fn beside(config_path: &Path) -> PathBuf {
        config_path.with_file_name("users.toml")
    }

    fn read_file(&self) -> Result<BTreeMap<String, Record>, String> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => toml::from_str::<FileContent>(&text)
                .map(|f| f.users)
                .map_err(|e| format!("{} cannot be read: {e}", self.path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(format!("cannot read {}: {e}", self.path.display())),
        }
    }

    /// Everybody, as the file said when it was last read. It is read once, then kept in memory: a change made by hand
    /// is seen after [`WebUsers::reload`] (`feroxd reload`).
    ///
    /// # Errors
    /// If the file has not been read yet and cannot be read or understood.
    pub fn all(&self) -> Result<BTreeMap<String, Record>, String> {
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(users) = cache.as_ref() {
            return Ok(users.clone());
        }
        let users = self.read_file()?;
        *cache = Some(users.clone());
        Ok(users)
    }

    /// Reads the file again. When it is not acceptable, what was in memory stays.
    ///
    /// # Errors
    /// What is wrong with the file.
    pub fn reload(&self) -> Result<(), String> {
        let users = self.read_file()?;
        *self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(users);
        Ok(())
    }

    /// One user.
    ///
    /// # Errors
    /// If the file cannot be read.
    pub fn get(&self, name: &str) -> Result<Option<Record>, String> {
        Ok(self.all()?.remove(name))
    }

    /// Changes the file: reads it, lets `change` edit the document, writes it back whole.
    fn edit_doc(
        &self,
        change: impl FnOnce(&mut DocumentMut) -> Result<(), String>,
    ) -> Result<(), String> {
        let _w = self
            .write
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (text, created) = match std::fs::read_to_string(&self.path) {
            Ok(t) => (t, false),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (String::new(), true),
            Err(e) => return Err(format!("cannot read {}: {e}", self.path.display())),
        };
        // the file must be understood before it is modified
        toml::from_str::<FileContent>(&text)
            .map_err(|e| format!("{} cannot be read: {e}", self.path.display()))?;
        let mut doc: DocumentMut = text
            .parse()
            .map_err(|e: toml_edit::TomlError| e.to_string())?;
        change(&mut doc)?;
        let out = if created {
            format!("{HEADER}\n{doc}")
        } else {
            doc.to_string()
        };
        crate::fsutil::write_private(&self.path, &out)
            .map_err(|e| format!("cannot write {}: {e}", self.path.display()))?;
        *self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        Ok(())
    }

    /// Changes the `[users]` table.
    fn edit(&self, change: impl FnOnce(&mut Table) -> Result<(), String>) -> Result<(), String> {
        self.edit_doc(|doc| change(implicit_table(doc, "users")?))
    }

    /// Gives a user a password for the interface (creating the user without permissions if it is new).
    ///
    /// # Errors
    /// If the file cannot be read or written.
    pub fn set_password_hash(&self, name: &str, hash: &str) -> Result<(), String> {
        self.edit(|users| {
            let user = users
                .entry(name)
                .or_insert_with(|| {
                    let mut t = Table::new();
                    t["hashed_password"] = value("");
                    // a new login starts with the permissions ticked by default
                    let mut defaults = Array::new();
                    crate::permissions::DEFAULTS
                        .iter()
                        .for_each(|p| defaults.push(*p));
                    t["permissions"] = value(defaults);
                    Item::Table(t)
                })
                .as_table_mut()
                .ok_or_else(|| format!("{name} is not a table in the file"))?;
            user["hashed_password"] = value(hash);
            Ok(())
        })
    }

    /// Sets what a user may do.
    ///
    /// # Errors
    /// If the user has no login, a word is not a permission, or the file cannot be read or written.
    pub fn set_permissions(&self, name: &str, list: &[String]) -> Result<(), String> {
        let list = permissions::validate(list)?;
        self.edit(|users| {
            let user = users
                .get_mut(name)
                .and_then(Item::as_table_mut)
                .ok_or_else(|| format!("{name} has no login for the interface"))?;
            let mut array = Array::new();
            for p in &list {
                array.push(p.as_str());
            }
            user["permissions"] = value(array);
            Ok(())
        })
    }

    /// Sets what an account asks of its password (`None`: nothing more than the global level).
    ///
    /// # Errors
    /// If the user has no login, or the file cannot be read or written.
    pub fn set_password_rule(
        &self,
        name: &str,
        rule: Option<crate::auth::LevelRule>,
    ) -> Result<(), String> {
        self.edit(|users| {
            let user = users
                .get_mut(name)
                .and_then(Item::as_table_mut)
                .ok_or_else(|| format!("{name} has no login for the interface"))?;
            match rule {
                Some(r) => {
                    let word = match r {
                        crate::auth::LevelRule::Weak => "weak",
                        crate::auth::LevelRule::Medium => "medium",
                        crate::auth::LevelRule::High => "high",
                        crate::auth::LevelRule::Exempt => "exempt",
                    };
                    user["password_level"] = value(word);
                }
                None => {
                    user.remove("password_level");
                }
            }
            Ok(())
        })
    }

    /// Sets what an account is asked about the one-time code (`None`: what the global setting says).
    ///
    /// # Errors
    /// If the user has no login, or the file cannot be read or written.
    pub fn set_totp_rule(&self, name: &str, rule: Option<TotpRule>) -> Result<(), String> {
        self.edit(|users| {
            let user = users
                .get_mut(name)
                .and_then(Item::as_table_mut)
                .ok_or_else(|| format!("{name} has no login for the interface"))?;
            match rule {
                Some(TotpRule::Required) => user["totp"] = value("required"),
                Some(TotpRule::Exempt) => user["totp"] = value("exempt"),
                None => {
                    user.remove("totp");
                }
            }
            Ok(())
        })
    }

    /// Allows or refuses the web interface to an account.
    ///
    /// # Errors
    /// If the user has no login, or the file cannot be read or written.
    pub fn set_web_disabled(&self, name: &str, disabled: bool) -> Result<(), String> {
        self.edit(|users| {
            let user = users
                .get_mut(name)
                .and_then(Item::as_table_mut)
                .ok_or_else(|| format!("{name} has no login for the interface"))?;
            if disabled {
                user["web_disabled"] = value(true);
            } else {
                user.remove("web_disabled");
            }
            Ok(())
        })
    }

    /// Changes the second step of an account: the secret being set up, the secret in use, the recovery codes (their
    /// fingerprints), the last step accepted. The entry of the administrator, who has no password here, is made when
    /// it is needed.
    ///
    /// # Errors
    /// If the user has no login, or the file cannot be read or written.
    pub fn set_second_step(
        &self,
        name: &str,
        change: impl FnOnce(&mut SecondStep),
    ) -> Result<(), String> {
        let current = self.get(name)?.unwrap_or_default();
        let mut step = SecondStep {
            secret: current.totp_secret,
            pending: current.totp_pending,
            recovery: current.totp_recovery,
            last: current.totp_last,
        };
        change(&mut step);
        self.edit(|users| {
            if !users.contains_key(name) {
                if name != ADMIN {
                    return Err(format!("{name} has no login for the interface"));
                }
                users.insert(name, Item::Table(Table::new()));
            }
            let user = users
                .get_mut(name)
                .and_then(Item::as_table_mut)
                .ok_or_else(|| format!("{name} is not a table in the file"))?;
            let set = |user: &mut Table, key: &str, text: &str| {
                if text.is_empty() {
                    user.remove(key);
                } else {
                    user[key] = value(text);
                }
            };
            set(user, "totp_secret", &step.secret);
            set(user, "totp_pending", &step.pending);
            if step.recovery.is_empty() {
                user.remove("totp_recovery");
            } else {
                let mut array = Array::new();
                for code in &step.recovery {
                    array.push(code.as_str());
                }
                user["totp_recovery"] = value(array);
            }
            if step.last == 0 {
                user.remove("totp_last");
            } else {
                user["totp_last"] = value(i64::try_from(step.last).unwrap_or(i64::MAX));
            }
            Ok(())
        })
    }

    /// Takes a user out (nothing happens if it is not there).
    ///
    /// # Errors
    /// If the file cannot be read or written.
    pub fn remove(&self, name: &str) -> Result<(), String> {
        self.edit_doc(|doc| {
            implicit_table(doc, "users")?.remove(name);
            if let Some(prefs) = doc.get_mut("prefs").and_then(Item::as_table_mut) {
                prefs.remove(name);
            }
            Ok(())
        })
    }

    /// What a person chose to see on the home page, if they chose.
    ///
    /// # Errors
    /// If the file exists and cannot be read.
    pub fn home_widgets(&self, name: &str) -> Result<Option<Vec<String>>, String> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("cannot read {}: {e}", self.path.display())),
        };
        let file: FileContent = toml::from_str(&text)
            .map_err(|e| format!("{} cannot be read: {e}", self.path.display()))?;
        Ok(file.prefs.get(name).map(|p| p.home.clone()))
    }

    /// How a person left the file explorer, if they changed anything.
    ///
    /// # Errors
    /// If the file cannot be read.
    pub fn explorer_prefs(&self, name: &str) -> Result<Option<ExplorerPrefs>, String> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("cannot read {}: {e}", self.path.display())),
        };
        let file: FileContent = toml::from_str(&text)
            .map_err(|e| format!("{} cannot be read: {e}", self.path.display()))?;
        Ok(file.prefs.get(name).and_then(|p| p.explorer.clone()))
    }

    /// Keeps how a person left the file explorer (a table `[prefs.NAME.explorer]` of the file).
    ///
    /// # Errors
    /// If the settings are not ones the explorer knows (see [`ExplorerPrefs::check`]), or the file cannot be written.
    pub fn set_explorer_prefs(&self, name: &str, p: &ExplorerPrefs) -> Result<(), String> {
        p.check()?;
        self.edit_doc(|doc| {
            let prefs = implicit_table(doc, "prefs")?;
            let person = prefs
                .entry(name)
                .or_insert_with(|| Item::Table(Table::new()))
                .as_table_mut()
                .ok_or_else(|| format!("prefs.{name} is not a table in the file"))?;
            let mut t = Table::new();
            t["view"] = value(p.view.as_str());
            t["sort"] = value(p.sort.as_str());
            t["desc"] = value(p.desc);
            t["hidden"] = value(p.hidden);
            t["extensions"] = value(p.extensions);
            t["compact"] = value(p.compact);
            t["preview"] = value(p.preview);
            t["drives_view"] = value(p.drives_view.as_str());
            let mut columns = Array::new();
            for c in &p.columns {
                let mut column = InlineTable::new();
                column.insert("id", c.id.as_str().into());
                column.insert("width", i64::from(c.width).into());
                columns.push(column);
            }
            t["columns"] = value(columns);
            if !p.folders.is_empty() {
                // one folder a line
                let mut folders = Array::new();
                for f in &p.folders {
                    let mut one = InlineTable::new();
                    one.insert("place", f.place.as_str().into());
                    if let Some(v) = &f.view {
                        one.insert("view", v.as_str().into());
                    }
                    if let Some(c) = &f.sort {
                        one.insert("sort", c.as_str().into());
                    }
                    if let Some(d) = f.desc {
                        one.insert("desc", d.into());
                    }
                    let mut one = toml_edit::Value::InlineTable(one);
                    one.decor_mut().set_prefix("\n  ");
                    folders.push_formatted(one);
                }
                folders.set_trailing("\n");
                folders.set_trailing_comma(true);
                t["folders"] = value(folders);
            }
            person["explorer"] = Item::Table(t);
            Ok(())
        })
    }

    /// Sets what a person sees on the home page (an empty list means nothing at all).
    ///
    /// # Errors
    /// If a word is not a widget, or the file cannot be read or written.
    pub fn set_home_widgets(&self, name: &str, list: &[String]) -> Result<(), String> {
        validate_widgets(list)?;
        self.edit_doc(|doc| {
            let prefs = implicit_table(doc, "prefs")?;
            let person = prefs
                .entry(name)
                .or_insert_with(|| Item::Table(Table::new()))
                .as_table_mut()
                .ok_or_else(|| format!("prefs.{name} is not a table in the file"))?;
            let mut array = Array::new();
            for w in list {
                array.push(w.as_str());
            }
            person["home"] = value(array);
            Ok(())
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, WebUsers) {
        let dir = tempfile::tempdir().unwrap();
        let s = WebUsers::new(dir.path().join("users.toml"));
        (dir, s)
    }

    #[test]
    fn a_missing_file_means_nobody_has_a_login() {
        let (_d, s) = store();
        assert!(s.all().unwrap().is_empty());
        assert_eq!(s.get("anna").unwrap(), None);
    }

    #[test]
    fn a_new_login_has_the_default_permissions() {
        let (_d, s) = store();
        s.set_password_hash("anna", "$argon2id$x").unwrap();
        let r = s.get("anna").unwrap().unwrap();
        assert_eq!(r.hashed_password, "$argon2id$x");
        assert_eq!(r.permissions, crate::permissions::defaults());
        // a new password does not give them back
        s.set_permissions("anna", &[]).unwrap();
        s.set_password_hash("anna", "$argon2id$y").unwrap();
        assert!(s.get("anna").unwrap().unwrap().permissions.is_empty());
    }

    #[test]
    fn permissions_are_checked_stored_and_replaced() {
        let (_d, s) = store();
        assert!(
            s.set_permissions("anna", &["shares.view".to_owned()])
                .is_err(),
            "no login yet"
        );
        s.set_password_hash("anna", "h").unwrap();
        assert!(s.set_permissions("anna", &["nonsense".to_owned()]).is_err());
        s.set_permissions(
            "anna",
            &["users.view".to_owned(), "shares.manage".to_owned()],
        )
        .unwrap();
        assert_eq!(
            s.get("anna").unwrap().unwrap().permissions,
            vec!["shares.manage", "users.view"]
        );
        s.set_permissions("anna", &[]).unwrap();
        assert!(s.get("anna").unwrap().unwrap().permissions.is_empty());
        // a new password keeps the permissions
        s.set_permissions("anna", &["*".to_owned()]).unwrap();
        s.set_password_hash("anna", "new").unwrap();
        let r = s.get("anna").unwrap().unwrap();
        assert_eq!(
            (r.hashed_password.as_str(), r.permissions.as_slice()),
            ("new", &["*".to_owned()][..])
        );
    }

    #[test]
    fn users_can_be_removed_and_the_others_stay() {
        let (_d, s) = store();
        s.set_password_hash("anna", "a").unwrap();
        s.set_password_hash("paul", "p").unwrap();
        s.remove("anna").unwrap();
        s.remove("ghost").unwrap();
        let all = s.all().unwrap();
        assert_eq!(all.keys().collect::<Vec<_>>(), vec!["paul"]);
    }

    #[test]
    fn the_file_is_private_readable_text_and_comments_survive() {
        let (d, s) = store();
        s.set_password_hash("anna", "h").unwrap();
        let text = std::fs::read_to_string(d.path().join("users.toml")).unwrap();
        assert!(text.starts_with("# The users of the interface"), "{text}");
        assert!(
            text.contains("[users.anna]") && !text.contains("[users]\n"),
            "{text}"
        );
        let mut with_note = text.replace("[users.anna]", "# my note\n[users.anna]");
        with_note.push('\n');
        std::fs::write(d.path().join("users.toml"), with_note).unwrap();
        s.set_permissions("anna", &["logs.view".to_owned()])
            .unwrap();
        assert!(
            std::fs::read_to_string(d.path().join("users.toml"))
                .unwrap()
                .contains("# my note")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(d.path().join("users.toml"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn a_change_made_by_another_program_is_seen_after_a_reload() {
        let (d, s) = store();
        s.set_password_hash("anna", "h").unwrap();
        assert!(s.get("anna").unwrap().is_some());
        // the command line edits the file while the service runs
        let other = WebUsers::new(d.path().join("users.toml"));
        other.remove("anna").unwrap();
        other.set_password_hash("zoe", "z").unwrap();
        assert!(
            s.get("anna").unwrap().is_some(),
            "kept in memory until told"
        );
        s.reload().unwrap();
        assert_eq!(s.get("anna").unwrap(), None);
        assert!(s.get("zoe").unwrap().is_some());
        // a broken file is refused and the memory stays
        std::fs::write(d.path().join("users.toml"), "[users.zoe\n").unwrap();
        assert!(s.reload().is_err());
        assert!(s.get("zoe").unwrap().is_some());
    }

    #[test]
    fn a_broken_file_is_an_error_and_is_left_alone() {
        let (d, s) = store();
        std::fs::write(d.path().join("users.toml"), "this is not toml").unwrap();
        assert!(s.all().is_err());
        assert!(s.set_password_hash("anna", "h").is_err());
        assert_eq!(
            std::fs::read_to_string(d.path().join("users.toml")).unwrap(),
            "this is not toml"
        );
        std::fs::write(
            d.path().join("users.toml"),
            "[users.anna]\nunknown_key = 1\n",
        )
        .unwrap();
        assert!(s.all().is_err(), "an unknown key is refused, not ignored");
    }

    #[test]
    fn what_a_person_chose_for_the_home_page_is_kept_apart_from_their_permissions() {
        let (_d, s) = store();
        assert_eq!(s.home_widgets("anna").unwrap(), None, "never chose");
        s.set_password_hash("anna", "h").unwrap();
        s.set_permissions("anna", &["home.view".to_owned()])
            .unwrap();
        s.set_home_widgets("anna", &["memory_bar".to_owned(), "uptime".to_owned()])
            .unwrap();
        assert_eq!(
            s.home_widgets("anna").unwrap(),
            Some(vec!["memory_bar".to_owned(), "uptime".to_owned()])
        );
        assert_eq!(
            s.get("anna").unwrap().unwrap().permissions,
            vec!["home.view"]
        );
        // the administrator is not in [users] but can choose too
        s.set_home_widgets("admin", &[]).unwrap();
        assert_eq!(
            s.home_widgets("admin").unwrap(),
            Some(vec![]),
            "an empty choice is a choice"
        );
        assert!(s.get("admin").unwrap().is_none());
        // unknown or repeated widgets are refused and nothing changes
        assert!(
            s.set_home_widgets("anna", &["nonsense".to_owned()])
                .is_err()
        );
        assert!(
            s.set_home_widgets("anna", &["uptime".to_owned(), "uptime".to_owned()])
                .is_err()
        );
        assert_eq!(s.home_widgets("anna").unwrap().unwrap().len(), 2);
        // removing the user forgets what they chose
        s.remove("anna").unwrap();
        assert_eq!(s.home_widgets("anna").unwrap(), None);
        assert_eq!(s.home_widgets("admin").unwrap(), Some(vec![]));
    }

    #[test]
    fn every_default_widget_exists() {
        assert!(validate_widgets(&DEFAULT_HOME.map(String::from)).is_ok());
        assert!(validate_widgets(&HOME_WIDGETS.map(String::from)).is_ok());
        assert!(
            validate_widgets(&[
                "cpu_graph:2".to_owned(),
                "raid:3".to_owned(),
                "uptime".to_owned()
            ])
            .is_ok()
        );
        assert!(validate_widgets(&["cpu_graph:4".to_owned()]).is_err());
        assert!(validate_widgets(&["cpu_graph:2".to_owned(), "cpu_graph".to_owned()]).is_err());
    }

    #[test]
    fn the_file_sits_beside_the_configuration() {
        assert_eq!(
            WebUsers::beside(Path::new("/etc/feroxd/config.toml")),
            PathBuf::from("/etc/feroxd/users.toml")
        );
    }

    #[test]
    fn how_a_person_left_the_explorer_is_kept_and_checked() {
        let (_d, s) = store();
        assert_eq!(s.explorer_prefs("anna").unwrap(), None);
        let p = ExplorerPrefs {
            view: "details".to_owned(),
            columns: vec![
                ExplorerColumn {
                    id: "name".to_owned(),
                    width: 320,
                },
                ExplorerColumn {
                    id: "size".to_owned(),
                    width: 90,
                },
            ],
            sort: "size".to_owned(),
            desc: true,
            hidden: false,
            extensions: true,
            compact: false,
            preview: true,
            drives_view: "details".to_owned(),
            folders: vec![
                FolderView {
                    place: "Photos/Vacances 2025".to_owned(),
                    view: Some("icons-large".to_owned()),
                    sort: None,
                    desc: None,
                },
                FolderView {
                    place: "Docs".to_owned(),
                    view: None,
                    sort: Some("modified".to_owned()),
                    desc: Some(true),
                },
            ],
        };
        s.set_home_widgets("anna", &["uptime".to_owned()]).unwrap();
        s.set_explorer_prefs("anna", &p).unwrap();
        assert_eq!(s.explorer_prefs("anna").unwrap(), Some(p.clone()));
        assert_eq!(
            s.home_widgets("anna").unwrap(),
            Some(vec!["uptime".to_owned()]),
            "the home page is kept"
        );
        let text = std::fs::read_to_string(dir_file(&s)).unwrap();
        assert!(text.contains("[prefs.anna.explorer]"), "{text}");
        assert!(
            text.contains("\n  { place = \"Docs\", sort = \"modified\", desc = true },\n"),
            "{text}"
        );
        let mut bad = p.clone();
        bad.folders[0].view = Some("huge".to_owned());
        assert!(
            s.set_explorer_prefs("anna", &bad).is_err(),
            "a view of a folder"
        );
        let mut bad = p.clone();
        bad.columns[1].id = "name".to_owned();
        assert!(
            s.set_explorer_prefs("anna", &bad).is_err(),
            "a column twice"
        );
        let mut bad = p.clone();
        bad.columns[0].width = 5;
        assert!(s.set_explorer_prefs("anna", &bad).is_err());
        let mut bad = p;
        bad.view = "<script>".to_owned();
        assert!(s.set_explorer_prefs("anna", &bad).is_err());
    }

    fn dir_file(s: &WebUsers) -> PathBuf {
        s.path.clone()
    }
}
