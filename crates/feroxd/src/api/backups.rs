//! Scheduled backups (see `backup`).

use super::{ApiError, Authed, Changed, Shared, blocking};
use crate::backup::{Job, Store};
use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};

/// The routes of the backups.
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/backups", get(list).post(save))
        .route("/api/backups/{name}", axum::routing::delete(remove))
        .route("/api/backups/{name}/run", post(run))
        .route("/api/backups/{name}/snapshots", get(snapshots))
}

#[derive(Serialize)]
struct View {
    #[serde(flatten)]
    job: Job,
    last: Option<crate::backup::Run>,
    snapshots: usize,
    running: bool,
}

async fn list(State(state): State<Shared>, who: Authed) -> Result<Json<Vec<View>>, ApiError> {
    who.require(&state, "backups.view")?;
    blocking(move || {
        let store = Store::in_dir(&state.state_dir);
        let runs = store.runs();
        Ok(Json(
            store
                .list()
                .into_iter()
                .map(|job| View {
                    last: runs.iter().find(|(n, _)| *n == job.name).map(|(_, r)| r.clone()),
                    snapshots: crate::backup::snapshots(&job).len(),
                    running: crate::backup::is_running(&job.name),
                    job,
                })
                .collect(),
        ))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    name: String,
    source: String,
    dest: String,
    days: u32,
    hour: u32,
    keep: u32,
    #[serde(default = "yes")]
    enabled: bool,
}

fn yes() -> bool {
    true
}

async fn save(
    State(state): State<Shared>,
    who: Authed,
    Json(body): Json<Body>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "backups.manage")?;
    blocking(move || {
        let job = Job {
            name: body.name,
            source: body.source,
            dest: body.dest,
            days: body.days,
            hour: body.hour,
            keep: body.keep,
            enabled: body.enabled,
        };
        Store::in_dir(&state.state_dir)
            .save(&job)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        state
            .journal
            .info("backups", &format!("{} saved the backup {}", who.user, job.name));
        Ok(Json(Changed { ok: true, warning: None }))
    })
    .await
}

async fn remove(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "backups.manage")?;
    blocking(move || {
        Store::in_dir(&state.state_dir)
            .remove(&name)
            .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
        state
            .journal
            .info("backups", &format!("{} removed the backup {name}", who.user));
        Ok(Json(Changed { ok: true, warning: None }))
    })
    .await
}

async fn run(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "backups.manage")?;
    blocking(move || {
        let job = Store::in_dir(&state.state_dir)
            .get(&name)
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, format!("no backup called {name}")))?;
        crate::backup::launch(&state, job, Some(&who.user))
            .map_err(|e| ApiError::new(StatusCode::CONFLICT, e))?;
        Ok(Json(Changed { ok: true, warning: None }))
    })
    .await
}

async fn snapshots(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
) -> Result<Json<Vec<String>>, ApiError> {
    who.require(&state, "backups.view")?;
    blocking(move || {
        let job = Store::in_dir(&state.state_dir)
            .get(&name)
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, format!("no backup called {name}")))?;
        Ok(Json(crate::backup::snapshots(&job)))
    })
    .await
}
