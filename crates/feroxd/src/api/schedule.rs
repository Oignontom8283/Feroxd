//! Scheduled tasks (see `schedule`). Whoever schedules an action needs the permission to do it by hand too.

use super::{ApiError, Authed, Changed, Shared, blocking};
use crate::schedule::{Action, Entry, Every, Run, Store};
use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};

/// The routes of the scheduled tasks.
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/schedule", get(list).post(save))
        .route("/api/schedule/{name}", axum::routing::delete(remove))
        .route("/api/schedule/{name}/run", post(run))
}

#[derive(Serialize)]
struct View {
    #[serde(flatten)]
    entry: Entry,
    last: Option<Run>,
    /// When it runs next (seconds since 1970), if it is on.
    next: Option<i64>,
    running: bool,
}

#[derive(Serialize)]
struct ActionView {
    id: Action,
    permission: &'static str,
}

#[derive(Serialize)]
struct Listing {
    tasks: Vec<View>,
    actions: Vec<ActionView>,
    /// What an action can be about, for who may see it.
    disks: Vec<String>,
    arrays: Vec<String>,
    backups: Vec<String>,
}

async fn list(State(state): State<Shared>, who: Authed) -> Result<Json<Listing>, ApiError> {
    who.require(&state, "schedule.view")?;
    let sees_disks = who.require(&state, "disks.view").is_ok();
    let sees_backups = who.require(&state, "backups.view").is_ok();
    blocking(move || {
        let store = Store::in_dir(&state.state_dir);
        let now = feroxd_core::time::now();
        let runs = store.runs();
        let tasks = store
            .list()
            .into_iter()
            .map(|entry| {
                let run = runs.iter().find(|(n, _)| *n == entry.name).map(|(_, r)| r.clone()).unwrap_or_default();
                View {
                    next: entry.next(run.fired, now),
                    running: crate::schedule::is_running(&entry.name),
                    last: (run.time != 0).then_some(run),
                    entry,
                }
            })
            .collect();
        let mut disks = Vec::new();
        let mut arrays = Vec::new();
        if sees_disks {
            disks = state.source.list("/sys/block").unwrap_or_default();
            disks.retain(|n| crate::smart::is_disk_name(n));
            arrays = feroxd_sys::raid::read_arrays(state.source.as_ref()).into_iter().map(|a| a.name).collect();
        }
        let backups = if sees_backups {
            crate::backup::Store::in_dir(&state.state_dir).list().into_iter().map(|j| j.name).collect()
        } else {
            Vec::new()
        };
        Ok(Json(Listing {
            tasks,
            actions: Action::ALL.into_iter().map(|id| ActionView { id, permission: id.permission() }).collect(),
            disks,
            arrays,
            backups,
        }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    name: String,
    action: Action,
    #[serde(default)]
    target: String,
    #[serde(default)]
    test: String,
    #[serde(default)]
    older_than: u32,
    /// `30m`, `6h`, `2d` or `mon,thu`.
    every: String,
    /// `HH:MM`, for days and days of the week.
    #[serde(default)]
    at: String,
    #[serde(default = "yes")]
    enabled: bool,
}

fn yes() -> bool {
    true
}

/// The task of this name, if this user may do what it does.
fn allowed(state: &Shared, who: &Authed, name: &str) -> Result<Entry, ApiError> {
    let entry = Store::in_dir(&state.state_dir)
        .get(name)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, format!("no scheduled task called {name}")))?;
    who.require(state, entry.action.permission())?;
    Ok(entry)
}

async fn save(
    State(state): State<Shared>,
    who: Authed,
    Json(body): Json<Body>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "schedule.manage")?;
    who.require(&state, body.action.permission())?;
    blocking(move || {
        let bad = |e: String| ApiError::new(StatusCode::BAD_REQUEST, e);
        let store = Store::in_dir(&state.state_dir);
        // the task it replaces too
        if store.get(&body.name).is_some() {
            allowed(&state, &who, &body.name)?;
        }
        let entry = Entry {
            name: body.name.clone(),
            action: body.action,
            target: body.target,
            test: body.test,
            older_than: body.older_than,
            every: Every::parse(&body.every).map_err(bad)?,
            at: if body.at.is_empty() { 0 } else { crate::schedule::parse_at(&body.at).map_err(bad)? },
            enabled: body.enabled,
            since: 0,
        };
        store.save(entry, feroxd_core::time::now()).map_err(bad)?;
        state
            .journal
            .info("schedule", &format!("{} saved the task {}", who.user, body.name));
        Ok(Json(Changed { ok: true, warning: None }))
    })
    .await
}

async fn remove(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "schedule.manage")?;
    blocking(move || {
        allowed(&state, &who, &name)?;
        Store::in_dir(&state.state_dir)
            .remove(&name)
            .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
        state
            .journal
            .info("schedule", &format!("{} removed the task {name}", who.user));
        Ok(Json(Changed { ok: true, warning: None }))
    })
    .await
}

async fn run(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "schedule.manage")?;
    blocking(move || {
        let entry = allowed(&state, &who, &name)?;
        crate::schedule::launch(&state, entry, Some(&who.user))
            .map_err(|e| ApiError::new(StatusCode::CONFLICT, e))?;
        Ok(Json(Changed { ok: true, warning: None }))
    })
    .await
}
