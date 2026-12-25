//! The clock (see `timesync`).

use super::{ApiError, Authed, Changed, Shared, blocking};
use crate::timesync::{Change, Clock, Status, zones};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};

/// The routes of the clock.
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/time", get(status).put(change))
        .route("/api/time/zones", get(list_zones))
}

fn clock(state: &Shared) -> Clock<'_> {
    Clock { runner: state.runner.as_ref(), files: &state.time_files }
}

async fn status(State(state): State<Shared>, who: Authed) -> Result<Json<Status>, ApiError> {
    who.require(&state, "time.view")?;
    blocking(move || Ok(Json(clock(&state).status(crate::lan::local(state.source.as_ref()))))).await
}

async fn list_zones(State(state): State<Shared>, who: Authed) -> Result<Json<Vec<String>>, ApiError> {
    who.require(&state, "time.view")?;
    blocking(move || Ok(Json(zones(&state.time_files)))).await
}

async fn change(State(state): State<Shared>, who: Authed, Json(body): Json<Change>) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "time.manage")?;
    blocking(move || {
        clock(&state).change(&body).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        state.journal.info("time", &format!("{} changed the settings of the clock", who.user));
        Ok(Json(Changed { ok: true, warning: None }))
    })
    .await
}
