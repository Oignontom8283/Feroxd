//! Keys for WebDAV (see `appkeys`), and random bytes for the password generator of the interface.

use super::{ApiError, Authed, Changed, Shared};
use crate::appkeys::AppKeys;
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
