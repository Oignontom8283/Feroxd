//! One-time links: an address that lets one person choose a new password (and, if asked, forget their one-time code)
//! without knowing the old one. An administrator makes one for an account (the Users page), or `root` makes one for
//! `admin` on the machine (`feroxd admin link`), which is how a lost administrator password is recovered without
//! editing files.
//!
//! A link is a long random token in the part of the address after `#`, which a browser never sends to a server.
//! Only a fingerprint of it is kept, in a private file of the state folder, with who it is for and when it ends. It
//! works once.

use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Mutex;

/// Most links kept at once.
const MAX_LINKS: usize = 200;
/// Shortest and longest time a link can live, in minutes.
pub const MIN_MINUTES: u32 = 1;
/// A week.
pub const MAX_MINUTES: u32 = 7 * 24 * 60;
/// The usual time.
pub const DEFAULT_MINUTES: u32 = 15;

/// What a link allows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The account it is for.
    pub user: String,
    /// When it ends (seconds since 1970).
    pub expires: u64,
    /// Redeeming it also forgets the one-time code of the account.
    pub reset_totp: bool,
}

/// The links, kept in a file.
pub struct Links {
    path: PathBuf,
}

/// One change at a time, whoever asks (the file is read, changed and written back whole).
static LOCK: Mutex<()> = Mutex::new(());

fn fingerprint(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Links {
    /// The links of a state folder.
    #[must_use]
    pub fn in_dir(state_dir: &std::path::Path) -> Self {
        Self {
            path: state_dir.join("links"),
        }
    }

    fn read(&self, now: u64) -> Vec<(String, Link)> {
        std::fs::read_to_string(&self.path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let mut f = line.split('\t');
                let (hash, user, expires, reset) = (f.next()?, f.next()?, f.next()?, f.next()?);
                let expires: u64 = expires.parse().ok()?;
                (expires > now).then(|| {
                    (
                        hash.to_owned(),
                        Link {
                            user: user.to_owned(),
                            expires,
                            reset_totp: reset == "1",
                        },
                    )
                })
            })
            .collect()
    }

    fn write(&self, links: &[(String, Link)]) -> Result<(), String> {
        let text: String = links
            .iter()
            .map(|(hash, l)| {
                format!(
                    "{hash}\t{}\t{}\t{}\n",
                    l.user,
                    l.expires,
                    u8::from(l.reset_totp)
                )
            })
            .collect();
        crate::fsutil::write_private(&self.path, &text)
            .map_err(|e| format!("cannot write {}: {e}", self.path.display()))
    }

    /// Makes a link for an account and gives its secret token. Another link of the same account is replaced.
    ///
    /// # Errors
    /// If the time is out of range, random numbers are unavailable, or the file cannot be written.
    pub fn create(
        &self,
        user: &str,
        minutes: u32,
        reset_totp: bool,
        now: u64,
    ) -> Result<(String, u64), String> {
        if !(MIN_MINUTES..=MAX_MINUTES).contains(&minutes) {
            return Err(format!(
                "a link lasts from {MIN_MINUTES} minute to {MAX_MINUTES} minutes (a week)"
            ));
        }
        let mut raw = [0_u8; 32];
        getrandom::fill(&mut raw).map_err(|e| e.to_string())?;
        let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let expires = now + u64::from(minutes) * 60;
        let _g = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut links = self.read(now);
        links.retain(|(_, l)| l.user != user);
        if links.len() >= MAX_LINKS {
            links.remove(0);
        }
        links.push((
            fingerprint(&token),
            Link {
                user: user.to_owned(),
                expires,
                reset_totp,
            },
        ));
        self.write(&links)?;
        Ok((token, expires))
    }

    /// What a token opens, if it is still good.
    #[must_use]
    pub fn peek(&self, token: &str, now: u64) -> Option<Link> {
        let hash = fingerprint(token);
        self.read(now)
            .into_iter()
            .find(|(h, _)| *h == hash)
            .map(|(_, l)| l)
    }

    /// Uses the token up: gives what it opened, once.
    #[must_use]
    pub fn consume(&self, token: &str, now: u64) -> Option<Link> {
        let _g = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let hash = fingerprint(token);
        let mut links = self.read(now);
        let at = links.iter().position(|(h, _)| *h == hash)?;
        let (_, link) = links.remove(at);
        // if it cannot be written the link would stay good: better to refuse than to let it work twice
        self.write(&links).ok()?;
        Some(link)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_link_works_once_for_a_limited_time_and_is_kept_as_a_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let links = Links::in_dir(dir.path());
        let (token, expires) = links.create("anna", 15, true, 1_000).unwrap();
        assert_eq!(token.len(), 64);
        assert_eq!(expires, 1_000 + 900);
        let kept = std::fs::read_to_string(dir.path().join("links")).unwrap();
        assert!(!kept.contains(&token), "the token itself is never written");
        let link = links.peek(&token, 1_500).unwrap();
        assert_eq!((link.user.as_str(), link.reset_totp), ("anna", true));
        // it is too late after the time
        assert!(links.peek(&token, 1_900).is_none());
        // used once, then gone
        assert!(links.consume(&token, 1_500).is_some());
        assert!(links.consume(&token, 1_500).is_none());
        assert!(links.peek("forged", 1_500).is_none());
    }

    #[test]
    fn a_new_link_replaces_the_old_one_of_the_account_and_the_time_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let links = Links::in_dir(dir.path());
        let (first, _) = links.create("anna", 15, false, 1_000).unwrap();
        let (second, _) = links.create("anna", 15, false, 1_000).unwrap();
        assert!(links.peek(&first, 1_001).is_none());
        assert!(links.peek(&second, 1_001).is_some());
        assert!(links.create("anna", 0, false, 1_000).is_err());
        assert!(links.create("anna", MAX_MINUTES + 1, false, 1_000).is_err());
        assert!(links.create("anna", MAX_MINUTES, false, 1_000).is_ok());
    }
}
