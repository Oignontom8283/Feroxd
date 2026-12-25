//! The access keys of the S3 service.
//!
//! The signature of a request (AWS Signature Version 4) is checked with the secret itself, so the server has to keep
//! it: a key is therefore made here, at random, for this use alone, and is never the password of an account. The file is
//! private (only `root` reads it). A key has the rights of its account on the shares, works for S3 only, and is
//! taken back alone.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Most keys one account holds.
pub const MAX_PER_USER: usize = 20;
/// Longest label.
const MAX_LABEL: usize = 40;
/// What an access key starts with (then 18 letters and digits: 20 in all, as those of AWS).
const PREFIX: &str = "FX";
const ID_LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const SECRET_LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// One key, as it is listed (without its secret).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    /// The access key: public, it names the key in the requests.
    pub id: String,
    /// What it is for, as the person wrote it.
    pub label: String,
    /// When it was made (seconds since 1970).
    pub created: u64,
}

struct Line {
    user: String,
    id: String,
    secret: String,
    created: u64,
    label: String,
}

/// The keys of every account, kept in a file.
pub struct S3Keys {
    path: PathBuf,
}

/// One change at a time (the file is read, changed and written back whole).
static LOCK: Mutex<()> = Mutex::new(());

/// `n` letters of `letters`, each as likely as the others.
fn random_text(n: usize, letters: &[u8]) -> Result<String, String> {
    let fair = 256 - 256 % letters.len();
    let mut out = String::with_capacity(n);
    while out.len() < n {
        let mut raw = [0_u8; 64];
        crate::random::fill(&mut raw)?;
        for b in raw {
            if usize::from(b) < fair && out.len() < n {
                out.push(char::from(letters[usize::from(b) % letters.len()]));
            }
        }
    }
    Ok(out)
}

impl S3Keys {
    /// The keys of a state folder.
    #[must_use]
    pub fn in_dir(state_dir: &Path) -> Self {
        Self {
            path: state_dir.join("s3-keys"),
        }
    }

    fn read(&self) -> Vec<Line> {
        std::fs::read_to_string(&self.path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let mut f = line.splitn(5, '\t');
                Some(Line {
                    user: f.next()?.to_owned(),
                    id: f.next()?.to_owned(),
                    secret: f.next()?.to_owned(),
                    created: f.next()?.parse().ok()?,
                    label: f.next()?.to_owned(),
                })
            })
            .collect()
    }

    fn write(&self, lines: &[Line]) -> Result<(), String> {
        let text: String = lines
            .iter()
            .map(|l| {
                format!(
                    "{}\t{}\t{}\t{}\t{}\n",
                    l.user, l.id, l.secret, l.created, l.label
                )
            })
            .collect();
        crate::fsutil::write_private(&self.path, &text)
            .map_err(|e| format!("cannot write {}: {e}", self.path.display()))
    }

    /// The keys of an account, oldest first.
    #[must_use]
    pub fn list(&self, user: &str) -> Vec<Key> {
        self.read()
            .into_iter()
            .filter(|l| l.user == user)
            .map(|l| Key {
                id: l.id,
                label: l.label,
                created: l.created,
            })
            .collect()
    }

    /// Makes a key for an account. Gives it, and its secret (shown once).
    ///
    /// # Errors
    /// If the label is not usable, the account has too many keys, or the file cannot be written.
    pub fn create(&self, user: &str, label: &str, now: u64) -> Result<(Key, String), String> {
        let label = label.trim();
        if label.is_empty() || label.chars().count() > MAX_LABEL || label.chars().any(char::is_control) {
            return Err(format!(
                "a key needs a name of 1 to {MAX_LABEL} characters, without control characters"
            ));
        }
        let id = format!("{PREFIX}{}", random_text(18, ID_LETTERS)?);
        let secret = random_text(40, SECRET_LETTERS)?;
        let _g = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut lines = self.read();
        if lines.iter().filter(|l| l.user == user).count() >= MAX_PER_USER {
            return Err(format!("an account holds at most {MAX_PER_USER} keys"));
        }
        lines.push(Line {
            user: user.to_owned(),
            id: id.clone(),
            secret: secret.clone(),
            created: now,
            label: label.to_owned(),
        });
        self.write(&lines)?;
        Ok((
            Key {
                id,
                label: label.to_owned(),
                created: now,
            },
            secret,
        ))
    }

    fn keep(&self, wanted: impl Fn(&Line) -> bool) -> Result<bool, String> {
        let _g = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut lines = self.read();
        let before = lines.len();
        lines.retain(wanted);
        let changed = lines.len() != before;
        if changed {
            self.write(&lines)?;
        }
        Ok(changed)
    }

    /// Takes a key back. Whether there was one.
    ///
    /// # Errors
    /// If the file cannot be written.
    pub fn revoke(&self, user: &str, id: &str) -> Result<bool, String> {
        self.keep(|l| !(l.user == user && l.id == id))
    }

    /// Takes back every key of an account (it is removed).
    ///
    /// # Errors
    /// If the file cannot be written.
    pub fn revoke_all(&self, user: &str) -> Result<(), String> {
        self.keep(|l| l.user != user).map(|_| ())
    }

    /// The account and the secret of an access key.
    #[must_use]
    pub fn find(&self, id: &str) -> Option<(String, String)> {
        self.read()
            .into_iter()
            .find(|l| l.id == id)
            .map(|l| (l.user, l.secret))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_found_until_it_is_taken_back() {
        let dir = tempfile::tempdir().unwrap();
        let keys = S3Keys::in_dir(dir.path());
        let (a, secret) = keys.create("anna", "backup", 5).unwrap();
        assert_eq!((a.id.len(), secret.len()), (20, 40));
        let (b, _) = keys.create("bob", "nas", 6).unwrap();
        assert_eq!(keys.find(&a.id), Some(("anna".to_owned(), secret)));
        assert!(!keys.revoke("bob", &a.id).unwrap(), "not bob's key");
        assert!(keys.revoke("anna", &a.id).unwrap());
        assert_eq!(keys.find(&a.id), None);
        keys.revoke_all("bob").unwrap();
        assert_eq!(keys.find(&b.id), None);
        assert!(keys.create("anna", "a\tb", 1).is_err());
    }

    #[test]
    fn only_root_reads_the_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        S3Keys::in_dir(dir.path()).create("anna", "x", 1).unwrap();
        let mode = std::fs::metadata(dir.path().join("s3-keys")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
