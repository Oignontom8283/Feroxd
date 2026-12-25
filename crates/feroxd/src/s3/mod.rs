//! The S3 service: the shares as buckets, for the programs that speak the protocol of Amazon S3 (aws, rclone, restic,
//! mc, Duplicati…). It listens on an address of its own (`s3_bind`), nothing at all without one.
//!
//! A bucket is a share served by `s3`, an object is a file of it, the `/` of a key are its folders. A request is signed
//! with an access key (`keys`), which has the rights of its account. Every path is opened under the folder of the
//! share, as everywhere else in Feroxd (see `files`), and what is sent is written aside, checked, and only then takes
//! its name.

mod body;
pub mod keys;
mod multipart;
mod objects;
mod sigv4;
#[cfg(test)]
mod tests;
mod xml;

use crate::api::{Shared, shares_of_user};
use crate::files::{FileError, Owner, Share, Stat};
use crate::shares::{Right, ShareDef};
use axum::body::Body;
use axum::extract::{ConnectInfo, Request};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use body::{Intake, Out};
use bytes::Bytes;
use feroxd_core::time::UtcTime;
pub use objects::WORK;
use objects::{About, Item, List, etag};
use sigv4::{Caller, Refusal, uri_decode, uri_encode};
use std::io::{Read, Seek, SeekFrom};
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;
use xml::{escape, tag};

const DECLARATION: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";
const NAMESPACE: &str = "xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"";
/// The most lines in one answer to a list, as at AWS.
const MAX_KEYS: usize = 1000;
/// The longest document a client sends (the list of the parts of an object, or of the objects to delete).
const MAX_DOCUMENT: usize = 3 * 1024 * 1024;
/// An upload nobody went on with for this long is given up (seconds).
const ABANDONED_AFTER: i64 = 24 * 3600;
/// Copies and assemblies under way at once: each reads and writes the disk for as long as it takes.
static HEAVY: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// An error as the protocol says it.
#[derive(Debug)]
pub struct S3Error {
    status: StatusCode,
    code: &'static str,
    message: String,
    /// The region the client should have used.
    region: Option<String>,
}

impl S3Error {
    fn new(status: StatusCode, code: &'static str, message: &str) -> Self {
        Self {
            status,
            code,
            message: message.to_owned(),
            region: None,
        }
    }

    fn invalid(message: &str) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "InvalidArgument", message)
    }

    fn denied(message: &str) -> Self {
        Self::new(StatusCode::FORBIDDEN, "AccessDenied", message)
    }

    fn malformed_xml(message: &str) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "MalformedXML", message)
    }

    fn precondition() -> Self {
        Self::new(
            StatusCode::PRECONDITION_FAILED,
            "PreconditionFailed",
            "a condition of the request does not hold",
        )
    }

    fn not_implemented(what: &str) -> Self {
        Self::new(
            StatusCode::NOT_IMPLEMENTED,
            "NotImplemented",
            &format!("{what} is not supported"),
        )
    }

    fn no_bucket() -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "NoSuchBucket",
            "no share of this name is served by S3 and open to you",
        )
    }

    fn no_key() -> Self {
        Self::new(StatusCode::NOT_FOUND, "NoSuchKey", "this key does not exist")
    }

    fn io(e: &std::io::Error) -> Self {
        use std::io::ErrorKind::{QuotaExceeded, StorageFull};
        if matches!(e.kind(), StorageFull | QuotaExceeded) {
            Self::full()
        } else {
            Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "InternalError",
                &e.to_string(),
            )
        }
    }

    fn full() -> Self {
        Self::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "InsufficientStorage",
            "there is no room left for it",
        )
    }

    fn document(&self) -> String {
        format!(
            "<Error>{}{}{}</Error>",
            tag("Code", self.code),
            tag("Message", &self.message),
            self.region.as_deref().map(|r| tag("Region", r)).unwrap_or_default(),
        )
    }
}

impl From<FileError> for S3Error {
    fn from(e: FileError) -> Self {
        match e {
            FileError::NotFound(_) => Self::no_key(),
            FileError::Invalid(m) | FileError::Exists(m) => {
                Self::new(StatusCode::BAD_REQUEST, "InvalidRequest", &m)
            }
            FileError::Apart(m) | FileError::Failed(m) => {
                Self::new(StatusCode::INTERNAL_SERVER_ERROR, "InternalError", &m)
            }
        }
    }
}

impl IntoResponse for S3Error {
    fn into_response(self) -> Response {
        if self.status == StatusCode::NOT_MODIFIED {
            return self.status.into_response();
        }
        document(self.status, &self.document())
    }
}

fn document(status: StatusCode, content: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/xml")],
        format!("{DECLARATION}{content}"),
    )
        .into_response()
}

/// Runs work of the disk outside the loop that serves the requests.
async fn off_loop<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, S3Error> + Send + 'static,
) -> Result<T, S3Error> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| Err(interrupted()))
}

fn interrupted() -> S3Error {
    S3Error::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "InternalError",
        "the operation was interrupted",
    )
}

/// Runs work that may take minutes in a thread of its own. When it lasts, the answer begins at once and spaces keep
/// the connection alive until the document comes, as AWS does (an error is then told in the document only). The work
/// goes on to its end even if the client leaves.
async fn at_length(
    work: impl FnOnce() -> Result<String, S3Error> + Send + 'static,
) -> Result<Response, S3Error> {
    let mut task = tokio::spawn(async move {
        let _place = HEAVY.acquire().await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let started = std::thread::Builder::new()
            .name("s3".to_owned())
            .spawn(move || {
                let _ = tx.send(work());
            });
        match started {
            Ok(_) => rx.await.unwrap_or_else(|_| Err(interrupted())),
            Err(e) => Err(S3Error::io(&e)),
        }
    });
    if let Ok(done) = tokio::time::timeout(Duration::from_secs(5), &mut task).await {
        let content = done.unwrap_or_else(|_| Err(interrupted()))?;
        return Ok(document(StatusCode::OK, &content));
    }
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    tokio::spawn(async move {
        let mut next = Bytes::from_static(DECLARATION.as_bytes());
        loop {
            if tx.send(Ok(next)).await.is_err() {
                return;
            }
            match tokio::time::timeout(Duration::from_secs(10), &mut task).await {
                Ok(done) => {
                    let content = done
                        .unwrap_or_else(|_| Err(interrupted()))
                        .unwrap_or_else(|e| e.document());
                    let _ = tx.send(Ok(Bytes::from(content))).await;
                    return;
                }
                Err(_) => next = Bytes::from_static(b" "),
            }
        }
    });
    Ok((
        [(header::CONTENT_TYPE, "application/xml")],
        Body::new(crate::api::files::ChannelBody { rx }),
    )
        .into_response())
}

/// The name of the bucket of a share: in lower case, everything but letters, digits, `.` and `-` replaced by `-`
/// (`My Photos` is `my-photos`).
///
/// # Errors
/// If that is not a name of a bucket: 3 to 63 characters, a letter or a digit at both ends.
pub fn bucket_name(share: &str) -> Result<String, String> {
    let name: String = share
        .chars()
        .map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let edge = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    if !(3..=63).contains(&name.len())
        || !edge(name.chars().next())
        || !edge(name.chars().last())
        || name.contains("..")
        || name.parse::<Ipv4Addr>().is_ok()
    {
        return Err(format!(
            "S3 would call it {name:?}, which is not a name of a bucket: 3 to 63 letters, digits, - and ., with a letter or a digit at both ends"
        ));
    }
    Ok(name)
}

/// Checks the name of the region.
///
/// # Errors
/// If a client could not send it.
pub fn check_region(region: &str) -> Result<(), String> {
    let ok = (1..=64).contains(&region.len())
        && region
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    ok.then_some(())
        .ok_or_else(|| "s3_region is made of lower case letters, digits and -".to_owned())
}

/// Gives up the uploads left alone for a day, in every share. Run now and then by the service.
pub fn sweep(state: &crate::api::AppState) {
    let before = feroxd_core::time::now() - ABANDONED_AFTER;
    for def in state.shares.all().unwrap_or_default() {
        let gone = Share::open(&def.path).map_or(0, |s| multipart::sweep(&s, before));
        if gone > 0 {
            state.journal.info(
                "s3",
                &format!("{gone} unfinished uploads of {} were given up after a day", def.name),
            );
        }
    }
}

/// What serves the S3 address.
pub fn router(state: Shared) -> axum::Router {
    axum::Router::new().fallback(move |request: Request| {
        let state = state.clone();
        async move {
            let mut response = serve(state, request)
                .await
                .unwrap_or_else(IntoResponse::into_response);
            let mut id = [0_u8; 8];
            let _ = getrandom::fill(&mut id);
            let h = response.headers_mut();
            if let Ok(v) = HeaderValue::from_str(&sigv4::hex(&id).to_uppercase()) {
                h.insert("x-amz-request-id", v);
            }
            // a page that a share holds runs nothing on the address of the NAS
            h.insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static("sandbox; default-src 'none'"),
            );
            h.insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            response
        }
    })
}

/// A request, once it is known who sent it.
struct Ask {
    state: Shared,
    user: String,
    owner: Owner,
    region: String,
    method: Method,
    headers: HeaderMap,
    query: Vec<(String, String)>,
    bucket: String,
    key: String,
    /// The buckets of the account.
    places: Vec<(String, ShareDef, Right)>,
}

impl Ask {
    fn param(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    /// The share of a bucket, opened.
    fn open(&self, bucket: &str, need: Right) -> Result<(Share, &ShareDef), S3Error> {
        let (_, def, right) = self
            .places
            .iter()
            .find(|(b, _, _)| b == bucket)
            .ok_or_else(S3Error::no_bucket)?;
        if *right < need {
            return Err(S3Error::denied("you may only read this bucket"));
        }
        Ok((Share::open_as(&def.path, &self.user)?, def))
    }

    /// Is there room for `bytes` more in the bucket?
    fn room(&self, def: &ShareDef, bytes: u64) -> Result<(), S3Error> {
        match self.state.source.usage(&def.path) {
            Ok(u) if u.available_bytes < bytes => Err(S3Error::full()),
            _ => Ok(()),
        }
    }

    /// Receives a short document.
    async fn text(&self, caller: Caller, body: Body, checksums: bool) -> Result<String, S3Error> {
        let intake = Intake::new(
            &self.headers,
            caller,
            Out::Memory(Vec::new(), MAX_DOCUMENT),
            checksums,
        )?;
        match body::receive(intake, body).await? {
            Out::Memory(b, _) => {
                String::from_utf8(b).map_err(|_| S3Error::malformed_xml("it is not UTF-8"))
            }
            Out::File(_) => Err(interrupted()),
        }
    }

    /// Receives the content of an object, or of a part of one, in a work file of the bucket.
    async fn store(
        &self,
        caller: Caller,
        body: Body,
    ) -> Result<(Share, Work, std::fs::File), S3Error> {
        let (share, def) = self.open(&self.bucket, Right::Write)?;
        let size = self
            .header("x-amz-decoded-content-length")
            .or_else(|| self.header("content-length"))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        self.room(def, size)?;
        let owner = self.owner;
        let root = def.path.clone();
        let (share, path, file) = off_loop(move || {
            let (path, file) = objects::work_file(&share, owner)?;
            Ok((share, path, file))
        })
        .await?;
        let work = Work { root, path };
        let intake = Intake::new(&self.headers, caller, Out::File(file), true)?;
        match body::receive(intake, body).await? {
            Out::File(f) => Ok((share, work, f)),
            Out::Memory(..) => Err(interrupted()),
        }
    }
}

/// A work file: deleted when it is dropped, unless it took its place (it is then no longer there under this name).
struct Work {
    root: String,
    path: String,
}

impl Drop for Work {
    fn drop(&mut self) {
        if let Ok(s) = Share::open(&self.root) {
            let _ = s.delete(&self.path);
            // the other services show the share as it is: nothing of ours stays in it
            let _ = s.remove_empty_dir(objects::WORK);
        }
    }
}

/// The parameters of a query that ask for a part of the service that is not here.
const ABSENT: &[&str] = &[
    "accelerate", "acl", "analytics", "attributes", "cors", "encryption", "intelligent-tiering", "inventory",
    "legal-hold", "lifecycle", "logging", "metrics", "notification", "ownershipControls", "policy", "policyStatus",
    "publicAccessBlock", "replication", "requestPayment", "restore", "retention", "select", "tagging", "torrent",
    "versions", "website",
];

/// The parameters that go with a change. Any other is refused: what it means is not known, and the change would not
/// be the one asked for.
const WITH_CHANGES: &[&str] = &["delete", "partNumber", "uploadId", "uploads", "versionId", "x-id"];

async fn serve(state: Shared, request: Request) -> Result<Response, S3Error> {
    let (parts, body) = request.into_parts();
    let peer = parts
        .extensions
        .get::<ConnectInfo<crate::limits::Peer>>()
        .map_or(IpAddr::V4(Ipv4Addr::LOCALHOST), |c| c.0.0);
    let ip = crate::limits::client_of(
        peer,
        parts
            .headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok()),
    );
    let path = String::from_utf8(uri_decode(parts.uri.path(), false))
        .map_err(|_| S3Error::invalid("the key is not UTF-8"))?;
    let inner = path.trim_start_matches('/');
    let (bucket, key) = inner.split_once('/').unwrap_or((inner, ""));
    let query = sigv4::parse_query(parts.uri.query().unwrap_or(""))?;
    let has = |name: &str| query.iter().any(|(k, _)| k == name);

    if state.limiter.check(ip).is_err() {
        return Err(S3Error::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "SlowDown",
            "too many wrong signatures from this address: wait a minute",
        ));
    }
    let store = keys::S3Keys::in_dir(&state.state_dir);
    let region = state.settings.s3_region.clone();
    let verified = sigv4::verify(
        &parts.method,
        &parts.uri,
        &parts.headers,
        &region,
        has("location"),
        feroxd_core::time::now(),
        &|id| store.find(id).filter(|(user, _)| state.is_account(user)),
    );
    let caller = match verified {
        Ok(c) => {
            state.limiter.refund(ip);
            c
        }
        Err(Refusal::Malformed(e)) => {
            state.limiter.refund(ip);
            return Err(e);
        }
        Err(Refusal::Wrong { access_key, error }) => {
            crate::api::log_failed_login(&state, ip, &access_key);
            tokio::time::sleep(Duration::from_millis(300)).await;
            return Err(error);
        }
    };

    if let Some((name, _)) = query.iter().find(|(k, _)| ABSENT.contains(&k.as_str())) {
        return Err(S3Error::not_implemented(name));
    }
    let changes = !matches!(parts.method, Method::GET | Method::HEAD);
    if let Some((name, _)) = query.iter().find(|(k, _)| {
        changes
            && !WITH_CHANGES.contains(&k.as_str())
            && !k.to_ascii_lowercase().starts_with("x-amz-")
    }) {
        return Err(S3Error::not_implemented(name));
    }
    if query
        .iter()
        .any(|(k, v)| k == "versionId" && !matches!(v.as_str(), "" | "null"))
    {
        return Err(S3Error::new(
            StatusCode::NOT_FOUND,
            "NoSuchVersion",
            "the versions of an object are not kept",
        ));
    }
    for name in [
        "x-amz-server-side-encryption",
        "x-amz-server-side-encryption-customer-algorithm",
        "x-amz-tagging",
        "x-amz-object-lock-mode",
        "x-amz-object-lock-legal-hold",
        "x-amz-website-redirect-location",
    ] {
        if parts.headers.contains_key(name) {
            return Err(S3Error::not_implemented(name));
        }
    }

    let places = shares_of_user(&state, &caller.user)
        .into_iter()
        .filter(|(def, _)| def.served_by("s3"))
        .filter_map(|(def, right)| Some((bucket_name(&def.name).ok()?, def, right)))
        .collect();
    let uid = std::fs::read_to_string(&state.account_files.0)
        .ok()
        .and_then(|t| crate::files::uid_of(&t, &caller.user));
    let ask = Ask {
        user: caller.user.clone(),
        owner: Owner { uid },
        region,
        method: parts.method,
        bucket: bucket.to_owned(),
        key: key.to_owned(),
        headers: parts.headers,
        query,
        places,
        state,
    };
    if ask.bucket.is_empty() {
        return match ask.method {
            Method::GET => Ok(buckets(&ask)),
            _ => Err(not_allowed()),
        };
    }
    if ask.key.is_empty() {
        on_bucket(ask, caller, body).await
    } else {
        on_object(ask, caller, body).await
    }
}

fn not_allowed() -> S3Error {
    S3Error::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "MethodNotAllowed",
        "this cannot be done here",
    )
}

async fn on_bucket(ask: Ask, caller: Caller, body: Body) -> Result<Response, S3Error> {
    let has = |name: &str| ask.param(name).is_some();
    match ask.method {
        Method::HEAD => {
            ask.open(&ask.bucket, Right::Read)?;
            let mut r = StatusCode::OK.into_response();
            if let Ok(v) = HeaderValue::from_str(&ask.region) {
                r.headers_mut().insert("x-amz-bucket-region", v);
            }
            Ok(r)
        }
        Method::GET => {
            let (share, _) = ask.open(&ask.bucket, Right::Read)?;
            if has("location") {
                // the first region of AWS is told by saying nothing
                let region = if ask.region == "us-east-1" { "" } else { &ask.region };
                return Ok(document(
                    StatusCode::OK,
                    &format!("<LocationConstraint {NAMESPACE}>{region}</LocationConstraint>"),
                ));
            }
            if has("versioning") {
                return Ok(document(
                    StatusCode::OK,
                    &format!("<VersioningConfiguration {NAMESPACE}/>"),
                ));
            }
            if has("object-lock") {
                return Err(S3Error::new(
                    StatusCode::NOT_FOUND,
                    "ObjectLockConfigurationNotFoundError",
                    "this bucket has no object lock",
                ));
            }
            if has("uploads") {
                return off_loop(move || Ok(uploads(&ask, &share))).await;
            }
            off_loop(move || list(&ask, &share)).await
        }
        Method::PUT => {
            if ask.query.iter().any(|(k, _)| k != "x-id") {
                return Err(not_allowed());
            }
            if ask.places.iter().any(|(b, _, _)| *b == ask.bucket) {
                return Err(S3Error::new(
                    StatusCode::CONFLICT,
                    "BucketAlreadyOwnedByYou",
                    "this bucket exists",
                ));
            }
            Err(S3Error::denied(
                "a bucket is a share: it is made in Feroxd, not through S3",
            ))
        }
        Method::DELETE => Err(S3Error::denied(
            "a bucket is a share: it is removed in Feroxd, not through S3",
        )),
        Method::POST if has("delete") => {
            let (share, def) = ask.open(&ask.bucket, Right::Write)?;
            let recycle = def.recycle;
            let text = ask.text(caller, body, true).await?;
            off_loop(move || delete_many(&ask, &share, recycle, &text)).await
        }
        Method::POST => Err(S3Error::not_implemented("sending a file with a form")),
        _ => Err(not_allowed()),
    }
}

async fn on_object(ask: Ask, caller: Caller, body: Body) -> Result<Response, S3Error> {
    objects::check_key(&ask.key)?;
    let upload = ask.param("uploadId").map(str::to_owned);
    match (ask.method.clone(), upload) {
        (Method::GET, Some(id)) => {
            let (share, _) = ask.open(&ask.bucket, Right::Write)?;
            off_loop(move || list_parts(&ask, &share, &id)).await
        }
        (Method::GET | Method::HEAD, None) => {
            let (share, _) = ask.open(&ask.bucket, Right::Read)?;
            off_loop(move || get(&ask, &share)).await
        }
        (Method::PUT, Some(id)) => put_part(ask, caller, body, id).await,
        (Method::PUT, None) if ask.param("partNumber").is_some() => {
            Err(S3Error::invalid("uploadId is missing"))
        }
        (Method::PUT, None) if ask.header("x-amz-copy-source").is_some() => copy(ask).await,
        (Method::PUT, None) => put(ask, caller, body).await,
        (Method::POST, None) if ask.param("uploads").is_some() => {
            let (share, _) = ask.open(&ask.bucket, Right::Write)?;
            let about = About::of(&ask.headers)?;
            off_loop(move || {
                let id = multipart::begin(&share, &ask.key, &ask.user, ask.owner, about)?;
                Ok(document(
                    StatusCode::OK,
                    &format!(
                        "<InitiateMultipartUploadResult {NAMESPACE}>{}{}{}</InitiateMultipartUploadResult>",
                        tag("Bucket", &ask.bucket),
                        tag("Key", &ask.key),
                        tag("UploadId", &id),
                    ),
                ))
            })
            .await
        }
        (Method::POST, Some(id)) => {
            let (share, _) = ask.open(&ask.bucket, Right::Write)?;
            // the checksums of this request are those of the object, not of the list of its parts
            let text = ask.text(caller, body, false).await?;
            let parts = multipart::parse_parts(&text)?;
            let replace = may_replace(&ask, &share)?;
            at_length(move || {
                let up = multipart::find(&share, &id, &ask.user, &ask.key)?;
                let stat = multipart::complete(&share, &up, &parts, ask.owner, replace)?;
                Ok(format!(
                    "<CompleteMultipartUploadResult {NAMESPACE}>{}{}{}{}</CompleteMultipartUploadResult>",
                    tag(
                        "Location",
                        &format!(
                            "http://{}/{}/{}",
                            ask.header("host").unwrap_or(""),
                            ask.bucket,
                            uri_encode(ask.key.as_bytes(), true)
                        )
                    ),
                    tag("Bucket", &ask.bucket),
                    tag("Key", &ask.key),
                    tag("ETag", &format!("\"{}\"", etag(&stat))),
                ))
            })
            .await
        }
        (Method::DELETE, Some(id)) => {
            let (share, _) = ask.open(&ask.bucket, Right::Write)?;
            off_loop(move || {
                multipart::find(&share, &id, &ask.user, &ask.key)?;
                multipart::abort(&share, &id)?;
                Ok(StatusCode::NO_CONTENT.into_response())
            })
            .await
        }
        (Method::DELETE, None) => {
            let (share, def) = ask.open(&ask.bucket, Right::Write)?;
            let recycle = def.recycle;
            off_loop(move || {
                objects::delete(&share, &ask.key, recycle, &ask.user, ask.owner)?;
                Ok(StatusCode::NO_CONTENT.into_response())
            })
            .await
        }
        _ => Err(not_allowed()),
    }
}

// ---------------------------------------------------------------------------------------------------- dates, conditions

fn iso(seconds: i64) -> String {
    UtcTime::from_unix(u64::try_from(seconds).unwrap_or(0))
        .to_rfc3339()
        .replace('Z', ".000Z")
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `Fri, 24 May 2013 00:00:00 GMT`.
fn http_date(seconds: i64) -> String {
    let t = UtcTime::from_unix(u64::try_from(seconds).unwrap_or(0));
    let day = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
        day[usize::try_from(t.day_number().rem_euclid(7)).unwrap_or(0)],
        t.day,
        MONTHS[usize::from(t.month.clamp(1, 12)) - 1],
        t.year,
        t.hour,
        t.minute,
        t.second
    )
}

fn parse_http_date(text: &str) -> Option<i64> {
    let mut words = text.split_once(", ")?.1.split(' ');
    let day: u8 = words.next()?.parse().ok()?;
    let month = words.next()?;
    let month = MONTHS.iter().position(|m| *m == month)? + 1;
    let year: u16 = words.next()?.parse().ok()?;
    let days = feroxd_core::time::parse_date(&format!("{year:04}-{month:02}-{day:02}"))?;
    let mut clock = words.next()?.splitn(3, ':').map(|n| n.parse::<u8>().ok());
    let (h, m, s) = (clock.next()??, clock.next()??, clock.next()??);
    Some(days * 86_400 + i64::from(h) * 3600 + i64::from(m) * 60 + i64::from(s))
}

/// Do the conditions of a request (`If-Match`…, their names after `before`) hold for a file? `reading`: a file the
/// client already has is answered "not modified".
fn conditions(headers: &HeaderMap, before: &str, stat: &Stat, reading: bool) -> Result<(), S3Error> {
    let value = |name: &str| headers.get(format!("{before}{name}")).and_then(|v| v.to_str().ok());
    let tag = etag(stat);
    let named = |list: &str| {
        list.split(',')
            .map(|t| t.trim().trim_start_matches("W/").trim_matches('"'))
            .any(|t| t == "*" || t == tag)
    };
    let unchanged_since = |date: &str| parse_http_date(date).map(|d| stat.modified.0 <= d);
    let already = || {
        if reading {
            S3Error::new(StatusCode::NOT_MODIFIED, "NotModified", "")
        } else {
            S3Error::precondition()
        }
    };
    match (value("if-match"), value("if-unmodified-since")) {
        (Some(list), _) if !named(list) => return Err(S3Error::precondition()),
        (None, Some(date)) if unchanged_since(date) == Some(false) => {
            return Err(S3Error::precondition());
        }
        _ => {}
    }
    match (value("if-none-match"), value("if-modified-since")) {
        (Some(list), _) if named(list) => Err(already()),
        (None, Some(date)) if unchanged_since(date) == Some(true) => Err(already()),
        _ => Ok(()),
    }
}

/// Checks the conditions of a request that writes the key, and says whether an object that is there may be replaced.
fn may_replace(ask: &Ask, share: &Share) -> Result<bool, S3Error> {
    let (matches, none) = (ask.header("if-match"), ask.header("if-none-match"));
    if matches.is_some() || none.is_some() {
        match share.stat(&ask.key) {
            Ok(s) => conditions(&ask.headers, "", &s, false)?,
            Err(FileError::NotFound(_)) if matches.is_none() => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(none.is_none_or(|n| n.trim() != "*"))
}

// ------------------------------------------------------------------------------------------------------------- answers

fn buckets(ask: &Ask) -> Response {
    let mut found: Vec<(&str, i64)> = ask
        .places
        .iter()
        .map(|(b, def, _)| {
            let date = Share::open(&def.path)
                .and_then(|s| s.stat(""))
                .map_or(0, |s| s.modified.0);
            (b.as_str(), date)
        })
        .collect();
    found.sort_unstable();
    let owner = owner(&ask.user);
    let list: String = found
        .iter()
        .map(|(b, date)| {
            format!(
                "<Bucket>{}{}</Bucket>",
                tag("Name", b),
                tag("CreationDate", &iso(*date))
            )
        })
        .collect();
    document(
        StatusCode::OK,
        &format!(
            "<ListAllMyBucketsResult {NAMESPACE}><Owner>{owner}</Owner><Buckets>{list}</Buckets></ListAllMyBucketsResult>"
        ),
    )
}

fn owner(user: &str) -> String {
    tag("ID", user) + &tag("DisplayName", user)
}

/// The most lines asked for, at most [`MAX_KEYS`].
fn most(ask: &Ask, name: &str) -> Result<usize, S3Error> {
    match ask.param(name) {
        None | Some("") => Ok(MAX_KEYS),
        Some(n) => n
            .parse::<u32>()
            .map(|n| MAX_KEYS.min(n as usize))
            .map_err(|_| S3Error::invalid(&format!("{name} is not a number"))),
    }
}

/// How the keys are written in a list: as they are, or as in an address when the client asks for it.
fn key_writer(ask: &Ask) -> Result<fn(&str) -> String, S3Error> {
    match ask.param("encoding-type") {
        None | Some("") => Ok(escape),
        Some("url") => Ok(|k| uri_encode(k.as_bytes(), true)),
        Some(_) => Err(S3Error::invalid("encoding-type is url or nothing")),
    }
}

fn list(ask: &Ask, share: &Share) -> Result<Response, S3Error> {
    let v2 = ask.param("list-type") == Some("2");
    let text = |name: &str| ask.param(name).unwrap_or("").to_owned();
    let write = key_writer(ask)?;
    let after = if !v2 {
        text("marker")
    } else if let Some(token) = ask.param("continuation-token") {
        let bytes: Option<Vec<u8>> = (token.len() % 2 == 0 && token.is_ascii())
            .then(|| {
                (0..token.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&token[i..i + 2], 16).ok())
                    .collect()
            })
            .flatten();
        bytes
            .and_then(|b| String::from_utf8(b).ok())
            .ok_or_else(|| S3Error::invalid("the continuation token is not one of this server"))?
    } else {
        text("start-after")
    };
    let mut l = List {
        prefix: text("prefix"),
        delimiter: text("delimiter"),
        after,
        max: most(ask, "max-keys")?,
        ..List::default()
    };
    l.fill(share)?;
    let mut out = format!("<ListBucketResult {NAMESPACE}>{}", tag("Name", &ask.bucket));
    let raw = |name: &str, value: &str| format!("<{name}>{value}</{name}>");
    out += &raw("Prefix", &write(&l.prefix));
    if !l.delimiter.is_empty() {
        out += &raw("Delimiter", &write(&l.delimiter));
    }
    out += &raw("MaxKeys", &l.max.to_string());
    if ask.param("encoding-type") == Some("url") {
        out += "<EncodingType>url</EncodingType>";
    }
    out += &raw("IsTruncated", if l.truncated { "true" } else { "false" });
    if v2 {
        out += &raw("KeyCount", &l.items.len().to_string());
        if let Some(token) = ask.param("continuation-token") {
            out += &tag("ContinuationToken", token);
        }
        if let Some(start) = ask.param("start-after") {
            out += &raw("StartAfter", &write(start));
        }
        if l.truncated {
            out += &raw("NextContinuationToken", &sigv4::hex(l.last().as_bytes()));
        }
    } else {
        out += &raw("Marker", &write(&l.after));
        if l.truncated {
            out += &raw("NextMarker", &write(l.last()));
        }
    }
    let owner = if !v2 || ask.param("fetch-owner") == Some("true") {
        raw("Owner", &owner(&ask.user))
    } else {
        String::new()
    };
    for item in &l.items {
        match item {
            Item::Object(key, s) => {
                out += &format!(
                    "<Contents><Key>{}</Key><LastModified>{}</LastModified><ETag>&quot;{}&quot;</ETag><Size>{}</Size>{owner}<StorageClass>STANDARD</StorageClass></Contents>",
                    write(key),
                    iso(s.modified.0),
                    etag(s),
                    s.size
                );
            }
            Item::Prefix(p) => {
                out += &format!("<CommonPrefixes><Prefix>{}</Prefix></CommonPrefixes>", write(p));
            }
        }
    }
    out += "</ListBucketResult>";
    Ok(document(StatusCode::OK, &out))
}

fn uploads(ask: &Ask, share: &Share) -> Response {
    let prefix = ask.param("prefix").unwrap_or("");
    let list: String = multipart::all(share, &ask.user)
        .iter()
        .filter(|u| u.key.starts_with(prefix))
        .take(MAX_KEYS)
        .map(|u| {
            format!(
                "<Upload>{}{}<Initiator>{o}</Initiator><Owner>{o}</Owner><StorageClass>STANDARD</StorageClass>{}</Upload>",
                tag("Key", &u.key),
                tag("UploadId", &u.id),
                tag("Initiated", &iso(u.created)),
                o = owner(&u.user),
            )
        })
        .collect();
    document(
        StatusCode::OK,
        &format!(
            "<ListMultipartUploadsResult {NAMESPACE}>{}{}<MaxUploads>1000</MaxUploads><IsTruncated>false</IsTruncated>{list}</ListMultipartUploadsResult>",
            tag("Bucket", &ask.bucket),
            tag("Prefix", prefix),
        ),
    )
}

fn list_parts(ask: &Ask, share: &Share, id: &str) -> Result<Response, S3Error> {
    multipart::find(share, id, &ask.user, &ask.key)?;
    let max = most(ask, "max-parts")?;
    let after: u32 = ask
        .param("part-number-marker")
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    let mut parts = multipart::parts(share, id)?;
    parts.retain(|(n, _)| *n > after);
    let truncated = parts.len() > max;
    parts.truncate(max);
    let list: String = parts
        .iter()
        .map(|(n, s)| {
            format!(
                "<Part><PartNumber>{n}</PartNumber><LastModified>{}</LastModified><ETag>&quot;{}&quot;</ETag><Size>{}</Size></Part>",
                iso(s.modified.0),
                etag(s),
                s.size
            )
        })
        .collect();
    let o = owner(&ask.user);
    Ok(document(
        StatusCode::OK,
        &format!(
            "<ListPartsResult {NAMESPACE}>{}{}{}<Initiator>{o}</Initiator><Owner>{o}</Owner><StorageClass>STANDARD</StorageClass><PartNumberMarker>{after}</PartNumberMarker><NextPartNumberMarker>{}</NextPartNumberMarker><MaxParts>{max}</MaxParts><IsTruncated>{truncated}</IsTruncated>{list}</ListPartsResult>",
            tag("Bucket", &ask.bucket),
            tag("Key", &ask.key),
            tag("UploadId", id),
            parts.last().map_or(after, |(n, _)| *n),
        ),
    ))
}

fn delete_many(ask: &Ask, share: &Share, recycle: bool, text: &str) -> Result<Response, S3Error> {
    let (mut wanted, mut quiet) = (Vec::new(), false);
    xml::read(text, &mut |path, text| {
        match path {
            ["Delete", "Object", "Key"] => wanted.push(text.to_owned()),
            ["Delete", "Quiet"] => quiet = text.trim() == "true",
            ["Delete", "Object", "VersionId"] if !matches!(text.trim(), "" | "null") => {
                return Err("the versions of an object are not kept".to_owned());
            }
            _ => {}
        }
        if wanted.len() > MAX_KEYS {
            return Err("at most 1000 objects at a time".to_owned());
        }
        Ok(())
    })
    .map_err(|e| S3Error::malformed_xml(&e))?;
    let mut out = format!("<DeleteResult {NAMESPACE}>");
    for key in &wanted {
        match objects::delete(share, key, recycle, &ask.user, ask.owner) {
            Ok(()) if quiet => {}
            Ok(()) => out += &format!("<Deleted>{}</Deleted>", tag("Key", key)),
            Err(e) => {
                out += &format!(
                    "<Error>{}{}{}</Error>",
                    tag("Key", key),
                    tag("Code", e.code),
                    tag("Message", &e.message)
                );
            }
        }
    }
    out += "</DeleteResult>";
    Ok(document(StatusCode::OK, &out))
}

/// An object, or what is known of it (`HEAD`).
fn get(ask: &Ask, share: &Share) -> Result<Response, S3Error> {
    let folder = ask.key.ends_with('/');
    let (file, stat, about) = if folder {
        let s = share.stat(&ask.key)?;
        if !s.dir {
            return Err(S3Error::no_key());
        }
        let about = About {
            content_type: Some("application/x-directory".to_owned()),
            ..About::default()
        };
        (None, Stat { size: 0, ..s }, about)
    } else {
        // a folder without its "/" at the end, a link, a pipe: no such object
        if !share.stat(&ask.key)?.file {
            return Err(S3Error::no_key());
        }
        let f = share.open_file(&ask.key)?;
        let s = Stat::of_file(&f).map_err(|e| S3Error::io(&e))?;
        let about = About::read(&f, &s);
        (Some(f), s, about)
    };
    conditions(&ask.headers, "", &stat, true)?;
    if ask.param("partNumber").is_some_and(|n| n != "1") {
        return Err(S3Error::new(
            StatusCode::RANGE_NOT_SATISFIABLE,
            "InvalidPartNumber",
            "the object has one part",
        ));
    }
    let Ok(range) = crate::api::files::byte_range(ask.headers.get(header::RANGE), stat.size) else {
        let mut r = S3Error::new(
            StatusCode::RANGE_NOT_SATISFIABLE,
            "InvalidRange",
            "the object is shorter",
        )
        .into_response();
        if let Ok(v) = HeaderValue::from_str(&format!("bytes */{}", stat.size)) {
            r.headers_mut().insert(header::CONTENT_RANGE, v);
        }
        return Ok(r);
    };
    let (start, length) = range.unwrap_or((0, stat.size));
    let mut response = match file {
        Some(mut f) if ask.method == Method::GET && length > 0 => crate::api::files::stream(move |w| {
            if start > 0 {
                f.seek(SeekFrom::Start(start))?;
            }
            std::io::copy(&mut f.take(length), w).map(|_| ())
        })
        .into_response(),
        _ => Body::empty().into_response(),
    };
    if range.is_some() {
        *response.status_mut() = StatusCode::PARTIAL_CONTENT;
    }
    let h = response.headers_mut();
    let mut set = |name: &str, value: &str| {
        if let (Ok(n), Ok(v)) = (
            name.parse::<header::HeaderName>(),
            HeaderValue::from_str(value),
        ) {
            h.insert(n, v);
        }
    };
    set("content-length", &length.to_string());
    if range.is_some() {
        set(
            "content-range",
            &format!("bytes {start}-{}/{}", start + length - 1, stat.size),
        );
    }
    set("accept-ranges", "bytes");
    set("etag", &format!("\"{}\"", etag(&stat)));
    set("last-modified", &http_date(stat.modified.0));
    set(
        "content-type",
        about.content_type.as_deref().unwrap_or("binary/octet-stream"),
    );
    for (k, v) in &about.meta {
        set(&format!("x-amz-meta-{k}"), v);
    }
    // what a presigned address asks the answer to say
    for name in [
        "content-type",
        "content-language",
        "expires",
        "cache-control",
        "content-disposition",
        "content-encoding",
    ] {
        if let Some(v) = ask.param(&format!("response-{name}")) {
            set(name, v);
        }
    }
    Ok(response)
}

fn with_etag(stat: &Stat) -> Response {
    let mut r = StatusCode::OK.into_response();
    if let Ok(v) = HeaderValue::from_str(&format!("\"{}\"", etag(stat))) {
        r.headers_mut().insert(header::ETAG, v);
    }
    r
}

async fn put(ask: Ask, caller: Caller, body: Body) -> Result<Response, S3Error> {
    let about = About::of(&ask.headers)?;
    {
        // refused before the content is sent, when it can be
        let (share, _) = ask.open(&ask.bucket, Right::Write)?;
        may_replace(&ask, &share)?;
    }
    let (share, work, file) = ask.store(caller, body).await?;
    off_loop(move || {
        if ask.key.ends_with('/') {
            let size = Stat::of_file(&file).map_err(|e| S3Error::io(&e))?.size;
            if size > 0 {
                return Err(S3Error::invalid("a key that ends with / is a folder: it has no content"));
            }
            objects::make_folders(&share, &ask.key, ask.owner)?;
            return Ok(with_etag(&Stat {
                size: 0,
                ..share.stat(&ask.key)?
            }));
        }
        about.dress(&file).map_err(|e| S3Error::io(&e))?;
        let replace = may_replace(&ask, &share)?;
        objects::put_in_place(&share, &work.path, &ask.key, ask.owner, &about, replace)
            .map(|s| with_etag(&s))
    })
    .await
}

fn part_number(ask: &Ask) -> Result<u32, S3Error> {
    ask.param("partNumber")
        .and_then(|n| n.parse().ok())
        .filter(|n| (1..=multipart::MAX_PART).contains(n))
        .ok_or_else(|| S3Error::invalid("partNumber is a number from 1 to 10000"))
}

async fn put_part(ask: Ask, caller: Caller, body: Body, id: String) -> Result<Response, S3Error> {
    let number = part_number(&ask)?;
    {
        let (share, _) = ask.open(&ask.bucket, Right::Write)?;
        multipart::find(&share, &id, &ask.user, &ask.key)?;
    }
    if ask.header("x-amz-copy-source").is_none() {
        let (share, work, file) = ask.store(caller, body).await?;
        return off_loop(move || {
            file.sync_all().map_err(|e| S3Error::io(&e))?;
            multipart::add_part(&share, &work.path, &id, number).map(|s| with_etag(&s))
        })
        .await;
    }
    let source = Source::of(&ask)?;
    let (target, def) = ask.open(&ask.bucket, Right::Write)?;
    let root = def.path.clone();
    let range = ask.headers.get("x-amz-copy-source-range").cloned();
    let (start, length) = crate::api::files::byte_range(range.as_ref(), source.stat.size)
        .map_err(|()| S3Error::invalid("the range is outside of the object"))?
        .unwrap_or((0, source.stat.size));
    ask.room(def, length)?;
    at_length(move || {
        let (path, mut to) = objects::work_file(&target, ask.owner)?;
        let work = Work { root, path };
        let mut from = source.file;
        from.seek(SeekFrom::Start(start)).map_err(|e| S3Error::io(&e))?;
        std::io::copy(&mut from.take(length), &mut to).map_err(|e| S3Error::io(&e))?;
        to.sync_all().map_err(|e| S3Error::io(&e))?;
        let s = multipart::add_part(&target, &work.path, &id, number)?;
        Ok(copied("CopyPartResult", &s))
    })
    .await
}

fn copied(name: &str, s: &Stat) -> String {
    format!(
        "<{name} {NAMESPACE}>{}{}</{name}>",
        tag("LastModified", &iso(s.modified.0)),
        tag("ETag", &format!("\"{}\"", etag(s)))
    )
}

/// The object a copy is made from.
struct Source {
    file: std::fs::File,
    stat: Stat,
    bucket: String,
    key: String,
}

impl Source {
    fn of(ask: &Ask) -> Result<Self, S3Error> {
        let bad = || S3Error::invalid("x-amz-copy-source must be BUCKET/KEY");
        let text = ask.header("x-amz-copy-source").ok_or_else(bad)?;
        let (path, version) = text.split_once("?versionId=").unwrap_or((text, "null"));
        if version != "null" {
            return Err(S3Error::not_implemented("a version of an object"));
        }
        let path = String::from_utf8(uri_decode(path, false)).map_err(|_| bad())?;
        let (bucket, key) = path
            .strip_prefix('/')
            .unwrap_or(&path)
            .split_once('/')
            .ok_or_else(bad)?;
        objects::check_key(key)?;
        let (share, _) = ask.open(bucket, Right::Read)?;
        if !share.stat(key)?.file {
            return Err(S3Error::no_key());
        }
        let file = share.open_file(key)?;
        let stat = Stat::of_file(&file).map_err(|e| S3Error::io(&e))?;
        conditions(&ask.headers, "x-amz-copy-source-", &stat, false)?;
        Ok(Self {
            file,
            stat,
            bucket: bucket.to_owned(),
            key: key.to_owned(),
        })
    }
}

async fn copy(ask: Ask) -> Result<Response, S3Error> {
    let source = Source::of(&ask)?;
    let (target, def) = ask.open(&ask.bucket, Right::Write)?;
    let root = def.path.clone();
    let same = source.bucket == ask.bucket && source.key == ask.key;
    let about = match ask.header("x-amz-metadata-directive") {
        Some("REPLACE") => About::of(&ask.headers)?,
        None | Some("COPY") if same => {
            return Err(S3Error::new(
                StatusCode::BAD_REQUEST,
                "InvalidRequest",
                "an object is copied onto itself only to change its metadata",
            ));
        }
        None | Some("COPY") => About::read(&source.file, &source.stat),
        Some(_) => return Err(S3Error::invalid("x-amz-metadata-directive is COPY or REPLACE")),
    };
    let replace = may_replace(&ask, &target)?;
    if !same {
        ask.room(def, source.stat.size)?;
    }
    at_length(move || {
        if same {
            // only the metadata changes: the content stays where it is
            let s = about
                .dress(&target.open_write(&ask.key)?)
                .map_err(|e| S3Error::io(&e))?;
            return Ok(copied("CopyObjectResult", &s));
        }
        if ask.key.ends_with('/') {
            return Err(S3Error::invalid("a key that ends with / is a folder: it has no content"));
        }
        let (path, mut to) = objects::work_file(&target, ask.owner)?;
        let work = Work { root, path };
        let mut from = source.file;
        std::io::copy(&mut from, &mut to).map_err(|e| S3Error::io(&e))?;
        about.dress(&to).map_err(|e| S3Error::io(&e))?;
        let s = objects::put_in_place(&target, &work.path, &ask.key, ask.owner, &about, replace)?;
        Ok(copied("CopyObjectResult", &s))
    })
    .await
}
