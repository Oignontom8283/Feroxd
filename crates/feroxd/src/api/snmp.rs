//! SNMP (see `snmp`).

use super::{ApiError, Authed, Changed, Shared, blocking};
use crate::snmp::{NewUser, Settings, Shown, Snmp, Status};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

/// The routes of SNMP.
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/snmp", get(status).put(save).delete(disable))
        .route("/api/snmp/users", post(new_user))
        .route("/api/snmp/users/{name}", delete(remove_user))
}

fn refused(e: String) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, e)
}

fn agent(state: &Shared) -> Snmp<'_> {
    Snmp { runner: state.runner.as_ref(), files: &state.snmp_files }
}

/// Two changes at once would each put back what the other wrote.
static CHANGING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn turn() -> std::sync::MutexGuard<'static, ()> {
    CHANGING.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Serialize)]
struct View {
    #[serde(flatten)]
    status: Status,
    local_networks: Vec<String>,
}

async fn status(State(state): State<Shared>, who: Authed) -> Result<Json<View>, ApiError> {
    who.require(&state, "snmp.manage")?;
    blocking(move || {
        Ok(Json(View { status: agent(&state).status(), local_networks: crate::lan::local(state.source.as_ref()) }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveBody {
    settings: Settings,
    /// A user of version 3 to make.
    #[serde(default)]
    user: Option<String>,
    #[serde(default)]
    new_community: bool,
}

async fn save(State(state): State<Shared>, who: Authed, Json(body): Json<SaveBody>) -> Result<Json<Shown>, ApiError> {
    who.require(&state, "snmp.manage")?;
    blocking(move || {
        let _turn = turn();
        let shown = agent(&state).save(&body.settings, body.user.as_deref(), body.new_community).map_err(refused)?;
        state.journal.info("snmp", &format!("{} changed the settings of SNMP", who.user));
        Ok(Json(shown))
    })
    .await
}

async fn disable(State(state): State<Shared>, who: Authed) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "snmp.manage")?;
    blocking(move || {
        let _turn = turn();
        agent(&state).disable().map_err(refused)?;
        state.journal.info("snmp", &format!("{} turned SNMP off", who.user));
        Ok(Json(Changed { ok: true, warning: None }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UserBody {
    name: String,
}

async fn new_user(State(state): State<Shared>, who: Authed, Json(body): Json<UserBody>) -> Result<Json<NewUser>, ApiError> {
    who.require(&state, "snmp.manage")?;
    blocking(move || {
        let _turn = turn();
        let made = agent(&state).new_user(&body.name).map_err(refused)?;
        state.journal.info("snmp", &format!("{} made the SNMP user {}", who.user, made.user));
        Ok(Json(made))
    })
    .await
}

async fn remove_user(State(state): State<Shared>, who: Authed, Path(name): Path<String>) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "snmp.manage")?;
    blocking(move || {
        let _turn = turn();
        agent(&state).remove_user(&name).map_err(refused)?;
        state.journal.info("snmp", &format!("{} removed the SNMP user {name}", who.user));
        Ok(Json(Changed { ok: true, warning: None }))
    })
    .await
}
