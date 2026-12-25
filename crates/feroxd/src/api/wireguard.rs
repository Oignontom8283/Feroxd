//! The VPN (see `wireguard`).

use super::{ApiError, Authed, Changed, Shared, blocking};
use crate::wireguard::{Change, Live, Made, Scope, Vpn};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

/// The routes of the VPN.
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/vpn", get(status))
        .route("/api/vpn/settings", put(settings))
        .route("/api/vpn/peers", post(add))
        .route("/api/vpn/peers/{name}", delete(remove))
        .route("/api/vpn/peers/{name}/renew", post(renew))
        .route("/api/vpn/peers/{name}/enabled", post(enable))
        .route("/api/vpn/peers/{name}/config", get(config))
}

fn vpn(state: &Shared) -> Vpn<'_> {
    Vpn::new(state.runner.as_ref(), &state.state_dir, state.config_path())
}

fn bad(e: String) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, e)
}

#[derive(Serialize)]
struct PeerView {
    name: String,
    account: String,
    scope: Scope,
    address: Ipv4Addr,
    enabled: bool,
    endpoint: Option<String>,
    handshake: Option<i64>,
    received: u64,
    sent: u64,
}

#[derive(Serialize)]
struct View {
    /// The tools of WireGuard are here.
    installed: bool,
    /// The clients can be let further than this machine (the program of the firewall is here).
    can_route: bool,
    enabled: bool,
    /// The interface answers.
    running: bool,
    port: u16,
    subnet: String,
    endpoint: String,
    /// The name used when `endpoint` is empty.
    hostname: String,
    dns: String,
    route: bool,
    public: String,
    peers: Vec<PeerView>,
}

async fn status(State(state): State<Shared>, who: Authed) -> Result<Json<View>, ApiError> {
    who.require(&state, "vpn.view")?;
    blocking(move || {
        let vpn = vpn(&state);
        let now = vpn.state().map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let live = if now.server.enabled { vpn.live() } else { None };
        let of = |public: &str| live.iter().flatten().find(|l: &&Live| l.public == public).cloned();
        Ok(Json(View {
            installed: vpn.available(),
            can_route: vpn.can_route(),
            enabled: now.server.enabled,
            running: live.is_some(),
            port: now.server.port,
            subnet: now.server.subnet.to_string(),
            endpoint: now.server.endpoint,
            hostname: vpn.hostname(),
            dns: now.server.dns,
            route: now.server.route,
            public: now.server.public,
            peers: now
                .peers
                .into_iter()
                .map(|p| {
                    let l = of(&p.public);
                    PeerView {
                        endpoint: l.as_ref().and_then(|l| l.endpoint.clone()),
                        handshake: l.as_ref().and_then(|l| l.handshake),
                        received: l.as_ref().map_or(0, |l| l.received),
                        sent: l.as_ref().map_or(0, |l| l.sent),
                        name: p.name,
                        account: p.account,
                        scope: p.scope,
                        address: p.address,
                        enabled: p.enabled,
                    }
                })
                .collect(),
        }))
    })
    .await
}

async fn settings(State(state): State<Shared>, who: Authed, Json(change): Json<Change>) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "vpn.manage")?;
    blocking(move || {
        let warning = vpn(&state).set(&change).map_err(bad)?;
        let word = if change.enabled { "on" } else { "off" };
        state.journal.info("vpn", &format!("{} changed the VPN ({word}, port {})", who.user, change.port));
        Ok(Json(Changed { ok: true, warning }))
    })
    .await
}

/// The file of a new client, shown once.
#[derive(Serialize)]
struct MadeView {
    name: String,
    address: Ipv4Addr,
    config: String,
    qr: String,
}

fn shown(name: String, made: Made) -> Result<Json<MadeView>, ApiError> {
    let qr = crate::qr::qr_svg(&made.config).map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(MadeView { name, address: made.address, config: made.config, qr }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddBody {
    name: String,
    #[serde(default)]
    account: String,
    scope: Scope,
}

async fn add(State(state): State<Shared>, who: Authed, Json(body): Json<AddBody>) -> Result<Json<MadeView>, ApiError> {
    who.require(&state, "vpn.manage")?;
    blocking(move || {
        let made = vpn(&state).add(&body.name, &body.account, body.scope).map_err(bad)?;
        state.journal.info("vpn", &format!("{} added the client {} ({})", who.user, body.name, made.address));
        shown(body.name, made)
    })
    .await
}

async fn renew(State(state): State<Shared>, who: Authed, Path(name): Path<String>) -> Result<Json<MadeView>, ApiError> {
    who.require(&state, "vpn.manage")?;
    blocking(move || {
        let made = vpn(&state).renew(&name).map_err(bad)?;
        state.journal.info("vpn", &format!("{} gave new keys to the client {name}", who.user));
        shown(name, made)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnabledBody {
    enabled: bool,
}

async fn enable(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(body): Json<EnabledBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "vpn.manage")?;
    blocking(move || {
        vpn(&state).enable(&name, body.enabled).map_err(bad)?;
        let word = if body.enabled { "let in" } else { "shut out" };
        state.journal.info("vpn", &format!("{} {word} the client {name}", who.user));
        Ok(Json(Changed { ok: true, warning: None }))
    })
    .await
}

async fn remove(State(state): State<Shared>, who: Authed, Path(name): Path<String>) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "vpn.manage")?;
    blocking(move || {
        vpn(&state).remove(&name).map_err(bad)?;
        state.journal.info("vpn", &format!("{} removed the client {name}", who.user));
        Ok(Json(Changed { ok: true, warning: None }))
    })
    .await
}

/// The file of a client without its private key.
async fn config(State(state): State<Shared>, who: Authed, Path(name): Path<String>) -> Result<Json<serde_json::Value>, ApiError> {
    // it holds the preshared key: for who could make a new one anyway
    who.require(&state, "vpn.manage")?;
    blocking(move || Ok(Json(serde_json::json!({ "config": vpn(&state).config_of(&name).map_err(bad)? })))).await
}
