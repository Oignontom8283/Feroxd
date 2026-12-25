//! Random bytes for everything that must not be guessed (keys, generated passwords).
//!
//! The base is the random generator of the operating system. Each block that is given is the hash (SHA-512) of that
//! generator's output together with a pool of other sources: the clock, a counter, the process, and, when the machine
//! has internet, the latest values of public random beacons (drand, NIST). Mixing can only add to the base: a beacon
//! that is wrong, or watched by someone, does not make the result weaker, and without internet nothing is lost.

use sha2::{Digest, Sha256, Sha512};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// What the other sources gave so far.
static POOL: Mutex<[u8; 32]> = Mutex::new([0; 32]);
static COUNTER: AtomicU32 = AtomicU32::new(0);

/// The public beacons asked, with the program that fetches them.
const BEACONS: [&str; 2] = [
    "https://api.drand.sh/public/latest",
    "https://beacon.nist.gov/beacon/2.0/pulse/last",
];
const BEACON_EVERY: Duration = Duration::from_secs(3600);

/// Adds something unpredictable to the pool (it never replaces what is there: it is hashed in).
pub fn stir(extra: &[u8]) {
    let mut pool = POOL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut h = Sha256::new();
    h.update(pool.as_slice());
    h.update(extra);
    pool.copy_from_slice(&h.finalize());
}

fn local_noise() -> [u8; 32] {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let on_stack = 0_u8;
    let mut h = Sha256::new();
    h.update(now.as_nanos().to_le_bytes());
    h.update(n.to_le_bytes());
    h.update(std::process::id().to_le_bytes());
    h.update((std::ptr::from_ref(&on_stack) as usize).to_le_bytes());
    h.finalize().into()
}

/// Fills `buf` with random bytes.
///
/// # Errors
/// If the operating system has no random numbers.
pub fn fill(buf: &mut [u8]) -> Result<(), String> {
    let pool = *POOL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for chunk in buf.chunks_mut(64) {
        let mut os = [0_u8; 64];
        getrandom::fill(&mut os).map_err(|e| format!("no random numbers: {e}"))?;
        let mut h = Sha512::new();
        h.update(os);
        h.update(pool);
        h.update(local_noise());
        let block = h.finalize();
        chunk.copy_from_slice(&block[..chunk.len()]);
    }
    Ok(())
}

/// The symbols of a [`token`]: 32 letters and digits that are not mistaken for one another.
const SYMBOLS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";

/// A random password of `length` lowercase letters and digits (5 bits each), safe in any configuration file.
///
/// # Errors
/// If the operating system has no random numbers.
pub fn token(length: usize) -> Result<String, String> {
    let mut raw = vec![0_u8; length];
    fill(&mut raw)?;
    Ok(raw.iter().map(|b| char::from(SYMBOLS[usize::from(b & 31)])).collect())
}

/// Starts the thread that brings the public beacons into the pool, now and then. Nothing happens if the machine
/// cannot reach them (the program `curl` is used).
pub fn start_beacons() {
    let _ = std::thread::Builder::new()
        .name("random-beacons".to_owned())
        .spawn(|| {
            loop {
                for url in BEACONS {
                    let out = std::process::Command::new("curl")
                        .args(["-fsS", "--max-time", "10", "--max-filesize", "65536", url])
                        .stdin(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .output();
                    if let Ok(out) = out
                        && out.status.success()
                    {
                        stir(&out.stdout);
                    }
                }
                std::thread::sleep(BEACON_EVERY);
            }
        });
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn bytes_differ_and_fill_any_length() {
        let (mut a, mut b) = ([0_u8; 150], [0_u8; 150]);
        fill(&mut a).unwrap();
        fill(&mut b).unwrap();
        assert_ne!(a, b);
        assert!(a.iter().any(|x| *x != 0));
        fill(&mut []).unwrap();
    }

    #[test]
    fn stirring_keeps_working() {
        stir(b"something");
        let mut a = [0_u8; 16];
        fill(&mut a).unwrap();
    }
}
