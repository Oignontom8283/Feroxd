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
        .route("/api/files/{share}/archive", get(archive))
        .route("/api/files/{share}/thumb", get(thumb))
        .route(
            "/api/files/{share}/upload",
            put(upload).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/files/{share}/uploads", post(upload_start))
        .route(
            "/api/files/{share}/uploads/{id}",
            get(upload_status)
                .put(upload_part)
                .delete(upload_cancel)
                .layer(DefaultBodyLimit::max(
                    usize::try_from(2 * crate::uploads::PART).unwrap_or(usize::MAX),
                )),
        )
        .route(
            "/api/files/{share}/uploads/{id}/finish",
            post(upload_finish),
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

fn file_error(e: FileError) -> ApiError {
    match e {
        FileError::Invalid(m) => ApiError::new(StatusCode::BAD_REQUEST, m),
        FileError::NotFound(m) => ApiError::new(StatusCode::NOT_FOUND, m),
        FileError::Exists(m) => ApiError::new(StatusCode::CONFLICT, m),
        FileError::Failed(m) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, m),
    }
}

/// The share `name` as the person may use it, opened, with their right and the account files are given to.
fn open_share(
    state: &Shared,
    user: &str,
    name: &str,
    need: Right,
) -> Result<(Share, Right, Owner), ApiError> {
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
struct ChannelBody {
    rx: tokio::sync::mpsc::Receiver<Result<Bytes, std::io::Error>>,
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
struct ChannelWriter {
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
fn stream(work: impl FnOnce(&mut ChannelWriter) -> std::io::Result<()> + Send + 'static) -> Body {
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
fn byte_range(value: Option<&HeaderValue>, size: u64) -> Result<Option<(u64, u64)>, ()> {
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

fn disposition(kind: &str, name: &str) -> HeaderValue {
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
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    use std::io::{Read, Seek, SeekFrom};
    who.require(&state, "files.browse")?;
    let (file, size, file_name) = blocking(move || {
        let (share, _, _) = open_share(&state, &who.user, &name, Right::Read)?;
        let file = share.open_file(&q.path).map_err(file_error)?;
        let size = file.metadata().map_or(0, |m| m.len());
        let file_name = q.path.rsplit('/').next().unwrap_or("file").to_owned();
        Ok((file, size, file_name))
    })
    .await?;
    let range = match byte_range(headers.get(header::RANGE), size) {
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
    let shown = if q.inline { shown_as(&file_name) } else { None };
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
    h.insert(header::CONTENT_DISPOSITION, disposition(kind, &file_name));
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

fn add_tree<W: Write>(
    share: &Share,
    tar: &mut crate::tar::TarWriter<W>,
    path: &str,
    inside: &str,
) -> std::io::Result<()> {
    let err = |e: FileError| std::io::Error::other(e.to_string());
    let parent = path.rsplit_once('/').map_or("", |(p, _)| p);
    let entry = share
        .list(parent)
        .map_err(err)?
        .into_iter()
        .find(|e| e.name == path.rsplit('/').next().unwrap_or(path));
    let Some(entry) = entry else { return Ok(()) };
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
) -> Result<Response, ApiError> {
    who.require(&state, "files.browse")?;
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

/// A file sent by the browser, written as it comes (the body is not kept in memory).
async fn upload(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Query(q): Query<PathQuery>,
    body: Body,
) -> Result<Json<Changed>, ApiError> {
    use http_body_util::BodyExt;
    who.require(&state, "files.browse")?;
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Bytes>(4);
    let st = state.clone();
    let user = who.user.clone();
    let path = q.path.clone();
    let writer = tokio::task::spawn_blocking(move || -> Result<u64, ApiError> {
        let (share, _, owner) = open_share(&st, &user, &name, Right::Write)?;
        let mut file = share
            .create_file(&path, q.replace, owner)
            .map_err(file_error)?;
        let mut written = 0u64;
        while let Some(chunk) = rx.blocking_recv() {
            file.write_all(&chunk).map_err(|e| {
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{path}: {e}"))
            })?;
            written += chunk.len() as u64;
        }
        file.sync_all().map_err(|e| {
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{path}: {e}"))
        })?;
        Ok(written)
    });
    let mut body = body;
    let mut broken = None;
    while let Some(frame) = body.frame().await {
        match frame {
            Ok(frame) => {
                if let Ok(data) = frame.into_data() {
                    if tx.send(data).await.is_err() {
                        break;
                    }
                }
            }
            Err(e) => {
                broken = Some(e.to_string());
                break;
            }
        }
    }
    drop(tx);
    let written = writer.await.map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the upload was interrupted",
        )
    })??;
    if let Some(e) = broken {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("the upload was cut ({e}); {written} bytes were written"),
        ));
    }
    state.journal.info(
        "files",
        &format!("{} sent {} ({written} bytes)", who.user, q.path),
    );
    Ok(Json(Changed {
        ok: true,
        warning: None,
    }))
}

// ------------------------------------------------------------------------------------------ uploads in parts

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartBody {
    path: String,
    size: u64,
    #[serde(default)]
    modified: Option<i64>,
    #[serde(default)]
    replace: bool,
}

#[derive(Serialize)]
struct Started {
    id: String,
    /// How big each part should be.
    part: u64,
}

#[derive(Serialize)]
struct Received {
    received: u64,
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

/// Begins an upload in parts: checks the right, the name, that nothing is in the way (unless it is to be replaced)
/// and that the file fits, then makes the hidden file it is written into.
async fn upload_start(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(b): Json<StartBody>,
) -> Result<Json<Started>, ApiError> {
    who.require(&state, "files.browse")?;
    blocking(move || {
        let (share, _, owner) = open_share(&state, &who.user, &name, Right::Write)?;
        let leaf = b.path.trim_matches('/').rsplit('/').next().unwrap_or("");
        crate::files::check_name(leaf).map_err(file_error)?;
        if !b.replace && share.exists_at(&b.path) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                format!("{}: something with this name is already there", b.path),
            ));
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
        let id = crate::uploads::Uploads::new_id()
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let temp = crate::uploads::temp_path(&b.path, &id);
        share.create_file(&temp, false, owner).map_err(file_error)?;
        let session = crate::uploads::Session {
            id: id.clone(),
            user: who.user.clone(),
            share: name,
            path: b.path.trim_matches('/').to_owned(),
            temp,
            size: b.size,
            modified: b.modified,
            replace: b.replace,
            touched: now(),
        };
        crate::uploads::Uploads::new(&state.state_dir)
            .save(&session)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        Ok(Json(Started {
            id,
            part: crate::uploads::PART,
        }))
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

/// How much of an upload arrived (to go on after a cut).
async fn upload_status(
    State(state): State<Shared>,
    who: Authed,
    Path((name, id)): Path<(String, String)>,
) -> Result<Json<Received>, ApiError> {
    who.require(&state, "files.browse")?;
    blocking(move || {
        let (s, share) = session_of(&state, &who.user, &name, &id)?;
        let file = share.open_write(&s.temp).map_err(file_error)?;
        Ok(Json(Received {
            received: file.metadata().map_or(0, |m| m.len()),
        }))
    })
    .await
}

#[derive(Deserialize)]
struct OffsetQuery {
    offset: u64,
}

/// A part of an upload, written at `offset` (a part sent again after a cut replaces what had arrived of it).
async fn upload_part(
    State(state): State<Shared>,
    who: Authed,
    Path((name, id)): Path<(String, String)>,
    Query(q): Query<OffsetQuery>,
    body: Body,
) -> Result<Json<Received>, ApiError> {
    use http_body_util::BodyExt;
    use std::io::{Seek, SeekFrom};
    who.require(&state, "files.browse")?;
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Bytes>(4);
    let st = state.clone();
    let user = who.user.clone();
    let writer = tokio::task::spawn_blocking(move || -> Result<u64, ApiError> {
        let (mut s, share) = session_of(&st, &user, &name, &id)?;
        let mut file = share.open_write(&s.temp).map_err(file_error)?;
        let have = file.metadata().map_or(0, |m| m.len());
        if q.offset > have {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                format!("only {have} bytes arrived: send from there"),
            ));
        }
        let fail =
            |e: std::io::Error| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        file.set_len(q.offset).map_err(fail)?;
        file.seek(SeekFrom::Start(q.offset)).map_err(fail)?;
        let mut at = q.offset;
        while let Some(chunk) = rx.blocking_recv() {
            at += chunk.len() as u64;
            if at > s.size {
                let _ = file.set_len(q.offset);
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "more bytes than the size announced",
                ));
            }
            file.write_all(&chunk).map_err(fail)?;
        }
        file.sync_data().map_err(fail)?;
        s.touched = now();
        let _ = crate::uploads::Uploads::new(&st.state_dir).save(&s);
        Ok(at)
    });
    let mut body = body;
    while let Some(frame) = body.frame().await {
        match frame {
            Ok(frame) => {
                if let Ok(data) = frame.into_data()
                    && tx.send(data).await.is_err()
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    drop(tx);
    let received = writer.await.map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the part was interrupted",
        )
    })??;
    Ok(Json(Received { received }))
}

/// The whole file arrived: it takes its date and its name.
async fn upload_finish(
    State(state): State<Shared>,
    who: Authed,
    Path((name, id)): Path<(String, String)>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "files.browse")?;
    blocking(move || {
        let (s, share) = session_of(&state, &who.user, &name, &id)?;
        let file = share.open_write(&s.temp).map_err(file_error)?;
        let have = file.metadata().map_or(0, |m| m.len());
        if have != s.size {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                format!("{have} of {} bytes arrived", s.size),
            ));
        }
        if let Some(when) = s.modified {
            let _ = crate::files::set_modified(&file, when);
        }
        drop(file);
        share
            .move_to(&s.temp, &s.path, s.replace)
            .map_err(file_error)?;
        crate::uploads::Uploads::new(&state.state_dir).forget(&id);
        state.journal.info(
            "files",
            &format!(
                "{} sent {}/{} ({} bytes)",
                who.user, s.share, s.path, s.size
            ),
        );
        Ok(Json(Changed {
            ok: true,
            warning: None,
        }))
    })
    .await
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

/// Gives up the uploads nobody touched for a day (their hidden files are deleted). Run now and then by the service.
pub fn sweep_uploads(state: &super::AppState) {
    let uploads = crate::uploads::Uploads::new(&state.state_dir);
    for s in uploads.abandoned(now()) {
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
        uploads.forget(&s.id);
        state.journal.info(
            "files",
            &format!(
                "the upload of {}/{} by {} was given up after a day",
                s.share, s.path, s.user
            ),
        );
    }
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

/// Who the work runs as: the account of the person (the administrator of Feroxd is no account: the service itself).
fn identity_of(state: &Shared, user: &str) -> crate::archives::Identity {
    let passwd = std::fs::read_to_string(&state.account_files.0).unwrap_or_default();
    crate::archives::Identity {
        uid: crate::files::uid_of(&passwd, user),
        gid: crate::files::gid_of(&passwd, user),
    }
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
        let task = state
            .tasks
            .start_for(&format!("Archive {to_name}/{target}"), &who.user);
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
        let task = state
            .tasks
            .start_for(&format!("Extract {name}/{}", b.path), &who.user);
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
    blocking(move || {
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
    blocking(move || {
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

fn def_of(state: &Shared, user: &str, name: &str) -> Option<crate::shares::ShareDef> {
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
    let before = now() - i64::from(days) * 86_400;
    for def in state
        .shares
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
            Ok((files, bytes)) => state.journal.info(
                "files",
                &format!("recycle bin of {}: {files} file(s) older than {days} day(s) deleted ({bytes} bytes)", def.name),
            ),
            Err(e) => state.journal.warn("files", &format!("recycle bin of {}: {e}", def.name)),
        }
    }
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

/// Copies (or moves) things into a folder, from this share or another. Nothing is replaced unless asked for, path by
/// path (`replace`); a thing can take another name there (`names`).
async fn paste(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(b): Json<PasteBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "files.browse")?;
    blocking(move || {
        let (target, _, owner) = open_share(&state, &who.user, &name, Right::Write)?;
        let same = b.from_share.eq_ignore_ascii_case(&name);
        let need = if b.cut { Right::Write } else { Right::Read };
        let (source, _, _) = open_share(&state, &who.user, &b.from_share, need)?;
        let to = b.to.trim_matches('/');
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
            let replace = b.replace.contains(p);
            if same && dest.trim_matches('/') == p.trim_matches('/') {
                // pasted where it already is: nothing to do (Windows makes a copy named "- Copy"; the interface asks)
                continue;
            }
            if same && b.cut {
                target.move_to(p, &dest, replace).map_err(file_error)?;
            } else {
                source
                    .copy_replacing(p, &target, &dest, owner, replace)
                    .map_err(file_error)?;
                if b.cut {
                    source.delete(p).map_err(file_error)?;
                }
            }
        }
        Ok(Json(Changed {
            ok: true,
            warning: None,
        }))
    })
    .await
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
