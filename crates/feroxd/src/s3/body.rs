//! What a request carries: received as it comes, taken out of the chunks of `aws-chunked` when it is sent that way,
//! checked against every fingerprint the client gave (the signed SHA-256, `Content-MD5`, `x-amz-checksum-…`), and
//! written to a file or kept in memory when it is a short document. Nothing received is used before [`Intake::finish`]
//! said it is whole and right.

use super::S3Error;
use super::sigv4::{Caller, ChunkSigner, Payload, hex, same};
use axum::body::Body;
use axum::http::{HeaderMap, StatusCode};
use md5::{Digest, Md5};
use ring::digest;
use std::io::Write;

/// What is gathered from the connection before a thread is taken to check and write it.
const PIECE: usize = 256 * 1024;
/// The longest line between two chunks, and the most lines after the last one.
const MAX_LINE: usize = 4096;
const MAX_TRAILERS: usize = 16;

const fn table32(poly: u32) -> [u32; 256] {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 1 { (c >> 1) ^ poly } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

const fn table64(poly: u64) -> [u64; 256] {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u64;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 1 { (c >> 1) ^ poly } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static CRC32: [u32; 256] = table32(0xedb8_8320);
static CRC32C: [u32; 256] = table32(0x82f6_3b78);
static CRC64: [u64; 256] = table64(0x9a6c_9329_ac4b_c9b5);

fn crc32(table: &[u32; 256], start: u32, data: &[u8]) -> u32 {
    data.iter()
        .fold(start, |c, b| (c >> 8) ^ table[((c ^ u32::from(*b)) & 0xff) as usize])
}

/// A fingerprint under way.
enum Sum {
    Crc32(u32),
    Crc32c(u32),
    Crc64(u64),
    Ring(digest::Context),
    Md5(Md5),
}

impl Sum {
    /// The one of a header `x-amz-checksum-NAME`.
    fn named(header: &str) -> Option<Self> {
        Some(match header.strip_prefix("x-amz-checksum-")? {
            "crc32" => Self::Crc32(!0),
            "crc32c" => Self::Crc32c(!0),
            "crc64nvme" => Self::Crc64(!0),
            "sha1" => Self::Ring(digest::Context::new(&digest::SHA1_FOR_LEGACY_USE_ONLY)),
            "sha256" => Self::Ring(digest::Context::new(&digest::SHA256)),
            _ => return None,
        })
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            Self::Crc32(c) => *c = crc32(&CRC32, *c, data),
            Self::Crc32c(c) => *c = crc32(&CRC32C, *c, data),
            Self::Crc64(c) => {
                *c = data.iter().fold(*c, |c, b| {
                    (c >> 8) ^ CRC64[((c ^ u64::from(*b)) & 0xff) as usize]
                });
            }
            Self::Ring(c) => c.update(data),
            Self::Md5(c) => c.update(data),
        }
    }

    fn finish(self) -> Vec<u8> {
        match self {
            Self::Crc32(c) | Self::Crc32c(c) => (!c).to_be_bytes().to_vec(),
            Self::Crc64(c) => (!c).to_be_bytes().to_vec(),
            Self::Ring(c) => c.finish().as_ref().to_vec(),
            Self::Md5(c) => c.finalize().to_vec(),
        }
    }
}

/// A fingerprint the client gave (in base64), or that comes after the body under this name.
struct Check {
    header: String,
    sum: Sum,
    wanted: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    /// The line in front of a chunk.
    Size,
    /// Inside a chunk: what is left of it.
    Data(u64),
    /// The end of the line after a chunk.
    AfterData,
    /// The headers after the last chunk.
    Trailers,
    Done,
}

/// Reads the chunks of `aws-chunked`.
struct Chunks {
    step: Step,
    line: Vec<u8>,
    signer: Option<ChunkSigner>,
    signature: String,
    hash: digest::Context,
    trailers: Vec<(String, String)>,
    /// The headers after the last chunk were signed, and rightly.
    trailers_signed: bool,
}

/// Where the content goes.
pub enum Out {
    File(std::fs::File),
    /// A short document: at most this many bytes.
    Memory(Vec<u8>, usize),
}

struct Content {
    out: Out,
    checks: Vec<Check>,
    len: u64,
    expected: Option<u64>,
}

impl Content {
    fn take(&mut self, data: &[u8]) -> Result<(), S3Error> {
        self.len += data.len() as u64;
        if self.expected.is_some_and(|e| self.len > e) {
            return Err(incomplete("the body is longer than it was said to be"));
        }
        for c in &mut self.checks {
            c.sum.update(data);
        }
        match &mut self.out {
            Out::File(f) => f.write_all(data).map_err(|e| S3Error::io(&e)),
            Out::Memory(buf, max) => {
                if buf.len() + data.len() > *max {
                    return Err(S3Error::new(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "MaxMessageLengthExceeded",
                        "the request is too long",
                    ));
                }
                buf.extend_from_slice(data);
                Ok(())
            }
        }
    }
}

/// A body being received.
pub struct Intake {
    content: Content,
    sha256: Option<(digest::Context, String)>,
    chunks: Option<Chunks>,
}

fn incomplete(message: &str) -> S3Error {
    S3Error::new(StatusCode::BAD_REQUEST, "IncompleteBody", message)
}

fn bad_chunk() -> S3Error {
    incomplete("the chunks of the body cannot be read")
}

fn bad_signature() -> S3Error {
    S3Error::new(
        StatusCode::FORBIDDEN,
        "SignatureDoesNotMatch",
        "the signature of a part of the body is wrong",
    )
}

impl Intake {
    /// Prepares to receive the body of a request. `object`: it is the content of a file, whose size must be told.
    /// `checksums`: the `x-amz-checksum-…` headers are about this body.
    ///
    /// # Errors
    /// If the headers do not say what is needed.
    pub fn new(
        headers: &HeaderMap,
        caller: Caller,
        out: Out,
        checksums: bool,
    ) -> Result<Self, S3Error> {
        let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim);
        let number = |name: &str| text(name).and_then(|v| v.parse::<u64>().ok());
        let chunked = matches!(caller.payload, Payload::Chunked { .. });
        let expected = if chunked {
            number("x-amz-decoded-content-length")
        } else {
            number("content-length")
        };
        if expected.is_none() && matches!(out, Out::File(_)) {
            return Err(S3Error::new(
                StatusCode::LENGTH_REQUIRED,
                "MissingContentLength",
                "the size of the object must be told",
            ));
        }
        let mut checks = Vec::new();
        if let Some(given) = text("content-md5") {
            checks.push(Check {
                header: "content-md5".to_owned(),
                sum: Sum::Md5(Md5::new()),
                wanted: Some(given.to_owned()),
            });
        }
        if checksums {
            for name in headers.keys().map(axum::http::HeaderName::as_str) {
                if let (Some(sum), Some(given)) = (Sum::named(name), text(name)) {
                    checks.push(Check {
                        header: name.to_owned(),
                        sum,
                        wanted: Some(given.to_owned()),
                    });
                }
            }
            for name in text("x-amz-trailer").unwrap_or("").split(',').take(MAX_TRAILERS) {
                let name = name.trim().to_ascii_lowercase();
                if chunked
                    && let Some(sum) = Sum::named(&name)
                    && !checks.iter().any(|c| c.header == name)
                {
                    checks.push(Check {
                        header: name,
                        sum,
                        wanted: None,
                    });
                }
            }
        }
        Ok(Self {
            content: Content {
                out,
                checks,
                len: 0,
                expected,
            },
            sha256: match caller.payload {
                Payload::Sha256(h) => Some((digest::Context::new(&digest::SHA256), h)),
                _ => None,
            },
            chunks: chunked.then(|| Chunks {
                step: Step::Size,
                line: Vec::new(),
                signer: caller.chunks,
                signature: String::new(),
                hash: digest::Context::new(&digest::SHA256),
                trailers: Vec::new(),
                trailers_signed: false,
            }),
        })
    }

    /// Takes the next piece of the body.
    ///
    /// # Errors
    /// If it is not what was announced, or cannot be written.
    pub fn push(&mut self, mut data: &[u8]) -> Result<(), S3Error> {
        let Some(c) = &mut self.chunks else {
            if let Some((sha, _)) = &mut self.sha256 {
                sha.update(data);
            }
            return self.content.take(data);
        };
        while !data.is_empty() {
            match c.step {
                Step::Data(left) => {
                    let n = usize::try_from(left).unwrap_or(usize::MAX).min(data.len());
                    if c.signer.is_some() {
                        c.hash.update(&data[..n]);
                    }
                    self.content.take(&data[..n])?;
                    data = &data[n..];
                    c.step = Step::Data(left - n as u64);
                    if left == n as u64 {
                        c.end_chunk()?;
                        c.step = Step::AfterData;
                    }
                }
                Step::Done => return Err(bad_chunk()),
                Step::Size | Step::AfterData | Step::Trailers => {
                    let end = data.iter().position(|b| *b == b'\n');
                    let n = end.unwrap_or(data.len());
                    if c.line.len() + n > MAX_LINE {
                        return Err(bad_chunk());
                    }
                    c.line.extend_from_slice(&data[..n]);
                    if end.is_none() {
                        return Ok(());
                    }
                    data = &data[n + 1..];
                    let line = std::mem::take(&mut c.line);
                    c.line_read(&line)?;
                }
            }
        }
        Ok(())
    }

    /// Checks that everything came and is what the client signed and announced. Gives where it was put.
    ///
    /// # Errors
    /// What does not match.
    pub fn finish(mut self) -> Result<Out, S3Error> {
        if let Some(c) = &mut self.chunks {
            if !c.line.is_empty() && c.step == Step::Trailers {
                let line = std::mem::take(&mut c.line);
                c.line_read(&line)?;
            }
            if !matches!(c.step, Step::Trailers | Step::Done) || !c.line.is_empty() {
                return Err(incomplete("the body was cut"));
            }
            if c.signer.is_some() && !c.trailers.is_empty() && !c.trailers_signed {
                return Err(bad_signature());
            }
        }
        if self.content.expected.is_some_and(|e| e != self.content.len) {
            return Err(incomplete("the body is shorter than it was said to be"));
        }
        if let Some((sha, wanted)) = self.sha256
            && !same(&hex(sha.finish().as_ref()), &wanted)
        {
            return Err(S3Error::new(
                StatusCode::BAD_REQUEST,
                "XAmzContentSHA256Mismatch",
                "the body is not the one that was signed",
            ));
        }
        let trailers = self.chunks.map(|c| c.trailers).unwrap_or_default();
        for check in self.content.checks {
            let wanted = check.wanted.or_else(|| {
                trailers
                    .iter()
                    .find(|(k, _)| *k == check.header)
                    .map(|(_, v)| v.clone())
            });
            let Some(wanted) = wanted else {
                return Err(incomplete("a checksum that was announced did not come"));
            };
            if crate::sftp::decode_base64(&wanted) != Some(check.sum.finish()) {
                return Err(S3Error::new(
                    StatusCode::BAD_REQUEST,
                    "BadDigest",
                    &format!("the body does not have the {} given", check.header),
                ));
            }
        }
        Ok(self.content.out)
    }
}

impl Chunks {
    /// The end of a chunk (or the last one, empty): its signature is checked.
    fn end_chunk(&mut self) -> Result<(), S3Error> {
        let hash = std::mem::replace(&mut self.hash, digest::Context::new(&digest::SHA256)).finish();
        if let Some(s) = &mut self.signer
            && !s.chunk(hash.as_ref(), &self.signature)
        {
            return Err(bad_signature());
        }
        Ok(())
    }

    fn line_read(&mut self, line: &[u8]) -> Result<(), S3Error> {
        let line = std::str::from_utf8(line).map_err(|_| bad_chunk())?;
        let line = line.strip_suffix('\r').unwrap_or(line);
        match self.step {
            Step::AfterData if line.is_empty() => self.step = Step::Size,
            Step::Size => {
                let (size, extension) = line.split_once(';').unwrap_or((line, ""));
                if size.is_empty() || !size.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(bad_chunk());
                }
                let size = u64::from_str_radix(size, 16).map_err(|_| bad_chunk())?;
                self.signature = extension
                    .trim()
                    .strip_prefix("chunk-signature=")
                    .unwrap_or("")
                    .to_owned();
                if size == 0 {
                    self.end_chunk()?;
                    self.step = Step::Trailers;
                } else {
                    self.step = Step::Data(size);
                }
            }
            Step::Trailers if line.is_empty() => self.step = Step::Done,
            Step::Trailers => {
                let (name, value) = line.split_once(':').ok_or_else(bad_chunk)?;
                let (name, value) = (name.trim().to_ascii_lowercase(), value.trim());
                if name == "x-amz-trailer-signature" {
                    let signed: String = self
                        .trailers
                        .iter()
                        .map(|(k, v)| format!("{k}:{v}\n"))
                        .collect();
                    if let Some(s) = &mut self.signer {
                        if self.trailers_signed || !s.trailer(&signed, value) {
                            return Err(bad_signature());
                        }
                        self.trailers_signed = true;
                    }
                } else {
                    // nothing may follow what was signed
                    if self.trailers.len() >= MAX_TRAILERS || self.trailers_signed {
                        return Err(bad_chunk());
                    }
                    self.trailers.push((name, value.to_owned()));
                }
            }
            _ => return Err(bad_chunk()),
        }
        Ok(())
    }
}

/// Receives a whole body. A thread is taken only for the time of a piece: a slow sender holds none.
///
/// # Errors
/// As [`Intake::push`] and [`Intake::finish`], or if the connection is cut.
pub async fn receive(mut intake: Intake, mut body: Body) -> Result<Out, S3Error> {
    use http_body_util::BodyExt;
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let last = match body.frame().await {
            Some(Ok(frame)) => {
                if let Ok(data) = frame.into_data() {
                    pending.extend_from_slice(&data);
                }
                false
            }
            Some(Err(_)) => return Err(incomplete("the connection was cut")),
            None => true,
        };
        if pending.len() >= PIECE || (last && !pending.is_empty()) {
            let piece = std::mem::take(&mut pending);
            intake = super::off_loop(move || {
                intake.push(&piece)?;
                Ok(intake)
            })
            .await?;
        }
        if last {
            return super::off_loop(move || intake.finish()).await;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn caller(payload: Payload) -> Caller {
        Caller {
            user: "anna".to_owned(),
            payload,
            chunks: None,
        }
    }

    fn headers(list: &[(&'static str, &str)]) -> HeaderMap {
        list.iter()
            .map(|(k, v)| (axum::http::HeaderName::from_static(k), v.parse().unwrap()))
            .collect()
    }

    /// Receives `body` cut in pieces of `cut` bytes.
    fn run(h: &HeaderMap, caller: Caller, body: &[u8], cut: usize) -> Result<Vec<u8>, S3Error> {
        let mut i = Intake::new(h, caller, Out::Memory(Vec::new(), 1 << 20), true)?;
        for piece in body.chunks(cut) {
            i.push(piece)?;
        }
        match i.finish()? {
            Out::Memory(b, _) => Ok(b),
            Out::File(_) => unreachable!(),
        }
    }

    #[test]
    fn the_checksums_are_the_known_ones() {
        let of = |name: &str| {
            let mut s = Sum::named(name).unwrap();
            s.update(b"1234");
            s.update(b"56789");
            hex(&s.finish())
        };
        assert_eq!(of("x-amz-checksum-crc32"), "cbf43926");
        assert_eq!(of("x-amz-checksum-crc32c"), "e3069283");
        assert_eq!(of("x-amz-checksum-crc64nvme"), "ae8b14860a799888");
    }

    #[test]
    fn the_signed_chunks_of_the_aws_example_are_accepted() {
        let h = headers(&[("x-amz-decoded-content-length", "66560")]);
        let mut body = b"10000;chunk-signature=ad80c730a21e5b8d04586a2213dd63b9a0e99e0e2307b0ade35a65485a288648\r\n".to_vec();
        body.extend(vec![b'a'; 65536]);
        body.extend(b"\r\n400;chunk-signature=0055627c9e194cb4542bae2aa5492e3c1575bbb81b612b7d234b86a503ef5497\r\n");
        body.extend(vec![b'a'; 1024]);
        body.extend(b"\r\n0;chunk-signature=b6c6ea8a5354eaf15b3cb7646744f4275b71ea724fed81ceb9323e279d449df9\r\n\r\n");
        assert_eq!(body.len(), 66824);
        let example = crate::s3::sigv4::tests::chunked_example;
        for cut in [1, 7, 4096, 100_000] {
            assert_eq!(run(&h, example(), &body, cut).ok().unwrap().len(), 66560);
        }
        // one byte changed, then the end missing
        let mut wrong = body.clone();
        wrong[70_00] = b'b';
        assert_eq!(run(&h, example(), &wrong, 4096).unwrap_err().code, "SignatureDoesNotMatch");
        assert_eq!(run(&h, example(), &body[..60_000], 4096).unwrap_err().code, "IncompleteBody");
        assert!(run(&h, example(), &body[..66_640], 4096).is_err());
    }

    #[test]
    fn a_checksum_after_the_chunks_is_checked() {
        let h = headers(&[
            ("x-amz-decoded-content-length", "9"),
            ("x-amz-trailer", "x-amz-checksum-crc32"),
        ]);
        let unsigned = || caller(Payload::Chunked { signed: false });
        let good = b"4\r\n1234\r\n5\r\n56789\r\n0\r\nx-amz-checksum-crc32:y/Q5Jg==\r\n\r\n";
        for cut in [1, 1000] {
            assert_eq!(run(&h, unsigned(), good, cut).ok().unwrap(), b"123456789");
        }
        let bad = b"9\r\n123456780\r\n0\r\nx-amz-checksum-crc32:y/Q5Jg==\r\n\r\n";
        assert_eq!(run(&h, unsigned(), bad, 1000).unwrap_err().code, "BadDigest");
        for cut in [&b"9\r\n123456789\r\n0\r\n\r\n"[..], b"zz\r\n", b"-1\r\n", b"9\r\n1234567890\r\n", b"9\r\n12"] {
            assert!(run(&h, unsigned(), cut, 1000).is_err());
        }
    }

    #[test]
    fn a_plain_body_is_checked() {
        let sha = "15e2b0d3c33891ebb0f1ef609ec419420c20e320ce94c65fbc8c3312448eb225";
        let signed = || caller(Payload::Sha256(sha.to_owned()));
        let h = headers(&[("content-length", "9"), ("content-md5", "JfnnlDI7RTiF9RgfG2JNCw==")]);
        assert_eq!(run(&h, signed(), b"123456789", 4).ok().unwrap(), b"123456789");
        assert_eq!(run(&h, signed(), b"123456780", 4).unwrap_err().code, "XAmzContentSHA256Mismatch");
        let free = || caller(Payload::Unsigned);
        assert_eq!(run(&h, free(), b"123456780", 4).unwrap_err().code, "BadDigest");
        assert_eq!(run(&h, free(), b"1234", 4).unwrap_err().code, "IncompleteBody");
        assert_eq!(run(&h, free(), b"1234567890", 4).unwrap_err().code, "IncompleteBody");
        let small = Intake::new(&HeaderMap::new(), free(), Out::Memory(Vec::new(), 3), true);
        assert!(small.ok().unwrap().push(b"1234").is_err());
    }
}
