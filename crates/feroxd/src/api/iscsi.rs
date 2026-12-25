//! iSCSI targets (see `iscsi`).

use super::{ApiError, AppState, Authed, Changed, Shared, blocking};
use crate::iscsi::{Iscsi, Made, Request, View};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

/// The routes of the iSCSI targets.
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/iscsi", get(list).post(create))
        .route("/api/iscsi/{name}", post(change).delete(remove))
        .route("/api/iscsi/{name}/secret", post(renew))
}

/// The targets of this machine.
pub(crate) fn of(state: &AppState) -> Iscsi<'_> {
    Iscsi::new(state.runner.as_ref(), &state.state_dir, &state.volumes_dir, state.iscsi_bind)
}

fn refused(iscsi: &Iscsi, name: &str, message: String) -> ApiError {
    let known = iscsi.targets().iter().any(|t| t.name == name);
    ApiError::new(if known { StatusCode::BAD_REQUEST } else { StatusCode::NOT_FOUND }, message)
}

#[derive(Serialize)]
struct Overview {
    installed: bool,
    active: bool,
    address: String,
    volumes: Vec<String>,
    targets: Vec<View>,
}

async fn list(State(state): State<Shared>, who: Authed) -> Result<Json<Overview>, ApiError> {
    who.require(&state, "iscsi.view")?;
    blocking(move || {
        let iscsi = of(&state);
        let installed = iscsi.installed();
        Ok(Json(Overview {
            installed,
            active: installed && iscsi.active(),
            address: std::net::SocketAddr::new(state.iscsi_bind, crate::iscsi::PORT).to_string(),
            volumes: iscsi.volumes(),
            targets: iscsi.views(),
        }))
    })
    .await
}

async fn create(
    State(state): State<Shared>,
    who: Authed,
    Json(body): Json<Request>,
) -> Result<Json<Made>, ApiError> {
    who.require(&state, "iscsi.manage")?;
    blocking(move || {
        let host = state.source.read("/proc/sys/kernel/hostname").unwrap_or_default();
        let made = of(&state)
            .create(&body, &host)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        state
            .journal
            .info("iscsi", &format!("{} created the target {}", who.user, body.name));
        Ok(Json(made))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    enabled: Option<bool>,
    initiators: Option<Vec<String>>,
    #[serde(default)]
    allow_any: bool,
}

async fn change(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(body): Json<Change>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "iscsi.manage")?;
    blocking(move || {
        let iscsi = of(&state);
        let mut warning = None;
        if let Some(list) = &body.initiators {
            warning = iscsi
                .allow(&name, list, body.allow_any)
                .map_err(|e| refused(&iscsi, &name, e))?;
            state
                .journal
                .info("iscsi", &format!("{} changed who may connect to the target {name}", who.user));
        }
        if let Some(enabled) = body.enabled {
            warning = iscsi.enable(&name, enabled).map_err(|e| refused(&iscsi, &name, e))?;
            let what = if enabled { "on" } else { "off" };
            state
                .journal
                .info("iscsi", &format!("{} turned {what} the target {name}", who.user));
        }
        Ok(Json(Changed { ok: true, warning }))
    })
    .await
}

async fn renew(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
) -> Result<Json<Made>, ApiError> {
    who.require(&state, "iscsi.manage")?;
    blocking(move || {
        let iscsi = of(&state);
        let made = iscsi.renew_secret(&name).map_err(|e| refused(&iscsi, &name, e))?;
        state
            .journal
            .info("iscsi", &format!("{} gave the target {name} a new password", who.user));
        Ok(Json(made))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Removal {
    #[serde(default)]
    delete_image: bool,
}

async fn remove(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Query(how): Query<Removal>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "iscsi.manage")?;
    blocking(move || {
        let iscsi = of(&state);
        iscsi
            .remove(&name, how.delete_image)
            .map_err(|e| refused(&iscsi, &name, e))?;
        let image = if how.delete_image { "with its image" } else { "its image stays" };
        state
            .journal
            .warn("iscsi", &format!("{} removed the target {name}, {image}", who.user));
        Ok(Json(Changed { ok: true, warning: None }))
    })
    .await
}
