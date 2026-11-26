//! Login: password hashing, sessions and a limit on password guessing.
//!
//! The interface is meant for a private network, so there is one administrator password. It is stored
//! only as an Argon2id hash. Sessions live in memory: restarting the daemon logs everyone out.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Shortest password accepted when the administrator sets one.
pub const MIN_PASSWORD_LEN: usize = 8;
const MAX_SESSIONS: usize = 64;
const GENERATED_LEN: usize = 16;
/// Letters and digits without the look-alikes (`i l o 0 1`): 31 symbols.
const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";

/// What can go wrong while handling credentials.
#[derive(Debug)]
pub enum AuthError {
    /// The system could not provide random numbers.
    Random,
    /// The hashing library refused.
    Hash(String),
    /// A file could not be read or written.
    Io(io::Error),
    /// The password is too short.
    TooShort,
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Random => f.write_str("no source of random numbers"),
            Self::Hash(e) => write!(f, "password hashing failed: {e}"),
            Self::Io(e) => write!(f, "password file: {e}"),
            Self::TooShort => write!(
                f,
                "the password must have at least {MIN_PASSWORD_LEN} characters"
            ),
        }
    }
}

impl std::error::Error for AuthError {}

impl From<io::Error> for AuthError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

fn random_bytes(buf: &mut [u8]) -> Result<(), AuthError> {
    getrandom::fill(buf).map_err(|_| AuthError::Random)
}

fn hasher() -> Result<Argon2<'static>, AuthError> {
    // 8 MiB, 3 passes, 1 lane: about a second on a 1.6 GHz ARMv5, light on a 512 MB machine.
    let params = Params::new(8 * 1024, 3, 1, None).map_err(|e| AuthError::Hash(e.to_string()))?;
    Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

/// Hashes a password into a PHC string (`$argon2id$...`).
///
/// # Errors
/// If random numbers or the hash function are unavailable.
pub fn hash_password(password: &str) -> Result<String, AuthError> {
    let mut salt_bytes = [0_u8; 16];
    random_bytes(&mut salt_bytes)?;
    let salt = SaltString::encode_b64(&salt_bytes).map_err(|e| AuthError::Hash(e.to_string()))?;
    let hash = hasher()?
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| AuthError::Hash(e.to_string()))?;
    Ok(hash.to_string())
}

/// Checks a password against a stored hash. A hash that cannot be read never matches.
#[must_use]
pub fn verify_password(stored: &str, password: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(stored) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// A random password made of easy-to-read characters.
///
/// # Errors
/// If random numbers are unavailable.
pub fn generate_password() -> Result<String, AuthError> {
    let mut out = String::with_capacity(GENERATED_LEN);
    let limit = 255 - (255 % ALPHABET.len()); // reject the top values so every symbol is equally likely
    while out.len() < GENERATED_LEN {
        let mut block = [0_u8; 32];
        random_bytes(&mut block)?;
        for b in block {
            if usize::from(b) < limit && out.len() < GENERATED_LEN {
                out.push(char::from(ALPHABET[usize::from(b) % ALPHABET.len()]));
            }
        }
    }
    Ok(out)
}

/// The file holding the administrator's password hash.
#[derive(Debug, Clone)]
pub struct PasswordStore {
    path: PathBuf,
}

impl PasswordStore {
    /// A store backed by `path`.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Where the hash is kept.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The stored hash, or `None` if no password has been set yet.
    ///
    /// # Errors
    /// If the file exists but cannot be read.
    pub fn read_hash(&self) -> Result<Option<String>, AuthError> {
        match fs::read_to_string(&self.path) {
            Ok(text) => Ok(Some(text.trim().to_owned()).filter(|t| !t.is_empty())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Replaces the password.
    ///
    /// # Errors
    /// If it is too short, or the file cannot be written.
    pub fn set_password(&self, password: &str) -> Result<(), AuthError> {
        if password.chars().count() < MIN_PASSWORD_LEN {
            return Err(AuthError::TooShort);
        }
        self.write_hash(&hash_password(password)?)
    }

    /// If no password exists yet, creates a random one, stores its hash and returns it so it can be shown once.
    ///
    /// # Errors
    /// If the file cannot be read or written.
    pub fn ensure_initial(&self) -> Result<Option<String>, AuthError> {
        if self.read_hash()?.is_some() {
            return Ok(None);
        }
        let password = generate_password()?;
        self.write_hash(&hash_password(&password)?)?;
        Ok(Some(password))
    }

    fn write_hash(&self, hash: &str) -> Result<(), AuthError> {
        write_private_file(&self.path, &format!("{hash}\n"))?;
        Ok(())
    }
}

/// Writes a file that only its owner can read, replacing any previous content atomically
/// (written beside it, then renamed).
///
/// # Errors
/// If the directory or the file cannot be created or written.
pub fn write_private_file(path: &Path, content: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    file.write_all(content.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)
}

/// Logged-in browsers.
pub struct Sessions {
    ttl: Duration,
    map: Mutex<HashMap<String, Instant>>,
}

impl Sessions {
    /// Sessions that last `ttl`.
    #[must_use]
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            map: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Instant>> {
        self.map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// How long a session lasts.
    #[must_use]
    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// Opens a session and returns its secret token.
    ///
    /// # Errors
    /// If random numbers are unavailable.
    pub fn create(&self) -> Result<String, AuthError> {
        self.create_at(Instant::now())
    }

    pub(crate) fn create_at(&self, now: Instant) -> Result<String, AuthError> {
        let mut raw = [0_u8; 32];
        random_bytes(&mut raw)?;
        let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let mut map = self.lock();
        map.retain(|_, expires| *expires > now);
        if map.len() >= MAX_SESSIONS {
            if let Some(oldest) = map.iter().min_by_key(|(_, e)| **e).map(|(k, _)| k.clone()) {
                map.remove(&oldest);
            }
        }
        map.insert(token.clone(), now + self.ttl);
        Ok(token)
    }

    /// Is this token a live session?
    #[must_use]
    pub fn is_valid(&self, token: &str) -> bool {
        self.is_valid_at(token, Instant::now())
    }

    pub(crate) fn is_valid_at(&self, token: &str, now: Instant) -> bool {
        let mut map = self.lock();
        map.retain(|_, expires| *expires > now);
        map.contains_key(token)
    }

    /// Ends a session.
    pub fn revoke(&self, token: &str) {
        self.lock().remove(token);
    }
}

/// Slows down password guessing: after too many failures everyone must wait.
pub struct LoginLimiter {
    max_failures: u32,
    window: Duration,
    state: Mutex<(Instant, u32)>,
}

impl LoginLimiter {
    /// Allows `max_failures` wrong passwords per `window`.
    #[must_use]
    pub fn new(max_failures: u32, window: Duration) -> Self {
        Self {
            max_failures,
            window,
            state: Mutex::new((Instant::now(), 0)),
        }
    }

    fn lock(&self) -> MutexGuard<'_, (Instant, u32)> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `Ok` if a login attempt may be examined now, otherwise how long to wait.
    ///
    /// # Errors
    /// The remaining wait, when the limit is reached.
    pub fn check(&self) -> Result<(), Duration> {
        self.check_at(Instant::now())
    }

    pub(crate) fn check_at(&self, now: Instant) -> Result<(), Duration> {
        let mut st = self.lock();
        if now.duration_since(st.0) >= self.window {
            *st = (now, 0);
        }
        if st.1 >= self.max_failures {
            Err(self.window.saturating_sub(now.duration_since(st.0)))
        } else {
            Ok(())
        }
    }

    /// Records a wrong password.
    pub fn failure(&self) {
        self.failure_at(Instant::now());
    }

    pub(crate) fn failure_at(&self, now: Instant) {
        let mut st = self.lock();
        if now.duration_since(st.0) >= self.window {
            *st = (now, 0);
        }
        st.1 = st.1.saturating_add(1);
    }

    /// Records a correct password.
    pub fn success(&self) {
        *self.lock() = (Instant::now(), 0);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_hash_verifies_only_the_right_password() {
        let hash = hash_password("correct horse battery").unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert!(verify_password(&hash, "correct horse battery"));
        assert!(!verify_password(&hash, "correct horse batter"));
        assert!(!verify_password(&hash, ""));
    }

    #[test]
    fn two_hashes_of_the_same_password_differ() {
        assert_ne!(
            hash_password("same password").unwrap(),
            hash_password("same password").unwrap()
        );
    }

    #[test]
    fn an_unreadable_hash_never_matches() {
        assert!(!verify_password("", "anything"));
        assert!(!verify_password("not a hash", "not a hash"));
        assert!(!verify_password("$argon2id$garbage", "x"));
    }

    #[test]
    fn generated_passwords_use_only_readable_characters() {
        for _ in 0..20 {
            let p = generate_password().unwrap();
            assert_eq!(p.len(), GENERATED_LEN);
            assert!(p.bytes().all(|b| ALPHABET.contains(&b)), "{p}");
        }
        assert_ne!(generate_password().unwrap(), generate_password().unwrap());
    }

    #[test]
    fn the_first_start_creates_a_password_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = PasswordStore::new(dir.path().join("state").join("admin.hash"));
        assert_eq!(store.read_hash().unwrap(), None);
        let initial = store.ensure_initial().unwrap().unwrap();
        let hash = store.read_hash().unwrap().unwrap();
        assert!(verify_password(&hash, &initial));
        assert_eq!(
            store.ensure_initial().unwrap(),
            None,
            "second start keeps it"
        );
        assert_eq!(store.read_hash().unwrap().unwrap(), hash);
    }

    #[test]
    fn setting_a_password_replaces_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = PasswordStore::new(dir.path().join("admin.hash"));
        assert!(matches!(
            store.set_password("short"),
            Err(AuthError::TooShort)
        ));
        store.set_password("first password").unwrap();
        store.set_password("second password").unwrap();
        let hash = store.read_hash().unwrap().unwrap();
        assert!(verify_password(&hash, "second password"));
        assert!(!verify_password(&hash, "first password"));
        assert!(
            !dir.path().join("admin.tmp").exists(),
            "no leftover temporary file"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_hash_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = PasswordStore::new(dir.path().join("admin.hash"));
        store.set_password("a good password").unwrap();
        let mode = fs::metadata(store.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn sessions_expire() {
        let sessions = Sessions::new(Duration::from_secs(3600));
        let t0 = Instant::now();
        let token = sessions.create_at(t0).unwrap();
        assert_eq!(token.len(), 64);
        assert!(sessions.is_valid_at(&token, t0 + Duration::from_secs(3599)));
        assert!(!sessions.is_valid_at(&token, t0 + Duration::from_secs(3601)));
        assert!(!sessions.is_valid_at("forged", t0));
    }

    #[test]
    fn revoking_ends_a_session_and_the_table_is_bounded() {
        let sessions = Sessions::new(Duration::from_secs(60));
        let t0 = Instant::now();
        let first = sessions.create_at(t0).unwrap();
        sessions.revoke(&first);
        assert!(!sessions.is_valid_at(&first, t0));
        let tokens: Vec<String> = (0..MAX_SESSIONS + 5)
            .map(|i| {
                sessions
                    .create_at(t0 + Duration::from_millis(i as u64))
                    .unwrap()
            })
            .collect();
        let alive = tokens
            .iter()
            .filter(|t| sessions.is_valid_at(t, t0))
            .count();
        assert_eq!(alive, MAX_SESSIONS);
        assert!(
            !sessions.is_valid_at(&tokens[0], t0),
            "the oldest was dropped"
        );
    }

    #[test]
    fn too_many_failures_lock_everyone_out_for_a_while() {
        let limiter = LoginLimiter::new(3, Duration::from_secs(60));
        let t0 = Instant::now();
        for i in 0..3 {
            assert!(limiter.check_at(t0 + Duration::from_secs(i)).is_ok());
            limiter.failure_at(t0 + Duration::from_secs(i));
        }
        let wait = limiter.check_at(t0 + Duration::from_secs(10)).unwrap_err();
        assert!(
            wait > Duration::from_secs(49) && wait <= Duration::from_secs(50),
            "{wait:?}"
        );
        assert!(limiter.check_at(t0 + Duration::from_secs(61)).is_ok());
    }

    #[test]
    fn a_good_login_resets_the_count() {
        let limiter = LoginLimiter::new(2, Duration::from_secs(60));
        limiter.failure();
        limiter.failure();
        assert!(limiter.check().is_err());
        limiter.success();
        assert!(limiter.check().is_ok());
    }
}
