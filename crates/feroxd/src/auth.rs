//! Login: password hashing, sessions and a limit on password guessing.
//!
//! The interface is meant for a private network, so there is one administrator password (or none at all when
//! the configuration says `auth = "none"`). Only its Argon2id hash is kept in memory. Sessions are kept in a private
//! file (fingerprints of the tokens), so that restarting the daemon logs nobody out.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::net::IpAddr;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Fewest characters in a password, unless the configuration says otherwise.
pub const DEFAULT_PASSWORD_MIN: u16 = 5;
/// Most characters in a password, unless the configuration says otherwise.
pub const DEFAULT_PASSWORD_MAX: u16 = 128;
/// Open logins of one account (the oldest is closed for a new one), so that one account cannot push out the others.
const MAX_PER_USER: usize = 16;
/// Open logins of all the accounts together.
const MAX_SESSIONS: usize = 256;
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
    /// The password has fewer characters than the minimum.
    TooShort(u16),
    /// The password has more characters than the maximum.
    TooLong(u16),
    /// The password does not reach the level asked.
    TooWeak(PasswordLevel),
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Random => f.write_str("no source of random numbers"),
            Self::Hash(e) => write!(f, "password hashing failed: {e}"),
            Self::TooShort(min) => {
                write!(f, "the password must have at least {min} characters")
            }
            Self::TooLong(max) => {
                write!(f, "the password must have at most {max} characters")
            }
            Self::TooWeak(level) => write!(
                f,
                "the password is too weak: a {} password {}",
                level.as_str(),
                level.describe()
            ),
        }
    }
}

impl std::error::Error for AuthError {}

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

/// How a login is checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credentials {
    /// Nobody has to log in.
    Open,
    /// The administrator password, as an Argon2id hash.
    Password(String),
}

impl Credentials {
    /// The word that names the method in the configuration and in the API.
    #[must_use]
    pub fn method(&self) -> &'static str {
        match self {
            Self::Open => "none",
            Self::Password(_) => "password",
        }
    }
}

/// Is this text an Argon2 hash that can be used to check a password?
#[must_use]
pub fn is_valid_hash(text: &str) -> bool {
    PasswordHash::new(text).is_ok_and(|h| {
        h.algorithm.as_str().starts_with("argon2")
            && h.salt.is_some()
            && h.hash.is_some()
            && Params::try_from(&h).is_ok()
    })
}

/// How strong a password must be, beyond its number of characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PasswordLevel {
    /// Only the number of characters (`password_min_length`).
    #[default]
    Weak,
    /// 8 characters at least, with a letter and a digit.
    Medium,
    /// 12 characters at least, with a lower case letter, an upper case letter, a digit and a symbol.
    High,
}

impl PasswordLevel {
    /// The word of the files and of the interface.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Weak => "weak",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    /// What the level asks, as the end of a sentence.
    #[must_use]
    pub fn describe(self) -> &'static str {
        match self {
            Self::Weak => "needs nothing more than its length",
            Self::Medium => "has at least 8 characters, with a letter and a digit",
            Self::High => {
                "has at least 12 characters, with a lower case letter, an upper case letter, a digit and a symbol"
            }
        }
    }

    /// Does the password reach this level?
    #[must_use]
    pub fn accepts(self, password: &str) -> bool {
        let count = password.chars().count();
        let letter = password.chars().any(char::is_alphabetic);
        let digit = password.chars().any(|c| c.is_ascii_digit());
        let lower = password.chars().any(char::is_lowercase);
        let upper = password.chars().any(char::is_uppercase);
        let symbol = password
            .chars()
            .any(|c| !c.is_alphanumeric() && !c.is_whitespace());
        match self {
            Self::Weak => true,
            Self::Medium => count >= 8 && letter && digit,
            Self::High => count >= 12 && lower && upper && digit && symbol,
        }
    }
}

/// What one account asks of its password, beside what everybody must do (it is not a permission).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LevelRule {
    /// At least this level (more than the global one: the stronger of the two counts).
    Weak,
    /// See [`PasswordLevel::Medium`].
    Medium,
    /// See [`PasswordLevel::High`].
    High,
    /// This account does not need the global level (only its length counts). Only meaningful while the global level
    /// is above weak.
    Exempt,
}

/// How many characters a password must have, and how strong it must be. Counts are `u16`: no size that depends on
/// the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordPolicy {
    /// Fewest characters (at least 1).
    pub min: u16,
    /// Most characters.
    pub max: u16,
    /// How strong it must be.
    pub level: PasswordLevel,
}

impl Default for PasswordPolicy {
    fn default() -> Self {
        Self {
            min: DEFAULT_PASSWORD_MIN,
            max: DEFAULT_PASSWORD_MAX,
            level: PasswordLevel::Weak,
        }
    }
}

impl PasswordPolicy {
    /// The policy of one account: the global level, raised by what the account asks, or dropped by its exemption.
    #[must_use]
    pub fn for_account(self, rule: Option<LevelRule>) -> Self {
        let level = match rule {
            None => self.level,
            Some(LevelRule::Exempt) => PasswordLevel::Weak,
            Some(LevelRule::Weak) => self.level,
            Some(LevelRule::Medium) => self.level.max(PasswordLevel::Medium),
            Some(LevelRule::High) => PasswordLevel::High,
        };
        Self { level, ..self }
    }

    /// Refuses a new password that is too short, too long or too weak.
    ///
    /// # Errors
    /// [`AuthError::TooShort`], [`AuthError::TooLong`] or [`AuthError::TooWeak`].
    pub fn check(&self, password: &str) -> Result<(), AuthError> {
        // counted in characters, and saturated: a huge text is just "more than the maximum"
        let n = u32::try_from(password.chars().count()).unwrap_or(u32::MAX);
        if n < u32::from(self.min) {
            Err(AuthError::TooShort(self.min))
        } else if n > u32::from(self.max) {
            Err(AuthError::TooLong(self.max))
        } else if !self.level.accepts(password) {
            Err(AuthError::TooWeak(self.level))
        } else {
            Ok(())
        }
    }

    /// The most bytes a request that carries a password can have (a character takes up to 4 bytes in UTF-8), with room
    /// for the rest of the request.
    #[must_use]
    pub fn request_bytes(&self) -> u32 {
        u32::from(self.max) * 4 + 1024
    }
}

/// One logged-in browser.
#[derive(Debug, Clone)]
struct Session {
    user: String,
    /// When it ends (seconds since 1970); none: never.
    expires: Option<u64>,
    created: u64,
    /// The settings changed since the browser got its cookie (not written in the file).
    resend: bool,
}

/// Seconds since 1970.
#[must_use]
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The fingerprint of a token: only this is kept, in memory and in the file, never the token itself.
fn fingerprint(token: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Logged-in browsers. They are kept in a private file when there is one (`with_store`), so that a restart of the
/// service does not log anybody out: a session of a year or without end means little otherwise.
pub struct Sessions {
    rules: Mutex<SessionRules>,
    /// Where the sessions are kept (none: in memory only).
    store: Option<std::path::PathBuf>,
    map: Mutex<HashMap<String, Session>>,
}

/// How long the sessions last, as the settings say it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SessionRules {
    /// How long a session lasts (none: never).
    ttl: Option<Duration>,
    /// The cookie is forgotten by the browser when it is closed, and nothing is kept in the file.
    browser_only: bool,
}

impl SessionRules {
    fn of(mode: crate::config::SessionMode, hours: u32) -> Self {
        use crate::config::SessionMode;
        let hours = match mode {
            SessionMode::Hours => Some(u64::from(hours)),
            SessionMode::Never => None,
            // the browser forgets the cookie, and a day without use is the most a session lives
            SessionMode::Browser => Some(24),
        };
        Self {
            ttl: hours.map(|h| Duration::from_secs(h * 3600)),
            browser_only: mode == SessionMode::Browser,
        }
    }
}

impl Sessions {
    fn ruled(rules: SessionRules) -> Self {
        Self {
            rules: Mutex::new(rules),
            store: None,
            map: Mutex::new(HashMap::new()),
        }
    }

    /// Sessions that last `ttl`, in memory only.
    #[must_use]
    pub fn new(ttl: Duration) -> Self {
        Self::ruled(SessionRules {
            ttl: Some(ttl),
            browser_only: false,
        })
    }

    /// Sessions that last as the settings `session` and `session_hours` say.
    #[must_use]
    pub fn from_settings(mode: crate::config::SessionMode, hours: u32) -> Self {
        Self::ruled(SessionRules::of(mode, hours))
    }

    /// The settings changed: the open sessions follow them from now, and each browser is given its cookie again.
    pub fn configure(&self, mode: crate::config::SessionMode, hours: u32) {
        let wanted = SessionRules::of(mode, hours);
        let mut map = self.lock();
        {
            let mut rules = self
                .rules
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *rules == wanted {
                return;
            }
            *rules = wanted;
        }
        let now = unix_now();
        map.retain(|_, s| s.expires.is_none_or(|e| e > now));
        for s in map.values_mut() {
            s.expires = wanted.ttl.map(|t| now.saturating_add(t.as_secs()));
            s.resend = true;
        }
        self.save(&map);
    }

    fn rules(&self) -> SessionRules {
        *self
            .rules
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Keeps the sessions in `file`, and takes back those it holds that are still alive.
    #[must_use]
    pub fn with_store(mut self, file: std::path::PathBuf) -> Self {
        let mut map = HashMap::new();
        let now = unix_now();
        let kept = if self.rules().browser_only {
            None
        } else {
            std::fs::read_to_string(&file).ok()
        };
        for line in kept.iter().flat_map(|text| text.lines()) {
            let mut f = line.split('\t');
            let (Some(hash), Some(user), Some(expires), Some(created)) =
                (f.next(), f.next(), f.next(), f.next())
            else {
                continue;
            };
            let expires = if expires == "-" {
                None
            } else {
                match expires.parse::<u64>() {
                    Ok(e) => Some(e),
                    Err(_) => continue,
                }
            };
            if expires.is_some_and(|e| e <= now) {
                continue;
            }
            map.insert(
                hash.to_owned(),
                Session {
                    user: user.to_owned(),
                    expires,
                    created: created.parse().unwrap_or(0),
                    resend: false,
                },
            );
        }
        self.store = Some(file);
        self.map = Mutex::new(map);
        self
    }

    /// The `Max-Age` of the cookie, in seconds (none: the browser forgets it when it is closed). Browsers keep a
    /// cookie 400 days at most.
    #[must_use]
    pub fn cookie_max_age(&self) -> Option<u64> {
        const LIMIT: u64 = 400 * 24 * 3600;
        let rules = self.rules();
        if rules.browser_only {
            None
        } else {
            Some(rules.ttl.map_or(LIMIT, |t| t.as_secs().min(LIMIT)))
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Session>> {
        self.map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Writes the sessions down (one line each: fingerprint, user, end, start). A failure is not an error: the
    /// sessions still work until the next restart.
    fn save(&self, map: &HashMap<String, Session>) {
        let Some(file) = &self.store else {
            return;
        };
        let mut text = String::new();
        let kept = !self.rules().browser_only;
        for (hash, s) in map.iter().filter(|_| kept) {
            let end = s.expires.map_or_else(|| "-".to_owned(), |e| e.to_string());
            text.push_str(&format!("{hash}\t{}\t{end}\t{}\n", s.user, s.created));
        }
        let _ = crate::fsutil::write_private(file, &text);
    }

    /// Opens a session for a user and returns its secret token.
    ///
    /// # Errors
    /// If random numbers are unavailable.
    pub fn create(&self, user: &str) -> Result<String, AuthError> {
        self.create_at(user, unix_now())
    }

    pub(crate) fn create_at(&self, user: &str, now: u64) -> Result<String, AuthError> {
        let mut raw = [0_u8; 32];
        random_bytes(&mut raw)?;
        let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let mut map = self.lock();
        map.retain(|_, s| s.expires.is_none_or(|e| e > now));
        let oldest_of = |map: &HashMap<String, Session>, user: Option<&str>| {
            map.iter()
                .filter(|(_, s)| user.is_none_or(|u| s.user == u))
                .min_by_key(|(_, s)| s.created)
                .map(|(k, _)| k.clone())
        };
        if map.values().filter(|s| s.user == user).count() >= MAX_PER_USER
            && let Some(oldest) = oldest_of(&map, Some(user))
        {
            map.remove(&oldest);
        }
        if map.len() >= MAX_SESSIONS
            && let Some(oldest) = oldest_of(&map, None)
        {
            map.remove(&oldest);
        }
        map.insert(
            fingerprint(&token),
            Session {
                user: user.to_owned(),
                expires: self.rules().ttl.map(|t| now.saturating_add(t.as_secs())),
                created: now,
                resend: false,
            },
        );
        self.save(&map);
        Ok(token)
    }

    /// Who is logged in with this token, if the session is alive.
    #[must_use]
    pub fn user_of(&self, token: &str) -> Option<String> {
        self.user_at(token, unix_now())
    }

    pub(crate) fn user_at(&self, token: &str, now: u64) -> Option<String> {
        let map = self.lock();
        map.get(&fingerprint(token))
            .filter(|s| s.expires.is_none_or(|e| e > now))
            .map(|s| s.user.clone())
    }

    /// Pushes back the end of a session that is used: it lasts its whole time again, counted from now. True when it did,
    /// and the browser has to be given its cookie again. Not for every request: a tenth of the time (an hour at most)
    /// has to have passed, so that the file is not written all the time.
    pub fn renew(&self, token: &str) -> bool {
        self.renew_at(token, unix_now())
    }

    pub(crate) fn renew_at(&self, token: &str, now: u64) -> bool {
        let ttl = self.rules().ttl.map(|t| t.as_secs());
        let mut map = self.lock();
        let Some(session) = map.get_mut(&fingerprint(token)) else {
            return false;
        };
        if session.expires.is_some_and(|e| e <= now) {
            return false;
        }
        if std::mem::take(&mut session.resend) {
            return true;
        }
        let Some(ttl) = ttl else {
            return false;
        };
        let end = now.saturating_add(ttl);
        let step = (ttl / 10).min(3600);
        if !session
            .expires
            .is_some_and(|e| end.saturating_sub(e) > step)
        {
            return false;
        }
        session.expires = Some(end);
        self.save(&map);
        true
    }

    /// Ends every session of a user (after their password changed, for example).
    pub fn revoke_user(&self, user: &str) {
        let mut map = self.lock();
        map.retain(|_, s| s.user != user);
        self.save(&map);
    }

    /// Ends the other sessions of a user and keeps one (after their password changed).
    pub fn revoke_user_except(&self, user: &str, keep: &str) {
        let keep = fingerprint(keep);
        let mut map = self.lock();
        map.retain(|hash, s| s.user != user || *hash == keep);
        self.save(&map);
    }

    /// Ends a session.
    pub fn revoke(&self, token: &str) {
        let mut map = self.lock();
        map.remove(&fingerprint(token));
        self.save(&map);
    }
}

const MAX_TRACKED_ADDRESSES: u16 = 512;

/// Attempts per minute from one address, unless the configuration says otherwise.
pub const DEFAULT_FAILURES_PER_ADDRESS: u16 = 5;

/// Slows down password guessing: an address that has used its attempts must wait, and only that address.
///
/// An attempt is counted when it arrives, before the password is worked out, so that a hundred requests sent
/// together are not all examined. A right password gives its attempt back. An IPv6 address counts as its whole /64:
/// a machine owns billions of addresses there.
pub struct LoginLimiter {
    per_address: u16,
    window: Duration,
    state: Mutex<LimiterState>,
}

struct LimiterState {
    addresses: HashMap<IpAddr, (Instant, u32)>,
}

/// The address a limit counts for: an IPv6 address stands for its /64.
fn key_of(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => {
            let mut o = v6.octets();
            o[8..].fill(0);
            IpAddr::V6(o.into())
        }
        v4 => v4,
    }
}

impl LoginLimiter {
    /// Allows `per_address` attempts per `window` from each address.
    #[must_use]
    pub fn new(per_address: u16, window: Duration) -> Self {
        Self {
            per_address,
            window,
            state: Mutex::new(LimiterState {
                addresses: HashMap::new(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, LimiterState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `Ok` if a login attempt from `ip` may be examined now (it is counted at once), otherwise how long to wait.
    ///
    /// # Errors
    /// The remaining wait, when the address has used its attempts.
    pub fn check(&self, ip: IpAddr) -> Result<(), Duration> {
        self.check_at(ip, Instant::now())
    }

    pub(crate) fn check_at(&self, ip: IpAddr, now: Instant) -> Result<(), Duration> {
        let ip = key_of(ip);
        let mut st = self.lock();
        let room = usize::from(MAX_TRACKED_ADDRESSES);
        if st.addresses.len() >= room && !st.addresses.contains_key(&ip) {
            let window = self.window;
            st.addresses
                .retain(|_, (start, _)| now.duration_since(*start) < window);
            if st.addresses.len() >= room {
                // still full of recent offenders: forget the oldest one to make room
                let oldest = st
                    .addresses
                    .iter()
                    .min_by_key(|(_, (start, _))| *start)
                    .map(|(k, _)| *k);
                if let Some(oldest) = oldest {
                    st.addresses.remove(&oldest);
                }
            }
        }
        let entry = st.addresses.entry(ip).or_insert((now, 0));
        if now.duration_since(entry.0) >= self.window {
            *entry = (now, 0);
        }
        if entry.1 >= u32::from(self.per_address) {
            return Err(self.window.saturating_sub(now.duration_since(entry.0)));
        }
        entry.1 += 1;
        Ok(())
    }

    /// Gives back the attempt of `ip` that was a right password.
    pub fn refund(&self, ip: IpAddr) {
        let mut st = self.lock();
        let key = key_of(ip);
        if let Some(entry) = st.addresses.get_mut(&key) {
            entry.1 = entry.1.saturating_sub(1);
            if entry.1 == 0 {
                st.addresses.remove(&key);
            }
        }
    }
}

/// Lets a few passwords be worked out at once (Argon2 takes a thread, memory and a second of a small processor), and
/// a few more wait: past that the answer is "busy".
struct Gate {
    turns: tokio::sync::Semaphore,
    waiting: std::sync::atomic::AtomicU32,
    max_waiting: u32,
}

impl Gate {
    const fn new(at_once: usize, max_waiting: u32) -> Self {
        Self {
            turns: tokio::sync::Semaphore::const_new(at_once),
            waiting: std::sync::atomic::AtomicU32::new(0),
            max_waiting,
        }
    }

    async fn verify(&self, stored: String, password: String) -> Option<bool> {
        use std::sync::atomic::Ordering;
        if self.waiting.fetch_add(1, Ordering::AcqRel) >= self.max_waiting {
            self.waiting.fetch_sub(1, Ordering::AcqRel);
            return None;
        }
        let permit = self.turns.acquire().await;
        self.waiting.fetch_sub(1, Ordering::AcqRel);
        let _permit = permit.ok()?;
        Some(
            tokio::task::spawn_blocking(move || verify_password(&stored, &password))
                .await
                .unwrap_or(false),
        )
    }
}

// the tests run many logins at once in one process, which a real machine does not
#[cfg(not(test))]
static GATE: Gate = Gate::new(2, 6);
#[cfg(test)]
static GATE: Gate = Gate::new(2, 100_000);

/// Checks a password on a thread of its own, two at a time. `None` when too many are already waiting: the caller
/// answers "busy" at once rather than let guesses crowd out everything else.
pub async fn verify_gated(stored: String, password: String) -> Option<bool> {
    GATE.verify(stored, password).await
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
    fn only_argon2_hashes_are_accepted() {
        assert!(is_valid_hash(&hash_password("some password").unwrap()));
        assert!(!is_valid_hash(""));
        assert!(!is_valid_hash("some password"));
        assert!(!is_valid_hash("$argon2id$garbage"));
    }

    #[test]
    fn a_new_password_must_have_the_right_number_of_characters() {
        let policy = PasswordPolicy {
            min: 5,
            max: 8,
            ..PasswordPolicy::default()
        };
        assert!(matches!(policy.check("tiny"), Err(AuthError::TooShort(5))));
        assert!(policy.check("fives").is_ok());
        assert!(policy.check("eight888").is_ok());
        assert!(matches!(
            policy.check("nine99999"),
            Err(AuthError::TooLong(8))
        ));
        // characters, not bytes
        assert!(policy.check("éééééééé").is_ok());
        assert!(
            PasswordPolicy {
                min: 1,
                max: 1,
                ..PasswordPolicy::default()
            }
            .check("x")
            .is_ok()
        );
        assert!(PasswordPolicy::default().check(&"x".repeat(129)).is_err());
        assert_eq!(
            PasswordPolicy {
                min: 1,
                max: u16::MAX,
                ..PasswordPolicy::default()
            }
            .request_bytes(),
            263_164
        );
    }

    #[test]
    fn sessions_expire() {
        let sessions = Sessions::new(Duration::from_secs(3600));
        let t0 = 1_000_000;
        let token = sessions.create_at("admin", t0).unwrap();
        assert_eq!(token.len(), 64);
        assert!(sessions.user_at(&token, t0 + 3599).is_some());
        assert!(sessions.user_at(&token, t0 + 3601).is_none());
        assert!(sessions.user_at("forged", t0).is_none());
    }

    #[test]
    fn a_session_that_is_used_lasts_longer() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sessions");
        let sessions = Sessions::new(Duration::from_secs(1000)).with_store(file.clone());
        let t0 = unix_now();
        let token = sessions.create_at("admin", t0).unwrap();
        assert!(!sessions.renew_at(&token, t0 + 50), "too soon to bother");
        assert!(sessions.renew_at(&token, t0 + 900));
        assert!(sessions.user_at(&token, t0 + 1800).is_some());
        assert!(sessions.user_at(&token, t0 + 1901).is_none());
        assert!(
            !sessions.renew_at(&token, t0 + 5000),
            "an ended one stays ended"
        );
        assert!(!sessions.renew_at("forged", t0));
        let text = std::fs::read_to_string(file).unwrap();
        assert!(
            text.contains(&(t0 + 1900).to_string()),
            "the new end is kept"
        );
    }

    #[test]
    fn open_sessions_follow_a_change_of_the_settings() {
        use crate::config::SessionMode;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sessions");
        let sessions = Sessions::from_settings(SessionMode::Hours, 1).with_store(file.clone());
        let now = unix_now();
        let token = sessions.create_at("admin", now).unwrap();
        sessions.configure(SessionMode::Hours, 48);
        assert!(sessions.user_at(&token, now + 47 * 3600).is_some());
        assert!(
            sessions.renew_at(&token, now + 5),
            "the cookie is sent again"
        );
        assert!(!sessions.renew_at(&token, now + 6), "once");
        sessions.configure(SessionMode::Never, 48);
        assert!(sessions.user_at(&token, u64::MAX - 1).is_some());
        sessions.configure(SessionMode::Browser, 48);
        assert_eq!(sessions.cookie_max_age(), None);
        assert!(sessions.user_at(&token, now + 5).is_some());
        assert!(std::fs::read_to_string(file).unwrap().is_empty());
    }

    #[test]
    fn revoking_ends_a_session_and_the_table_is_bounded() {
        let sessions = Sessions::new(Duration::from_secs(3600));
        let t0 = 1_000_000;
        let first = sessions.create_at("admin", t0).unwrap();
        sessions.revoke(&first);
        assert!(sessions.user_at(&first, t0).is_none());
        let tokens: Vec<String> = (0..MAX_PER_USER + 5)
            .map(|i| sessions.create_at("admin", t0 + i as u64).unwrap())
            .collect();
        let alive = tokens
            .iter()
            .filter(|t| sessions.user_at(t, t0 + 1).is_some())
            .count();
        assert_eq!(alive, MAX_PER_USER);
        assert!(
            sessions.user_at(&tokens[0], t0).is_none(),
            "the oldest was dropped"
        );
    }

    #[test]
    fn the_other_sessions_can_be_ended_and_one_kept() {
        let sessions = Sessions::new(Duration::from_secs(60));
        let t0 = 1_000_000;
        let mine = sessions.create_at("admin", t0).unwrap();
        let other = sessions.create_at("admin", t0).unwrap();
        sessions.revoke_user_except("admin", &mine);
        assert!(sessions.user_at(&mine, t0).is_some());
        assert!(sessions.user_at(&other, t0).is_none());
    }

    #[test]
    fn sessions_survive_a_restart_and_only_fingerprints_are_written() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sessions");
        let first = Sessions::new(Duration::from_secs(3600)).with_store(file.clone());
        let token = first.create("anna").unwrap();
        let forever = Sessions::from_settings(crate::config::SessionMode::Never, 0)
            .with_store(dir.path().join("forever"));
        let kept = forever.create("bob").unwrap();
        let written = std::fs::read_to_string(&file).unwrap();
        assert!(
            !written.contains(&token),
            "the token itself is never written"
        );
        // a new process reads them back
        let second = Sessions::new(Duration::from_secs(3600)).with_store(file.clone());
        assert_eq!(second.user_of(&token).as_deref(), Some("anna"));
        let again = Sessions::from_settings(crate::config::SessionMode::Never, 0)
            .with_store(dir.path().join("forever"));
        assert_eq!(again.user_of(&kept).as_deref(), Some("bob"));
        assert!(
            again.user_at(&kept, u64::MAX - 1).is_some(),
            "it never ends"
        );
        // ended for good once revoked
        second.revoke(&token);
        let third = Sessions::new(Duration::from_secs(3600)).with_store(file);
        assert!(third.user_of(&token).is_none());
    }

    #[test]
    fn the_level_of_a_password_and_what_an_account_asks_of_it() {
        let global = |level| PasswordPolicy {
            level,
            ..PasswordPolicy::default()
        };
        // weak: only the length
        assert!(global(PasswordLevel::Weak).check("abcdef").is_ok());
        // medium: 8 characters, a letter and a digit
        let medium = global(PasswordLevel::Medium);
        assert!(matches!(
            medium.check("abcdefgh"),
            Err(AuthError::TooWeak(_))
        ));
        assert!(matches!(
            medium.check("12345678"),
            Err(AuthError::TooWeak(_))
        ));
        assert!(medium.check("abcdefg1").is_ok());
        assert!(matches!(medium.check("abc12"), Err(AuthError::TooWeak(_))));
        // high: 12 characters, lower, upper, digit, symbol
        let high = global(PasswordLevel::High);
        assert!(high.check("Abcdefghij1").is_err());
        assert!(high.check("Abcdefghijk1").is_err(), "no symbol");
        assert!(high.check("Abcdefghij1!").is_ok());
        assert!(high.check("abcdefghij1!").is_err(), "no upper case");
        // an account can ask for more, never less than the global level, unless it is exempt
        let weak = global(PasswordLevel::Weak);
        assert_eq!(
            weak.for_account(Some(LevelRule::Medium)).level,
            PasswordLevel::Medium
        );
        assert_eq!(
            high.for_account(Some(LevelRule::Medium)).level,
            PasswordLevel::High
        );
        assert_eq!(
            high.for_account(Some(LevelRule::Weak)).level,
            PasswordLevel::High
        );
        assert_eq!(
            high.for_account(Some(LevelRule::Exempt)).level,
            PasswordLevel::Weak
        );
        assert_eq!(high.for_account(None).level, PasswordLevel::High);
        // the message says what is missing
        let text = AuthError::TooWeak(PasswordLevel::Medium).to_string();
        assert!(text.contains("letter and a digit"), "{text}");
    }

    const A: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 10));
    const B: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 11));

    #[test]
    fn an_address_that_used_its_attempts_waits_and_only_it() {
        let limiter = LoginLimiter::new(3, Duration::from_secs(60));
        let t0 = Instant::now();
        for i in 0..3 {
            assert!(limiter.check_at(A, t0 + Duration::from_secs(i)).is_ok());
        }
        let wait = limiter
            .check_at(A, t0 + Duration::from_secs(10))
            .unwrap_err();
        assert!(
            wait > Duration::from_secs(49) && wait <= Duration::from_secs(50),
            "{wait:?}"
        );
        assert!(
            limiter.check_at(B, t0 + Duration::from_secs(10)).is_ok(),
            "the others are not punished"
        );
        assert!(limiter.check_at(A, t0 + Duration::from_secs(61)).is_ok());
    }

    #[test]
    fn an_attempt_is_counted_before_it_is_examined_and_a_right_password_gives_it_back() {
        let limiter = LoginLimiter::new(2, Duration::from_secs(60));
        assert!(limiter.check(A).is_ok());
        assert!(limiter.check(A).is_ok());
        assert!(limiter.check(A).is_err(), "the third is refused unseen");
        limiter.refund(A);
        assert!(limiter.check(A).is_ok());
        assert!(limiter.check(A).is_err());
    }

    #[test]
    fn an_ipv6_network_is_one_address() {
        let limiter = LoginLimiter::new(1, Duration::from_secs(60));
        let one: IpAddr = "2001:db8:1:2::1".parse().unwrap();
        let other: IpAddr = "2001:db8:1:2:ffff::9".parse().unwrap();
        let elsewhere: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        assert!(limiter.check(one).is_ok());
        assert!(limiter.check(other).is_err(), "the same /64");
        assert!(limiter.check(elsewhere).is_ok());
    }

    #[test]
    fn the_memory_of_the_limiter_is_bounded() {
        let limiter = LoginLimiter::new(1, Duration::from_secs(3600));
        for i in 0..(usize::from(MAX_TRACKED_ADDRESSES) + 100) {
            let n = u32::try_from(i).unwrap();
            let _ = limiter.check_at(
                IpAddr::V4(std::net::Ipv4Addr::from(0x0a00_0000 + n)),
                Instant::now(),
            );
        }
        assert!(limiter.lock().addresses.len() <= usize::from(MAX_TRACKED_ADDRESSES));
    }

    #[tokio::test]
    async fn too_many_passwords_waiting_get_a_busy_answer() {
        static SMALL: Gate = Gate::new(1, 2);
        let hash = hash_password("a long enough password").unwrap();
        let mut held = Vec::new();
        for _ in 0..6 {
            held.push(tokio::spawn(SMALL.verify(hash.clone(), "wrong".to_owned())));
        }
        let mut busy = 0;
        for h in held {
            if h.await.unwrap().is_none() {
                busy += 1;
            }
        }
        assert!(busy >= 1, "some were turned away");
        assert_eq!(
            SMALL
                .verify(hash, "a long enough password".to_owned())
                .await,
            Some(true)
        );
    }
}
