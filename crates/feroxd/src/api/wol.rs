//! Wake-on-LAN of this machine (see `crate::wol`).

use super::{ApiError, Authed, Changed, Shared, blocking};
use crate::wol::{Status, Wol};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};

pub fn routes() -> Router<Shared> {
    Router::new().route("/api/wol", get(status).put(change))
}

async fn status(State(state): State<Shared>, who: Authed) -> Result<Json<Status>, ApiError> {
    who.require(&state, "settings.view")?;
    blocking(move || Ok(Json(Wol::standard(state.runner.as_ref()).status()))).await
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    card: String,
    enabled: bool,
}

async fn change(State(state): State<Shared>, who: Authed, Json(body): Json<Change>) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "settings.manage")?;
    blocking(move || {
        Wol::standard(state.runner.as_ref()).set(&body.card, body.enabled).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        state.journal.info("power", &format!("{} turned Wake-on-LAN {} for {}", who.user, if body.enabled { "on" } else { "off" }, body.card));
        Ok(Json(Changed { ok: true, warning: None }))
    })
    .await
}
