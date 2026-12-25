//! Links to share a file or a folder with people who have no account (see `sharelinks`): the management of the links
//! by the accounts that made them, and the public part that whoever holds an address uses.

use super::files::{file_error, file_response, open_share, receive_body};
use super::{ApiError, Authed, Changed, Client, Shared, blocking};
use crate::files::Share;
use crate::shares::Right;
use crate::sharelinks::{Link, Mode, Refused, State as LinkState, Stats, Store, View as Shown, is_token};
use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use serde::{Deserialize, Serialize};

/// Most a file sent through a link may weigh.
const UPLOAD_MAX: u64 = 4 * 1024 * 1024 * 1024;

/// The routes of the links.
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/share-links", get(list).post(create))
        .route("/api/share-links/{token}", put(change).delete(remove))
        .route("/api/public/{token}", get(info))
        .route("/api/public/{token}/raw", get(download))
        .route(
            "/api/public/{token}/upload",
            put(upload).layer(axum::extract::DefaultBodyLimit::disable()),
        )
}

fn now() -> i64 {
    feroxd_core::time::now()
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message.into())
}

// --------------------------------------------------------------------------------------------------- management

#[derive(Serialize)]
struct View {
    #[serde(flatten)]
    link: Link,
    stats: Stats,
    state: LinkState,
}

#[derive(Deserialize)]
struct ListQuery {
    /// Every account's links (for who manages links).
    #[serde(default)]
    all: bool,
}

async fn list(
    State(state): State<Shared>,
    who: Authed,
    Query(q): Query<ListQuery>,
) -> Result<Json<Vec<View>>, ApiError> {
    who.require(&state, if q.all { "links.manage" } else { "links.use" })?;
    blocking(move || {
        let store = Store::in_dir(&state.state_dir);
        Ok(Json(
            store
                .list()
                .into_iter()
                .filter(|l| q.all || l.owner == who.user)
                .map(|link| {
                    let stats = store.stats(&link.token);
                    let state = link.state(&stats, now());
                    View { link, stats, state }
                })
                .collect(),
        ))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateBody {
    share: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    label: String,
    mode: Mode,
    #[serde(default)]
    expires: i64,
    #[serde(default)]
    max_downloads: u64,
    #[serde(default)]
    per_address: u64,
    #[serde(default = "simple")]
    view: Shown,
}

fn simple() -> Shown {
    Shown::Simple
}

async fn create(
    State(state): State<Shared>,
    who: Authed,
    Json(body): Json<CreateBody>,
) -> Result<Json<Link>, ApiError> {
    who.require(&state, "links.use")?;
    blocking(move || {
        let need = if body.mode.uploads() { Right::Write } else { Right::Read };
        let (share, _, _) = open_share(&state, &who.user, &body.share, need)?;
        let entry = share.entry(&body.path).map_err(file_error)?;
        if !matches!(entry.kind, "dir" | "file") {
            return Err(bad("only a file or a folder can be shared"));
        }
        if entry.kind == "file" && body.mode != Mode::Read {
            return Err(bad("a file can only be shared to be downloaded"));
        }
        if body.expires != 0 && body.expires <= now() {
            return Err(bad("the end date is already past"));
        }
        let real = state
            .shares
            .all()
            .unwrap_or_default()
            .into_iter()
            .find(|s| s.name.eq_ignore_ascii_case(&body.share))
            .map_or(body.share.clone(), |s| s.name);
        let link = Link {
            token: String::new(),
            owner: who.user.clone(),
            share: real,
            path: body.path.trim_matches('/').to_owned(),
            label: body.label.trim().to_owned(),
            mode: body.mode,
            created: now(),
            expires: body.expires,
            max_downloads: body.max_downloads,
            per_address: body.per_address,
            enabled: true,
            view: body.view,
        };
        let made = Store::in_dir(&state.state_dir).create(&link).map_err(bad)?;
        state.journal.info(
            "links",
            &format!("{} made a link to {}/{}", who.user, made.share, made.path),
        );
        Ok(Json(made))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeBody {
    label: Option<String>,
    expires: Option<i64>,
    max_downloads: Option<u64>,
    per_address: Option<u64>,
    enabled: Option<bool>,
}

/// The link of `token` if it is the person's (or they manage every link).
fn own(state: &Shared, who: &Authed, token: &str) -> Result<Link, ApiError> {
    let link = Store::in_dir(&state.state_dir)
        .get(token)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such link"))?;
    if link.owner == who.user || who.require(state, "links.manage").is_ok() {
        Ok(link)
    } else {
        Err(ApiError::new(StatusCode::NOT_FOUND, "no such link"))
    }
}

async fn change(
    State(state): State<Shared>,
    who: Authed,
    Path(token): Path<String>,
    Json(body): Json<ChangeBody>,
) -> Result<Json<Link>, ApiError> {
    who.require(&state, "links.use")?;
    blocking(move || {
        own(&state, &who, &token)?;
        let done = Store::in_dir(&state.state_dir)
            .change(&token, |l| {
                if let Some(v) = body.label {
                    l.label = v.trim().to_owned();
                }
                if let Some(v) = body.expires {
                    l.expires = v;
                }
                if let Some(v) = body.max_downloads {
                    l.max_downloads = v;
                }
                if let Some(v) = body.per_address {
                    l.per_address = v;
                }
                if let Some(v) = body.enabled {
                    l.enabled = v;
                }
            })
            .map_err(bad)?;
        Ok(Json(done))
    })
    .await
}

async fn remove(
    State(state): State<Shared>,
    who: Authed,
    Path(token): Path<String>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "links.use")?;
    blocking(move || {
        let link = own(&state, &who, &token)?;
        Store::in_dir(&state.state_dir).remove(&token).map_err(bad)?;
        state.journal.info(
            "links",
            &format!("{} removed the link to {}/{}", who.user, link.share, link.path),
        );
        Ok(Json(Changed { ok: true, warning: None }))
    })
    .await
}

// ------------------------------------------------------------------------------------------------------ public

/// The words of a refusal. A link that does not exist and one that is not allowed look the same from outside.
fn gone(message: &str) -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, message.to_owned())
}

/// The link of an address, if it works now, and the folder it leads to opened with the rights of its owner.
fn open_link(state: &Shared, token: &str, need_read: bool, need_upload: bool) -> Result<(Link, Share, crate::files::Owner), ApiError> {
    if !is_token(token) {
        return Err(gone("this link does not exist"));
    }
    let store = Store::in_dir(&state.state_dir);
    let link = store.get(token).ok_or_else(|| gone("this link does not exist"))?;
    let stats = store.stats(token);
    match link.state(&stats, now()) {
        LinkState::Active => {}
        LinkState::Used => return Err(ApiError::new(StatusCode::GONE, "this link has no download left")),
        LinkState::Off | LinkState::Expired => return Err(ApiError::new(StatusCode::GONE, "this link has ended")),
    }
    if (need_read && !link.mode.reads()) || (need_upload && !link.mode.uploads()) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "this link does not allow that"));
    }
    // it uses what its owner may do now: if they lost the share, or the right to make links, it stops working
    if !crate::permissions::allows(&state.permissions_of(&link.owner), "links.use") {
        return Err(ApiError::new(StatusCode::GONE, "this link has ended"));
    }
    let need = if need_upload { Right::Write } else { Right::Read };
    let (share, _, owner) = open_share(state, &link.owner, &link.share, need)
        .map_err(|_| ApiError::new(StatusCode::GONE, "this link has ended"))?;
    Ok((link, share, owner))
}

/// A path inside what the link leads to.
fn inside(link: &Link, extra: &str) -> Result<String, ApiError> {
    crate::files::split(extra).map_err(file_error)?;
    let parts: Vec<&str> = [link.path.as_str(), extra.trim_matches('/')]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect();
    Ok(parts.join("/"))
}

fn private(mut response: Response) -> Response {
    let h = response.headers_mut();
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert("x-robots-tag", HeaderValue::from_static("noindex, nofollow"));
    response
}

#[derive(Deserialize)]
struct PathQuery {
    #[serde(default)]
    path: String,
}

#[derive(Serialize)]
struct Info {
    label: String,
    /// `file`, `folder`, or `dropbox` (a folder one can only send files to).
    kind: &'static str,
    mode: Mode,
    view: Shown,
    /// The name of the file, or of the folder.
    name: String,
    /// The path shown, relative to the link.
    path: String,
    size: u64,
    entries: Vec<crate::files::Entry>,
    expires: i64,
    /// Downloads left, if they are limited.
    remaining: Option<u64>,
}

async fn info(
    State(state): State<Shared>,
    Path(token): Path<String>,
    Query(q): Query<PathQuery>,
) -> Result<Response, ApiError> {
    blocking(move || {
        let (link, share, _) = open_link(&state, &token, false, false)?;
        let stats = Store::in_dir(&state.state_dir).stats(&token);
        let full = inside(&link, &q.path)?;
        let entry = share.entry(&full).map_err(file_error)?;
        let name = if link.path.is_empty() { link.label.clone() } else { link.path.rsplit('/').next().unwrap_or("").to_owned() };
        let (kind, entries) = match entry.kind {
            "file" => ("file", Vec::new()),
            "dir" if link.mode.reads() => {
                let mut entries = share.list(&full).map_err(file_error)?;
                entries.retain(|e| matches!(e.kind, "dir" | "file") && e.name != crate::shares::RECYCLE_DIR);
                ("folder", entries)
            }
            "dir" => ("dropbox", Vec::new()),
            _ => return Err(gone("this link does not exist")),
        };
        Ok(private(
            Json(Info {
                label: link.label.clone(),
                kind,
                mode: link.mode,
                view: link.view,
                name,
                path: q.path.trim_matches('/').to_owned(),
                size: entry.size,
                entries,
                expires: link.expires,
                remaining: (link.max_downloads != 0).then(|| link.max_downloads.saturating_sub(stats.downloads)),
            })
            .into_response(),
        ))
    })
    .await
}

fn refused(r: Refused) -> ApiError {
    match r {
        Refused::NoSuchLink => gone("this link does not exist"),
        Refused::Ended => ApiError::new(StatusCode::GONE, "this link has ended"),
        Refused::Used => ApiError::new(StatusCode::GONE, "this link has no download left"),
        Refused::AddressUsed => ApiError::new(StatusCode::TOO_MANY_REQUESTS, "you already downloaded this as many times as allowed"),
    }
}

async fn download(
    State(state): State<Shared>,
    Client(address): Client,
    Path(token): Path<String>,
    Query(q): Query<PathQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let range = headers.get(header::RANGE).cloned();
    // only the start of a file is counted: the rest of a resumed download is the same download
    let counts = range
        .as_ref()
        .and_then(|v| v.to_str().ok())
        .is_none_or(|v| v.trim().starts_with("bytes=0-"));
    let (file, size, name) = blocking(move || {
        let (link, share, _) = open_link(&state, &token, true, false)?;
        let full = inside(&link, &q.path)?;
        let file = share.open_file(&full).map_err(file_error)?;
        let size = file.metadata().map_or(0, |m| m.len());
        if counts {
            Store::in_dir(&state.state_dir)
                .take_download(&token, address, now())
                .map_err(refused)?;
            state.journal.info("links", &format!("{address} downloaded {}/{full}", link.share));
        }
        let name = full.rsplit('/').next().unwrap_or("file").to_owned();
        Ok((file, size, name))
    })
    .await?;
    // never shown in a page of the interface: always saved
    Ok(private(file_response(file, size, &name, range.as_ref(), false)?))
}

#[derive(Deserialize)]
struct UploadQuery {
    #[serde(default)]
    path: String,
    name: String,
}

async fn upload(
    State(state): State<Shared>,
    Client(address): Client,
    Path(token): Path<String>,
    Query(q): Query<UploadQuery>,
    body: Body,
) -> Result<Response, ApiError> {
    let st = state.clone();
    let (target, file) = blocking(move || {
        let (link, share, owner) = open_link(&st, &token, false, true)?;
        crate::files::check_name(&q.name).map_err(file_error)?;
        let folder = inside(&link, &q.path)?;
        let target = [folder.as_str(), q.name.as_str()].iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join("/");
        // nothing already there is ever replaced
        let file = share.create_file(&target, false, owner).map_err(file_error)?;
        Ok((format!("{}\0{target}\0{token}", link.share), file))
    })
    .await?;
    let (share_name, rest) = target.split_once('\0').unwrap_or(("", ""));
    let (path, token) = rest.split_once('\0').unwrap_or(("", ""));
    let (share_name, path, token) = (share_name.to_owned(), path.to_owned(), token.to_owned());
    match receive_body(file, body, &path, UPLOAD_MAX).await {
        Ok(bytes) => {
            Store::in_dir(&state.state_dir).count_upload(&token);
            state.journal.info("links", &format!("{address} sent {share_name}/{path} ({bytes} bytes)"));
            Ok(private(Json(Changed { ok: true, warning: None }).into_response()))
        }
        Err(e) => {
            // what came in part is not kept
            if let Ok((_, share, _)) = open_link(&state, &token, false, true) {
                let _ = share.delete(&path);
            }
            Err(e)
        }
    }
}
