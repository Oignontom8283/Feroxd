//! The HTTP API: login, and read-only views of the machine for the interface.
//!
//! Everything except `/api/health` and `/api/login` needs a valid session cookie. Answers are JSON.
//! What cannot be read is reported in a `warnings` list instead of being invented.

use crate::auth::{Credentials, LoginLimiter, Sessions, verify_password};
use crate::machine::{Summary, collect_summary};
use axum::Json;
use axum::Router;
use axum::extract::{DefaultBodyLimit, FromRequestParts, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::map_response;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use feroxd_core::journal::Journal;
use feroxd_core::tasks::{TaskRegistry, TaskState};
use feroxd_sys::guard::Anchor;
use feroxd_sys::source::Source;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Name of the session cookie.
pub const SESSION_COOKIE: &str = "feroxd_session";
const MAX_JOURNAL_ROWS: usize = 500;

/// Everything the handlers share.
pub struct AppState {
    /// Journal of everything that happens.
    pub journal: Journal,
    /// Tasks started from the interface.
    pub tasks: TaskRegistry,
    /// Logged-in browsers.
    pub sessions: Sessions,
    /// Limit on password guessing.
    pub limiter: LoginLimiter,
    /// How logins are checked.
    pub credentials: Credentials,
    /// Where machine state is read from.
    pub source: Arc<dyn Source + Send + Sync>,
    /// When the daemon started.
    pub started: Instant,
    /// The places that must never be altered: the running system and Feroxd's own files.
    pub anchors: Vec<Anchor>,
    last_warnings: Mutex<Vec<String>>,
}

/// The shared state.
pub type Shared = Arc<AppState>;

impl AppState {
    /// Builds the shared state.
    #[must_use]
    pub fn new(
        journal: Journal,
        credentials: Credentials,
        source: Arc<dyn Source + Send + Sync>,
        session_ttl: Duration,
        anchors: Vec<Anchor>,
    ) -> Shared {
        Arc::new(Self {
            tasks: TaskRegistry::new(journal.clone()),
            journal,
            sessions: Sessions::new(session_ttl),
            limiter: LoginLimiter::new(5, Duration::from_secs(60)),
            credentials,
            source,
            started: Instant::now(),
            anchors,
            last_warnings: Mutex::new(Vec::new()),
        })
    }
}

/// The router with all routes.
pub fn router(state: Shared) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/login", post(login).layer(DefaultBodyLimit::max(4096)))
        .route("/api/logout", post(logout))
        .route("/api/summary", get(summary))
        .route("/api/journal", get(journal_entries))
        .route("/api/tasks", get(tasks))
        .layer(map_response(security_headers))
        .with_state(state)
}

async fn security_headers(mut response: Response) -> Response {
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    response
}

/// An error answer: a status and a message for the user.
pub struct ApiError {
    status: StatusCode,
    message: String,
    retry_after: Option<u64>,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            retry_after: None,
        }
    }

    fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "login required")
    }
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    error: &'a str,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = (
            self.status,
            Json(ErrorBody {
                error: &self.message,
            }),
        )
            .into_response();
        if let Some(seconds) = self.retry_after {
            if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
        }
        response
    }
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_owned())
}

/// Proof that the request carries a valid session.
struct Authed(String);

impl FromRequestParts<Shared> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &Shared) -> Result<Self, ApiError> {
        if state.credentials == Credentials::Open {
            return Ok(Self(String::new()));
        }
        let token =
            cookie_value(&parts.headers, SESSION_COOKIE).ok_or_else(ApiError::unauthorized)?;
        if state.sessions.is_valid(&token) {
            Ok(Self(token))
        } else {
            Err(ApiError::unauthorized())
        }
    }
}

#[derive(Serialize)]
struct Health {
    status: &'static str,
    version: &'static str,
    /// How people log in: `password` or `none`.
    auth: &'static str,
}

async fn health(State(state): State<Shared>) -> Json<Health> {
    Json(Health {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        auth: state.credentials.method(),
    })
}

#[derive(Deserialize)]
struct LoginBody {
    #[serde(default)]
    password: String,
}

async fn login(
    State(state): State<Shared>,
    Json(body): Json<LoginBody>,
) -> Result<Response, ApiError> {
    if let Err(wait) = state.limiter.check() {
        state
            .journal
            .warn("login", "too many wrong passwords: logins are paused");
        let mut err = ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too many attempts, try again later",
        );
        err.retry_after = Some(wait.as_secs() + 1);
        return Err(err);
    }
    let Credentials::Password(hash) = state.credentials.clone() else {
        // nobody has to log in: there is nothing to check and no session to open
        return Ok(Json(serde_json::json!({ "ok": true })).into_response());
    };
    let password = body.password;
    let ok = tokio::task::spawn_blocking(move || verify_password(&hash, &password))
        .await
        .unwrap_or(false);
    if !ok {
        state.limiter.failure();
        state.journal.warn("login", "wrong password");
        tokio::time::sleep(Duration::from_millis(300)).await;
        return Err(ApiError::unauthorized());
    }
    state.limiter.success();
    let token = state.sessions.create().map_err(|e| {
        state.journal.error("login", &e.to_string());
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "cannot open a session")
    })?;
    state.journal.info("login", "administrator logged in");
    let cookie = format!(
        "{SESSION_COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
        state.sessions.ttl().as_secs()
    );
    let mut response = Json(serde_json::json!({ "ok": true })).into_response();
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    Ok(response)
}

async fn logout(State(state): State<Shared>, Authed(token): Authed) -> Response {
    state.sessions.revoke(&token);
    state.journal.info("login", "administrator logged out");
    let mut response = Json(serde_json::json!({ "ok": true })).into_response();
    let expired = format!("{SESSION_COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0");
    if let Ok(value) = HeaderValue::from_str(&expired) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

async fn summary(State(state): State<Shared>, _auth: Authed) -> Json<Summary> {
    let result = collect_summary(
        state.source.as_ref(),
        state.started.elapsed(),
        &state.anchors,
    );
    // Say it in the journal once per change, not at every refresh of the page.
    let mut last = state
        .last_warnings
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *last != result.warnings {
        for w in &result.warnings {
            state.journal.warn("summary", w);
        }
        last.clone_from(&result.warnings);
    }
    drop(last);
    Json(result)
}

#[derive(Deserialize)]
struct JournalQuery {
    limit: Option<usize>,
}

#[derive(Serialize)]
struct JournalRow {
    time: String,
    level: &'static str,
    source: String,
    message: String,
}

async fn journal_entries(
    State(state): State<Shared>,
    _auth: Authed,
    Query(q): Query<JournalQuery>,
) -> Json<Vec<JournalRow>> {
    let limit = q.limit.unwrap_or(100).clamp(1, MAX_JOURNAL_ROWS);
    Json(
        state
            .journal
            .recent(limit)
            .into_iter()
            .map(|e| JournalRow {
                time: e.timestamp,
                level: e.level.as_str(),
                source: e.source,
                message: e.message,
            })
            .collect(),
    )
}

#[derive(Serialize)]
struct TaskRow {
    id: u32,
    title: String,
    started: String,
    finished: Option<String>,
    state: &'static str,
    detail: Option<String>,
    lines: Vec<String>,
}

async fn tasks(State(state): State<Shared>, _auth: Authed) -> Json<Vec<TaskRow>> {
    Json(
        state
            .tasks
            .list()
            .into_iter()
            .map(|t| {
                let (state_name, detail) = match t.state {
                    TaskState::Running => ("running", None),
                    TaskState::Succeeded => ("succeeded", None),
                    TaskState::Failed(m) => ("failed", Some(m)),
                    TaskState::Stopped(m) => ("stopped", Some(m)),
                };
                TaskRow {
                    id: t.id.0,
                    title: t.title,
                    started: t.started,
                    finished: t.finished,
                    state: state_name,
                    detail,
                    lines: t.lines,
                }
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests;
