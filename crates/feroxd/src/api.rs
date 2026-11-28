//! The HTTP API: login, and read-only views of the machine for the interface.
//!
//! Everything except `/api/health` and `/api/login` needs a valid session cookie. Answers are JSON.
//! What cannot be read is reported in a `warnings` list instead of being invented.

use crate::accounts::{Accounts, Overview};
use crate::auth::{self, Credentials, LoginLimiter, Sessions, verify_password};
use crate::config::{self, Settings};
use crate::machine::{PlaceError, Summary, authorize_share_directory, collect_summary};
use crate::samba::{
    ErrorKind as SambaErrorKind, NewShare, Samba, SambaError, SambaStatus, Share, ShareChanges,
};
use axum::Json;
use axum::Router;
use axum::extract::{DefaultBodyLimit, FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::map_response;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use feroxd_core::journal::Journal;
use feroxd_core::tasks::{TaskRegistry, TaskState};
use feroxd_sys::exec::Runner;
use feroxd_sys::guard::Anchor;
use feroxd_sys::source::Source;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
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
    /// How logins are checked (the password can be changed while running).
    credentials: RwLock<Credentials>,
    /// What the configuration says, and where the file is.
    pub settings: Settings,
    config_path: PathBuf,
    /// Where machine state is read from.
    pub source: Arc<dyn Source + Send + Sync>,
    /// Runs the programs of the system (Samba...).
    pub runner: Arc<dyn Runner>,
    /// The Samba configuration files: the main one, and the one of the shares Feroxd manages.
    pub samba_files: (PathBuf, PathBuf),
    /// The Linux lists of users and groups.
    pub account_files: (PathBuf, PathBuf),
    /// When the daemon started.
    pub started: Instant,
    /// The places that must never be altered: the running system and Feroxd's own files.
    pub anchors: Vec<Anchor>,
    last_warnings: Mutex<Vec<String>>,
}

/// The shared state.
pub type Shared = Arc<AppState>;

impl AppState {
    /// How logins are checked now.
    #[must_use]
    pub fn credentials(&self) -> Credentials {
        self.credentials
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Builds the shared state.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        journal: Journal,
        credentials: Credentials,
        settings: Settings,
        config_path: PathBuf,
        source: Arc<dyn Source + Send + Sync>,
        runner: Arc<dyn Runner>,
        session_ttl: Duration,
        anchors: Vec<Anchor>,
    ) -> Shared {
        Arc::new(Self {
            tasks: TaskRegistry::new(journal.clone()),
            journal,
            sessions: Sessions::new(session_ttl),
            limiter: LoginLimiter::new(5, Duration::from_secs(60)),
            credentials: RwLock::new(credentials),
            settings,
            config_path,
            source,
            runner,
            samba_files: (
                PathBuf::from(crate::samba::DEFAULT_MAIN_CONFIG),
                PathBuf::from(crate::samba::DEFAULT_INCLUDE),
            ),
            account_files: (
                PathBuf::from(crate::accounts::DEFAULT_PASSWD),
                PathBuf::from(crate::accounts::DEFAULT_GROUP),
            ),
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
        .route("/api/settings", get(settings))
        .route(
            "/api/settings/password",
            post(change_password).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/api/samba", get(samba_overview))
        .route("/api/samba/enable", post(samba_enable))
        .route(
            "/api/shares",
            post(share_add).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/api/shares/{name}",
            delete(share_remove)
                .patch(share_update)
                .layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route("/api/accounts", get(accounts_overview))
        .route(
            "/api/users",
            post(user_add).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/api/users/{name}", delete(user_remove))
        .route(
            "/api/others/{name}/access",
            post(other_grant)
                .delete(other_revoke)
                .layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/users/{name}/password",
            post(user_password).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/api/groups", post(group_add))
        .route("/api/groups/{name}", delete(group_remove))
        .route(
            "/api/groups/{name}/members/{user}",
            put(member_add).delete(member_remove),
        )
        .fallback(crate::ui::serve)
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
    // Only the program's own scripts and styles run; nothing is loaded from elsewhere or embedded in a page.
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; \
             base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
        ),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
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
        if state.credentials() == Credentials::Open {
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
        auth: state.credentials().method(),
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
    let Credentials::Password(hash) = state.credentials() else {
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

// -------------------------------------------------------------------------------------------- settings

#[derive(Serialize)]
struct SettingsView<'a> {
    version: &'static str,
    settings: &'a Settings,
}

async fn settings(State(state): State<Shared>, _auth: Authed) -> Json<serde_json::Value> {
    let view = SettingsView {
        version: env!("CARGO_PKG_VERSION"),
        settings: &state.settings,
    };
    Json(serde_json::to_value(view).unwrap_or_default())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordBody {
    password: String,
}

/// Changes the administrator password: written in the configuration file, and applied at once. The other
/// browsers have to log in again.
async fn change_password(
    State(state): State<Shared>,
    Authed(token): Authed,
    Json(body): Json<PasswordBody>,
) -> Result<Json<Changed>, ApiError> {
    if state.credentials() == Credentials::Open {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "login is disabled (auth = \"none\"): there is no password to change",
        ));
    }
    blocking(move || {
        auth::check_new_password(&body.password)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
        let hash = auth::hash_password(&body.password).map_err(|e| {
            state.journal.error("settings", &e.to_string());
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
        })?;
        config::store_hashed_password(&state.config_path, &hash).map_err(|e| {
            state
                .journal
                .error("settings", &format!("password not changed: {e}"));
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
        })?;
        *state
            .credentials
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Credentials::Password(hash);
        state.sessions.revoke_others(&token);
        state
            .journal
            .info("settings", "administrator password changed");
        Ok(Json(Changed {
            ok: true,
            warning: None,
        }))
    })
    .await
}

// ----------------------------------------------------------------------------------------------- Samba

fn samba_error(e: SambaError) -> ApiError {
    let status = match e.kind {
        SambaErrorKind::Invalid => StatusCode::BAD_REQUEST,
        SambaErrorKind::Conflict => StatusCode::CONFLICT,
        SambaErrorKind::NotFound => StatusCode::NOT_FOUND,
        SambaErrorKind::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        SambaErrorKind::Failed => StatusCode::INTERNAL_SERVER_ERROR,
    };
    ApiError::new(status, e.message)
}

fn place_error(e: PlaceError) -> ApiError {
    let status = match &e {
        PlaceError::Unreadable(_) => StatusCode::INTERNAL_SERVER_ERROR,
        PlaceError::NotADirectory(_) => StatusCode::BAD_REQUEST,
        PlaceError::Refused { .. } => StatusCode::FORBIDDEN,
    };
    ApiError::new(status, e.to_string())
}

/// Runs blocking work (programs, files) off the server's thread.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(work).await.unwrap_or_else(|_| {
        Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the operation was interrupted",
        ))
    })
}

fn samba_of(state: &AppState) -> Samba<'_> {
    Samba::new(
        state.runner.as_ref(),
        state.samba_files.0.clone(),
        state.samba_files.1.clone(),
    )
}

#[derive(Serialize)]
struct SambaOverview {
    status: SambaStatus,
    /// `null` when Samba cannot be read: `error` says why.
    shares: Option<Vec<Share>>,
    error: Option<String>,
}

async fn samba_overview(
    State(state): State<Shared>,
    _auth: Authed,
) -> Result<Json<SambaOverview>, ApiError> {
    blocking(move || {
        let samba = samba_of(&state);
        let (shares, error) = match samba.shares() {
            Ok(shares) => (Some(shares), None),
            Err(e) => (None, Some(e.message)),
        };
        Ok(Json(SambaOverview {
            status: samba.status(),
            shares,
            error,
        }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShareBody {
    name: String,
    path: String,
    comment: Option<String>,
    #[serde(default)]
    read_only: bool,
    #[serde(default)]
    guest_ok: bool,
    #[serde(default)]
    valid_users: Vec<String>,
    /// Accept to change a Samba newer than the tested versions.
    #[serde(default)]
    confirm: bool,
}

#[derive(Serialize)]
struct Changed {
    ok: bool,
    warning: Option<String>,
}

async fn share_add(
    State(state): State<Shared>,
    _auth: Authed,
    Json(body): Json<ShareBody>,
) -> Result<Json<Changed>, ApiError> {
    blocking(move || {
        let place = authorize_share_directory(state.source.as_ref(), &state.anchors, &body.path)
            .map_err(|e| {
                state
                    .journal
                    .warn("samba", &format!("share {:?} refused: {e}", body.name));
                place_error(e)
            })?;
        let share = NewShare {
            name: body.name.clone(),
            comment: body.comment,
            read_only: body.read_only,
            guest_ok: body.guest_ok,
            valid_users: body.valid_users,
        };
        let applied = samba_of(&state)
            .add_share(&place, &share, body.confirm)
            .map_err(|e| {
                state
                    .journal
                    .warn("samba", &format!("share {:?} not created: {e}", share.name));
                samba_error(e)
            })?;
        state.journal.info(
            "samba",
            &format!("share {:?} created on {}", share.name, place.path()),
        );
        Ok(Json(Changed {
            ok: true,
            warning: applied.warning,
        }))
    })
    .await
}

async fn samba_enable(
    State(state): State<Shared>,
    _auth: Authed,
    Query(q): Query<ConfirmQuery>,
) -> Result<Json<Changed>, ApiError> {
    blocking(move || {
        let applied = samba_of(&state).enable(q.confirm).map_err(|e| {
            state
                .journal
                .warn("samba", &format!("preparation failed: {e}"));
            samba_error(e)
        })?;
        state.journal.info(
            "samba",
            "smb.conf now includes the shares managed by Feroxd",
        );
        Ok(Json(Changed {
            ok: true,
            warning: applied.warning,
        }))
    })
    .await
}

#[derive(Deserialize)]
struct ConfirmQuery {
    #[serde(default)]
    confirm: bool,
}

async fn share_remove(
    State(state): State<Shared>,
    _auth: Authed,
    Path(name): Path<String>,
    Query(q): Query<ConfirmQuery>,
) -> Result<Json<Changed>, ApiError> {
    blocking(move || {
        let applied = samba_of(&state)
            .remove_share(&name, q.confirm)
            .map_err(|e| {
                state
                    .journal
                    .warn("samba", &format!("share {name:?} not removed: {e}"));
                samba_error(e)
            })?;
        state
            .journal
            .info("samba", &format!("share {name:?} removed"));
        Ok(Json(Changed {
            ok: true,
            warning: applied.warning,
        }))
    })
    .await
}

/// Changes (some of) the access, description and mode of a share that Feroxd created.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShareUpdateBody {
    comment: Option<String>,
    read_only: Option<bool>,
    guest_ok: Option<bool>,
    valid_users: Option<Vec<String>>,
    #[serde(default)]
    confirm: bool,
}

async fn share_update(
    State(state): State<Shared>,
    _auth: Authed,
    Path(name): Path<String>,
    Json(body): Json<ShareUpdateBody>,
) -> Result<Json<Changed>, ApiError> {
    blocking(move || {
        let changes = ShareChanges {
            comment: body.comment,
            read_only: body.read_only,
            guest_ok: body.guest_ok,
            valid_users: body.valid_users,
        };
        let applied = samba_of(&state)
            .update_share(&name, &changes, body.confirm)
            .map_err(|e| {
                state
                    .journal
                    .warn("samba", &format!("share {name:?} not changed: {e}"));
                samba_error(e)
            })?;
        state
            .journal
            .info("samba", &format!("share {name:?} changed"));
        Ok(Json(Changed {
            ok: true,
            warning: applied.warning,
        }))
    })
    .await
}

// ------------------------------------------------------------------------------------------- accounts

/// Runs one change of the accounts off the server's thread, and records it in the journal.
async fn account_change(
    state: Shared,
    done: String,
    change: impl FnOnce(&Accounts<'_>) -> Result<(), SambaError> + Send + 'static,
) -> Result<Json<Changed>, ApiError> {
    blocking(move || {
        let samba = samba_of(&state);
        let accounts = Accounts::new(
            state.runner.as_ref(),
            &samba,
            state.account_files.0.clone(),
            state.account_files.1.clone(),
        );
        change(&accounts).map_err(|e| {
            state
                .journal
                .warn("accounts", &format!("not done ({done}): {e}"));
            samba_error(e)
        })?;
        state.journal.info("accounts", &done);
        Ok(Json(Changed {
            ok: true,
            warning: None,
        }))
    })
    .await
}

async fn accounts_overview(
    State(state): State<Shared>,
    _auth: Authed,
) -> Result<Json<Overview>, ApiError> {
    blocking(move || {
        let samba = samba_of(&state);
        Accounts::new(
            state.runner.as_ref(),
            &samba,
            state.account_files.0.clone(),
            state.account_files.1.clone(),
        )
        .overview()
        .map(Json)
        .map_err(samba_error)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewUserBody {
    name: String,
    password: String,
    #[serde(default)]
    groups: Vec<String>,
    #[serde(default)]
    confirm: bool,
}

async fn user_add(
    State(state): State<Shared>,
    _auth: Authed,
    Json(b): Json<NewUserBody>,
) -> Result<Json<Changed>, ApiError> {
    let done = format!("user {} created", b.name);
    account_change(state, done, move |a| {
        a.add_user(&b.name, &b.password, &b.groups, b.confirm)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordOfBody {
    password: String,
    #[serde(default)]
    confirm: bool,
}

async fn user_password(
    State(state): State<Shared>,
    _auth: Authed,
    Path(name): Path<String>,
    Json(b): Json<PasswordOfBody>,
) -> Result<Json<Changed>, ApiError> {
    let done = format!("password of user {name} changed");
    account_change(state, done, move |a| {
        a.set_password(&name, &b.password, b.confirm)
    })
    .await
}

async fn other_grant(
    State(state): State<Shared>,
    _auth: Authed,
    Path(name): Path<String>,
    Json(b): Json<PasswordOfBody>,
) -> Result<Json<Changed>, ApiError> {
    let done = format!("account {name} can now open shares");
    account_change(state, done, move |a| {
        a.grant_access(&name, &b.password, b.confirm)
    })
    .await
}

async fn other_revoke(
    State(state): State<Shared>,
    _auth: Authed,
    Path(name): Path<String>,
    Query(q): Query<ConfirmQuery>,
) -> Result<Json<Changed>, ApiError> {
    let done = format!("account {name} can no longer open shares");
    account_change(state, done, move |a| a.revoke_access(&name, q.confirm)).await
}

async fn user_remove(
    State(state): State<Shared>,
    _auth: Authed,
    Path(name): Path<String>,
    Query(q): Query<ConfirmQuery>,
) -> Result<Json<Changed>, ApiError> {
    let done = format!("user {name} removed");
    account_change(state, done, move |a| a.remove_user(&name, q.confirm)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewGroupBody {
    name: String,
    #[serde(default)]
    confirm: bool,
}

async fn group_add(
    State(state): State<Shared>,
    _auth: Authed,
    Json(b): Json<NewGroupBody>,
) -> Result<Json<Changed>, ApiError> {
    let done = format!("group {} created", b.name);
    account_change(state, done, move |a| a.add_group(&b.name, b.confirm)).await
}

async fn group_remove(
    State(state): State<Shared>,
    _auth: Authed,
    Path(name): Path<String>,
    Query(q): Query<ConfirmQuery>,
) -> Result<Json<Changed>, ApiError> {
    let done = format!("group {name} removed");
    account_change(state, done, move |a| a.remove_group(&name, q.confirm)).await
}

async fn member_add(
    State(state): State<Shared>,
    _auth: Authed,
    Path((group, user)): Path<(String, String)>,
    Query(q): Query<ConfirmQuery>,
) -> Result<Json<Changed>, ApiError> {
    let done = format!("user {user} added to group {group}");
    account_change(state, done, move |a| {
        a.set_member(&group, &user, true, q.confirm)
    })
    .await
}

async fn member_remove(
    State(state): State<Shared>,
    _auth: Authed,
    Path((group, user)): Path<(String, String)>,
    Query(q): Query<ConfirmQuery>,
) -> Result<Json<Changed>, ApiError> {
    let done = format!("user {user} removed from group {group}");
    account_change(state, done, move |a| {
        a.set_member(&group, &user, false, q.confirm)
    })
    .await
}

#[cfg(test)]
mod tests;
