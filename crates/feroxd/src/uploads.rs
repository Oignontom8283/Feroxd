//! Uploads in blocks. A file is cut into blocks (25 MiB, each well under the 100 MB a request may weigh behind some
//! proxies, Cloudflare for one), and each block travels on its own with its SHA-256: the server writes it at its place
//! in a hidden file beside where the file goes, checks the fingerprint, and only then keeps it in the list of blocks
//! that arrived. A cut connection costs the block that was under way; the browser asks which blocks are there and sends
//! the others. When every block is there the server reads the hidden file again, checks each block against its
//! fingerprint, then the fingerprint of the whole (SHA-256 of the fingerprints of the blocks, in order), and only then
//! gives the file its name and its date. A session survives a restart of the service (it is kept in a small file) and
//! can be taken up again from another page of the browser: the same file sent again finds its session. Sessions left
//! alone for a day are given up and their hidden file deleted.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The default size of a block (the configuration usually decides).
#[cfg(test)]
pub const BLOCK: u64 = 25 * 1024 * 1024;
/// The smallest and the biggest block a browser may ask for.
pub const MIN_BLOCK: u64 = 1024 * 1024;
pub const MAX_BLOCK: u64 = 64 * 1024 * 1024;
/// The most blocks a file may make (the list of their fingerprints is rewritten as each one arrives).
pub const MAX_BLOCKS: u64 = 50_000;
/// A session nobody touched for this long is given up.
pub const ABANDONED_AFTER: i64 = 24 * 3600;
/// A finished upload is remembered this long, for the browser that asks how it ended.
pub const DONE_KEPT: i64 = 600;
/// An upload that received something this recently is under way.
pub const ACTIVE_WITHIN: i64 = 120;

/// A verification that has not moved for this long is taken for dead (the service was restarted meanwhile).
pub const STALLED_AFTER: i64 = 120;

/// Where an upload is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Blocks are arriving.
    #[default]
    Receiving,
    /// Every block is there: the file is being read again and checked.
    Verifying,
    /// The check or the last step failed (`error` says why); finishing again tries again.
    Failed,
    /// The file has its name.
    Done,
}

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
    /// The size of its blocks (the last one is what is left).
    #[serde(default)]
    pub block: u64,
    /// The SHA-256 of each block (hexadecimal), empty while the block has not arrived.
    #[serde(default)]
    pub hashes: Vec<String>,
    #[serde(default)]
    pub state: State,
    /// How many bytes the verification has read.
    #[serde(default)]
    pub verified: u64,
    /// Why it failed, or what the verification found wrong.
    #[serde(default)]
    pub error: String,
}

/// How many blocks a file of `size` bytes makes.
#[must_use]
pub fn blocks_of(size: u64, block: u64) -> u64 {
    if block == 0 { 0 } else { size.div_ceil(block) }
}

impl Session {
    #[must_use]
    pub fn blocks(&self) -> u64 {
        blocks_of(self.size, self.block)
    }

    /// How many bytes block `n` holds.
    #[must_use]
    pub fn block_len(&self, n: u64) -> u64 {
        self.size.saturating_sub(n * self.block).min(self.block)
    }

    /// The bytes of the blocks that arrived.
    #[must_use]
    pub fn received(&self) -> u64 {
        (0..self.blocks())
            .filter(|n| self.hashes.get(*n as usize).is_some_and(|h| !h.is_empty()))
            .map(|n| self.block_len(n))
            .sum()
    }

    /// Has every block arrived?
    #[must_use]
    pub fn complete(&self) -> bool {
        self.hashes.len() as u64 == self.blocks() && self.hashes.iter().all(|h| !h.is_empty())
    }
}

/// Is this a SHA-256 in hexadecimal (64 lowercase digits)?
#[must_use]
pub fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The hexadecimal text of bytes.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The fingerprint of a whole file: the SHA-256 of the fingerprints of its blocks, each one as its 32 bytes, in order.
/// A file of no block has the SHA-256 of nothing.
///
/// # Errors
/// If a fingerprint is not a SHA-256.
pub fn tree_hash(hashes: &[String]) -> Result<String, String> {
    let mut all = Sha256::new();
    for h in hashes {
        if !is_sha256(h) {
            return Err(format!("{h:?} is not a SHA-256"));
        }
        let bytes: Vec<u8> = (0..32)
            .filter_map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).ok())
            .collect();
        all.update(&bytes);
    }
    Ok(hex(&all.finalize()))
}

/// Every change of a session file goes through this lock (blocks of one file may arrive at the same time).
static LOCK: Mutex<()> = Mutex::new(());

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
        Ok(hex(&bytes))
    }

    /// Keeps a session (a new one, or one that received a block).
    ///
    /// # Errors
    /// If the file cannot be written.
    pub fn save(&self, s: &Session) -> std::io::Result<()> {
        let _lock = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.write(s)
    }

    fn write(&self, s: &Session) -> std::io::Result<()> {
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

    /// Changes a session while nobody else does, and keeps it. Returns what `change` returns, or `None` when the
    /// session is not there (or not this person's).
    pub fn update<T>(
        &self,
        id: &str,
        user: &str,
        change: impl FnOnce(&mut Session) -> T,
    ) -> Option<T> {
        let _lock = LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut s = self.get(id, user)?;
        let out = change(&mut s);
        self.write(&s).ok()?;
        Some(out)
    }

    pub fn forget(&self, id: &str) {
        if let Some(path) = self.file(id) {
            let _ = std::fs::remove_file(path);
        }
    }

    fn all(&self) -> Vec<Session> {
        let Ok(read) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        read.flatten()
            .filter_map(|e| {
                serde_json::from_str::<Session>(&std::fs::read_to_string(e.path()).ok()?).ok()
            })
            .collect()
    }

    /// The uploads that are going on: blocks arriving or the check under way, touched in the last minutes.
    #[must_use]
    pub fn active(&self, now: i64) -> Vec<Session> {
        self.all()
            .into_iter()
            .filter(|s| {
                matches!(s.state, State::Receiving | State::Verifying)
                    && now - s.touched <= ACTIVE_WITHIN
            })
            .collect()
    }

    /// The sessions of this person for this file name, finished or not.
    #[must_use]
    pub fn for_path(&self, user: &str, share: &str, path: &str) -> Vec<Session> {
        self.all()
            .into_iter()
            .filter(|s| {
                s.user == user && s.share == share && s.path == path && s.state != State::Done
            })
            .collect()
    }

    /// The sessions to give up: nobody touched them for [`ABANDONED_AFTER`] seconds, or they ended and were
    /// remembered for [`DONE_KEPT`].
    #[must_use]
    pub fn abandoned(&self, now: i64) -> Vec<Session> {
        self.all()
            .into_iter()
            .filter(|s| {
                now - s.touched
                    > if s.state == State::Done {
                        DONE_KEPT
                    } else {
                        ABANDONED_AFTER
                    }
            })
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

    fn session(id: &str, size: u64, block: u64) -> Session {
        Session {
            id: id.to_owned(),
            user: "anna".to_owned(),
            share: "Docs".to_owned(),
            path: "films/a.mkv".to_owned(),
            temp: temp_path("films/a.mkv", id),
            size,
            modified: Some(4_300_000_000),
            replace: false,
            touched: 1000,
            block,
            hashes: vec![String::new(); blocks_of(size, block) as usize],
            state: State::Receiving,
            verified: 0,
            error: String::new(),
        }
    }

    #[test]
    fn sessions_are_kept_per_person_and_given_up_when_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let u = Uploads::new(dir.path());
        let id = Uploads::new_id().unwrap();
        assert_eq!(id.len(), 32);
        let s = session(&id, 5_000_000_000, BLOCK);
        u.save(&s).unwrap();
        assert_eq!(u.get(&id, "anna"), Some(s.clone()));
        assert_eq!(u.get(&id, "bob"), None, "another person cannot touch it");
        assert_eq!(u.get("../../etc/passwd", "anna"), None);
        assert!(u.abandoned(1000 + ABANDONED_AFTER).is_empty());
        assert_eq!(u.abandoned(1001 + ABANDONED_AFTER), vec![s.clone()]);
        assert_eq!(u.for_path("anna", "Docs", "films/a.mkv"), vec![s]);
        assert!(u.for_path("bob", "Docs", "films/a.mkv").is_empty());
        u.forget(&id);
        assert_eq!(u.get(&id, "anna"), None);
        assert!(temp_path("a.txt", &id).starts_with(".a.txt.feroxd-"));
        assert!(temp_path("x/y/a.txt", &id).starts_with("x/y/.a.txt.feroxd-"));
    }

    #[test]
    fn blocks_are_counted_and_the_last_one_is_what_is_left() {
        assert_eq!(blocks_of(0, BLOCK), 0);
        assert_eq!(blocks_of(1, BLOCK), 1);
        assert_eq!(blocks_of(BLOCK, BLOCK), 1);
        assert_eq!(blocks_of(BLOCK + 1, BLOCK), 2);
        let mut s = session(
            "00000000000000000000000000000001",
            2 * MIN_BLOCK + 10,
            MIN_BLOCK,
        );
        assert_eq!(
            (s.blocks(), s.block_len(0), s.block_len(2)),
            (3, MIN_BLOCK, 10)
        );
        assert_eq!(s.received(), 0);
        s.hashes[2] = "a".repeat(64);
        assert_eq!(s.received(), 10);
        assert!(!s.complete());
        s.hashes[0] = "b".repeat(64);
        s.hashes[1] = "c".repeat(64);
        assert!(s.complete());
    }

    #[test]
    fn the_fingerprint_of_the_whole_is_the_hash_of_the_hashes_of_the_blocks() {
        // no block: the SHA-256 of nothing
        assert_eq!(
            tree_hash(&[]).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let a = hex(&Sha256::digest(b"first"));
        let b = hex(&Sha256::digest(b"second"));
        let mut both = Sha256::new();
        both.update(Sha256::digest(b"first"));
        both.update(Sha256::digest(b"second"));
        assert_eq!(
            tree_hash(&[a.clone(), b.clone()]).unwrap(),
            hex(&both.finalize())
        );
        assert_ne!(
            tree_hash(&[a.clone(), b.clone()]).unwrap(),
            tree_hash(&[b, a]).unwrap()
        );
        assert!(tree_hash(&["zz".to_owned()]).is_err());
        assert!(
            is_sha256(&"0".repeat(64))
                && !is_sha256(&"0".repeat(63))
                && !is_sha256(&"G".repeat(64))
        );
    }

    #[test]
    fn a_session_is_changed_under_a_lock_and_a_finished_one_is_forgotten_soon() {
        let dir = tempfile::tempdir().unwrap();
        let u = Uploads::new(dir.path());
        let id = "00000000000000000000000000000002";
        u.save(&session(id, 10, MIN_BLOCK)).unwrap();
        assert_eq!(
            u.update(id, "anna", |s| {
                s.verified = 7;
                s.verified
            }),
            Some(7)
        );
        assert_eq!(u.update(id, "bob", |s| s.verified), None);
        assert_eq!(u.get(id, "anna").unwrap().verified, 7);
        u.update(id, "anna", |s| s.state = State::Done);
        assert!(
            u.for_path("anna", "Docs", "films/a.mkv").is_empty(),
            "a finished one is not taken up again"
        );
        assert!(u.abandoned(1000 + DONE_KEPT).is_empty());
        assert_eq!(u.abandoned(1001 + DONE_KEPT).len(), 1);
    }
}
