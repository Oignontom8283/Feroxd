//! Login: password hashing, sessions and a limit on password guessing.
//!
//! The interface is meant for a private network, so there is one administrator password (or none at all when
//! the configuration says `auth = "none"`). Only its Argon2id hash is kept in memory. Sessions live in memory
//! too: restarting the daemon logs everyone out.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use std::collections::HashMap;
use std::fmt;
use std::net::IpAddr;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Fewest characters in a password, unless the configuration says otherwise.
pub const DEFAULT_PASSWORD_MIN: u16 = 5;
/// Most characters in a password, unless the configuration says otherwise.
pub const DEFAULT_PASSWORD_MAX: u16 = 128;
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
    /// The password has fewer characters than the minimum.
    TooShort(u16),
    /// The password has more characters than the maximum.
    TooLong(u16),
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

/// How many characters a password must have. Counts are `u16`: no size that depends on the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordPolicy {
    /// Fewest characters (at least 1).
    pub min: u16,
    /// Most characters.
    pub max: u16,
}

impl Default for PasswordPolicy {
    fn default() -> Self {
        Self {
            min: DEFAULT_PASSWORD_MIN,
            max: DEFAULT_PASSWORD_MAX,
        }
    }
}

impl PasswordPolicy {
    /// Refuses a new password that is too short or too long.
    ///
    /// # Errors
    /// [`AuthError::TooShort`] or [`AuthError::TooLong`].
    pub fn check(&self, password: &str) -> Result<(), AuthError> {
        // counted in characters, and saturated: a huge text is just "more than the maximum"
        let n = u32::try_from(password.chars().count()).unwrap_or(u32::MAX);
        if n < u32::from(self.min) {
            Err(AuthError::TooShort(self.min))
        } else if n > u32::from(self.max) {
            Err(AuthError::TooLong(self.max))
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

/// Logged-in browsers.
pub struct Sessions {
    ttl: Duration,
    map: Mutex<HashMap<String, (Instant, String)>>,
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

    fn lock(&self) -> MutexGuard<'_, HashMap<String, (Instant, String)>> {
        self.map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// How long a session lasts.
    #[must_use]
    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// Opens a session for a user and returns its secret token.
    ///
    /// # Errors
    /// If random numbers are unavailable.
    pub fn create(&self, user: &str) -> Result<String, AuthError> {
        self.create_at(user, Instant::now())
    }

    pub(crate) fn create_at(&self, user: &str, now: Instant) -> Result<String, AuthError> {
        let mut raw = [0_u8; 32];
        random_bytes(&mut raw)?;
        let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let mut map = self.lock();
        map.retain(|_, (expires, _)| *expires > now);
        if map.len() >= MAX_SESSIONS {
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, (e, _))| *e)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            }
        }
        map.insert(token.clone(), (now + self.ttl, user.to_owned()));
        Ok(token)
    }

    /// Who is logged in with this token, if the session is alive.
    #[must_use]
    pub fn user_of(&self, token: &str) -> Option<String> {
        self.user_at(token, Instant::now())
    }

    pub(crate) fn user_at(&self, token: &str, now: Instant) -> Option<String> {
        let mut map = self.lock();
        map.retain(|_, (expires, _)| *expires > now);
        map.get(token).map(|(_, user)| user.clone())
    }

    /// Ends every session of a user (after their password changed, for example).
    pub fn revoke_user(&self, user: &str) {
        self.lock().retain(|_, (_, u)| u != user);
    }

    /// Ends the other sessions of a user and keeps one (after their password changed).
    pub fn revoke_user_except(&self, user: &str, keep: &str) {
        self.lock()
            .retain(|token, (_, u)| u != user || token == keep);
    }

    /// Ends a session.
    pub fn revoke(&self, token: &str) {
        self.lock().remove(token);
    }
}

/// How many addresses the limiter remembers at once (a small machine has no room for more).
const MAX_TRACKED_ADDRESSES: u16 = 512;

/// Wrong passwords per minute from one address, unless the configuration says otherwise.
pub const DEFAULT_FAILURES_PER_ADDRESS: u16 = 5;
/// Wrong passwords per minute from everybody together, after which every login is paused, unless the configuration
/// says otherwise.
pub const DEFAULT_FAILURES_TOTAL: u16 = 50;

/// Slows down password guessing at two levels: after too many failures from one address, that address (and only it)
/// must wait; after too many from everybody together (a botnet, each machine trying a few times), everybody must.
pub struct LoginLimiter {
    per_address: u16,
    total: u16,
    window: Duration,
    state: Mutex<LimiterState>,
}

struct LimiterState {
    addresses: HashMap<IpAddr, (Instant, u32)>,
    /// When the current window of everybody's failures began, and how many there were.
    all: (Instant, u32),
}

impl LoginLimiter {
    /// Allows `per_address` wrong passwords per `window` from each address, and `total` from all of them together.
    #[must_use]
    pub fn new(per_address: u16, total: u16, window: Duration) -> Self {
        Self {
            per_address,
            total,
            window,
            state: Mutex::new(LimiterState {
                addresses: HashMap::new(),
                all: (Instant::now(), 0),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, LimiterState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `Ok` if a login attempt from `ip` may be examined now, otherwise how long to wait.
    ///
    /// # Errors
    /// The remaining wait, when a limit is reached.
    pub fn check(&self, ip: IpAddr) -> Result<(), Duration> {
        self.check_at(ip, Instant::now())
    }

    pub(crate) fn check_at(&self, ip: IpAddr, now: Instant) -> Result<(), Duration> {
        let mut st = self.lock();
        let left = |start: Instant| self.window.saturating_sub(now.duration_since(start));
        if now.duration_since(st.all.0) >= self.window {
            st.all = (now, 0);
        } else if st.all.1 >= u32::from(self.total) {
            return Err(left(st.all.0));
        }
        match st.addresses.get(&ip) {
            Some((start, _)) if now.duration_since(*start) >= self.window => {
                st.addresses.remove(&ip);
                Ok(())
            }
            Some((start, n)) if *n >= u32::from(self.per_address) => Err(left(*start)),
            _ => Ok(()),
        }
    }

    /// Records a wrong password from `ip`.
    pub fn failure(&self, ip: IpAddr) {
        self.failure_at(ip, Instant::now());
    }

    pub(crate) fn failure_at(&self, ip: IpAddr, now: Instant) {
        let mut st = self.lock();
        if now.duration_since(st.all.0) >= self.window {
            st.all = (now, 0);
        }
        st.all.1 = st.all.1.saturating_add(1);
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
        entry.1 = entry.1.saturating_add(1);
    }

    /// Records a correct password from `ip`. Only that address starts over: the count of everybody does not, or a
    /// botnet that owns one account could keep it at zero.
    pub fn success(&self, ip: IpAddr) {
        self.lock().addresses.remove(&ip);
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
    fn only_argon2_hashes_are_accepted() {
        assert!(is_valid_hash(&hash_password("some password").unwrap()));
        assert!(!is_valid_hash(""));
        assert!(!is_valid_hash("some password"));
        assert!(!is_valid_hash("$argon2id$garbage"));
    }

    #[test]
    fn a_new_password_must_have_the_right_number_of_characters() {
        let policy = PasswordPolicy { min: 5, max: 8 };
        assert!(matches!(policy.check("tiny"), Err(AuthError::TooShort(5))));
        assert!(policy.check("fives").is_ok());
        assert!(policy.check("eight888").is_ok());
        assert!(matches!(
            policy.check("nine99999"),
            Err(AuthError::TooLong(8))
        ));
        // characters, not bytes
        assert!(policy.check("éééééééé").is_ok());
        assert!(PasswordPolicy { min: 1, max: 1 }.check("x").is_ok());
        assert!(PasswordPolicy::default().check(&"x".repeat(129)).is_err());
        assert_eq!(
            PasswordPolicy {
                min: 1,
                max: u16::MAX
            }
            .request_bytes(),
            263_164
        );
    }

    #[test]
    fn a_botnet_is_stopped_by_the_total_even_when_each_machine_is_polite() {
        let limiter = LoginLimiter::new(5, 4, Duration::from_secs(60));
        let t0 = Instant::now();
        for i in 0..4u8 {
            let ip = IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, i));
            assert!(limiter.check_at(ip, t0).is_ok());
            limiter.failure_at(ip, t0);
        }
        let stranger = IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 9, 9));
        assert!(
            limiter
                .check_at(stranger, t0 + Duration::from_secs(1))
                .is_err(),
            "everybody waits"
        );
        // a right password does not give the count back
        limiter.success(A);
        assert!(
            limiter
                .check_at(stranger, t0 + Duration::from_secs(2))
                .is_err()
        );
        assert!(
            limiter
                .check_at(stranger, t0 + Duration::from_secs(61))
                .is_ok()
        );
    }

    #[test]
    fn sessions_expire() {
        let sessions = Sessions::new(Duration::from_secs(3600));
        let t0 = Instant::now();
        let token = sessions.create_at("admin", t0).unwrap();
        assert_eq!(token.len(), 64);
        assert!(
            sessions
                .user_at(&token, t0 + Duration::from_secs(3599))
                .is_some()
        );
        assert!(
            sessions
                .user_at(&token, t0 + Duration::from_secs(3601))
                .is_none()
        );
        assert!(sessions.user_at("forged", t0).is_none());
    }

    #[test]
    fn revoking_ends_a_session_and_the_table_is_bounded() {
        let sessions = Sessions::new(Duration::from_secs(60));
        let t0 = Instant::now();
        let first = sessions.create_at("admin", t0).unwrap();
        sessions.revoke(&first);
        assert!(sessions.user_at(&first, t0).is_none());
        let tokens: Vec<String> = (0..MAX_SESSIONS + 5)
            .map(|i| {
                sessions
                    .create_at("admin", t0 + Duration::from_millis(i as u64))
                    .unwrap()
            })
            .collect();
        let alive = tokens
            .iter()
            .filter(|t| sessions.user_at(t, t0).is_some())
            .count();
        assert_eq!(alive, MAX_SESSIONS);
        assert!(
            sessions.user_at(&tokens[0], t0).is_none(),
            "the oldest was dropped"
        );
    }

    #[test]
    fn the_other_sessions_can_be_ended_and_one_kept() {
        let sessions = Sessions::new(Duration::from_secs(60));
        let t0 = Instant::now();
        let mine = sessions.create_at("admin", t0).unwrap();
        let other = sessions.create_at("admin", t0).unwrap();
        sessions.revoke_user_except("admin", &mine);
        assert!(sessions.user_at(&mine, t0).is_some());
        assert!(sessions.user_at(&other, t0).is_none());
    }

    const A: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 10));
    const B: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 11));

    #[test]
    fn too_many_failures_lock_that_address_out_for_a_while() {
        let limiter = LoginLimiter::new(3, 1000, Duration::from_secs(60));
        let t0 = Instant::now();
        for i in 0..3 {
            assert!(limiter.check_at(A, t0 + Duration::from_secs(i)).is_ok());
            limiter.failure_at(A, t0 + Duration::from_secs(i));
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
    fn a_good_login_resets_the_count() {
        let limiter = LoginLimiter::new(2, 1000, Duration::from_secs(60));
        limiter.failure(A);
        limiter.failure(A);
        assert!(limiter.check(A).is_err());
        limiter.success(A);
        assert!(limiter.check(A).is_ok());
    }

    #[test]
    fn the_memory_of_the_limiter_is_bounded() {
        let limiter = LoginLimiter::new(1, u16::MAX, Duration::from_secs(3600));
        for i in 0..(usize::from(MAX_TRACKED_ADDRESSES) + 100) {
            let n = u32::try_from(i).unwrap();
            limiter.failure_at(
                IpAddr::V4(std::net::Ipv4Addr::from(0x0a00_0000 + n)),
                Instant::now(),
            );
        }
        assert!(limiter.lock().addresses.len() <= usize::from(MAX_TRACKED_ADDRESSES));
    }
}
