//! The UPS (see `ups`).

use super::{ApiError, Authed, Changed, Shared, blocking};
use crate::ups::{self, ClientLogin, Found, Live, Settings};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

/// The routes of the UPS.
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/ups", get(status).put(configure).delete(forget))
        .route("/api/ups/detect", get(detect))
        .route("/api/ups/test", post(test))
}

fn refused(e: String) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, e)
}

#[derive(Serialize)]
struct View {
    installed: bool,
    settings: Option<Settings>,
    live: Option<Live>,
    /// Why its state is not known.
    problem: Option<String>,
}

async fn status(State(state): State<Shared>, who: Authed) -> Result<Json<View>, ApiError> {
    who.require(&state, "ups.view")?;
    blocking(move || {
        let runner = state.runner.as_ref();
        let settings = ups::settings(&state.nut_dir);
        let (live, problem) = match settings.as_ref().map(|s| state.ups.live(runner, &s.name)) {
            Some(Ok(l)) => (Some(l), None),
            Some(Err(e)) => (None, Some(e)),
            None => (None, None),
        };
        Ok(Json(View { installed: ups::installed(runner), settings, live, problem }))
    })
    .await
}

async fn detect(State(state): State<Shared>, who: Authed) -> Result<Json<Vec<Found>>, ApiError> {
    who.require(&state, "ups.manage")?;
    blocking(move || ups::detect(state.runner.as_ref()).map(Json).map_err(refused)).await
}

#[derive(Deserialize)]
struct Asked {
    /// Make another password for the other machines.
    #[serde(default)]
    new_client: bool,
}

#[derive(Serialize)]
struct Configured {
    ok: bool,
    /// The login of the other machines, when it was just made.
    client: Option<ClientLogin>,
}

async fn configure(
    State(state): State<Shared>,
    who: Authed,
    axum::extract::Query(asked): axum::extract::Query<Asked>,
    Json(settings): Json<Settings>,
) -> Result<Json<Configured>, ApiError> {
    who.require(&state, "ups.manage")?;
    blocking(move || {
        let client = ups::configure(state.runner.as_ref(), &state.nut_dir, &settings, asked.new_client);
        state.ups.reset();
        let client = client.map_err(refused)?;
        state.journal.info("ups", &format!("{} configured the UPS ({})", who.user, settings.driver));
        Ok(Json(Configured { ok: true, client }))
    })
    .await
}

async fn forget(State(state): State<Shared>, who: Authed) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "ups.manage")?;
    blocking(move || {
        ups::forget(state.runner.as_ref(), &state.nut_dir).map_err(refused)?;
        state.ups.reset();
        state.journal.warn("ups", &format!("{} removed the UPS: the NAS no longer turns itself off when the power fails", who.user));
        Ok(Json(Changed { ok: true, warning: None }))
    })
    .await
}

async fn test(State(state): State<Shared>, who: Authed) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "ups.manage")?;
    blocking(move || {
        ups::test_battery(&state.nut_dir, ups::SERVER).map_err(refused)?;
        state.journal.info("ups", &format!("{} started a test of the battery", who.user));
        Ok(Json(Changed { ok: true, warning: None }))
    })
    .await
}
