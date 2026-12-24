//! The terminal of the interface (see `terminal`): open, type, read, resize, close.

use super::{ApiError, Authed, Changed, Shared};
use crate::terminal;
use crate::webusers::ADMIN;
use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// The routes of the terminal.
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/terminal", post(open))
        .route("/api/terminal/{id}", get(output).delete(close))
        .route("/api/terminal/{id}/input", post(input))
        .route("/api/terminal/{id}/size", post(resize))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Size {
    cols: u16,
    rows: u16,
}

#[derive(Serialize)]
struct Opened {
    id: String,
}

fn bad(e: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, e)
}

async fn open(
    State(state): State<Shared>,
    who: Authed,
    Json(size): Json<Size>,
) -> Result<Json<Opened>, ApiError> {
    who.require(&state, "terminal.use")?;
    let passwd = std::fs::read_to_string(&state.account_files.0).unwrap_or_default();
    let account = match terminal::account_in(&passwd, &who.user) {
        Some(a) if who.user != ADMIN => a,
        // the administrator of Feroxd is no account of the machine: the service's own identity, root
        _ if who.user == ADMIN => terminal::Account {
            uid: None,
            gid: None,
            name: "root".to_owned(),
            home: "/root".to_owned(),
            shell: "/bin/bash".to_owned(),
        },
        _ => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "this account has no account on the machine: there is no shell to run as it",
            ));
        }
    };
    let user = who.user.clone();
    let id = tokio::task::spawn_blocking(move || terminal::open(&user, &account, size.cols, size.rows))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| match e {
            terminal::OpenError::Limit(m) => ApiError::new(StatusCode::TOO_MANY_REQUESTS, m),
            terminal::OpenError::Failed(m) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, m),
        })?;
    state
        .journal
        .warn("terminal", &format!("{} opened a terminal", who.user));
    Ok(Json(Opened { id }))
}

#[derive(Deserialize)]
struct From {
    #[serde(default)]
    from: u64,
}

/// What the terminal wrote since `from`, as raw bytes. The headers say where they start, and whether it ended.
async fn output(
    State(state): State<Shared>,
    who: Authed,
    Path(id): Path<String>,
    Query(q): Query<From>,
) -> Result<Response, ApiError> {
    who.require(&state, "terminal.use")?;
    let chunk = terminal::read(&id, &who.user, q.from, Duration::from_secs(20))
        .await
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such terminal"))?;
    let mut r = chunk.data.into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, "application/octet-stream".parse().unwrap_or_else(|_| header::HeaderValue::from_static("")));
    h.insert("x-from", chunk.from.into());
    h.insert("x-closed", header::HeaderValue::from_static(if chunk.closed { "1" } else { "0" }));
    Ok(r)
}

async fn input(
    State(state): State<Shared>,
    who: Authed,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "terminal.use")?;
    if body.len() > terminal::MAX_INPUT {
        return Err(bad("too much at once"));
    }
    let user = who.user.clone();
    tokio::task::spawn_blocking(move || terminal::write(&id, &user, &body))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    Ok(Json(Changed {
        ok: true,
        warning: None,
    }))
}

async fn resize(
    State(state): State<Shared>,
    who: Authed,
    Path(id): Path<String>,
    Json(size): Json<Size>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "terminal.use")?;
    terminal::resize(&id, &who.user, size.cols, size.rows)
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    Ok(Json(Changed {
        ok: true,
        warning: None,
    }))
}

async fn close(
    State(state): State<Shared>,
    who: Authed,
    Path(id): Path<String>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "terminal.use")?;
    if !terminal::close(&id, &who.user) {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "no such terminal"));
    }
    state
        .journal
        .info("terminal", &format!("{} closed a terminal", who.user));
    Ok(Json(Changed {
        ok: true,
        warning: None,
    }))
}
