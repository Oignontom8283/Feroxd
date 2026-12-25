//! The firewall (see `firewall`).

use super::{ApiError, Authed, Changed, Shared, blocking};
use crate::firewall::{self, CONFIRM_WITHIN, Config, Firewall, Refuse, Rule, SERVICES};
use axum::extract::{ConnectInfo, FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

/// The routes of the firewall.
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/firewall", get(status))
        .route("/api/firewall/text", get(text))
        .route("/api/firewall/settings", put(settings))
        .route("/api/firewall/rules", post(save))
        .route("/api/firewall/rules/{id}", delete(remove))
        .route("/api/firewall/rules/{id}/move", post(shift))
        .route("/api/firewall/apply", post(apply))
        .route("/api/firewall/confirm", post(confirm))
        .route("/api/firewall/revert", post(revert))
        .route("/api/firewall/off", post(off))
        .route("/api/firewall/banned/{ip}", delete(unban))
}

#[derive(Serialize)]
struct ServiceView {
    id: &'static str,
    label: &'static str,
    ports: String,
}

#[derive(Serialize)]
struct Waiting {
    id: String,
    seconds: u32,
}

#[derive(Serialize)]
struct View {
    /// The program of the packet filter is here.
    installed: bool,
    on: bool,
    pending: Option<Waiting>,
    /// The rules shown are not those in force.
    changed: bool,
    #[serde(flatten)]
    config: Config,
    services: Vec<ServiceView>,
    /// The local networks (`lan` in a rule).
    lan: Vec<String>,
    /// What stays open to the private networks whatever the rules say.
    always: String,
    /// The port of the VPN, open to everybody while it is on.
    vpn: Option<u16>,
    banned: Vec<IpAddr>,
}

fn bad(e: String) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, e)
}

fn conflict(e: String) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, e)
}

fn internal(e: String) -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e)
}

fn done() -> Json<Changed> {
    Json(Changed { ok: true, warning: None })
}

async fn status(State(state): State<Shared>, who: Authed) -> Result<Json<View>, ApiError> {
    who.require(&state, "firewall.view")?;
    blocking(move || {
        let firewall = Firewall::of(&state);
        let config = firewall.config().map_err(internal)?;
        let active = firewall.active().map_err(internal)?;
        let env = firewall.env();
        Ok(Json(View {
            installed: firewall.available(),
            on: active.is_some(),
            pending: firewall.pending().map(|p| Waiting { seconds: p.seconds_left(firewall::now_ms()), id: p.id }),
            changed: active.is_some_and(|a| a != config),
            services: SERVICES
                .iter()
                .map(|s| ServiceView { id: s.id, label: s.label, ports: firewall::net::list(&env.ports(s.id)) })
                .collect(),
            always: firewall::net::list(&env.guard().ports),
            lan: env.lan.iter().map(ToString::to_string).collect(),
            vpn: env.vpn,
            banned: firewall.banned(),
            config,
        }))
    })
    .await
}

/// The rules shown, in the language of the packet filter.
async fn text(State(state): State<Shared>, who: Authed) -> Result<Json<serde_json::Value>, ApiError> {
    who.require(&state, "firewall.view")?;
    blocking(move || Ok(Json(serde_json::json!({ "text": Firewall::of(&state).preview().map_err(internal)? })))).await
}

/// Changes the rules being written and says so in the journal.
async fn edit(
    state: Shared,
    who: Authed,
    what: String,
    change: impl FnOnce(&mut Config) -> Result<(), String> + Send + 'static,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "firewall.manage")?;
    blocking(move || {
        Firewall::of(&state).edit(change).map_err(bad)?;
        state.journal.info("firewall", &format!("{} {what}", who.user));
        Ok(done())
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsBody {
    refuse: Refuse,
    ban_minutes: u32,
}

async fn settings(State(state): State<Shared>, who: Authed, Json(b): Json<SettingsBody>) -> Result<Json<Changed>, ApiError> {
    edit(state, who, "changed the settings".to_owned(), move |c| c.set(b.refuse, b.ban_minutes)).await
}

async fn save(State(state): State<Shared>, who: Authed, Json(rule): Json<Rule>) -> Result<Json<Changed>, ApiError> {
    let what = if rule.id == 0 { "added a rule".to_owned() } else { format!("changed the rule {}", rule.id) };
    edit(state, who, what, move |c| c.put(&rule).map(|_| ())).await
}

async fn remove(State(state): State<Shared>, who: Authed, Path(id): Path<u32>) -> Result<Json<Changed>, ApiError> {
    edit(state, who, format!("removed the rule {id}"), move |c| c.remove(id)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShiftBody {
    up: bool,
}

async fn shift(
    State(state): State<Shared>,
    who: Authed,
    Path(id): Path<u32>,
    Json(b): Json<ShiftBody>,
) -> Result<Json<Changed>, ApiError> {
    edit(state, who, format!("moved the rule {id}"), move |c| c.shift(id, b.up)).await
}

/// Loads the rules; they are only kept if somebody confirms them in time.
async fn apply(State(state): State<Shared>, who: Authed) -> Result<Json<Waiting>, ApiError> {
    who.require(&state, "firewall.manage")?;
    blocking(move || {
        let pending = Firewall::of(&state).apply(CONFIRM_WITHIN).map_err(conflict)?;
        state.journal.warn(
            "firewall",
            &format!("{} loaded new rules, to be confirmed within {} s", who.user, pending.window),
        );
        Ok(Json(Waiting { seconds: pending.window, id: pending.id }))
    })
    .await
}

/// Since when the connection of a request is open.
struct Opened(Option<std::time::Instant>);

impl<S: Send + Sync> FromRequestParts<S> for Opened {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(parts.extensions.get::<ConnectInfo<crate::limits::Peer>>().map(|c| c.0.1)))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfirmBody {
    id: String,
}

/// Keeps the rules. A connection opened before they were loaded proves nothing (the packet filter lets it go on):
/// it is closed with the answer 425, and the browser asks again through a new one.
async fn confirm(
    State(state): State<Shared>,
    who: Authed,
    Opened(opened): Opened,
    Json(body): Json<ConfirmBody>,
) -> Result<Response, ApiError> {
    who.require(&state, "firewall.manage")?;
    blocking(move || {
        let firewall = Firewall::of(&state);
        if let (Some(opened), Some(pending)) = (opened, firewall.pending()) {
            let age = i64::try_from(opened.elapsed().as_millis()).unwrap_or(i64::MAX);
            if firewall::now_ms().saturating_sub(age) <= pending.since {
                let mut again = ApiError::new(StatusCode::TOO_EARLY, "ask again through a new connection").into_response();
                again.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("close"));
                return Ok(again);
            }
        }
        firewall.confirm(&body.id).map_err(conflict)?;
        state.journal.info("firewall", &format!("{} confirmed the rules: they are in force", who.user));
        Ok(done().into_response())
    })
    .await
}

async fn revert(State(state): State<Shared>, who: Authed) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "firewall.manage")?;
    blocking(move || {
        Firewall::of(&state).revert().map_err(conflict)?;
        state.journal.info("firewall", &format!("{} brought back the rules in force before", who.user));
        Ok(done())
    })
    .await
}

async fn off(State(state): State<Shared>, who: Authed) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "firewall.manage")?;
    blocking(move || {
        Firewall::of(&state).off().map_err(internal)?;
        state.journal.warn("firewall", &format!("{} turned the firewall off", who.user));
        Ok(done())
    })
    .await
}

async fn unban(State(state): State<Shared>, who: Authed, Path(ip): Path<IpAddr>) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "firewall.manage")?;
    blocking(move || {
        Firewall::of(&state).unban(ip).map_err(conflict)?;
        state.journal.info("firewall", &format!("{} let {ip} come back", who.user));
        Ok(done())
    })
    .await
}
