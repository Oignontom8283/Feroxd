//! One-time codes (TOTP, RFC 6238) for the second step of a login: what an authenticator application shows (a 6 digit
//! number that changes every 30 seconds), and the recovery codes that replace it once each.
//!
//! The codes are HMAC-SHA1 of the time, which every authenticator application supports. Nothing here keeps a state:
//! the secrets and what was used live in `users.toml` (see `webusers`).

use hmac::{Hmac, Mac};
use sha1::Sha1;
use sha2::{Digest, Sha256};

/// Seconds a code is valid for.
const STEP: u64 = 30;
/// A code of the step before or after is accepted too (clocks are never exact).
const SKEW: u64 = 1;
/// Digits of a code.
const DIGITS: u32 = 6;
/// Bytes of a secret (160 bits, the size of the HMAC key the standard advises).
const SECRET_BYTES: usize = 20;
/// Recovery codes given at once.
pub const RECOVERY_COUNT: usize = 8;
const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
/// Letters and digits without the look-alikes, for the recovery codes.
const RECOVERY_ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";

/// A new secret, as the text an authenticator application takes (base32).
///
/// # Errors
/// If random numbers are unavailable.
pub fn new_secret() -> Result<String, String> {
    let mut raw = [0_u8; SECRET_BYTES];
    getrandom::fill(&mut raw).map_err(|e| e.to_string())?;
    Ok(encode_base32(&raw))
}

fn encode_base32(data: &[u8]) -> String {
    let mut out = String::new();
    let (mut buffer, mut bits) = (0_u32, 0_u32);
    for byte in data {
        buffer = (buffer << 8) | u32::from(*byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(BASE32[((buffer >> bits) & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(BASE32[((buffer << (5 - bits)) & 31) as usize]));
    }
    out
}

fn decode_base32(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut buffer, mut bits) = (0_u32, 0_u32);
    for c in text.chars().filter(|c| !c.is_whitespace() && *c != '=') {
        let value = BASE32
            .iter()
            .position(|b| char::from(*b) == c.to_ascii_uppercase())?;
        buffer = (buffer << 5) | u32::try_from(value).ok()?;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((buffer >> bits) & 0xff).ok()?);
        }
    }
    Some(out)
}

/// The code of one step.
fn code_of(key: &[u8], step: u64) -> Option<u32> {
    let mut mac = Hmac::<Sha1>::new_from_slice(key).ok()?;
    mac.update(&step.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = usize::from(digest.last()? & 0x0f);
    let word = u32::from_be_bytes([
        digest[offset] & 0x7f,
        digest[offset + 1],
        digest[offset + 2],
        digest[offset + 3],
    ]);
    Some(word % 10_u32.pow(DIGITS))
}

/// The step (30 seconds since 1970) of a moment.
#[must_use]
pub fn step_of(unix: u64) -> u64 {
    unix / STEP
}

/// Checks a code typed by a person against a secret at a given time. A step that was already used (`last`, the one
/// accepted before) is refused, so that a code seen over a shoulder or on the network cannot be used again. Gives the
/// step it matched.
#[must_use]
pub fn verify(secret: &str, typed: &str, now: u64, last: u64) -> Option<u64> {
    let key = decode_base32(secret)?;
    let typed: String = typed.chars().filter(|c| !c.is_whitespace()).collect();
    if typed.len() != DIGITS as usize || !typed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let typed: u32 = typed.parse().ok()?;
    let centre = step_of(now);
    (centre.saturating_sub(SKEW)..=centre + SKEW)
        .filter(|step| *step > last)
        .find(|step| code_of(&key, *step) == Some(typed))
}

/// The code of a moment, as an authenticator would show it (for the tests of the login).
#[cfg(test)]
pub fn code_now(secret: &str, unix: u64) -> String {
    let key = decode_base32(secret).unwrap_or_default();
    format!("{:06}", code_of(&key, step_of(unix)).unwrap_or(0))
}

/// The address an authenticator application reads (shown as a QR code, or typed): the account, and who it is for.
#[must_use]
pub fn otpauth_uri(account: &str, issuer: &str, secret: &str) -> String {
    let escape = |text: &str| {
        text.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                    char::from(b).to_string()
                }
                other => format!("%{other:02X}"),
            })
            .collect::<String>()
    };
    format!(
        "otpauth://totp/{}:{}?secret={secret}&issuer={}&algorithm=SHA1&digits={DIGITS}&period={STEP}",
        escape(issuer),
        escape(account),
        escape(issuer)
    )
}

/// New recovery codes: what is given to the person (to keep), and what is kept (fingerprints).
///
/// # Errors
/// If random numbers are unavailable.
pub fn new_recovery_codes() -> Result<(Vec<String>, Vec<String>), String> {
    let mut given = Vec::new();
    for _ in 0..RECOVERY_COUNT {
        let mut raw = [0_u8; 10];
        getrandom::fill(&mut raw).map_err(|e| e.to_string())?;
        let code: String = raw
            .iter()
            .map(|b| char::from(RECOVERY_ALPHABET[usize::from(*b) % RECOVERY_ALPHABET.len()]))
            .collect();
        given.push(format!("{}-{}", &code[..5], &code[5..]));
    }
    let kept = given.iter().map(|c| fingerprint(c)).collect();
    Ok((given, kept))
}

/// What is kept of a recovery code (the code itself is never written down).
#[must_use]
pub fn fingerprint(code: &str) -> String {
    let clean: String = code
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    Sha256::digest(clean.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A QR code as a small SVG image (dark squares as one path), for the interface to show.
///
/// # Errors
/// If the text is too long for a QR code.
pub fn qr_svg(text: &str) -> Result<String, String> {
    use qrcode::{Color, EcLevel, QrCode};
    let code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M)
        .map_err(|e| e.to_string())?;
    let width = code.width();
    let border = 4;
    let mut path = String::new();
    for (i, color) in code.to_colors().iter().enumerate() {
        if *color == Color::Dark {
            let (x, y) = (i % width + border, i / width + border);
            path.push_str(&format!("M{x} {y}h1v1h-1z"));
        }
    }
    let size = width + 2 * border;
    Ok(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {size} {size}\" shape-rendering=\"crispEdges\"><rect width=\"{size}\" height=\"{size}\" fill=\"#fff\"/><path d=\"{path}\" fill=\"#000\"/></svg>"
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// The key of the examples of RFC 6238 (the ASCII digits 1 to 0, twice).
    const RFC_KEY: &[u8] = b"12345678901234567890";

    #[test]
    fn the_codes_of_the_standard_are_found() {
        // RFC 4226, appendix D: the codes of the counters 0 to 9
        let expected = [
            755_224, 287_082, 359_152, 969_429, 338_314, 254_676, 287_922, 162_583, 399_871,
            520_489,
        ];
        for (counter, code) in expected.iter().enumerate() {
            assert_eq!(code_of(RFC_KEY, counter as u64), Some(*code));
        }
        // RFC 6238: at 59 seconds the code is 94287082 (8 digits), so 287082 on 6
        assert_eq!(code_of(RFC_KEY, step_of(59)), Some(287_082));
    }

    #[test]
    fn a_secret_goes_to_base32_and_back() {
        let secret = new_secret().unwrap();
        assert_eq!(secret.len(), 32);
        assert!(secret.bytes().all(|b| BASE32.contains(&b)));
        assert_eq!(encode_base32(&decode_base32(&secret).unwrap()), secret);
        assert_ne!(new_secret().unwrap(), secret);
        // RFC 4648 examples
        assert_eq!(encode_base32(b"foobar"), "MZXW6YTBOI");
        assert_eq!(decode_base32("mzxw 6ytb oi").unwrap(), b"foobar");
        assert!(decode_base32("not base32!").is_none());
    }

    #[test]
    fn a_code_is_accepted_around_its_time_and_once_only() {
        let secret = encode_base32(RFC_KEY);
        let now = 1_111_111_109; // RFC 6238: code 081804 (6 digits)
        let step = step_of(now);
        assert_eq!(verify(&secret, "081804", now, 0), Some(step));
        assert_eq!(verify(&secret, "081 804", now, 0), Some(step), "spaces are ignored");
        // a step later or earlier still counts (the clocks differ a little)
        assert_eq!(verify(&secret, "081804", now + 30, 0), Some(step));
        assert_eq!(verify(&secret, "081804", now - 30, 0), Some(step));
        assert!(verify(&secret, "081804", now + 90, 0).is_none(), "too late");
        // the same step cannot be used twice
        assert!(verify(&secret, "081804", now, step).is_none());
        // wrong or badly written codes
        assert!(verify(&secret, "081805", now, 0).is_none());
        assert!(verify(&secret, "08180", now, 0).is_none());
        assert!(verify(&secret, "abcdef", now, 0).is_none());
        assert!(verify("not base32!", "081804", now, 0).is_none());
    }

    #[test]
    fn the_address_for_an_authenticator_is_well_formed() {
        let uri = otpauth_uri("anna", "Feroxd nas", "ABCDEF");
        assert_eq!(
            uri,
            "otpauth://totp/Feroxd%20nas:anna?secret=ABCDEF&issuer=Feroxd%20nas&algorithm=SHA1&digits=6&period=30"
        );
    }

    #[test]
    fn recovery_codes_are_kept_as_fingerprints_and_found_by_them() {
        let (given, kept) = new_recovery_codes().unwrap();
        assert_eq!(given.len(), RECOVERY_COUNT);
        assert_eq!(kept.len(), RECOVERY_COUNT);
        assert!(given[0].len() == 11 && given[0].as_bytes()[5] == b'-');
        assert!(kept.iter().all(|k| !given.iter().any(|g| k.contains(g.as_str()))));
        // written in capitals or without the dash, it is the same code
        assert_eq!(fingerprint(&given[0].to_uppercase()), kept[0]);
        assert_eq!(fingerprint(&given[0].replace('-', "")), kept[0]);
        assert_ne!(kept[0], kept[1]);
    }

    #[test]
    fn a_qr_code_is_drawn_as_one_path() {
        let svg = qr_svg("otpauth://totp/Feroxd:anna?secret=ABCDEF").unwrap();
        assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"));
        assert!(svg.contains("<path d=\"M"));
        assert!(qr_svg(&"x".repeat(10_000)).is_err());
    }
}
