//! Keys for the programs that cannot ask for a one-time code (a WebDAV drive of Windows, a scanner that sends by FTP).
//!
//! A key is a long random secret that one account makes for one use ("office computer") and can take back alone.
//! It works for WebDAV and FTP only, never for the interface, and it does not need the one-time code of the account: the
//! secret is long enough that guessing it is out of reach. Only a fingerprint (SHA-256) is kept, in a private file of
//! the state folder, so a leaked file gives no key.

use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Mutex;

/// Most keys one account holds.
pub const MAX_PER_USER: usize = 20;
/// Longest label.
const MAX_LABEL: usize = 40;
/// Length of a secret, in random bytes (256 bits).
const SECRET_BYTES: usize = 32;
/// What every secret starts with, so that it is recognised when it is pasted somewhere.
pub const PREFIX: &str = "fx-";
const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// One key, as it is listed (the secret is only known when it is made).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    /// Short name used to take it back.
    pub id: String,
    /// What it is for, as the person wrote it.
    pub label: String,
    /// When it was made (seconds since 1970).
    pub created: u64,
}

/// The keys of every account, kept in a file.
pub struct AppKeys {
    path: PathBuf,
}

/// One change at a time (the file is read, changed and written back whole).
static LOCK: Mutex<()> = Mutex::new(());

fn fingerprint(secret: &str) -> String {
    Sha256::digest(secret.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

struct Line {
    user: String,
    id: String,
    hash: String,
    created: u64,
    label: String,
}

/// A secret: the prefix, then 52 letters and digits in groups of four.
fn new_secret() -> Result<String, String> {
    let mut raw = [0_u8; SECRET_BYTES];
    crate::random::fill(&mut raw)?;
    // 32 bytes = 256 bits = 51.2 symbols of 5 bits: 52 symbols
    let (mut out, mut buffer, mut bits, mut n) = (String::from(PREFIX), 0_u32, 0_u32, 0_usize);
    let mut push = |v: u32, out: &mut String| {
        if n > 0 && n % 4 == 0 {
            out.push('-');
        }
        out.push(char::from(ALPHABET[(v & 31) as usize]));
        n += 1;
    };
    for byte in raw {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            push(buffer >> bits, &mut out);
        }
    }
    if bits > 0 {
        push(buffer << (5 - bits), &mut out);
    }
    Ok(out)
}

/// The secret as typed: spaces and dashes do not count, nor do capitals.
fn normalized(secret: &str) -> String {
    secret
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect::<String>()
        .to_ascii_lowercase()
}

impl AppKeys {
    /// The keys of a state folder.
    #[must_use]
    pub fn in_dir(state_dir: &std::path::Path) -> Self {
        Self {
            path: state_dir.join("app-keys"),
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
                    hash: f.next()?.to_owned(),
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
                    l.user, l.id, l.hash, l.created, l.label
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

    /// Makes a key for an account. Gives it, and the secret (shown once, never kept).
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
        let secret = new_secret()?;
        let mut id = [0_u8; 4];
        crate::random::fill(&mut id)?;
        let id: String = id.iter().map(|b| format!("{b:02x}")).collect();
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
            hash: fingerprint(&normalized(&secret)),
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

    /// Takes a key back. Whether there was one.
    ///
    /// # Errors
    /// If the file cannot be written.
    pub fn revoke(&self, user: &str, id: &str) -> Result<bool, String> {
        let _g = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut lines = self.read();
        let before = lines.len();
        lines.retain(|l| !(l.user == user && l.id == id));
        let found = lines.len() != before;
        if found {
            self.write(&lines)?;
        }
        Ok(found)
    }

    /// Takes back every key of an account (it is removed, or its password was reset by someone else).
    ///
    /// # Errors
    /// If the file cannot be written.
    pub fn revoke_all(&self, user: &str) -> Result<(), String> {
        let _g = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut lines = self.read();
        let before = lines.len();
        lines.retain(|l| l.user != user);
        if lines.len() != before {
            self.write(&lines)?;
        }
        Ok(())
    }

    /// Does this secret belong to a key of this account?
    #[must_use]
    pub fn accepts(&self, user: &str, secret: &str) -> bool {
        let secret = normalized(secret);
        if !secret.starts_with(&normalized(PREFIX)) {
            return false;
        }
        let hash = fingerprint(&secret);
        self.read().iter().any(|l| {
            l.user == user
                && l.hash.len() == hash.len()
                && l.hash
                    .bytes()
                    .zip(hash.bytes())
                    .fold(0_u8, |d, (a, b)| d | (a ^ b))
                    == 0
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_long_random_and_only_its_fingerprint_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let keys = AppKeys::in_dir(dir.path());
        let (key, secret) = keys.create("anna", "office", 5).unwrap();
        assert!(secret.starts_with("fx-"));
        // 52 symbols and 12 dashes after the prefix
        assert_eq!(secret.len(), 3 + 52 + 12);
        let (_, other) = keys.create("anna", "phone", 6).unwrap();
        assert_ne!(secret, other);
        let kept = std::fs::read_to_string(dir.path().join("app-keys")).unwrap();
        assert!(!kept.contains(&secret) && !kept.contains(&normalized(&secret)));
        assert!(keys.accepts("anna", &secret));
        // as typed: capitals, no dashes, spaces
        assert!(keys.accepts("anna", &secret.to_uppercase().replace('-', " ")));
        assert!(!keys.accepts("bob", &secret), "a key is for one account");
        assert!(!keys.accepts("anna", "fx-aaaa"));
        assert!(!keys.accepts("anna", ""));
        assert_eq!(keys.list("anna").len(), 2);
        assert_eq!(key.label, "office");
    }

    #[test]
    fn a_key_is_taken_back_alone_or_with_its_account() {
        let dir = tempfile::tempdir().unwrap();
        let keys = AppKeys::in_dir(dir.path());
        let (k1, s1) = keys.create("anna", "one", 1).unwrap();
        let (_, s2) = keys.create("anna", "two", 2).unwrap();
        let (_, s3) = keys.create("bob", "three", 3).unwrap();
        assert!(!keys.revoke("bob", &k1.id).unwrap(), "not bob's key");
        assert!(keys.revoke("anna", &k1.id).unwrap());
        assert!(!keys.accepts("anna", &s1));
        assert!(keys.accepts("anna", &s2));
        keys.revoke_all("anna").unwrap();
        assert!(!keys.accepts("anna", &s2));
        assert!(keys.accepts("bob", &s3));
    }

    #[test]
    fn names_and_counts_are_limited() {
        let dir = tempfile::tempdir().unwrap();
        let keys = AppKeys::in_dir(dir.path());
        assert!(keys.create("anna", "", 1).is_err());
        assert!(keys.create("anna", "a\tb", 1).is_err());
        assert!(keys.create("anna", &"x".repeat(41), 1).is_err());
        for i in 0..MAX_PER_USER {
            keys.create("anna", &format!("k{i}"), 1).unwrap();
        }
        assert!(keys.create("anna", "one more", 1).is_err());
        assert!(keys.create("bob", "fine", 1).is_ok());
    }
}
