//! The HTTP API: login, and read-only views of the machine for the interface.
//!
//! Everything except `/api/health` and `/api/login` needs a valid session cookie. Answers are JSON.
//! What cannot be read is reported in a `warnings` list instead of being invented.

use crate::auth::{LoginLimiter, PasswordStore, Sessions, verify_password};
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
use feroxd_sys::blockdev::{self, Kind};
use feroxd_sys::mounts;
use feroxd_sys::procfs;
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
    /// The administrator's password hash.
    pub store: PasswordStore,
    /// Where machine state is read from.
    pub source: Arc<dyn Source + Send + Sync>,
    /// When the daemon started.
    pub started: Instant,
    last_warnings: Mutex<Vec<String>>,
}

/// The shared state.
pub type Shared = Arc<AppState>;

impl AppState {
    /// Builds the shared state.
    #[must_use]
    pub fn new(
        journal: Journal,
        store: PasswordStore,
        source: Arc<dyn Source + Send + Sync>,
        session_ttl: Duration,
    ) -> Shared {
        Arc::new(Self {
            tasks: TaskRegistry::new(journal.clone()),
            journal,
            sessions: Sessions::new(session_ttl),
            limiter: LoginLimiter::new(5, Duration::from_secs(60)),
            store,
            source,
            started: Instant::now(),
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
}

async fn health() -> Json<Health> {
    Json(Health {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
    })
}

#[derive(Deserialize)]
struct LoginBody {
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
    let hash = match state.store.read_hash() {
        Ok(Some(hash)) => hash,
        Ok(None) => {
            state
                .journal
                .error("login", "no administrator password is set");
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "no password is set; run `feroxd set-password`",
            ));
        }
        Err(e) => {
            state.journal.error("login", &e.to_string());
            return Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the password file cannot be read",
            ));
        }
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

#[derive(Serialize, Debug, PartialEq)]
struct MemoryDto {
    total_kib: u64,
    used_kib: u64,
    swap_total_kib: u64,
    swap_used_kib: u64,
}

#[derive(Serialize, Debug, PartialEq)]
struct PartitionDto {
    name: String,
    number: u32,
    start_sector: u64,
    size_sectors: u64,
    mounted_at: Vec<String>,
    /// Devices built on this partition (a RAID array...): it is in use even if it is not mounted itself.
    held_by: Vec<String>,
}

#[derive(Serialize, Debug, PartialEq)]
struct DiskDto {
    name: String,
    kind: &'static str,
    size_bytes: u64,
    removable: bool,
    rotational: Option<bool>,
    model: Option<String>,
    /// True when the system runs from this device, or any part of it is mounted: Feroxd never touches it.
    protected: bool,
    mounted_at: Vec<String>,
    held_by: Vec<String>,
    partitions: Vec<PartitionDto>,
}

#[derive(Serialize, Debug, PartialEq)]
struct Summary {
    version: &'static str,
    daemon_uptime_seconds: u64,
    hostname: Option<String>,
    uptime_seconds: Option<u64>,
    load: Option<[f64; 3]>,
    memory: Option<MemoryDto>,
    disks: Vec<DiskDto>,
    warnings: Vec<String>,
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Disk => "disk",
        Kind::Raid => "raid",
        Kind::Virtual => "virtual",
    }
}

/// Reads the machine and builds the summary. Whatever cannot be read becomes a warning.
fn collect_summary(src: &(dyn Source + Send + Sync), daemon_uptime: Duration) -> Summary {
    let mut warnings = Vec::new();
    let mut note = |what: &str, err: &dyn std::fmt::Display| {
        warnings.push(format!("{what}: {err}"));
    };

    let hostname = match src.read("/proc/sys/kernel/hostname") {
        Ok(t) => Some(t.trim().to_owned()).filter(|t| !t.is_empty()),
        Err(e) => {
            note("hostname", &e);
            None
        }
    };
    let uptime_seconds = match src.read("/proc/uptime").map_err(|e| e.to_string()) {
        Ok(t) => procfs::parse_uptime(&t)
            .map_err(|e| note("uptime", &e))
            .ok()
            .map(|s| s as u64),
        Err(e) => {
            note("uptime", &e);
            None
        }
    };
    let load = match src.read("/proc/loadavg").map_err(|e| e.to_string()) {
        Ok(t) => procfs::parse_loadavg(&t)
            .map_err(|e| note("load", &e))
            .ok()
            .map(|l| [l.one, l.five, l.fifteen]),
        Err(e) => {
            note("load", &e);
            None
        }
    };
    let memory = match src.read("/proc/meminfo").map_err(|e| e.to_string()) {
        Ok(t) => procfs::parse_meminfo(&t)
            .map_err(|e| note("memory", &e))
            .ok()
            .map(|m| MemoryDto {
                total_kib: m.total_kib,
                used_kib: m.used_kib(),
                swap_total_kib: m.swap_total_kib,
                swap_used_kib: m.swap_total_kib.saturating_sub(m.swap_free_kib),
            }),
        Err(e) => {
            note("memory", &e);
            None
        }
    };

    let mount_table = match src.read("/proc/self/mountinfo").map_err(|e| e.to_string()) {
        Ok(t) => match mounts::parse_mountinfo(&t) {
            Ok(m) => Some(m),
            Err(e) => {
                note("mounts", &e);
                None
            }
        },
        Err(e) => {
            note("mounts", &e);
            None
        }
    };
    let mounts_known = mount_table.is_some();
    let mount_table = mount_table.unwrap_or_default();
    let root_dev = mounts::root_device(&mount_table);

    let mut disks = Vec::new();
    match blockdev::list_devices(src) {
        Ok(devices) => {
            for d in devices.into_iter().filter(|d| d.kind != Kind::Virtual) {
                let mounted = |dev: Option<blockdev::DevNum>| -> Vec<String> {
                    dev.map(|n| {
                        mounts::mounts_of(&mount_table, n)
                            .iter()
                            .map(|m| m.mount_point.clone())
                            .collect()
                    })
                    .unwrap_or_default()
                };
                let partitions: Vec<PartitionDto> = d
                    .partitions
                    .iter()
                    .map(|p| PartitionDto {
                        name: p.name.clone(),
                        number: p.number,
                        start_sector: p.start_sector,
                        size_sectors: p.size_sectors,
                        mounted_at: mounted(p.dev),
                        held_by: p.holders.clone(),
                    })
                    .collect();
                let own = mounted(d.dev);
                let runs_system = root_dev.is_some_and(|r| {
                    d.dev == Some(r) || d.partitions.iter().any(|p| p.dev == Some(r))
                });
                // Without a readable mount table nothing can be called free: everything stays protected.
                let protected = !mounts_known
                    || runs_system
                    || !own.is_empty()
                    || !d.holders.is_empty()
                    || partitions
                        .iter()
                        .any(|p| !p.mounted_at.is_empty() || !p.held_by.is_empty());
                disks.push(DiskDto {
                    name: d.name,
                    kind: kind_name(d.kind),
                    size_bytes: d.size_sectors.saturating_mul(512),
                    removable: d.removable,
                    rotational: d.rotational,
                    model: d.model,
                    protected,
                    mounted_at: own,
                    held_by: d.holders,
                    partitions,
                });
            }
        }
        Err(e) => note("disks", &e),
    }

    Summary {
        version: env!("CARGO_PKG_VERSION"),
        daemon_uptime_seconds: daemon_uptime.as_secs(),
        hostname,
        uptime_seconds,
        load,
        memory,
        disks,
        warnings,
    }
}

/// The summary of the machine as indented JSON, for the `status` command (no login, no server).
pub fn status_json(src: &(dyn Source + Send + Sync)) -> String {
    serde_json::to_string_pretty(&collect_summary(src, Duration::ZERO))
        .unwrap_or_else(|e| format!("{{\"error\": \"{e}\"}}"))
}

async fn summary(State(state): State<Shared>, _auth: Authed) -> Json<Summary> {
    let result = collect_summary(state.source.as_ref(), state.started.elapsed());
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
