//! Names given to disks, arrays and partitions to find one's way: `names.toml` in the state folder. They are Feroxd's
//! own (nothing is written on the disks), keyed by the stable id of the summary (`partuuid:...`, `md:...`), so a name
//! follows its partition when the kernel names it otherwise.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use toml_edit::{DocumentMut, Item, Table, value};

const HEADER: &str = "# Names given in the interface to disks, arrays and partitions, to find one's way. Only for Feroxd.\n";

/// The file of the names.
pub struct Names {
    path: PathBuf,
    lock: Mutex<()>,
}

/// Checks a name: one line of text, at most 40 characters.
///
/// # Errors
/// What is wrong with it.
pub fn check(name: &str) -> Result<(), String> {
    if name.chars().count() > 40 || name.chars().any(char::is_control) {
        Err("a name is one line of at most 40 characters".to_owned())
    } else {
        Ok(())
    }
}

impl Names {
    /// The file `names.toml` in `state_dir`.
    #[must_use]
    pub fn new(state_dir: &Path) -> Self {
        Self {
            path: state_dir.join("names.toml"),
            lock: Mutex::new(()),
        }
    }

    /// Every name, by id. A missing or broken file gives no names.
    #[must_use]
    pub fn all(&self) -> BTreeMap<String, String> {
        #[derive(serde::Deserialize, Default)]
        struct File {
            #[serde(default)]
            names: BTreeMap<String, String>,
        }
        std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|t| toml::from_str::<File>(&t).ok())
            .unwrap_or_default()
            .names
    }

    /// Gives `id` a name; an empty name takes it away.
    ///
    /// # Errors
    /// If the name is not acceptable or the file cannot be written.
    pub fn set(&self, id: &str, name: &str) -> Result<(), String> {
        let name = name.trim();
        check(name)?;
        if id.is_empty() || id.len() > 200 || id.chars().any(char::is_control) {
            return Err(format!("{id:?} is not an id of a disk"));
        }
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let old = std::fs::read_to_string(&self.path).ok();
        let mut doc: DocumentMut = old.as_deref().unwrap_or("").parse().unwrap_or_default();
        let table = doc
            .entry("names")
            .or_insert_with(|| Item::Table(Table::new()))
            .as_table_mut()
            .ok_or("`names` is not a table in the file")?;
        if name.is_empty() {
            table.remove(id);
        } else {
            table.insert(id, value(name));
        }
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
        }
        let text = match old {
            Some(_) => doc.to_string(),
            None => format!("{HEADER}\n{doc}"),
        };
        crate::fsutil::write_atomic(&self.path, &text, 0o644)
            .map_err(|e| format!("cannot write {}: {e}", self.path.display()))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn names_are_set_changed_and_taken_away() {
        let dir = tempfile::tempdir().unwrap();
        let names = Names::new(dir.path());
        assert!(names.all().is_empty());
        names.set("partuuid:d597c19d-01", "  Photos ").unwrap();
        names.set("md:7d2c", "System").unwrap();
        assert_eq!(
            names.all().get("partuuid:d597c19d-01").map(String::as_str),
            Some("Photos")
        );
        names.set("md:7d2c", "").unwrap();
        assert_eq!(names.all().len(), 1);
        assert!(names.set("x", &"a".repeat(41)).is_err());
        assert!(names.set("x", "two\nlines").is_err());
        assert!(
            std::fs::read_to_string(dir.path().join("names.toml"))
                .unwrap()
                .starts_with("# Names")
        );
    }
}
