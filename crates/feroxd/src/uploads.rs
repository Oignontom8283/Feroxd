//! Uploads in parts: a big file is sent in pieces (each well under the 100 MB a request may weigh behind some
//! proxies, Cloudflare for one), written into a hidden file beside where it goes, and given its name only when it is
//! whole. If the connection breaks, the browser asks how much arrived and goes on from there; a session survives a
//! restart of the service (it is kept in a small file). Sessions left alone for a day are given up and their hidden
//! file deleted.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The size of the parts the browser sends.
pub const PART: u64 = 16 * 1024 * 1024;
/// A session nobody touched for this long is given up.
pub const ABANDONED_AFTER: i64 = 24 * 3600;

/// One upload under way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    pub id: String,
    pub user: String,
    pub share: String,
    /// Where the file goes, in the share.
    pub path: String,
    /// The hidden file it is written into meanwhile, in the same folder.
    pub temp: String,
    pub size: u64,
    /// The date the file had on the computer it comes from (seconds since 1970).
    pub modified: Option<i64>,
    /// Replace a file of the same name.
    pub replace: bool,
    /// When it last received something (seconds since 1970).
    pub touched: i64,
}

/// The sessions, one small file each in `state_dir/uploads`.
pub struct Uploads {
    dir: PathBuf,
}

impl Uploads {
    #[must_use]
    pub fn new(state_dir: &Path) -> Self {
        Self {
            dir: state_dir.join("uploads"),
        }
    }

    fn file(&self, id: &str) -> Option<PathBuf> {
        // an identifier is made here of hexadecimal digits only: anything else is refused before touching a path
        (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| self.dir.join(format!("{id}.json")))
    }

    /// A new identifier, from the random source of the system.
    ///
    /// # Errors
    /// If the system gives no random bytes.
    pub fn new_id() -> std::io::Result<String> {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
    }

    /// Keeps a session (a new one, or one that received a part).
    ///
    /// # Errors
    /// If the file cannot be written.
    pub fn save(&self, s: &Session) -> std::io::Result<()> {
        let path = self
            .file(&s.id)
            .ok_or_else(|| std::io::Error::other("bad identifier"))?;
        std::fs::create_dir_all(&self.dir)?;
        let text = serde_json::to_string(s).map_err(std::io::Error::other)?;
        let temp = path.with_extension("tmp");
        std::fs::write(&temp, text)?;
        std::fs::rename(temp, path)
    }

    /// A session, if it exists and belongs to `user`.
    #[must_use]
    pub fn get(&self, id: &str, user: &str) -> Option<Session> {
        let path = self.file(id)?;
        let s: Session = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        (s.user == user).then_some(s)
    }

    pub fn forget(&self, id: &str) {
        if let Some(path) = self.file(id) {
            let _ = std::fs::remove_file(path);
        }
    }

    /// The sessions nobody touched for [`ABANDONED_AFTER`] seconds, to give up.
    #[must_use]
    pub fn abandoned(&self, now: i64) -> Vec<Session> {
        let Ok(read) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        read.flatten()
            .filter_map(|e| {
                serde_json::from_str::<Session>(&std::fs::read_to_string(e.path()).ok()?).ok()
            })
            .filter(|s| now - s.touched > ABANDONED_AFTER)
            .collect()
    }
}

/// The hidden name a file is written under while it arrives: `.name.feroxd-<id>.part`, in the same folder.
#[must_use]
pub fn temp_path(path: &str, id: &str) -> String {
    let path = path.trim_matches('/');
    match path.rsplit_once('/') {
        Some((dir, name)) => format!("{dir}/.{name}.feroxd-{}.part", &id[..8]),
        None => format!(".{path}.feroxd-{}.part", &id[..8]),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn sessions_are_kept_per_person_and_given_up_when_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let u = Uploads::new(dir.path());
        let id = Uploads::new_id().unwrap();
        assert_eq!(id.len(), 32);
        let s = Session {
            id: id.clone(),
            user: "anna".to_owned(),
            share: "Docs".to_owned(),
            path: "films/a.mkv".to_owned(),
            temp: temp_path("films/a.mkv", &id),
            size: 5_000_000_000,
            modified: Some(4_300_000_000),
            replace: false,
            touched: 1000,
        };
        u.save(&s).unwrap();
        assert_eq!(u.get(&id, "anna"), Some(s.clone()));
        assert_eq!(u.get(&id, "bob"), None, "another person cannot touch it");
        assert_eq!(u.get("../../etc/passwd", "anna"), None);
        assert!(u.abandoned(1000 + ABANDONED_AFTER).is_empty());
        assert_eq!(u.abandoned(1001 + ABANDONED_AFTER), vec![s]);
        u.forget(&id);
        assert_eq!(u.get(&id, "anna"), None);
        assert!(temp_path("a.txt", &id).starts_with(".a.txt.feroxd-"));
        assert!(temp_path("x/y/a.txt", &id).starts_with("x/y/.a.txt.feroxd-"));
    }
}
