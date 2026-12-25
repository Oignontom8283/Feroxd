//! The file explorer of the interface: the shares open to the person logged in (`files.browse`), with no more rights
//! than `shares.toml` gives them. Files go out and come in as streams: a big file never sits in memory.

use super::{ApiError, Authed, Changed, Shared, blocking, shares_of_user};
use crate::files::{FileError, Owner, Share};
use crate::shares::Right;
use axum::Json;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::pin::Pin;
use std::task::{Context, Poll};

/// The routes of the explorer.
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/files/{share}", get(list))
        .route("/api/files/{share}/raw", get(raw))
        .route("/api/files/{share}/blocks", get(download_manifest))
        .route("/api/files/{share}/blocks/{n}", get(download_block))
        .route("/api/files/{share}/archive", get(archive))
        .route("/api/files/{share}/thumb", get(thumb))
        .route(
            "/api/files/{share}/upload",
            put(upload).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/files/{share}/uploads", post(upload_start))
        .route(
            "/api/files/{share}/uploads/{id}",
            get(upload_status).delete(upload_cancel),
        )
        .route(
            "/api/files/{share}/uploads/{id}/blocks/{n}",
            put(upload_block).layer(DefaultBodyLimit::max(
                usize::try_from(crate::uploads::MAX_BLOCK + 1024 * 1024).unwrap_or(usize::MAX),
            )),
        )
        .route(
            "/api/files/{share}/uploads/{id}/finish",
            post(upload_finish).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/api/files/{share}/mkdir", post(mkdir))
        .route("/api/files/{share}/rename", post(rename))
        .route("/api/files/{share}/delete", post(delete))
        .route("/api/files/{share}/restore", post(restore))
        .route("/api/files/{share}/search", get(search))
        .route("/api/files/{share}/size", get(size_of))
        .route("/api/files/{share}/compress", post(compress))
        .route("/api/files/{share}/extract", post(extract))
        .route("/api/me/archive-tools", get(archive_tools))
        .route("/api/files/{share}/bin", get(bin_info).delete(empty_bin))
        .route("/api/files/{share}/paste", post(paste))
}

/// Pictures made at the same time (each takes a processor and some memory; more wait their turn).
static THUMB_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// The small picture of an image or of the first page of a PDF (see thumbs.rs), made once and kept. 404 when the file
/// has none (another kind, damaged, too big, or no tool for PDF files): the explorer shows the icon then.
async fn thumb(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Query(q): Query<PathQuery>,
) -> Result<Response, ApiError> {
    use crate::thumbs::{Cache, Picture, can_make, key, kind_of, make};
    who.require(&state, "files.browse")?;
    let none = || ApiError::new(StatusCode::NOT_FOUND, "this file has no picture");
    let kind = kind_of(&q.path).filter(|k| can_make(*k)).ok_or_else(none)?;
    let st = state.clone();
    let (file, size, id, kept) = blocking(move || {
        let (share, _, _) = open_share(&st, &who.user, &name, Right::Read)?;
        let file = share.open_file(&q.path).map_err(file_error)?;
        let stat = rustix::fs::fstat(&file)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let size = u64::try_from(stat.st_size).unwrap_or(0);
        let id = key(&name, q.path.trim_matches('/'), stat.st_mtime, size);
        let kept = Cache::new(&st.state_dir).get(&id);
        Ok((file, size, id, kept))
    })
    .await?;
    let picture: Option<Picture> = match kept {
        Some(p) => p,
        None => {
            let _slot = THUMB_SLOTS
                .acquire()
                .await
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            let st = state.clone();
            blocking(move || {
                let made = make(kind, file, size).ok();
                Cache::new(&st.state_dir).put(&id, made.as_ref());
                Ok(made)
            })
            .await?
        }
    };
    let picture = picture.ok_or_else(none)?;
    let mut response = picture.bytes.into_response();
    let h = response.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(picture.mime));
    // the address holds the date of the file: a changed file is asked again
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=604800"),
    );
    Ok(response)
}

/// Removes the pictures of files not shown for a while (once an hour).
pub fn sweep_thumbs(state: &Shared) {
    crate::thumbs::Cache::new(&state.state_dir).sweep(feroxd_core::time::now());
}

pub(super) fn file_error(e: FileError) -> ApiError {
    match e {
        FileError::Invalid(m) | FileError::Apart(m) => ApiError::new(StatusCode::BAD_REQUEST, m),
        FileError::NotFound(m) => ApiError::new(StatusCode::NOT_FOUND, m),
        FileError::Exists(m) => ApiError::new(StatusCode::CONFLICT, m),
        FileError::Failed(m) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, m),
    }
}

/// The share `name` as the person may use it, opened, with their right and the account files are given to.
pub(super) fn open_share(
    state: &Shared,
    user: &str,
    name: &str,
    need: Right,
) -> Result<(Share, Right, Owner), ApiError> {
    if user.starts_with(crate::sharelinks::VISITOR) {
        return open_for_visitor(state, user, need);
    }
    let found = shares_of_user(state, user)
        .into_iter()
        .find(|(s, _)| s.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                format!("there is no share named {name:?} open to you"),
            )
        })?;
    let (def, right) = found;
    if right < need {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            format!("you may only read the share {}", def.name),
        ));
    }
    // whoever holds every permission may reach every recycle bin; anybody else only their own
    let share = if super::permissions::allows(&state.permissions_of(user), super::permissions::ALL)
    {
        Share::open(&def.path)
    } else {
        Share::open_as(&def.path, user)
    }
    .map_err(file_error)?;
    let uid = std::fs::read_to_string(&state.account_files.0)
        .ok()
        .and_then(|t| crate::files::uid_of(&t, user));
    Ok((share, right, Owner { uid }))
}

/// The folder of a link that shows the explorer, opened with the rights of the account that made the link: nothing
/// outside that folder can be reached through it, and it can be written to only if the link lets files be sent.
fn open_for_visitor(
    state: &Shared,
    visitor: &str,
    need: Right,
) -> Result<(Share, Right, Owner), ApiError> {
    use crate::sharelinks::{Mode, State, Store, View};
    let ended = || ApiError::new(StatusCode::GONE, "this link has ended");
    let store = Store::in_dir(&state.state_dir);
    let link = store.of_visitor(visitor).ok_or_else(ended)?;
    if link.view != View::Explorer
        || link.state(&store.stats(&link.token), feroxd_core::time::now()) != State::Active
        || !super::permissions::allows(&state.permissions_of(&link.owner), "links.use")
    {
        return Err(ended());
    }
    let allowed = if link.mode == Mode::Read { Right::Read } else { Right::Write };
    if need > allowed {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "this link does not allow that"));
    }
    let (share, _, owner) = open_share(state, &link.owner, &link.share, need).map_err(|_| ended())?;
    Ok((share.inside(&link.path).map_err(file_error)?, allowed, owner))
}

/// Counts a download through a link that shows the explorer (nothing for an account). Refuses it when the link allows
/// no more.
fn count_visitor(state: &Shared, user: &str, address: std::net::IpAddr) -> Result<(), ApiError> {
    use crate::sharelinks::{Refused, Store};
    if !user.starts_with(crate::sharelinks::VISITOR) {
        return Ok(());
    }
    let store = Store::in_dir(&state.state_dir);
    let link = store
        .of_visitor(user)
        .ok_or_else(|| ApiError::new(StatusCode::GONE, "this link has ended"))?;
    store
        .take_download(&link.token, address, feroxd_core::time::now())
        .map(|_| ())
        .map_err(|r| match r {
            Refused::AddressUsed => ApiError::new(StatusCode::TOO_MANY_REQUESTS, "you already downloaded this as many times as allowed"),
            Refused::NoSuchLink => ApiError::new(StatusCode::GONE, "this link has ended"),
            Refused::Ended => ApiError::new(StatusCode::GONE, "this link has ended"),
            Refused::Used => ApiError::new(StatusCode::GONE, "this link has no download left"),
        })
}

/// Does this request start a download (and not go on with one)?
fn starts_download(range: Option<&HeaderValue>) -> bool {
    range
        .and_then(|v| v.to_str().ok())
        .is_none_or(|v| v.trim().starts_with("bytes=0-"))
}

#[derive(Deserialize)]
struct PathQuery {
    #[serde(default)]
    path: String,
    /// Shown in the page (an image, a text) rather than saved.
    #[serde(default)]
    inline: bool,
    /// For an upload: replace what is there.
    #[serde(default)]
    replace: bool,
}

#[derive(Serialize)]
struct Listing {
    share: String,
    path: String,
    /// `r` or `rw`.
    right: Right,
    entries: Vec<crate::files::Entry>,
    /// The paths of the share that have previous versions, with all they hold (`""`: the whole share).
    backed_up: Vec<String>,
}

/// The paths of a share the snapshots of a backup hold.
fn backed_up(state: &Shared, who: &Authed, name: &str) -> Vec<String> {
    let jobs = crate::backup::Store::in_dir(&state.state_dir).list();
    if jobs.is_empty() || who.is_visitor() {
        return Vec::new();
    }
    def_of(state, &who.user, name).map_or_else(Vec::new, |def| {
        crate::versions::Versions { volumes: &state.volumes_dir, jobs: &jobs, folder: &def.path }.covered()
    })
}

async fn list(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Query(q): Query<PathQuery>,
) -> Result<Json<Listing>, ApiError> {
    who.require(&state, "files.browse")?;
    blocking(move || {
        let (share, right, _) = open_share(&state, &who.user, &name, Right::Read)?;
        let mut entries = share.list(&q.path).map_err(file_error)?;
        if q.path.trim_matches('/').is_empty() {
            // the recycle bins are reached through the button of the explorer, not as a folder
            entries.retain(|e| e.name != crate::shares::RECYCLE_DIR);
        }
        Ok(Json(Listing {
            backed_up: backed_up(&state, &who, &name),
            share: name,
            path: q.path.trim_matches('/').to_owned(),
            right,
            entries,
        }))
    })
    .await
}

// ------------------------------------------------------------------------------------------------ streaming out

/// A body fed by a thread through a small channel: the thread reads the disk, the server sends, memory stays small.
pub(crate) struct ChannelBody {
    pub(crate) rx: tokio::sync::mpsc::Receiver<Result<Bytes, std::io::Error>>,
}

impl http_body::Body for ChannelBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, std::io::Error>>> {
        self.rx
            .poll_recv(cx)
            .map(|item| item.map(|r| r.map(http_body::Frame::data)))
    }
}

/// What a thread writes into, sent to the body in chunks of 64 KiB.
pub(crate) struct ChannelWriter {
    tx: tokio::sync::mpsc::Sender<Result<Bytes, std::io::Error>>,
    buf: Vec<u8>,
}

impl ChannelWriter {
    const CHUNK: usize = 64 * 1024;

    fn send(&mut self) -> std::io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let chunk = std::mem::replace(&mut self.buf, Vec::with_capacity(Self::CHUNK));
        self.tx.blocking_send(Ok(Bytes::from(chunk))).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "the download was stopped")
        })
    }
}

impl Write for ChannelWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(data);
        if self.buf.len() >= Self::CHUNK {
            self.send()?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.send()
    }
}

/// Starts a thread that writes with `work`, and gives the body that sends what it writes.
pub(crate) fn stream(work: impl FnOnce(&mut ChannelWriter) -> std::io::Result<()> + Send + 'static) -> Body {
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    std::thread::spawn(move || {
        let mut w = ChannelWriter {
            tx: tx.clone(),
            buf: Vec::with_capacity(ChannelWriter::CHUNK),
        };
        let result = work(&mut w).and_then(|()| w.flush());
        if let Err(e) = result {
            let _ = tx.blocking_send(Err(e));
        }
    });
    Body::new(ChannelBody { rx })
}

/// How a file may be shown by the browser (rather than saved), by the end of its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    /// Images, sound and video: shown by the browser itself, nothing in them runs.
    Media(&'static str),
    /// PDF: the reader of the browser (it does not open in a sandboxed page, so it gets its own rules).
    Pdf,
    /// Text of any kind, HTML and SVG included: shown as plain text, never as a page (a page from a share would run
    /// its scripts with the session of the person).
    Text,
}

const TEXT_EXTENSIONS: &[&str] = &[
    "txt",
    "md",
    "log",
    "csv",
    "tsv",
    "json",
    "toml",
    "yaml",
    "yml",
    "ini",
    "conf",
    "cfg",
    "xml",
    "html",
    "htm",
    "svg",
    "css",
    "js",
    "mjs",
    "ts",
    "py",
    "rs",
    "c",
    "h",
    "cpp",
    "hpp",
    "java",
    "go",
    "rb",
    "php",
    "sh",
    "bash",
    "bat",
    "ps1",
    "sql",
    "srt",
    "vtt",
    "nfo",
    "properties",
    "env",
];

fn shown_as(name: &str) -> Option<Shown> {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    let media = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "mp3" => "audio/mpeg",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "m4a" | "aac" => "audio/mp4",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "ogv" => "video/ogg",
        "mov" => "video/quicktime",
        "pdf" => return Some(Shown::Pdf),
        _ if TEXT_EXTENSIONS.contains(&ext.as_str()) => return Some(Shown::Text),
        _ => return None,
    };
    Some(Shown::Media(media))
}

/// The part of a file a `Range: bytes=…` header asks for, as (first byte, length); `Err` when it is outside the file.
/// Several ranges, or anything else than bytes, are answered with the whole file (`Ok(None)`), as HTTP allows.
pub(crate) fn byte_range(value: Option<&HeaderValue>, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(text) = value.and_then(|v| v.to_str().ok()) else {
        return Ok(None);
    };
    let Some(spec) = text.trim().strip_prefix("bytes=") else {
        return Ok(None);
    };
    if spec.contains(',') {
        return Ok(None);
    }
    let Some((first, last)) = spec.split_once('-') else {
        return Ok(None);
    };
    let (first, last) = (first.trim(), last.trim());
    let (start, end) = if first.is_empty() {
        // the last N bytes
        let n: u64 = last.parse().map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        (size.saturating_sub(n), size.saturating_sub(1))
    } else {
        let start: u64 = first.parse().map_err(|_| ())?;
        let end = if last.is_empty() {
            size.saturating_sub(1)
        } else {
            last.parse::<u64>()
                .map_err(|_| ())?
                .min(size.saturating_sub(1))
        };
        (start, end)
    };
    if size == 0 || start >= size || end < start {
        return Err(());
    }
    Ok(Some((start, end - start + 1)))
}

pub(super) fn disposition(kind: &str, name: &str) -> HeaderValue {
    // the name as UTF-8 (RFC 6266), and a plain one for old browsers
    let plain: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let encoded: String = name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    HeaderValue::from_str(&format!(
        "{kind}; filename=\"{plain}\"; filename*=UTF-8''{encoded}"
    ))
    .unwrap_or_else(|_| HeaderValue::from_static("attachment"))
}

/// A file, to save, or to show in the browser (`inline`: images, sound, video, PDF, and any text as plain text), whole
/// or the part a `Range` header asks for (to move in a video, or to go on with a download that stopped).
async fn raw(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Query(q): Query<PathQuery>,
    super::Client(address): super::Client,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    who.require(&state, "files.browse")?;
    let counts = starts_download(headers.get(header::RANGE));
    let (file, size, file_name) = blocking(move || {
        let (share, _, _) = open_share(&state, &who.user, &name, Right::Read)?;
        let file = share.open_file(&q.path).map_err(file_error)?;
        if counts {
            count_visitor(&state, &who.user, address)?;
        }
        let size = file.metadata().map_or(0, |m| m.len());
        let file_name = q.path.rsplit('/').next().unwrap_or("file").to_owned();
        Ok((file, size, file_name))
    })
    .await?;
    file_response(file, size, &file_name, headers.get(header::RANGE), q.inline)
}

/// A file as a response: the whole of it or the range asked for, shown in the page only when it is safe to.
pub(super) fn file_response(
    file: std::fs::File,
    size: u64,
    file_name: &str,
    range: Option<&HeaderValue>,
    inline: bool,
) -> Result<Response, ApiError> {
    use std::io::{Read, Seek, SeekFrom};
    let range = match byte_range(range, size) {
        Ok(r) => r,
        Err(()) => {
            let mut response = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            if let Ok(v) = HeaderValue::from_str(&format!("bytes */{size}")) {
                response.headers_mut().insert(header::CONTENT_RANGE, v);
            }
            return Ok(response);
        }
    };
    let (start, length) = range.unwrap_or((0, size));
    let shown = if inline { shown_as(file_name) } else { None };
    let mut response = stream(move |w| {
        let mut file = file;
        if start > 0 {
            file.seek(SeekFrom::Start(start))?;
        }
        std::io::copy(&mut file.take(length), w).map(|_| ())
    })
    .into_response();
    if range.is_some() {
        *response.status_mut() = StatusCode::PARTIAL_CONTENT;
        if let Ok(v) =
            HeaderValue::from_str(&format!("bytes {start}-{}/{size}", start + length - 1))
        {
            response.headers_mut().insert(header::CONTENT_RANGE, v);
        }
    }
    let h = response.headers_mut();
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    let (mime, policy) = match shown {
        // nothing sent from a share runs: the page that shows it is sandboxed, without scripts
        Some(Shown::Media(mime)) => (
            mime,
            "default-src 'none'; img-src 'self'; media-src 'self'; style-src 'unsafe-inline'; frame-ancestors 'self'; sandbox",
        ),
        Some(Shown::Text) => (
            "text/plain; charset=utf-8",
            "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'self'; sandbox",
        ),
        // the reader of PDF files of the browsers does not open in a sandboxed page; it runs apart from the page and
        // nothing of the file reaches the session
        Some(Shown::Pdf) => (
            "application/pdf",
            "default-src 'none'; frame-ancestors 'self'",
        ),
        None => (
            "application/octet-stream",
            "default-src 'none'; frame-ancestors 'none'; sandbox",
        ),
    };
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(policy),
    );
    // shown inside the windows of the interface (same site only)
    h.insert(
        header::X_FRAME_OPTIONS,
        HeaderValue::from_static(if shown.is_some() {
            "SAMEORIGIN"
        } else {
            "DENY"
        }),
    );
    let kind = if shown.is_some() {
        "inline"
    } else {
        "attachment"
    };
    h.insert(header::CONTENT_DISPOSITION, disposition(kind, file_name));
    Ok(response)
}

#[derive(Deserialize)]
struct ArchiveQuery {
    #[serde(default)]
    path: String,
    /// The names to put in, as a JSON list (`["a","b"]`).
    names: String,
    /// `zip` (when bsdtar is there: what Windows opens everywhere) or `tar`.
    #[serde(default)]
    format: Option<String>,
}

pub(super) fn add_tree<W: Write>(
    share: &Share,
    tar: &mut crate::tar::TarWriter<W>,
    path: &str,
    inside: &str,
) -> std::io::Result<()> {
    let err = |e: FileError| std::io::Error::other(e.to_string());
    let entry = match share.entry(path) {
        Ok(e) => e,
        Err(FileError::NotFound(_)) => return Ok(()),
        Err(e) => return Err(err(e)),
    };
    let mtime = u64::try_from(entry.modified).unwrap_or(0);
    match entry.kind {
        "dir" => {
            tar.add_dir(inside, mtime)?;
            for child in share.list(path).map_err(err)? {
                add_tree(
                    share,
                    tar,
                    &format!("{path}/{}", child.name),
                    &format!("{inside}/{}", child.name),
                )?;
            }
            Ok(())
        }
        "file" => {
            let file = share.open_file(path).map_err(err)?;
            tar.add_file(inside, entry.size, mtime, file)
        }
        _ => Ok(()),
    }
}

/// Several things (or a folder) as one tar archive, made as it is sent.
async fn archive(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Query(q): Query<ArchiveQuery>,
    super::Client(address): super::Client,
) -> Result<Response, ApiError> {
    who.require(&state, "files.browse")?;
    {
        let (st, user) = (state.clone(), who.user.clone());
        blocking(move || count_visitor(&st, &user, address)).await?;
    }
    let names: Vec<String> = serde_json::from_str(&q.names).map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "names must be a JSON list of names",
        )
    })?;
    for n in &names {
        crate::files::check_name(n).map_err(file_error)?;
    }
    let base = q.path.trim_matches('/').to_owned();
    let user = who.user.clone();
    let share_name = name.clone();
    let st = state.clone();
    let share =
        blocking(move || open_share(&st, &user, &share_name, Right::Read).map(|(s, _, _)| s))
            .await?;
    let zip = q.format.as_deref() != Some("tar") && crate::archives::available();
    let ext = if zip { "zip" } else { "tar" };
    let file_name = if names.len() == 1 {
        format!("{}.{ext}", names[0])
    } else {
        format!("{name}.{ext}")
    };
    if zip {
        // checked through the share first (no way out of it), then made by bsdtar as the person
        if !share.is_plain_dir(&base) {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                format!("{base}: not a folder"),
            ));
        }
        for n in &names {
            let p = if base.is_empty() {
                n.clone()
            } else {
                format!("{base}/{n}")
            };
            if !share.exists_at(&p) {
                return Err(ApiError::new(
                    StatusCode::NOT_FOUND,
                    format!("{p}: nothing is there"),
                ));
            }
        }
        let def = def_of(&state, &who.user, &name)
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such share"))?;
        let ident = identity_of(&state, &who.user);
        let dir = crate::archives::real(&def.path, &base);
        let mut response =
            stream(move |w| crate::archives::zip_to(&ident, &dir, &names, w)).into_response();
        let h = response.headers_mut();
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/zip"),
        );
        h.insert(
            header::CONTENT_DISPOSITION,
            disposition("attachment", &file_name),
        );
        return Ok(response);
    }
    let mut response = stream(move |w| {
        let mut tar = crate::tar::TarWriter::new(w);
        for n in &names {
            let path = if base.is_empty() {
                n.clone()
            } else {
                format!("{base}/{n}")
            };
            add_tree(&share, &mut tar, &path, n)?;
        }
        tar.finish().map(|_| ())
    })
    .into_response();
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-tar"),
    );
    h.insert(
        header::CONTENT_DISPOSITION,
        disposition("attachment", &file_name),
    );
    Ok(response)
}

// ------------------------------------------------------------------------------------------------- streaming in

/// What is gathered from the connection before it is written (and what a thread is taken for).
const PIECE: usize = 256 * 1024;

/// A file sent by the browser, written as it comes (the body is not kept in memory).
async fn upload(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Query(q): Query<PathQuery>,
    body: Body,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "files.browse")?;
    let st = state.clone();
    let user = who.user.clone();
    let path = q.path.clone();
    let name_ = name.clone();
    let replace = q.replace;
    let file = blocking(move || {
        let (share, _, owner) = open_share(&st, &user, &name_, Right::Write)?;
        share.create_file(&path, replace, owner).map_err(file_error)
    })
    .await?;
    let written = receive_body(file, body, &q.path, u64::MAX).await?;
    state.journal.info(
        "files",
        &format!("{} sent {} ({written} bytes)", who.user, q.path),
    );
    Ok(Json(Changed {
        ok: true,
        warning: None,
    }))
}

/// Writes a body into `file` as it comes (it is not kept in memory), at most `limit` bytes. Gives the bytes written.
pub(super) async fn receive_body(
    mut file: std::fs::File,
    body: Body,
    path: &str,
    limit: u64,
) -> Result<u64, ApiError> {
    use http_body_util::BodyExt;
    // a thread is taken only for the time of a write: a slow sender holds none
    let path = path.to_owned();
    let mut pending = Vec::with_capacity(PIECE);
    let mut written = 0u64;
    let mut broken = None;
    let mut body = body;
    loop {
        let frame = body.frame().await;
        let last = match frame {
            Some(Ok(frame)) => {
                if let Ok(data) = frame.into_data() {
                    pending.extend_from_slice(&data);
                }
                false
            }
            Some(Err(e)) => {
                broken = Some(e.to_string());
                true
            }
            None => true,
        };
        if pending.len() >= PIECE || (last && !pending.is_empty()) {
            let piece = std::mem::replace(&mut pending, Vec::with_capacity(PIECE));
            written += piece.len() as u64;
            if written > limit {
                return Err(ApiError::new(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "the file is larger than what is allowed".to_owned(),
                ));
            }
            let p = path.clone();
            file = blocking(move || {
                file.write_all(&piece).map_err(|e| {
                    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{p}: {e}"))
                })?;
                Ok(file)
            })
            .await?;
        }
        if last {
            break;
        }
    }
    let p = path.clone();
    blocking(move || {
        file.sync_all()
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{p}: {e}")))
    })
    .await?;
    if let Some(e) = broken {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("the upload was cut ({e}); {written} bytes were written"),
        ));
    }
    Ok(written)
}

// ------------------------------------------------------------------------------------------ uploads in blocks

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartBody {
    path: String,
    size: u64,
    #[serde(default)]
    modified: Option<i64>,
    #[serde(default)]
    replace: bool,
    /// The size of the blocks the browser would like (the server keeps it between 1 and 64 MiB).
    #[serde(default)]
    block: Option<u64>,
}

/// Where an upload is, as the browser needs to go on.
#[derive(Serialize)]
struct UploadInfo {
    id: String,
    state: crate::uploads::State,
    size: u64,
    block: u64,
    blocks: u64,
    /// The SHA-256 of each block that arrived and was checked, empty for the others.
    hashes: Vec<String>,
    /// The bytes of the blocks that arrived.
    received: u64,
    /// While the file is checked: the bytes read so far.
    verified: u64,
    error: String,
    /// The session was found again: the same file had been sent in part before.
    resumed: bool,
}

impl UploadInfo {
    fn of(s: &crate::uploads::Session, resumed: bool) -> Self {
        Self {
            id: s.id.clone(),
            state: s.state,
            size: s.size,
            block: s.block,
            blocks: s.blocks(),
            hashes: s.hashes.clone(),
            received: s.received(),
            verified: s.verified,
            error: s.error.clone(),
            resumed,
        }
    }
}

/// The room left where a share lives, if it can be told.
fn room_of(state: &Shared, user: &str, name: &str) -> Option<u64> {
    let (def, _) = shares_of_user(state, user)
        .into_iter()
        .find(|(s, _)| s.name.eq_ignore_ascii_case(name))?;
    state
        .source
        .usage(&def.path)
        .ok()
        .map(|u| u.available_bytes)
}

fn now() -> i64 {
    feroxd_core::time::now()
}

/// Begins an upload in blocks: checks the right, the name, that nothing is in the way (unless it is to be replaced)
/// and that the file fits, then makes the hidden file it is written into. The same file sent again (same name, same
/// size, same date) finds the session it left and the blocks that are already there.
async fn upload_start(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(b): Json<StartBody>,
) -> Result<Json<UploadInfo>, ApiError> {
    use crate::uploads::{MAX_BLOCK, MIN_BLOCK, Session, State as Up, Uploads, blocks_of};
    who.require(&state, "files.browse")?;
    blocking(move || {
        let (share, _, owner) = open_share(&state, &who.user, &name, Right::Write)?;
        let path = b.path.trim_matches('/').to_owned();
        let leaf = path.rsplit('/').next().unwrap_or("");
        crate::files::check_name(leaf).map_err(file_error)?;
        if !b.replace && share.exists_at(&path) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                format!("{}: something with this name is already there", b.path),
            ));
        }
        let block = b
            .block
            .unwrap_or_else(|| configured_block(&state))
            .clamp(MIN_BLOCK, MAX_BLOCK);
        if blocks_of(b.size, block) > crate::uploads::MAX_BLOCKS {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!(
                    "{} bytes make more than {} blocks of {block} bytes: ask for bigger blocks",
                    b.size,
                    crate::uploads::MAX_BLOCKS
                ),
            ));
        }
        let uploads = Uploads::new(&state.state_dir);
        // the same file again: take up where it stopped; anything else under this name is given up
        for old in uploads.for_path(&who.user, &name, &path) {
            let same = old.size == b.size
                && old.modified == b.modified
                && old.block == block
                && old.state != Up::Verifying
                && share.open_file(&old.temp).is_ok();
            if same {
                uploads.update(&old.id, &who.user, |s| {
                    s.touched = now();
                    s.replace = b.replace;
                    if s.state == Up::Failed {
                        s.state = Up::Receiving;
                        s.error.clear();
                    }
                });
                if let Some(s) = uploads.get(&old.id, &who.user) {
                    return Ok(Json(UploadInfo::of(&s, true)));
                }
            }
            if old.state != Up::Verifying {
                let _ = share.delete(&old.temp);
                uploads.forget(&old.id);
            }
        }
        if let Some(room) = room_of(&state, &who.user, &name)
            && b.size > room
        {
            return Err(ApiError::new(
                StatusCode::INSUFFICIENT_STORAGE,
                format!(
                    "{} needs {} bytes, the disk has {room} left",
                    b.path, b.size
                ),
            ));
        }
        let id = Uploads::new_id()
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let temp = crate::uploads::temp_path(&path, &id);
        share.create_file(&temp, false, owner).map_err(file_error)?;
        let session = Session {
            id,
            user: who.user.clone(),
            share: name,
            path,
            temp,
            size: b.size,
            modified: b.modified,
            replace: b.replace,
            touched: now(),
            block,
            hashes: vec![String::new(); usize::try_from(blocks_of(b.size, block)).unwrap_or(0)],
            state: Up::Receiving,
            verified: 0,
            error: String::new(),
        };
        uploads
            .save(&session)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        Ok(Json(UploadInfo::of(&session, false)))
    })
    .await
}

fn session_of(
    state: &Shared,
    user: &str,
    name: &str,
    id: &str,
) -> Result<(crate::uploads::Session, Share), ApiError> {
    let s = crate::uploads::Uploads::new(&state.state_dir)
        .get(id, user)
        .filter(|s| s.share.eq_ignore_ascii_case(name))
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                "no such upload (it may have been given up)",
            )
        })?;
    let (share, _, _) = open_share(state, user, name, Right::Write)?;
    Ok((s, share))
}

/// Where an upload is: which blocks arrived (to go on after a cut), and how the check of the whole goes.
async fn upload_status(
    State(state): State<Shared>,
    who: Authed,
    Path((name, id)): Path<(String, String)>,
) -> Result<Json<UploadInfo>, ApiError> {
    use crate::uploads::{STALLED_AFTER, State as Up, Uploads};
    who.require(&state, "files.browse")?;
    blocking(move || {
        let (s, _) = session_of(&state, &who.user, &name, &id)?;
        // a check that stopped moving died with the service: the browser finishes again
        if s.state == Up::Verifying && now() - s.touched > STALLED_AFTER {
            Uploads::new(&state.state_dir).update(&id, &who.user, |s| s.state = Up::Receiving);
        }
        let s = Uploads::new(&state.state_dir)
            .get(&id, &who.user)
            .unwrap_or(s);
        Ok(Json(UploadInfo::of(&s, false)))
    })
    .await
}

/// What the browser says a block is: its SHA-256.
const HASH_HEADER: &str = "x-feroxd-sha256";

#[derive(Serialize)]
struct BlockReceived {
    block: u64,
    /// How many blocks have arrived.
    done: u64,
    blocks: u64,
}

/// A block of an upload, written at its place: it is kept only when it has the length and the SHA-256 it should (a
/// block sent again replaces the one that was there).
async fn upload_block(
    State(state): State<Shared>,
    who: Authed,
    Path((name, id, n)): Path<(String, String, u64)>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<BlockReceived>, ApiError> {
    use http_body_util::BodyExt;
    use ring::digest::{Context, SHA256};
    use std::io::{Seek, SeekFrom};
    who.require(&state, "files.browse")?;
    let claimed = headers
        .get(HASH_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_ascii_lowercase)
        .filter(|h| crate::uploads::is_sha256(h))
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("the header {HASH_HEADER} must hold the SHA-256 of the block"),
            )
        })?;
    let st = state.clone();
    let user = who.user.clone();
    let (id_, name_) = (id.clone(), name.clone());
    let (mut file, want) = blocking(move || {
        let (s, share) = session_of(&st, &user, &name_, &id_)?;
        if s.state != crate::uploads::State::Receiving {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "this upload is being checked or has ended",
            ));
        }
        if n >= s.blocks() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("there is no block {n}: the file has {}", s.blocks()),
            ));
        }
        let want = s.block_len(n);
        let mut file = share.open_write(&s.temp).map_err(file_error)?;
        let fail =
            |e: std::io::Error| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        // while it is written the block does not count as arrived
        crate::uploads::Uploads::new(&st.state_dir).update(&id_, &user, |s| {
            if let Some(h) = s.hashes.get_mut(n as usize) {
                h.clear();
            }
        });
        file.seek(SeekFrom::Start(n * s.block)).map_err(fail)?;
        Ok((file, want))
    })
    .await?;
    // a thread is taken only for the time of a write: a slow sender holds none
    let mut hasher = Context::new(&SHA256);
    let mut at = 0u64;
    let mut pending = Vec::with_capacity(PIECE);
    let mut body = body;
    loop {
        let last = match body.frame().await {
            Some(Ok(frame)) => {
                if let Ok(data) = frame.into_data() {
                    at += data.len() as u64;
                    if at > want {
                        return Err(ApiError::new(
                            StatusCode::BAD_REQUEST,
                            format!("block {n} holds {want} bytes, more arrived"),
                        ));
                    }
                    pending.extend_from_slice(&data);
                }
                false
            }
            Some(Err(_)) | None => true,
        };
        if pending.len() >= PIECE || (last && !pending.is_empty()) {
            let piece = std::mem::replace(&mut pending, Vec::with_capacity(PIECE));
            (file, hasher) = blocking(move || {
                hasher.update(&piece);
                file.write_all(&piece)
                    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
                Ok((file, hasher))
            })
            .await?;
        }
        if last {
            break;
        }
    }
    drop(file);
    let (st, user) = (state.clone(), who.user.clone());
    let (done, blocks) = blocking(move || {
        if at != want {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("block {n} holds {want} bytes, {at} arrived"),
            ));
        }
        let seen = crate::uploads::hex(hasher.finish().as_ref());
        if seen != claimed {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("block {n} arrived damaged (its SHA-256 differs): send it again"),
            ));
        }
        // not flushed here: the sender would wait for the disk between two blocks. The whole is flushed before it
        // takes its name, and every block is read back and checked first
        crate::uploads::Uploads::new(&st.state_dir)
            .update(&id, &user, |s| {
                if let Some(h) = s.hashes.get_mut(n as usize) {
                    *h = seen;
                }
                s.touched = now();
                (
                    s.hashes.iter().filter(|h| !h.is_empty()).count() as u64,
                    s.blocks(),
                )
            })
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "the upload was given up"))
    })
    .await?;
    Ok(Json(BlockReceived {
        block: n,
        done,
        blocks,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FinishBody {
    /// The fingerprint of the whole file, as the browser worked it out (see `uploads::tree_hash`).
    sha256: String,
}

/// Every block arrived: the file is read again and checked in the background (it can take minutes on a small
/// machine, longer than a proxy waits), then it takes its date and its name. The browser asks where it is.
async fn upload_finish(
    State(state): State<Shared>,
    who: Authed,
    Path((name, id)): Path<(String, String)>,
    Json(b): Json<FinishBody>,
) -> Result<(StatusCode, Json<UploadInfo>), ApiError> {
    use crate::uploads::{State as Up, Uploads};
    who.require(&state, "files.browse")?;
    blocking(move || {
        let (s, _) = session_of(&state, &who.user, &name, &id)?;
        if !crate::uploads::is_sha256(&b.sha256) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "sha256 must be the SHA-256 of the whole file, in hexadecimal",
            ));
        }
        match s.state {
            Up::Verifying | Up::Done => {
                return Ok((StatusCode::ACCEPTED, Json(UploadInfo::of(&s, false))));
            }
            Up::Receiving | Up::Failed => {}
        }
        if !s.complete() {
            let missing: Vec<String> = s
                .hashes
                .iter()
                .enumerate()
                .filter(|(_, h)| h.is_empty())
                .map(|(i, _)| i.to_string())
                .take(10)
                .collect();
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                format!("blocks are missing: {}", missing.join(", ")),
            ));
        }
        let uploads = Uploads::new(&state.state_dir);
        let s = uploads
            .update(&id, &who.user, |s| {
                s.state = Up::Verifying;
                s.verified = 0;
                s.error.clear();
                s.touched = now();
                s.clone()
            })
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "the upload was given up"))?;
        let st = state.clone();
        let user = who.user.clone();
        std::thread::spawn(move || verify_and_name(&st, &user, &name, &id, &b.sha256));
        Ok((StatusCode::ACCEPTED, Json(UploadInfo::of(&s, false))))
    })
    .await
}

/// The last steps of an upload, in the background: unless `verify_uploads` is off, every block is read again from the disk and compared with its
/// fingerprint (a block that is not what was received is forgotten, so that the browser sends it again), then the
/// fingerprint of the whole is compared with the browser's, and only then does the file take its date and its name.
fn verify_and_name(state: &Shared, user: &str, name: &str, id: &str, whole: &str) {
    use crate::uploads::{State as Up, Uploads};
    use ring::digest::{Context, SHA256};
    use std::io::Read;
    let uploads = Uploads::new(&state.state_dir);
    let fail = |why: String, reopen: Option<u64>| {
        uploads.update(id, user, |s| {
            s.state = if reopen.is_some() {
                Up::Receiving
            } else {
                Up::Failed
            };
            if let Some(n) = reopen
                && let Some(h) = s.hashes.get_mut(n as usize)
            {
                h.clear();
            }
            s.error = why;
        });
    };
    let Ok((s, share)) = session_of(state, user, name, id) else {
        return;
    };
    let file = match share.open_file(&s.temp) {
        Ok(f) => f,
        Err(e) => return fail(format!("the hidden file is gone: {e:?}"), None),
    };
    let mut file = std::io::BufReader::with_capacity(256 * 1024, file);
    let mut buffer = vec![0u8; 256 * 1024];
    // each block was checked as it arrived: reading them back catches a disk that kept something else
    let read_back =
        crate::config::Config::load(&state.config_path).map_or(true, |c| c.verify_uploads);
    for n in (0..s.blocks()).filter(|_| read_back) {
        let mut hasher = Context::new(&SHA256);
        let mut left = s.block_len(n);
        while left > 0 {
            let want = usize::try_from(left.min(buffer.len() as u64)).unwrap_or(buffer.len());
            match file.read(&mut buffer[..want]) {
                Ok(0) | Err(_) => {
                    return fail(
                        format!("block {n} could not be read back: send it again"),
                        Some(n),
                    );
                }
                Ok(got) => {
                    hasher.update(&buffer[..got]);
                    left -= got as u64;
                }
            }
        }
        if crate::uploads::hex(hasher.finish().as_ref()) != s.hashes[n as usize] {
            return fail(
                format!(
                    "block {n} is not what arrived (the disk gave it back changed): send it again"
                ),
                Some(n),
            );
        }
        uploads.update(id, user, |s| {
            s.verified += s.block_len(n);
            s.touched = now();
        });
    }
    match crate::uploads::tree_hash(&s.hashes) {
        Ok(ours) if ours == whole => {}
        Ok(ours) => {
            return fail(
                format!(
                    "the fingerprint of the whole differs: the browser says {whole}, the blocks make {ours}"
                ),
                None,
            );
        }
        Err(e) => return fail(e, None),
    }
    let done = share.open_write(&s.temp).map_err(file_error).and_then(|f| {
        if let Some(when) = s.modified {
            let _ = crate::files::set_modified(&f, when);
        }
        f.sync_all()
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        drop(f);
        share
            .move_to(&s.temp, &s.path, s.replace)
            .map_err(file_error)
    });
    match done {
        Ok(()) => {
            uploads.update(id, user, |s| {
                s.state = Up::Done;
                s.verified = s.size;
                s.touched = now();
            });
            state.journal.info(
                "files",
                &format!(
                    "{user} sent {}/{} ({} bytes, {} blocks, SHA-256 {whole})",
                    s.share,
                    s.path,
                    s.size,
                    s.blocks()
                ),
            );
        }
        Err(e) => fail(e.message, None),
    }
}

/// Gives up an upload: the hidden file is deleted.
async fn upload_cancel(
    State(state): State<Shared>,
    who: Authed,
    Path((name, id)): Path<(String, String)>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "files.browse")?;
    blocking(move || {
        let (s, share) = session_of(&state, &who.user, &name, &id)?;
        let _ = share.delete(&s.temp);
        crate::uploads::Uploads::new(&state.state_dir).forget(&id);
        Ok(Json(Changed {
            ok: true,
            warning: None,
        }))
    })
    .await
}

// ---------------------------------------------------------------------------------------- downloads in blocks

#[derive(Deserialize)]
struct BlockQuery {
    #[serde(default)]
    path: String,
    /// The size of the blocks (the one of the manifest; by default the one of the configuration).
    #[serde(default)]
    block: Option<u64>,
    /// What the file was when the download began (see `Manifest::etag`): another one means it changed since.
    #[serde(default)]
    etag: Option<String>,
}

/// How a file is cut for a download in blocks.
#[derive(Serialize)]
struct Manifest {
    size: u64,
    block: u64,
    blocks: u64,
    modified: i64,
    /// Changes when the file does (size and date to the nanosecond): the blocks of one download must share it.
    etag: String,
}

/// The size of the blocks the configuration asks for, in bytes.
fn configured_block(state: &Shared) -> u64 {
    let mib = crate::config::Config::load(&state.config_path).map_or(25, |c| c.transfer_block_mib);
    u64::from(mib.clamp(1, 64)) * 1024 * 1024
}

fn manifest_of(
    file: &std::fs::File,
    block: Option<u64>,
    default: u64,
) -> Result<Manifest, ApiError> {
    use crate::uploads::{MAX_BLOCK, MIN_BLOCK, blocks_of};
    let stat = rustix::fs::fstat(file)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let size = u64::try_from(stat.st_size).unwrap_or(0);
    let block = block.unwrap_or(default).clamp(MIN_BLOCK, MAX_BLOCK);
    Ok(Manifest {
        size,
        block,
        blocks: blocks_of(size, block),
        #[allow(clippy::useless_conversion)] // 32-bit targets have a narrower `time_t`
        modified: i64::from(stat.st_mtime),
        etag: format!("{size}-{}-{}", stat.st_mtime, stat.st_mtime_nsec),
    })
}

/// How a file is cut for a download in blocks: its size, how many blocks, and a mark of the version.
async fn download_manifest(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Query(q): Query<BlockQuery>,
    super::Client(address): super::Client,
) -> Result<Json<Manifest>, ApiError> {
    who.require(&state, "files.browse")?;
    blocking(move || {
        let (share, _, _) = open_share(&state, &who.user, &name, Right::Read)?;
        let file = share.open_file(&q.path).map_err(file_error)?;
        count_visitor(&state, &who.user, address)?;
        Ok(Json(manifest_of(&file, q.block, configured_block(&state))?))
    })
    .await
}

/// One block of a file, followed by the 32 bytes of its SHA-256: the fingerprint is worked out while the block goes,
/// so that nothing waits before the first byte and the disk is read once. The browser checks what it got against the
/// fingerprint; `etag` makes sure every block comes from the same version of the file.
async fn download_block(
    State(state): State<Shared>,
    who: Authed,
    Path((name, n)): Path<(String, u64)>,
    Query(q): Query<BlockQuery>,
) -> Result<Response, ApiError> {
    who.require(&state, "files.browse")?;
    let (file, start, length, etag) = blocking(move || {
        let (share, _, _) = open_share(&state, &who.user, &name, Right::Read)?;
        let file = share.open_file(&q.path).map_err(file_error)?;
        let m = manifest_of(&file, q.block, configured_block(&state))?;
        if q.etag.as_deref().is_some_and(|e| e != m.etag) {
            return Err(ApiError::new(
                StatusCode::PRECONDITION_FAILED,
                "the file changed while it was downloaded: start again",
            ));
        }
        if n >= m.blocks {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                format!("there is no block {n}: the file has {}", m.blocks),
            ));
        }
        let start = n * m.block;
        let length = m.size.saturating_sub(start).min(m.block);
        Ok((file, start, length, m.etag))
    })
    .await?;
    let mut response = stream(move |w| block_to(file, start, length, w)).into_response();
    let h = response.headers_mut();
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(length + 32));
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'; sandbox"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(v) = HeaderValue::from_str(&etag) {
        h.insert("x-feroxd-etag", v);
    }
    h.insert("x-feroxd-block", HeaderValue::from(n));
    Ok(response)
}

/// Writes `length` bytes of the file from `start`, then their SHA-256.
fn block_to(
    mut file: std::fs::File,
    start: u64,
    length: u64,
    out: &mut impl std::io::Write,
) -> std::io::Result<()> {
    use ring::digest::{Context, SHA256};
    use std::io::{Read, Seek, SeekFrom};
    file.seek(SeekFrom::Start(start))?;
    let mut hasher = Context::new(&SHA256);
    let mut buffer = vec![0u8; 256 * 1024];
    let mut left = length;
    while left > 0 {
        let want = usize::try_from(left.min(buffer.len() as u64)).unwrap_or(buffer.len());
        let got = file.read(&mut buffer[..want])?;
        if got == 0 {
            return Err(std::io::Error::other(
                "the file got shorter while it was downloaded",
            ));
        }
        hasher.update(&buffer[..got]);
        out.write_all(&buffer[..got])?;
        left -= got as u64;
    }
    out.write_all(hasher.finish().as_ref())
}

/// Gives up the uploads nobody touched for a day (their hidden files are deleted). Run now and then by the service.
pub fn sweep_uploads(state: &super::AppState) {
    let uploads = crate::uploads::Uploads::new(&state.state_dir);
    for s in uploads.abandoned(now()) {
        give_up(state, &s);
        // an upload that ended is only forgotten; the others were left alone for a day
        if s.state != crate::uploads::State::Done {
            state.journal.info(
                "files",
                &format!(
                    "the upload of {}/{} by {} was given up after a day",
                    s.share, s.path, s.user
                ),
            );
        }
    }
}

/// Gives an upload up: its hidden file is deleted, and the upload is forgotten.
pub(crate) fn give_up(state: &super::AppState, s: &crate::uploads::Session) {
    if let Some(def) = state
        .shares
        .all()
        .unwrap_or_default()
        .into_iter()
        .find(|d| d.enabled && d.name.eq_ignore_ascii_case(&s.share))
        && let Ok(share) = Share::open(&def.path)
    {
        let _ = share.delete(&s.temp);
    }
    crate::uploads::Uploads::new(&state.state_dir).forget(&s.id);
}

// ------------------------------------------------------------------------------------------------ the changes

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PathBody {
    path: String,
}

async fn mkdir(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(b): Json<PathBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "files.browse")?;
    blocking(move || {
        let (share, _, owner) = open_share(&state, &who.user, &name, Right::Write)?;
        share.make_dir(&b.path, owner).map_err(file_error)?;
        Ok(Json(Changed {
            ok: true,
            warning: None,
        }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RenameBody {
    from: String,
    to: String,
}

async fn rename(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(b): Json<RenameBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "files.browse")?;
    who.deny_visitor()?;
    blocking(move || {
        let (share, _, _) = open_share(&state, &who.user, &name, Right::Write)?;
        share.rename(&b.from, &b.to).map_err(file_error)?;
        Ok(Json(Changed {
            ok: true,
            warning: None,
        }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteBody {
    paths: Vec<String>,
    /// Delete for good, without the recycle bin (Shift+Delete).
    #[serde(default)]
    forever: bool,
}

/// What a deletion did: where in the recycle bin each thing put there went (to put it back: Ctrl+Z).
#[derive(Serialize)]
struct Deleted {
    ok: bool,
    in_bin: Vec<String>,
}

async fn delete(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(b): Json<DeleteBody>,
) -> Result<Json<Deleted>, ApiError> {
    who.require(&state, "files.browse")?;
    who.deny_visitor()?;
    blocking(move || {
        let (share, _, owner) = open_share(&state, &who.user, &name, Right::Write)?;
        let bin = def_of(&state, &who.user, &name).is_some_and(|d| d.recycle) && !b.forever;
        let in_bin = |p: &str| {
            p.trim_matches('/')
                .starts_with(&format!("{}/", crate::shares::RECYCLE_DIR))
        };
        let mut in_bin_now = Vec::new();
        for p in &b.paths {
            if bin && !in_bin(p) {
                in_bin_now.push(share.to_bin(p, &who.user, owner).map_err(file_error)?);
            } else {
                share.delete(p).map_err(file_error)?;
            }
        }
        state.journal.info(
            "files",
            &format!(
                "{} {} {} item(s) in {name}",
                who.user,
                if bin {
                    "put in the recycle bin"
                } else {
                    "deleted"
                },
                b.paths.len()
            ),
        );
        Ok(Json(Deleted {
            ok: true,
            in_bin: in_bin_now,
        }))
    })
    .await
}

// -------------------------------------------------------------------------------------------------- archives

/// The user `nobody`.
const NOBODY: u32 = 65534;

/// How many copies, archives and extractions one account has under way at once (each takes a thread and, often, a
/// process: on a small machine a hundred of them would be the end of it).
const MAX_RUNNING_PER_USER: usize = 6;

pub(super) fn too_many_running(state: &Shared, user: &str) -> Result<(), ApiError> {
    let running = state
        .tasks
        .list()
        .iter()
        .filter(|t| !t.state.is_finished() && t.owner.as_deref() == Some(user) && t.cancellable)
        .count();
    if running >= MAX_RUNNING_PER_USER {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            format!("{running} operations are already under way: wait for one to end"),
        ));
    }
    Ok(())
}

/// Searches and counts of sizes going on (each can last twenty seconds and holds a thread).
static LOOKING: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

struct Looking;

impl Looking {
    fn begin() -> Result<Self, ApiError> {
        use std::sync::atomic::Ordering;
        if LOOKING.fetch_add(1, Ordering::AcqRel) >= 2 {
            LOOKING.fetch_sub(1, Ordering::AcqRel);
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "a search is already going on: try again in a moment",
            ));
        }
        Ok(Self)
    }
}

impl Drop for Looking {
    fn drop(&mut self) {
        LOOKING.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

/// Who the work runs as: the account of the person (the administrator of Feroxd is no account: the service itself).
pub(super) fn identity_of(state: &Shared, user: &str) -> crate::archives::Identity {
    let passwd = std::fs::read_to_string(&state.account_files.0).unwrap_or_default();
    let (uid, gid) = (
        crate::files::uid_of(&passwd, user),
        crate::files::gid_of(&passwd, user),
    );
    if user != crate::webusers::ADMIN && (uid.is_none() || gid.is_none()) {
        // a person with no account on the machine never gets the service's own rights
        return crate::archives::Identity {
            uid: Some(NOBODY),
            gid: Some(NOBODY),
        };
    }
    crate::archives::Identity { uid, gid }
}

struct TaskReport(feroxd_core::tasks::TaskHandle);

impl crate::archives::Report for TaskReport {
    fn progress(&self, percent: u8) {
        self.0.progress(percent);
    }
    fn line(&self, text: &str) {
        self.0.log(text);
    }
    fn cancelled(&self) -> bool {
        self.0.cancel_asked()
    }
}

#[derive(Serialize)]
struct Started2 {
    task: u32,
    /// Where the result goes.
    target: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompressBody {
    /// The folder the things are in.
    dir: String,
    /// Their names in it.
    names: Vec<String>,
    format: crate::archives::Format,
    /// The name of the archive without its end (default: the one thing, or "Archive").
    #[serde(default)]
    name: Option<String>,
    /// Another share to make it in (the things are then only read).
    #[serde(default)]
    to_share: Option<String>,
    /// Another folder to make it in (made if missing); beside the things by default.
    #[serde(default)]
    to_dir: Option<String>,
    #[serde(default)]
    level: crate::archives::Level,
    #[serde(default)]
    method: Option<crate::archives::Method>,
    /// A ZIP or a 7z locked with a password: how, and the password.
    #[serde(default)]
    encryption: Option<crate::archives::Encryption>,
    #[serde(default)]
    password: Option<String>,
    /// A 7z with a password: the names of the files are locked too.
    #[serde(default)]
    hide_names: bool,
}

/// A password typed in the explorer: 1 to 256 characters, no line breaks (it is given to the tools as a line).
fn check_password(p: &str) -> Result<(), ApiError> {
    if p.is_empty() || p.chars().count() > 256 || p.chars().any(char::is_control) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "a password of 1 to 256 characters, without line breaks",
        ));
    }
    Ok(())
}

/// The tools of the archives that are installed (the explorer offers what they can do).
#[derive(Serialize)]
struct ArchiveTools {
    archives: bool,
    sevenzip: bool,
}

async fn archive_tools(
    State(state): State<Shared>,
    who: Authed,
) -> Result<Json<ArchiveTools>, ApiError> {
    who.require(&state, "files.browse")?;
    Ok(Json(ArchiveTools {
        archives: crate::archives::available(),
        sevenzip: crate::archives::sevenzip().is_some(),
    }))
}

fn free_name(share: &Share, dir: &str, wanted: &str, ext: &str) -> String {
    let at = |n: &str| {
        if dir.is_empty() {
            n.to_owned()
        } else {
            format!("{dir}/{n}")
        }
    };
    let mut candidate = format!("{wanted}{ext}");
    let mut i = 2;
    while share.exists_at(&at(&candidate)) {
        candidate = format!("{wanted} ({i}){ext}");
        i += 1;
    }
    at(&candidate)
}

/// Makes an archive of things of a folder, beside them or in a folder chosen, as a task the person follows.
async fn compress(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(b): Json<CompressBody>,
) -> Result<Json<Started2>, ApiError> {
    who.require(&state, "files.browse")?;
    who.deny_visitor()?;
    blocking(move || {
        let to_name = b.to_share.clone().unwrap_or_else(|| name.clone());
        // the things are only read; where the archive goes must be writable
        let right = if to_name == name {
            Right::Write
        } else {
            Right::Read
        };
        let (share, _, _) = open_share(&state, &who.user, &name, right)?;
        let (dest, _, owner) = open_share(&state, &who.user, &to_name, Right::Write)?;
        let def = def_of(&state, &who.user, &name)
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such share"))?;
        let dest_def = def_of(&state, &who.user, &to_name)
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such share"))?;
        let settings = crate::archives::Settings {
            format: b.format,
            level: b.level,
            method: b.method,
            encryption: b.encryption,
            hide_names: b.hide_names,
        };
        crate::archives::options(settings)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        let password = match (&b.encryption, &b.password) {
            (None, None) => None,
            (Some(_), Some(p)) => {
                check_password(p)?;
                Some(p.clone())
            }
            (Some(_), None) => {
                return Err(ApiError::new(StatusCode::BAD_REQUEST, "type a password"));
            }
            (None, Some(_)) => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "a password needs a way to lock the archive",
                ));
            }
        };
        if b.names.is_empty() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "nothing to put in the archive",
            ));
        }
        let dir = b.dir.trim_matches('/').to_owned();
        let mut expected = 0u64;
        for n in &b.names {
            crate::files::check_name(n).map_err(file_error)?;
            let p = if dir.is_empty() {
                n.clone()
            } else {
                format!("{dir}/{n}")
            };
            if !share.exists_at(&p) {
                return Err(ApiError::new(
                    StatusCode::NOT_FOUND,
                    format!("{p}: nothing is there"),
                ));
            }
            expected += 1 + count_tree(&share, &p);
        }
        let stem = match &b.name {
            Some(n) if !n.trim().is_empty() => n.trim().to_owned(),
            _ if b.names.len() == 1 => crate::archives::stem_of(&b.names[0])
                .unwrap_or(&b.names[0])
                .to_owned(),
            _ => "Archive".to_owned(),
        };
        crate::files::check_name(&stem).map_err(file_error)?;
        let out_dir = b
            .to_dir
            .as_deref()
            .map_or_else(|| dir.clone(), |d| d.trim_matches('/').to_owned());
        if !out_dir.is_empty() {
            dest.make_dirs(&out_dir, owner).map_err(file_error)?;
        }
        let target = free_name(&dest, &out_dir, &stem, b.format.extension());
        let sevenzip = crate::archives::sevenzip();
        // refused now rather than in the task: a 7z with a password without 7-Zip
        crate::archives::create_job(
            settings,
            std::path::Path::new("/"),
            std::path::Path::new("/"),
            &[],
            sevenzip.as_deref(),
        )
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        let id = crate::uploads::Uploads::new_id()
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let temp = crate::uploads::temp_path(&target, &id);
        let ident = identity_of(&state, &who.user);
        too_many_running(&state, &who.user)?;
        let task = state
            .tasks
            .start_for(&format!("Archive {to_name}/{target}"), &who.user);
        task.set_cancellable();
        let task_id = task.id().0;
        let st = state.clone();
        let user = who.user.clone();
        let target2 = target.clone();
        std::thread::spawn(move || {
            let report = TaskReport(task);
            let result = crate::archives::create_job(
                settings,
                &crate::archives::real(&dest_def.path, &temp),
                &crate::archives::real(&def.path, &dir),
                &b.names,
                sevenzip.as_deref(),
            )
            .and_then(|job| {
                crate::archives::run(
                    &ident,
                    &job,
                    password.as_deref(),
                    None,
                    expected,
                    std::path::Path::new(&dest_def.path),
                    &report,
                )
                .map_err(|e| e.to_string())
            })
            .and_then(|()| {
                dest.move_to(&temp, &target2, false)
                    .map_err(|e| e.to_string())
            });
            dest.open_to_group(&target2);
            match result {
                Ok(()) => {
                    st.journal
                        .info("files", &format!("{user} made {to_name}/{target2}"));
                    report.0.succeed();
                }
                Err(e) => {
                    let _ = dest.delete(&temp);
                    report.0.fail(&e);
                }
            }
        });
        Ok(Json(Started2 {
            task: task_id,
            target,
        }))
    })
    .await
}

fn count_tree(share: &Share, path: &str) -> u64 {
    share.list(path).map_or(0, |list| {
        list.iter()
            .map(|e| {
                1 + if e.kind == "dir" {
                    count_tree(share, &format!("{path}/{}", e.name))
                } else {
                    0
                }
            })
            .sum()
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExtractBody {
    /// The archive.
    path: String,
    /// The folder it is opened into (made if missing).
    to: String,
    /// The share of that folder, when it is not the one of the archive.
    #[serde(default)]
    to_share: Option<String>,
    /// Replace the files already there (else they are kept, and the archive's are skipped).
    #[serde(default)]
    replace: bool,
    /// The password of an archive locked with one (asked by the explorer when the task says it needs it).
    #[serde(default)]
    password: Option<String>,
}

/// Takes what an archive holds out into a folder, as a task the person follows.
async fn extract(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(b): Json<ExtractBody>,
) -> Result<Json<Started2>, ApiError> {
    who.require(&state, "files.browse")?;
    who.deny_visitor()?;
    blocking(move || {
        let to_name = b.to_share.clone().unwrap_or_else(|| name.clone());
        // the archive is only read; the folder it is opened into must be writable
        let right = if to_name == name {
            Right::Write
        } else {
            Right::Read
        };
        let (share, _, _) = open_share(&state, &who.user, &name, right)?;
        let (dest, _, owner) = open_share(&state, &who.user, &to_name, Right::Write)?;
        let def = def_of(&state, &who.user, &name)
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such share"))?;
        let dest_def = def_of(&state, &who.user, &to_name)
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such share"))?;
        let leaf = b.path.trim_matches('/').rsplit('/').next().unwrap_or("");
        if crate::archives::stem_of(leaf).is_none() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("{leaf} is not an archive Feroxd can open"),
            ));
        }
        let size = share
            .open_file(&b.path)
            .map_err(file_error)?
            .metadata()
            .map_or(0, |m| m.len());
        let to = b.to.trim_matches('/').to_owned();
        if to.is_empty() && b.to_share.is_none() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "choose a folder to open the archive into",
            ));
        }
        if !to.is_empty() {
            dest.make_dirs(&to, owner).map_err(file_error)?;
        }
        if let Some(p) = &b.password {
            check_password(p)?;
        }
        let sevenzip = crate::archives::sevenzip();
        let ident = identity_of(&state, &who.user);
        too_many_running(&state, &who.user)?;
        let task = state
            .tasks
            .start_for(&format!("Extract {name}/{}", b.path), &who.user);
        task.set_cancellable();
        let task_id = task.id().0;
        let st = state.clone();
        let user = who.user.clone();
        let to2 = to.clone();
        std::thread::spawn(move || {
            let report = TaskReport(task);
            let archive = crate::archives::real(&def.path, &b.path);
            let canonical = std::fs::canonicalize(&archive).unwrap_or(archive.clone());
            let job = crate::archives::extract_job(
                &archive,
                &crate::archives::real(&dest_def.path, &to2),
                b.replace,
                sevenzip.as_deref(),
            );
            let password = b.password.as_deref().unwrap_or("");
            let by_bsdtar = job.tool == crate::archives::Tool::Bsdtar;
            let checked = if by_bsdtar {
                crate::archives::check_zip_password(&ident, &archive, password)
            } else {
                Ok(())
            };
            // no password: an empty one, so that a locked archive ends at once, saying it needs one
            let outcome = checked.and_then(|()| {
                crate::archives::run(
                    &ident,
                    &job,
                    Some(password),
                    Some((&canonical, size)),
                    0,
                    std::path::Path::new(&dest_def.path),
                    &report,
                )
            });
            match outcome {
                Ok(()) => {
                    dest.open_to_group(&to2);
                    st.journal.info(
                        "files",
                        &format!("{user} opened {name}/{} into {to_name}/{to2}", b.path),
                    );
                    report.0.succeed();
                }
                // bsdtar cannot open a 7z locked with a password at all
                Err(crate::archives::JobError::Password(_))
                    if by_bsdtar && crate::archives::is_7z(&archive) =>
                {
                    report.0.fail(
                        "this 7z is protected by a password: opening it needs the tool 7-Zip (Settings, Services)",
                    );
                }
                Err(e) => report.0.fail(&e.to_string()),
            }
        });
        Ok(Json(Started2 {
            task: task_id,
            target: to,
        }))
    })
    .await
}

// ---------------------------------------------------------------------------------------- search and sizes

#[derive(Deserialize)]
struct SearchQuery {
    #[serde(default)]
    path: String,
    q: String,
}

#[derive(Serialize)]
struct Found {
    /// Its folder in the share.
    dir: String,
    #[serde(flatten)]
    entry: crate::files::Entry,
}

#[derive(Serialize)]
struct SearchResult {
    entries: Vec<Found>,
    /// Stopped before the end (too many results, or too long).
    cut: bool,
}

const SEARCH_LIMIT: usize = 2000;

/// Things whose name matches, in a folder and all the folders under it (recycle bins left out), as many as
/// [`SEARCH_LIMIT`] within twenty seconds.
async fn search(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Query(q): Query<SearchQuery>,
) -> Result<Json<SearchResult>, ApiError> {
    who.require(&state, "files.browse")?;
    let looking = Looking::begin()?;
    blocking(move || {
        let _looking = looking;
        let (share, _, _) = open_share(&state, &who.user, &name, Right::Read)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut entries = Vec::new();
        let whole = share.walk(&q.path, deadline, &mut |dir, e| {
            if dir.is_empty() && e.name == crate::shares::RECYCLE_DIR {
                return true;
            }
            if crate::files::matches(&e.name, &q.q) {
                entries.push(Found {
                    dir: dir.trim_matches('/').to_owned(),
                    entry: e.clone(),
                });
            }
            entries.len() < SEARCH_LIMIT
        });
        Ok(Json(SearchResult {
            entries,
            cut: !whole,
        }))
    })
    .await
}

#[derive(Deserialize)]
struct SizeQuery {
    #[serde(default)]
    path: String,
    /// The names to count, as a JSON list (none: the folder itself).
    #[serde(default)]
    names: Option<String>,
}

#[derive(Serialize)]
struct SizeOf {
    files: u64,
    folders: u64,
    bytes: u64,
    /// Not everything was counted (too long).
    cut: bool,
}

/// How much things hold, folders counted with all they contain (within twenty seconds).
async fn size_of(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Query(q): Query<SizeQuery>,
) -> Result<Json<SizeOf>, ApiError> {
    who.require(&state, "files.browse")?;
    let names: Vec<String> = match &q.names {
        Some(text) => serde_json::from_str(text).map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "names must be a JSON list of names",
            )
        })?,
        None => Vec::new(),
    };
    let looking = Looking::begin()?;
    blocking(move || {
        let _looking = looking;
        let (share, _, _) = open_share(&state, &who.user, &name, Right::Read)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut out = SizeOf {
            files: 0,
            folders: 0,
            bytes: 0,
            cut: false,
        };
        let mut count = |_: &str, e: &crate::files::Entry| {
            if e.kind == "dir" {
                out.folders += 1;
            } else {
                out.files += 1;
                out.bytes += e.size;
            }
            true
        };
        let base = q.path.trim_matches('/').to_owned();
        let mut whole = true;
        if names.is_empty() {
            whole = share.walk(&base, deadline, &mut count);
        } else {
            let here = share.list(&base).map_err(file_error)?;
            for n in &names {
                crate::files::check_name(n).map_err(file_error)?;
                let Some(e) = here.iter().find(|e| &e.name == n) else {
                    continue;
                };
                count(&base, e);
                if e.kind == "dir" {
                    let inner = if base.is_empty() {
                        n.clone()
                    } else {
                        format!("{base}/{n}")
                    };
                    whole &= share.walk(&inner, deadline, &mut count);
                }
            }
        }
        out.cut = !whole;
        Ok(Json(out))
    })
    .await
}

pub(super) fn def_of(state: &Shared, user: &str, name: &str) -> Option<crate::shares::ShareDef> {
    shares_of_user(state, user)
        .into_iter()
        .find(|(s, _)| s.name.eq_ignore_ascii_case(name))
        .map(|(s, _)| s)
}

#[derive(Serialize)]
struct BinInfo {
    /// The share puts what is deleted in a recycle bin.
    enabled: bool,
    /// Where the bin of the person is in the share (to open it in the explorer).
    path: String,
    /// What is in it.
    files: u64,
    bytes: u64,
    /// Days things stay in it (0: until emptied).
    days: u32,
}

fn count_in(share: &Share, path: &str, out: &mut (u64, u64)) {
    for e in share.list(path).unwrap_or_default() {
        if e.kind == "dir" {
            count_in(share, &format!("{path}/{}", e.name), out);
        } else {
            out.0 += 1;
            out.1 += e.size;
        }
    }
}

/// The recycle bin of the person in a share: whether there is one, where, and what it holds.
async fn bin_info(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
) -> Result<Json<BinInfo>, ApiError> {
    who.require(&state, "files.browse")?;
    who.deny_visitor()?;
    blocking(move || {
        let (share, _, _) = open_share(&state, &who.user, &name, Right::Read)?;
        let enabled = def_of(&state, &who.user, &name).is_some_and(|d| d.recycle);
        let path = format!("{}/{}", crate::shares::RECYCLE_DIR, who.user);
        let mut counted = (0, 0);
        if share.exists_at(&path) {
            count_in(&share, &path, &mut counted);
        }
        let days = crate::config::Config::load(&state.config_path).map_or(7, |c| c.recycle_days);
        Ok(Json(BinInfo {
            enabled,
            path,
            files: counted.0,
            bytes: counted.1,
            days,
        }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreBody {
    paths: Vec<String>,
}

#[derive(Serialize)]
struct Restored {
    /// Where each thing went back (a free name when its place was taken).
    places: Vec<String>,
}

/// Puts things of the recycle bin of the person back where they were.
async fn restore(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(b): Json<RestoreBody>,
) -> Result<Json<Restored>, ApiError> {
    who.require(&state, "files.browse")?;
    who.deny_visitor()?;
    blocking(move || {
        let (share, _, owner) = open_share(&state, &who.user, &name, Right::Write)?;
        let mut places = Vec::new();
        for p in &b.paths {
            places.push(share.restore(p, &who.user, owner).map_err(file_error)?);
        }
        state.journal.info(
            "files",
            &format!(
                "{} put back {} item(s) of the recycle bin in {name}",
                who.user,
                places.len()
            ),
        );
        Ok(Json(Restored { places }))
    })
    .await
}

/// Empties the recycle bin of the person in a share.
async fn empty_bin(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "files.browse")?;
    who.deny_visitor()?;
    blocking(move || {
        let (share, _, _) = open_share(&state, &who.user, &name, Right::Write)?;
        let path = format!("{}/{}", crate::shares::RECYCLE_DIR, who.user);
        if share.exists_at(&path) {
            share.delete(&path).map_err(file_error)?;
        }
        state.journal.info(
            "files",
            &format!("{} emptied the recycle bin of {name}", who.user),
        );
        Ok(Json(Changed {
            ok: true,
            warning: None,
        }))
    })
    .await
}

/// Deletes what has been in the recycle bins of the shares for longer than `recycle_days`. Run now and then by the
/// service.
pub fn purge_bins(state: &super::AppState) {
    let days = crate::config::Config::load(&state.config_path).map_or(7, |c| c.recycle_days);
    if days == 0 {
        return;
    }
    let _ = purge_bins_older(&state.shares, &state.journal, days);
}

/// Deletes what has been in the recycle bins of the shares for longer than `days`. Gives the files and the bytes that
/// went, and what could not be done.
pub fn purge_bins_older(
    shares: &crate::shares::ShareFile,
    journal: &feroxd_core::journal::Journal,
    days: u32,
) -> (u64, u64, Vec<String>) {
    let (mut files_gone, mut bytes_gone, mut problems) = (0, 0, Vec::new());
    let before = now() - i64::from(days) * 86_400;
    for def in shares
        .all()
        .unwrap_or_default()
        .into_iter()
        .filter(|d| d.recycle && d.enabled)
    {
        let Ok(share) = Share::open(&def.path) else {
            continue;
        };
        match share.purge_bins(before) {
            Ok((0, _)) => {}
            Ok((files, bytes)) => {
                files_gone += files;
                bytes_gone += bytes;
                journal.info(
                    "files",
                    &format!("recycle bin of {}: {files} file(s) older than {days} day(s) deleted ({bytes} bytes)", def.name),
                );
            }
            Err(e) => {
                let problem = format!("recycle bin of {}: {e}", def.name);
                journal.warn("files", &problem);
                problems.push(problem);
            }
        }
    }
    (files_gone, bytes_gone, problems)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasteBody {
    /// The share the things come from.
    from_share: String,
    /// Their paths in it.
    paths: Vec<String>,
    /// The folder they go to, in this share.
    to: String,
    /// Cut: they leave where they were.
    #[serde(default)]
    cut: bool,
    /// The paths whose namesake in the folder is replaced (a file), or merged with (a folder).
    #[serde(default)]
    replace: Vec<String>,
    /// The paths that take another name in the folder (to keep both), as path → new name.
    #[serde(default)]
    names: std::collections::BTreeMap<String, String>,
}

/// One thing to paste: where it is, where it goes, whether what is there is replaced.
struct Piece {
    from: String,
    to: String,
    replace: bool,
}

/// A paste that was checked and is ready to be done.
struct Paste {
    source: crate::files::Share,
    target: crate::files::Share,
    owner: crate::files::Owner,
    pieces: Vec<Piece>,
    /// The things are cut inside one share: they are renamed, nothing is copied.
    renames: bool,
    cut: bool,
}

impl Paste {
    fn run(&self, task: &feroxd_core::tasks::TaskHandle) -> Result<(), crate::files::FileError> {
        let mut total = 0;
        if !self.renames {
            for p in &self.pieces {
                total += self.source.bytes_of(&p.from)?;
            }
            task.progress(0);
        }
        let (mut done, mut shown) = (0_u64, 0_u64);
        for p in &self.pieces {
            if self.renames {
                match self.target.move_to(&p.from, &p.to, p.replace) {
                    // folders with other size limits: copied, then the original is deleted
                    Err(crate::files::FileError::Apart(_)) => {
                        self.source.copy_watched(
                            &p.from,
                            &self.target,
                            &p.to,
                            self.owner,
                            p.replace,
                            &mut |_| !task.cancel_asked(),
                        )?;
                        self.source.delete(&p.from)?;
                    }
                    other => other?,
                }
                continue;
            }
            self.source.copy_watched(
                &p.from,
                &self.target,
                &p.to,
                self.owner,
                p.replace,
                &mut |more| {
                    done += more;
                    let percent = (done * 100).checked_div(total).unwrap_or(0).min(99);
                    if percent != shown {
                        shown = percent;
                        task.progress(u8::try_from(percent).unwrap_or(99));
                    }
                    !task.cancel_asked()
                },
            )?;
            if self.cut {
                self.source.delete(&p.from)?;
            }
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct Pasted {
    ok: bool,
    /// The task that goes on, when it is not over yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    task: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
}

/// How long the answer of a paste waits for it to end before it hands over a task to follow.
pub(super) const PASTE_WAIT: std::time::Duration = std::time::Duration::from_millis(700);

/// Copies (or moves) things into a folder, from this share or another. Nothing is replaced unless asked for, path by
/// path (`replace`); a thing can take another name there (`names`). What takes long goes on as a task.
async fn paste(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(b): Json<PasteBody>,
) -> Result<Json<Pasted>, ApiError> {
    who.require(&state, "files.browse")?;
    who.deny_visitor()?;
    let (task, title, ended) = blocking(move || {
        let (target, _, owner) = open_share(&state, &who.user, &name, Right::Write)?;
        let same = b.from_share.eq_ignore_ascii_case(&name);
        let need = if b.cut { Right::Write } else { Right::Read };
        let (source, _, _) = open_share(&state, &who.user, &b.from_share, need)?;
        let to = b.to.trim_matches('/');
        let mut pieces = Vec::new();
        for p in &b.paths {
            let leaf = match b.names.get(p) {
                Some(n) => {
                    crate::files::check_name(n).map_err(file_error)?;
                    n.as_str()
                }
                None => p.trim_matches('/').rsplit('/').next().unwrap_or(p),
            };
            let dest = if to.is_empty() {
                leaf.to_owned()
            } else {
                format!("{to}/{leaf}")
            };
            // pasted where it already is: nothing to do (Windows makes a copy named "- Copy"; the interface asks)
            if same && dest.trim_matches('/') == p.trim_matches('/') {
                continue;
            }
            pieces.push(Piece {
                from: p.clone(),
                to: dest,
                replace: b.replace.contains(p),
            });
        }
        let place = if to.is_empty() {
            name.clone()
        } else {
            format!("{name}/{to}")
        };
        let first = pieces.first().map_or("", |p| {
            p.from.trim_matches('/').rsplit('/').next().unwrap_or("")
        });
        let more = match pieces.len() {
            0 | 1 => String::new(),
            n => format!(" +{}", n - 1),
        };
        let title = format!("{first}{more} → {place}");
        // the same thing is not written twice at once
        let keys: Vec<String> = pieces
            .iter()
            .map(|p| format!("{}/{}", name.to_lowercase(), p.to))
            .collect();
        {
            let mut busy = state
                .pasting
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(key) = keys.iter().find(|k| busy.contains(*k)) {
                let leaf = key.rsplit('/').next().unwrap_or(key);
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    format!("{leaf}: it is already being copied there"),
                ));
            }
            busy.extend(keys.iter().cloned());
        }
        let paste = Paste {
            source,
            target,
            owner,
            pieces,
            renames: same && b.cut,
            cut: b.cut,
        };
        too_many_running(&state, &who.user)?;
        let task = state.tasks.start_for(&title, &who.user);
        task.set_cancellable();
        let id = task.id().0;
        task.log(if b.cut { "move" } else { "copy" });
        let (say, ended) = tokio::sync::oneshot::channel();
        let state = state.clone();
        std::thread::spawn(move || {
            // the places are free again whatever happens, a panic included
            struct Free<'a>(&'a crate::api::AppState, Vec<String>);
            impl Drop for Free<'_> {
                fn drop(&mut self) {
                    let mut busy = self
                        .0
                        .pasting
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    for key in &self.1 {
                        busy.remove(key);
                    }
                }
            }
            let free = Free(&state, keys);
            let outcome = paste.run(&task);
            drop(free);
            match &outcome {
                Ok(()) => task.succeed(),
                Err(_) if task.cancel_asked() => task.stop("cancelled"),
                Err(e) => task.fail(&e.to_string()),
            }
            // nobody waits any more once the answer is gone
            let _ = say.send(outcome);
        });
        Ok((id, title, ended))
    })
    .await?;
    match tokio::time::timeout(PASTE_WAIT, ended).await {
        Ok(outcome) => {
            outcome
                .map_err(|_| {
                    ApiError::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "the copy was interrupted",
                    )
                })?
                .map_err(file_error)?;
            Ok(Json(Pasted {
                ok: true,
                task: None,
                title: None,
            }))
        }
        Err(_) => Ok(Json(Pasted {
            ok: true,
            task: Some(task),
            title: Some(title),
        })),
    }
}

#[cfg(test)]
mod range_tests {
    use super::*;

    fn r(text: &str, size: u64) -> Result<Option<(u64, u64)>, ()> {
        byte_range(
            Some(&HeaderValue::from_str(text).unwrap_or(HeaderValue::from_static(""))),
            size,
        )
    }

    #[test]
    fn the_part_of_a_file_a_range_asks_for() {
        assert_eq!(byte_range(None, 100), Ok(None));
        assert_eq!(r("bytes=0-9", 100), Ok(Some((0, 10))));
        assert_eq!(r("bytes=90-", 100), Ok(Some((90, 10))));
        assert_eq!(r("bytes=-5", 100), Ok(Some((95, 5))));
        assert_eq!(
            r("bytes=50-1000", 100),
            Ok(Some((50, 50))),
            "the end is cut to the file"
        );
        assert_eq!(r("bytes=-500", 100), Ok(Some((0, 100))));
        assert_eq!(r("bytes=100-", 100), Err(()), "starts after the end");
        assert_eq!(r("bytes=9-3", 100), Err(()));
        assert_eq!(
            r("bytes=0-0", 0),
            Err(()),
            "nothing to give in an empty file"
        );
        assert_eq!(
            r("bytes=0-1,5-6", 100),
            Ok(None),
            "several parts: the whole file"
        );
        assert_eq!(r("items=0-1", 100), Ok(None));
        assert_eq!(r("bytes=x-1", 100), Err(()));
        // past 4 GiB (the 32-bit NAS)
        assert_eq!(
            r("bytes=5000000000-", 6_000_000_000),
            Ok(Some((5_000_000_000, 1_000_000_000)))
        );
    }

    #[test]
    fn pages_from_a_share_are_never_shown_as_pages() {
        assert_eq!(shown_as("a.html"), Some(Shown::Text));
        assert_eq!(shown_as("logo.SVG"), Some(Shown::Text));
        assert_eq!(shown_as("x.js"), Some(Shown::Text));
        assert_eq!(shown_as("doc.pdf"), Some(Shown::Pdf));
        assert_eq!(shown_as("film.mp4"), Some(Shown::Media("video/mp4")));
        assert_eq!(shown_as("setup.exe"), None);
        assert_eq!(shown_as("noextension"), None);
    }
}
