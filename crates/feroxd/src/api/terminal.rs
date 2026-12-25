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
        .route("/api/terminal/ssh-keys", get(ssh_keys))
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

/// The size of the page, and what to connect to with SSH (nothing: a shell of this machine).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Open {
    cols: u16,
    rows: u16,
    #[serde(default)]
    ssh: Option<crate::devices::ssh::Request>,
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
    Json(body): Json<Open>,
) -> Result<Json<Opened>, ApiError> {
    who.deny_visitor()?;
    who.require(&state, "terminal.use")?;
    if body.ssh.is_some() {
        who.require(&state, "devices.ssh")?;
    }
    let account = account_of(&state, &who)?;
    let (program, what) = match &body.ssh {
        None => (terminal::Program::Shell, "a terminal".to_owned()),
        Some(request) => {
            let (home, request) = (account.home.clone(), request.clone());
            let what = format!("SSH to {}", request.target());
            let args = super::blocking(move || {
                let keys = crate::devices::ssh::private_keys(&home);
                request.arguments(&home, &keys).map_err(bad)
            })
            .await?;
            (terminal::Program::Ssh(args), what)
        }
    };
    let user = who.user.clone();
    let id = tokio::task::spawn_blocking(move || terminal::open(&user, &account, &program, body.cols, body.rows))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| match e {
            terminal::OpenError::Limit(m) => ApiError::new(StatusCode::TOO_MANY_REQUESTS, m),
            terminal::OpenError::Failed(m) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, m),
        })?;
    state
        .journal
        .warn("terminal", &format!("{} opened {what}", who.user));
    Ok(Json(Opened { id }))
}

/// The private keys the person has in `~/.ssh`, by name.
async fn ssh_keys(State(state): State<Shared>, who: Authed) -> Result<Json<Vec<String>>, ApiError> {
    who.deny_visitor()?;
    who.require(&state, "terminal.use")?;
    who.require(&state, "devices.ssh")?;
    let home = account_of(&state, &who)?.home;
    super::blocking(move || Ok(Json(crate::devices::ssh::private_keys(&home)))).await
}

/// The account of the machine that the programs of this person run as.
fn account_of(state: &super::AppState, who: &Authed) -> Result<terminal::Account, ApiError> {
    let passwd = std::fs::read_to_string(&state.account_files.0).unwrap_or_default();
    match terminal::account_in(&passwd, &who.user) {
        Some(a) if who.user != ADMIN => Ok(a),
        // the administrator of Feroxd is no account of the machine: the service's own identity, root
        _ if who.user == ADMIN => Ok(terminal::Account {
            uid: None,
            gid: None,
            name: "root".to_owned(),
            home: "/root".to_owned(),
            shell: "/bin/bash".to_owned(),
        }),
        _ => Err(ApiError::new(
            StatusCode::CONFLICT,
            "this account has no account on the machine: there is no shell to run as it",
        )),
    }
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
