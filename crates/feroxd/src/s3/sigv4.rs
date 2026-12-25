//! AWS Signature Version 4: who sent a request, checked with the secret of their access key.
//!
//! The signature comes in the `Authorization` header or in the address (a presigned URL). It covers the method, the
//! path, the query, the headers it names and the fingerprint of the body; `body` checks the body against that
//! fingerprint, or the signature of each chunk of it.

use super::S3Error;
use axum::http::{HeaderMap, Method, StatusCode};
use ring::{digest, hmac};

/// How far the clock of a client may be from ours, in seconds.
pub const MAX_SKEW: i64 = 15 * 60;
/// The longest a presigned URL lasts, in seconds (a week, as at AWS).
const MAX_EXPIRES: i64 = 7 * 24 * 3600;
const ALGORITHM: &str = "AWS4-HMAC-SHA256";
/// The SHA-256 of nothing.
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

pub fn hex(bytes: &[u8]) -> String {
    crate::uploads::hex(bytes)
}

fn sha256_hex(data: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, data).as_ref())
}

fn mac(key: &[u8], data: &[u8]) -> hmac::Tag {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), data)
}

/// Compares two texts in a time that does not tell where they differ.
#[must_use]
pub fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0_u8, |d, (x, y)| d | (x ^ y))
            == 0
}

/// How the body of a request is covered by its signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Payload {
    /// Not at all (over HTTPS, usually).
    Unsigned,
    /// By its SHA-256, in hexadecimal.
    Sha256(String),
    /// Sent in chunks of `aws-chunked`, each signed or not.
    Chunked { signed: bool },
}

/// What signs the chunks of a body, one after the other.
pub struct ChunkSigner {
    key: hmac::Key,
    date: String,
    scope: String,
    previous: String,
}

impl ChunkSigner {
    fn step(&mut self, kind: &str, middle: &str, hash: &str, given: &str) -> bool {
        let text = format!(
            "{kind}\n{}\n{}\n{}\n{middle}{hash}",
            self.date, self.scope, self.previous
        );
        let ours = hex(hmac::sign(&self.key, text.as_bytes()).as_ref());
        let ok = same(&ours, given);
        self.previous = ours;
        ok
    }

    /// Is this the signature of the next chunk, whose SHA-256 is `hash`?
    pub fn chunk(&mut self, hash: &[u8], given: &str) -> bool {
        self.step(
            "AWS4-HMAC-SHA256-PAYLOAD",
            &format!("{EMPTY_SHA256}\n"),
            &hex(hash),
            given,
        )
    }

    /// Is this the signature of the headers that follow the last chunk (`name:value\n` each)?
    pub fn trailer(&mut self, headers: &str, given: &str) -> bool {
        self.step("AWS4-HMAC-SHA256-TRAILER", "", &sha256_hex(headers.as_bytes()), given)
    }
}

/// Who sent a request, once the signature was found right.
pub struct Caller {
    pub user: String,
    pub payload: Payload,
    /// Checks the chunks of the body, when they are signed.
    pub chunks: Option<ChunkSigner>,
}

/// Why a request is refused.
#[derive(Debug)]
pub enum Refusal {
    /// It is not signed, or not as it should be: nothing was guessed.
    Malformed(S3Error),
    /// The access key does not exist, or the secret is wrong.
    Wrong { access_key: String, error: S3Error },
}

impl From<S3Error> for Refusal {
    fn from(e: S3Error) -> Self {
        Self::Malformed(e)
    }
}

/// Writes a text as AWS does in what is signed: everything but letters, digits and `-_.~` as `%XX`.
#[must_use]
pub fn uri_encode(text: &[u8], keep_slash: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for &b in text {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) || (keep_slash && b == b'/') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Reads `%XX` (and `+` as a space when `plus`).
#[must_use]
pub fn uri_decode(text: &str, plus: bool) -> Vec<u8> {
    let b = text.as_bytes();
    let digit = |i: usize| b.get(i).and_then(|c| char::from(*c).to_digit(16));
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match (b[i], digit(i + 1), digit(i + 2)) {
            (b'%', Some(h), Some(l)) => {
                out.push(u8::try_from(h * 16 + l).unwrap_or(0));
                i += 3;
                continue;
            }
            (b'+', _, _) if plus => out.push(b' '),
            (c, _, _) => out.push(c),
        }
        i += 1;
    }
    out
}

/// The parameters of a query, decoded.
///
/// # Errors
/// If one is not UTF-8.
pub fn parse_query(query: &str) -> Result<Vec<(String, String)>, S3Error> {
    let text = |t: &str| {
        String::from_utf8(uri_decode(t, true))
            .map_err(|_| S3Error::invalid("the query is not UTF-8"))
    };
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            Ok((text(k)?, text(v)?))
        })
        .collect()
}

/// Seconds since 1970 of `20130524T000000Z`.
fn parse_amz_date(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() != 16 || b[8] != b'T' || b[15] != b'Z' || !text.is_ascii() {
        return None;
    }
    if !b[..8].iter().chain(&b[9..15]).all(u8::is_ascii_digit) {
        return None;
    }
    let days = feroxd_core::time::parse_date(&format!(
        "{}-{}-{}",
        &text[..4],
        &text[4..6],
        &text[6..8]
    ))?;
    let n = |r: std::ops::Range<usize>| text[r].parse::<i64>().ok();
    let (h, m, s) = (n(9..11)?, n(11..13)?, n(13..15)?);
    (h < 24 && m < 60 && s < 61).then_some(days * 86_400 + h * 3600 + m * 60 + s)
}

/// What a request says of its signature.
struct Claim {
    access_key: String,
    day: String,
    region: String,
    signed_headers: Vec<String>,
    signature: String,
    date: String,
    /// Presigned: how long it lasts.
    expires: Option<i64>,
}

fn malformed(message: &str) -> S3Error {
    S3Error::new(
        StatusCode::BAD_REQUEST,
        "AuthorizationHeaderMalformed",
        message,
    )
}

fn credential(text: &str) -> Result<(String, String, String), S3Error> {
    let mut parts = text.rsplitn(5, '/');
    let (Some("aws4_request"), Some("s3"), Some(region), Some(day), Some(key)) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(malformed(
            "the credential must be KEY/DATE/REGION/s3/aws4_request",
        ));
    };
    Ok((key.to_owned(), day.to_owned(), region.to_owned()))
}

fn header_names(list: &str) -> Vec<String> {
    list.split(';').map(str::to_ascii_lowercase).collect()
}

fn claim_of(headers: &HeaderMap, query: &[(String, String)]) -> Result<Claim, S3Error> {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let param = |name: &str| {
        query
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    };
    if let Some(auth) = header("authorization") {
        let Some(rest) = auth.trim().strip_prefix(ALGORITHM) else {
            return Err(S3Error::new(
                StatusCode::BAD_REQUEST,
                "InvalidRequest",
                "only the signature AWS4-HMAC-SHA256 (version 4) is accepted",
            ));
        };
        let part = |name: &str| {
            rest.split(',')
                .find_map(|p| p.trim().strip_prefix(name)?.strip_prefix('='))
                .ok_or_else(|| malformed(&format!("{name} is missing")))
        };
        let (access_key, day, region) = credential(part("Credential")?)?;
        return Ok(Claim {
            access_key,
            day,
            region,
            signed_headers: header_names(part("SignedHeaders")?),
            signature: part("Signature")?.to_owned(),
            date: header("x-amz-date")
                .ok_or_else(|| S3Error::denied("the header x-amz-date is missing"))?
                .to_owned(),
            expires: None,
        });
    }
    let Some(algorithm) = param("X-Amz-Algorithm") else {
        return Err(S3Error::denied("the request is not signed"));
    };
    let need = |name: &str| {
        param(name).ok_or_else(|| {
            S3Error::new(
                StatusCode::BAD_REQUEST,
                "AuthorizationQueryParametersError",
                &format!("{name} is missing"),
            )
        })
    };
    let expires = need("X-Amz-Expires")?.parse::<i64>().unwrap_or(0);
    if algorithm != ALGORITHM || !(1..=MAX_EXPIRES).contains(&expires) {
        return Err(S3Error::new(
            StatusCode::BAD_REQUEST,
            "AuthorizationQueryParametersError",
            "X-Amz-Algorithm must be AWS4-HMAC-SHA256 and X-Amz-Expires from 1 to 604800",
        ));
    }
    let (access_key, day, region) = credential(need("X-Amz-Credential")?)?;
    Ok(Claim {
        access_key,
        day,
        region,
        signed_headers: header_names(need("X-Amz-SignedHeaders")?),
        signature: need("X-Amz-Signature")?.to_owned(),
        date: need("X-Amz-Date")?.to_owned(),
        expires: Some(expires),
    })
}

/// The text of the request that is signed.
fn canonical(
    method: &Method,
    path: &str,
    query: &[(String, String)],
    headers: &HeaderMap,
    signed: &[String],
    payload: &str,
) -> String {
    let mut pairs: Vec<(String, String)> = query
        .iter()
        .filter(|(k, _)| k != "X-Amz-Signature")
        .map(|(k, v)| {
            (
                uri_encode(k.as_bytes(), false),
                uri_encode(v.as_bytes(), false),
            )
        })
        .collect();
    pairs.sort();
    let pairs: Vec<String> = pairs.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
    let mut lines = String::new();
    for name in signed {
        let values: Vec<String> = headers
            .get_all(name.as_str())
            .iter()
            .map(|v| {
                String::from_utf8_lossy(v.as_bytes())
                    .split_ascii_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        lines.push_str(&format!("{name}:{}\n", values.join(",")));
    }
    format!(
        "{method}\n{}\n{}\n{lines}\n{}\n{payload}",
        uri_encode(&uri_decode(path, false), true),
        pairs.join("&"),
        signed.join(";"),
    )
}

fn payload_of(text: &str) -> Result<Payload, S3Error> {
    Ok(match text {
        "UNSIGNED-PAYLOAD" => Payload::Unsigned,
        "STREAMING-AWS4-HMAC-SHA256-PAYLOAD" | "STREAMING-AWS4-HMAC-SHA256-PAYLOAD-TRAILER" => {
            Payload::Chunked { signed: true }
        }
        "STREAMING-UNSIGNED-PAYLOAD-TRAILER" => Payload::Chunked { signed: false },
        hash if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) => {
            Payload::Sha256(hash.to_ascii_lowercase())
        }
        _ => {
            return Err(S3Error::invalid(
                "x-amz-content-sha256 is neither a SHA-256 nor a form this server knows",
            ));
        }
    })
}

/// Finds who sent a request. `secret_of` gives the account and the secret of an access key; `region` is the name the
/// clients must use (`us-east-1` is accepted too where `any_region`, for a client that asks where a bucket is).
///
/// # Errors
/// Why it is refused.
pub fn verify(
    method: &Method,
    uri: &axum::http::Uri,
    headers: &HeaderMap,
    region: &str,
    any_region: bool,
    now: i64,
    secret_of: &dyn Fn(&str) -> Option<(String, String)>,
) -> Result<Caller, Refusal> {
    let query = parse_query(uri.query().unwrap_or(""))?;
    let claim = claim_of(headers, &query)?;
    let sent = parse_amz_date(&claim.date)
        .filter(|_| claim.date.starts_with(&claim.day) && claim.day.len() == 8)
        .ok_or_else(|| S3Error::denied("the date of the signature is not acceptable"))?;
    match claim.expires {
        Some(lasts) if now > sent + lasts => {
            return Err(S3Error::denied("this address has expired").into());
        }
        Some(_) if sent <= now + MAX_SKEW => {}
        None if (now - sent).abs() <= MAX_SKEW => {}
        _ => {
            return Err(S3Error::new(
                StatusCode::FORBIDDEN,
                "RequestTimeTooSkewed",
                "the clocks of the client and of the server are too far apart",
            )
            .into());
        }
    }
    if claim.region != region && !(any_region && claim.region == "us-east-1") {
        let mut e = malformed(&format!(
            "the region {:?} is wrong; expecting {region:?}",
            claim.region
        ));
        e.region = Some(region.to_owned());
        return Err(e.into());
    }
    // the host, and every header that changes what the request does, must be covered
    let covered = |name: &str| claim.signed_headers.iter().any(|h| h == name);
    let loose = headers
        .keys()
        .map(axum::http::HeaderName::as_str)
        .find(|n| n.starts_with("x-amz-") && *n != "x-amz-content-sha256" && !covered(n));
    if let Some(name) = loose {
        return Err(S3Error::denied(&format!("the header {name} is not signed")).into());
    }
    if !covered("host") {
        return Err(S3Error::denied("the header host is not signed").into());
    }
    let hash = headers
        .get("x-amz-content-sha256")
        .and_then(|v| v.to_str().ok())
        .or_else(|| {
            query
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("x-amz-content-sha256"))
                .map(|(_, v)| v.as_str())
        });
    let hash = match (hash, claim.expires) {
        (Some(h), _) => h,
        (None, Some(_)) => "UNSIGNED-PAYLOAD",
        (None, None) => {
            return Err(S3Error::invalid("the header x-amz-content-sha256 is missing").into());
        }
    };
    let payload = payload_of(hash)?;
    let text = canonical(
        method,
        uri.path(),
        &query,
        headers,
        &claim.signed_headers,
        hash,
    );
    let scope = format!("{}/{}/s3/aws4_request", claim.day, claim.region);
    let to_sign = format!(
        "{ALGORITHM}\n{}\n{scope}\n{}",
        claim.date,
        sha256_hex(text.as_bytes())
    );
    let known = secret_of(&claim.access_key);
    // an unknown key takes the same path as a wrong secret
    let (user, secret) = known.clone().unwrap_or_default();
    let k = mac(format!("AWS4{secret}").as_bytes(), claim.day.as_bytes());
    let k = mac(k.as_ref(), claim.region.as_bytes());
    let k = mac(k.as_ref(), b"s3");
    let k = mac(k.as_ref(), b"aws4_request");
    let key = hmac::Key::new(hmac::HMAC_SHA256, k.as_ref());
    let ours = hex(hmac::sign(&key, to_sign.as_bytes()).as_ref());
    let right = same(&ours, &claim.signature);
    if known.is_none() || !right {
        let error = if known.is_none() {
            S3Error::new(
                StatusCode::FORBIDDEN,
                "InvalidAccessKeyId",
                "this access key does not exist",
            )
        } else {
            S3Error::new(
                StatusCode::FORBIDDEN,
                "SignatureDoesNotMatch",
                "the signature is wrong: check the secret key",
            )
        };
        return Err(Refusal::Wrong {
            access_key: claim.access_key,
            error,
        });
    }
    let chunks = (payload == Payload::Chunked { signed: true }).then_some(ChunkSigner {
        key,
        date: claim.date,
        scope,
        previous: ours,
    });
    Ok(Caller {
        user,
        payload,
        chunks,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub mod tests {
    //! The examples of the AWS documentation ("Signature calculations for the Authorization header", "Authenticating
    //! requests: using query parameters", "chunked upload").

    use super::*;
    use axum::http::{HeaderName, HeaderValue, Uri};

    pub const KEY: &str = "AKIAIOSFODNN7EXAMPLE";
    pub const SECRET: &str = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
    /// 24 May 2013, midnight.
    const NOW: i64 = 1_369_353_600;

    fn map(list: &[(&str, &str)]) -> HeaderMap {
        list.iter()
            .map(|(k, v)| {
                (
                    k.parse::<HeaderName>().unwrap(),
                    v.parse::<HeaderValue>().unwrap(),
                )
            })
            .collect()
    }

    fn check_at(now: i64, method: &str, uri: &str, headers: &[(&str, &str)]) -> Result<Caller, Refusal> {
        verify(
            &method.parse().unwrap(),
            &uri.parse::<Uri>().unwrap(),
            &map(headers),
            "us-east-1",
            false,
            now,
            &|k| (k == KEY).then(|| ("anna".to_owned(), SECRET.to_owned())),
        )
    }

    fn auth(signed: &str, signature: &str) -> String {
        format!(
            "AWS4-HMAC-SHA256 Credential={KEY}/20130524/us-east-1/s3/aws4_request,SignedHeaders={signed},Signature={signature}"
        )
    }

    fn get(uri: &str, signature: &str) -> Result<Caller, Refusal> {
        check_at(
            NOW,
            "GET",
            uri,
            &[
                ("host", "examplebucket.s3.amazonaws.com"),
                ("x-amz-content-sha256", EMPTY_SHA256),
                ("x-amz-date", "20130524T000000Z"),
                (
                    "authorization",
                    &auth("host;x-amz-content-sha256;x-amz-date", signature),
                ),
            ],
        )
    }

    #[test]
    fn the_examples_of_aws_are_accepted() {
        let range = check_at(
            NOW,
            "GET",
            "/test.txt",
            &[
                ("host", "examplebucket.s3.amazonaws.com"),
                ("range", "bytes=0-9"),
                ("x-amz-content-sha256", EMPTY_SHA256),
                ("x-amz-date", "20130524T000000Z"),
                (
                    "authorization",
                    &auth(
                        "host;range;x-amz-content-sha256;x-amz-date",
                        "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41",
                    ),
                ),
            ],
        );
        assert_eq!(range.ok().unwrap().user, "anna");
        let hash = "44ce7dd67c959e0d3524ffac1771dfbba87d2b6b4b4e99e42034a8b803f8b072";
        let put = check_at(
            NOW,
            "PUT",
            "/test$file.text",
            &[
                ("host", "examplebucket.s3.amazonaws.com"),
                ("date", "Fri, 24 May 2013 00:00:00 GMT"),
                ("x-amz-content-sha256", hash),
                ("x-amz-date", "20130524T000000Z"),
                ("x-amz-storage-class", "REDUCED_REDUNDANCY"),
                (
                    "authorization",
                    &auth(
                        "date;host;x-amz-content-sha256;x-amz-date;x-amz-storage-class",
                        "98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd",
                    ),
                ),
            ],
        );
        assert_eq!(put.ok().unwrap().payload, Payload::Sha256(hash.to_owned()));
        assert!(get("/?lifecycle", "fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543").is_ok());
        let list = "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7";
        assert!(get("/?max-keys=2&prefix=J", list).is_ok());
        // the order of the query does not matter, its content does
        assert!(get("/?prefix=J&max-keys=2", list).is_ok());
        assert!(matches!(
            get("/?max-keys=3&prefix=J", list),
            Err(Refusal::Wrong { .. })
        ));
    }

    const PRESIGNED: &str = "/test.txt?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=AKIAIOSFODNN7EXAMPLE%2F20130524%2Fus-east-1%2Fs3%2Faws4_request&X-Amz-Date=20130524T000000Z&X-Amz-Expires=86400&X-Amz-SignedHeaders=host&X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404";

    #[test]
    fn a_presigned_address_works_until_it_expires() {
        let host = [("host", "examplebucket.s3.amazonaws.com")];
        assert!(check_at(NOW + 86_000, "GET", PRESIGNED, &host).is_ok());
        assert!(matches!(
            check_at(NOW + 86_401, "GET", PRESIGNED, &host),
            Err(Refusal::Malformed(e)) if e.code == "AccessDenied"
        ));
        assert!(check_at(NOW - 3600, "GET", PRESIGNED, &host).is_err());
        // for this method only, and nothing may be added to it
        assert!(check_at(NOW, "DELETE", PRESIGNED, &host).is_err());
        let more = [host[0], ("x-amz-copy-source", "/a/b")];
        assert!(check_at(NOW, "GET", PRESIGNED, &more).is_err());
    }

    pub fn chunked_example() -> Caller {
        check_at(
            NOW,
            "PUT",
            "/examplebucket/chunkObject.txt",
            &[
                ("host", "s3.amazonaws.com"),
                ("content-encoding", "aws-chunked"),
                ("content-length", "66824"),
                ("x-amz-content-sha256", "STREAMING-AWS4-HMAC-SHA256-PAYLOAD"),
                ("x-amz-date", "20130524T000000Z"),
                ("x-amz-decoded-content-length", "66560"),
                ("x-amz-storage-class", "REDUCED_REDUNDANCY"),
                (
                    "authorization",
                    &auth(
                        "content-encoding;content-length;host;x-amz-content-sha256;x-amz-date;x-amz-decoded-content-length;x-amz-storage-class",
                        "4f232c4386841ef735655705268965c44a0e4690baa4adea153f7db9fa80a0a9",
                    ),
                ),
            ],
        )
        .ok()
        .unwrap()
    }

    #[test]
    fn what_is_not_right_is_refused() {
        let sig = "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7";
        let base = |now: i64, authorization: &str| {
            check_at(
                now,
                "GET",
                "/?max-keys=2&prefix=J",
                &[
                    ("host", "examplebucket.s3.amazonaws.com"),
                    ("x-amz-content-sha256", EMPTY_SHA256),
                    ("x-amz-date", "20130524T000000Z"),
                    ("authorization", authorization),
                ],
            )
        };
        let good = auth("host;x-amz-content-sha256;x-amz-date", sig);
        assert!(base(NOW + MAX_SKEW, &good).is_ok());
        assert!(matches!(
            base(NOW + MAX_SKEW + 1, &good),
            Err(Refusal::Malformed(e)) if e.code == "RequestTimeTooSkewed"
        ));
        assert!(matches!(
            base(NOW, &good.replace(KEY, "NOBODY")),
            Err(Refusal::Wrong { access_key, .. }) if access_key == "NOBODY"
        ));
        assert!(matches!(
            base(NOW, &good.replace("us-east-1", "elsewhere")),
            Err(Refusal::Malformed(e)) if e.region.is_some()
        ));
        for bad in [
            "",
            "Basic YTpi",
            "AWS4-HMAC-SHA256",
            "AWS4-HMAC-SHA256 Credential=a/b,SignedHeaders=,Signature=",
            &good.replace("host;", ""),
            &good.replace(";x-amz-date", ""),
        ] {
            assert!(base(NOW, bad).is_err(), "{bad}");
        }
        assert!(parse_amz_date("20130524T000000é").is_none());
        assert_eq!(parse_amz_date("20130524T000000Z"), Some(NOW));
    }

    #[test]
    fn addresses_are_decoded_and_encoded() {
        assert_eq!(uri_decode("a%20b%2Fc+%zz%", false), b"a b/c+%zz%");
        assert_eq!(uri_encode("a b/é+".as_bytes(), true), "a%20b/%C3%A9%2B");
        assert!(parse_query("a=%FF").is_err());
    }
}
