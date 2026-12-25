//! Keys for WebDAV (see `appkeys`) and for S3 (see `s3::keys`), the rsync key of an account (see `rsync`), and random
//! bytes for the password generator of the interface.

use super::{ApiError, Authed, Changed, Shared};
use crate::appkeys::AppKeys;
use crate::s3::keys::S3Keys;
use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get};
use serde::{Deserialize, Serialize};

/// The routes of the keys.
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/me/keys", get(list).post(make))
        .route("/api/me/keys/{id}", delete(revoke))
        .route(
            "/api/me/rsync-key",
            get(rsync_key).post(rsync_make).delete(rsync_revoke),
        )
        .route("/api/me/s3-keys", get(s3_list).post(s3_make))
        .route("/api/me/s3-keys/{id}", delete(s3_revoke))
        .route("/api/random", get(random))
}

#[derive(Serialize)]
struct KeyView {
    id: String,
    label: String,
    created: u64,
}

fn view(k: crate::appkeys::Key) -> KeyView {
    KeyView {
        id: k.id,
        label: k.label,
        created: k.created,
    }
}

async fn list(State(state): State<Shared>, who: Authed) -> Json<Vec<KeyView>> {
    Json(
        AppKeys::in_dir(&state.state_dir)
            .list(&who.user)
            .into_iter()
            .map(view)
            .collect(),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MakeBody {
    label: String,
}

#[derive(Serialize)]
struct Made {
    #[serde(flatten)]
    key: KeyView,
    /// The key itself: shown this once.
    secret: String,
}

async fn make(
    State(state): State<Shared>,
    who: Authed,
    Json(body): Json<MakeBody>,
) -> Result<Json<Made>, ApiError> {
    let (key, secret) = AppKeys::in_dir(&state.state_dir)
        .create(&who.user, &body.label, crate::auth::unix_now())
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    state.journal.info(
        "login",
        &format!("{} made the WebDAV key \"{}\"", who.user, key.label),
    );
    Ok(Json(Made {
        key: view(key),
        secret,
    }))
}

async fn revoke(
    State(state): State<Shared>,
    who: Authed,
    Path(id): Path<String>,
) -> Result<Json<Changed>, ApiError> {
    let found = AppKeys::in_dir(&state.state_dir)
        .revoke(&who.user, &id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if !found {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "no such key"));
    }
    // a connection that remembers the secret must ask again
    crate::webdav::remembered().forget_all();
    state
        .journal
        .info("login", &format!("{} took back a WebDAV key", who.user));
    Ok(Json(Changed {
        ok: true,
        warning: None,
    }))
}

#[derive(Serialize)]
struct RsyncKeyView {
    /// A share this account may open is served by rsync, and the daemon can work as this account.
    available: bool,
    /// When its key was made, if it has one.
    created: Option<u64>,
}

fn rsync_available(state: &super::AppState, user: &str) -> bool {
    let passwd = std::fs::read_to_string(&state.account_files.0).unwrap_or_default();
    crate::rsync::can_have_key(&passwd, user)
        && super::shares_of_user(state, user)
            .iter()
            .any(|(s, _)| s.served_by("rsync"))
}

async fn rsync_key(
    State(state): State<Shared>,
    who: Authed,
) -> Result<Json<RsyncKeyView>, ApiError> {
    who.deny_visitor()?;
    Ok(Json(RsyncKeyView {
        available: rsync_available(&state, &who.user),
        created: crate::rsync::Keys::beside(state.shares.path()).created(&who.user),
    }))
}

#[derive(Serialize)]
struct RsyncMade {
    /// The key itself: shown this once.
    secret: String,
}

async fn rsync_make(
    State(state): State<Shared>,
    who: Authed,
) -> Result<Json<RsyncMade>, ApiError> {
    who.deny_visitor()?;
    if !rsync_available(&state, &who.user) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "no share this account may open is served by rsync",
        ));
    }
    let secret = crate::rsync::Keys::beside(state.shares.path())
        .make(&who.user, crate::auth::unix_now())
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    state
        .journal
        .info("login", &format!("{} made an rsync key", who.user));
    Ok(Json(RsyncMade { secret }))
}

async fn rsync_revoke(
    State(state): State<Shared>,
    who: Authed,
) -> Result<Json<Changed>, ApiError> {
    who.deny_visitor()?;
    let found = crate::rsync::Keys::beside(state.shares.path())
        .revoke(&who.user)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if !found {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "no such key"));
    }
    state
        .journal
        .info("login", &format!("{} took back their rsync key", who.user));
    Ok(Json(Changed {
        ok: true,
        warning: None,
    }))
}

fn s3_view(k: crate::s3::keys::Key) -> KeyView {
    KeyView {
        id: k.id,
        label: k.label,
        created: k.created,
    }
}

async fn s3_list(State(state): State<Shared>, who: Authed) -> Json<Vec<KeyView>> {
    Json(
        S3Keys::in_dir(&state.state_dir)
            .list(&who.user)
            .into_iter()
            .map(s3_view)
            .collect(),
    )
}

/// An S3 key just made, with what a client asks for besides it.
#[derive(Serialize)]
struct S3Made {
    #[serde(flatten)]
    key: KeyView,
    /// The secret key: shown this once.
    secret: String,
    /// The port of the service (none: it is off).
    port: Option<u16>,
    /// It speaks HTTPS too.
    tls: bool,
    region: String,
}

async fn s3_make(
    State(state): State<Shared>,
    who: Authed,
    Json(body): Json<MakeBody>,
) -> Result<Json<S3Made>, ApiError> {
    let (key, secret) = S3Keys::in_dir(&state.state_dir)
        .create(&who.user, &body.label, crate::auth::unix_now())
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    state.journal.info(
        "login",
        &format!("{} made the S3 key {} \"{}\"", who.user, key.id, key.label),
    );
    Ok(Json(S3Made {
        key: s3_view(key),
        secret,
        port: state.settings.s3_port(),
        tls: crate::tls::slot().is_set(),
        region: state.settings.s3_region.clone(),
    }))
}

async fn s3_revoke(
    State(state): State<Shared>,
    who: Authed,
    Path(id): Path<String>,
) -> Result<Json<Changed>, ApiError> {
    let found = S3Keys::in_dir(&state.state_dir)
        .revoke(&who.user, &id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if !found {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "no such key"));
    }
    state
        .journal
        .info("login", &format!("{} took back the S3 key {id}", who.user));
    Ok(Json(Changed {
        ok: true,
        warning: None,
    }))
}

#[derive(Deserialize)]
struct RandomQuery {
    /// How many bytes (1 to 512).
    bytes: usize,
}

#[derive(Serialize)]
struct Random {
    /// The bytes, in hexadecimal.
    hex: String,
}

/// Random bytes for the generator of passwords: the browser mixes them with its own.
async fn random(
    _who: Authed,
    Query(q): Query<RandomQuery>,
) -> Result<Json<Random>, ApiError> {
    if !(1..=512).contains(&q.bytes) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "ask for 1 to 512 bytes",
        ));
    }
    let mut raw = vec![0_u8; q.bytes];
    crate::random::fill(&mut raw).map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(Random {
        hex: raw.iter().map(|b| format!("{b:02x}")).collect(),
    }))
}
