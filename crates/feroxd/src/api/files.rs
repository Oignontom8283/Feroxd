//! The file explorer of the interface: the shares open to the person logged in (`files.browse`), with no more rights
//! than `shares.toml` gives them. Files go out and come in as streams: a big file never sits in memory.

use super::{ApiError, Authed, Changed, Shared, blocking, shares_of_user};
use crate::files::{FileError, Owner, Share};
use crate::shares::Right;
use axum::Json;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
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
        .route(
            "/api/files/{share}/upload",
            put(upload).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/files/{share}/mkdir", post(mkdir))
        .route("/api/files/{share}/rename", post(rename))
        .route("/api/files/{share}/delete", post(delete))
        .route("/api/files/{share}/paste", post(paste))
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
    let share = Share::open(&def.path).map_err(file_error)?;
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
        let entries = share.list(&q.path).map_err(file_error)?;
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

/// The type of a file to show in the page: only images and plain text are shown, everything else is saved.
fn inline_type(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        _ => return None,
    })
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

/// A file, to save (or to show in the page: images; anything else is sent as plain bytes to read).
async fn raw(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Query(q): Query<PathQuery>,
) -> Result<Response, ApiError> {
    who.require(&state, "files.browse")?;
    let (file, size, file_name) = blocking(move || {
        let (share, _, _) = open_share(&state, &who.user, &name, Right::Read)?;
        let file = share.open_file(&q.path).map_err(file_error)?;
        let size = file.metadata().map_or(0, |m| m.len());
        let file_name = q.path.rsplit('/').next().unwrap_or("file").to_owned();
        Ok((file, size, file_name))
    })
    .await?;
    let shown = inline_type(&file_name);
    let mut response = stream(move |w| {
        let mut file = file;
        std::io::copy(&mut file, w).map(|_| ())
    })
    .into_response();
    let h = response.headers_mut();
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(shown.unwrap_or("application/octet-stream")),
    );
    // nothing sent from a share runs in the page: not even an image of the SVG kind, which can carry scripts
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; img-src 'self'; sandbox"),
    );
    let kind = if q.inline && shown.is_some() {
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
    let file_name = if names.len() == 1 {
        format!("{}.tar", names[0])
    } else {
        format!("{name}.tar")
    };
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
}

async fn delete(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(b): Json<DeleteBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "files.browse")?;
    blocking(move || {
        let (share, _, _) = open_share(&state, &who.user, &name, Right::Write)?;
        for p in &b.paths {
            share.delete(p).map_err(file_error)?;
        }
        state.journal.info(
            "files",
            &format!("{} deleted {} item(s) in {name}", who.user, b.paths.len()),
        );
        Ok(Json(Changed {
            ok: true,
            warning: None,
        }))
    })
    .await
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
}

/// Copies (or moves) things into a folder, from this share or another. Nothing is replaced.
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
            let leaf = p.trim_matches('/').rsplit('/').next().unwrap_or(p);
            let dest = if to.is_empty() {
                leaf.to_owned()
            } else {
                format!("{to}/{leaf}")
            };
            if same && b.cut {
                target.rename(p, &dest).map_err(file_error)?;
            } else {
                source
                    .copy_to(p, &target, &dest, owner)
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
