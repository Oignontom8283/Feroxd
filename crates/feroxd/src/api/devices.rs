//! The devices of the local network (see `devices`).

use super::{ApiError, Authed, Changed, Shared, blocking};
use crate::devices::{Action, Change, History, New, Overview, View, to_csv, tools};
use axum::Json;
use axum::Router;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

/// The routes of the devices.
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/network/devices", get(list).post(add))
        .route("/api/network/devices/{id}", get(show).put(change).delete(forget))
        .route("/api/network/devices/{id}/wake", post(wake))
        .route("/api/network/devices/{id}/ping", post(ping))
        .route("/api/network/devices/{id}/ports", post(ports))
        .route("/api/network/devices/{id}/trace", post(trace))
        .route("/api/network/scan", post(scan))
        .route("/api/network/accept", post(accept))
        .route("/api/network/export/{format}", get(export))
        .layer(DefaultBodyLimit::max(16 * 1024))
}

/// Looks and traces under way at once: they take seconds, and a small machine has little room.
static BUSY: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

fn place() -> Result<tokio::sync::SemaphorePermit<'static>, ApiError> {
    BUSY.try_acquire().map_err(|_| {
        ApiError::new(StatusCode::TOO_MANY_REQUESTS, "two of these are under way already: wait a moment")
    })
}

fn refused(e: String) -> ApiError {
    let status = if e.starts_with("no device ") { StatusCode::NOT_FOUND } else { StatusCode::BAD_REQUEST };
    ApiError::new(status, e)
}

async fn act(state: Shared, action: Action) -> Result<serde_json::Value, ApiError> {
    blocking(move || state.devices.act(&state.state_dir, &action).map_err(refused)).await
}

/// The device, and the address to reach it at.
async fn target(state: &Shared, id: String) -> Result<(View, IpAddr), ApiError> {
    let s = state.clone();
    let (view, _) = blocking(move || s.devices.show(&s.state_dir, &id).map_err(refused)).await?;
    let ip = view
        .ips
        .first()
        .copied()
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "no address is known for this device"))?;
    Ok((view, ip))
}

async fn list(State(state): State<Shared>, who: Authed) -> Result<Json<Overview>, ApiError> {
    who.require(&state, "devices.view")?;
    blocking(move || Ok(Json(state.devices.overview(&state.state_dir)))).await
}

#[derive(Serialize)]
struct Shown {
    device: View,
    history: History,
}

async fn show(State(state): State<Shared>, who: Authed, Path(id): Path<String>) -> Result<Json<Shown>, ApiError> {
    who.require(&state, "devices.view")?;
    blocking(move || {
        let (device, history) = state.devices.show(&state.state_dir, &id).map_err(refused)?;
        Ok(Json(Shown { device, history }))
    })
    .await
}

async fn add(State(state): State<Shared>, who: Authed, Json(new): Json<New>) -> Result<Json<serde_json::Value>, ApiError> {
    who.require(&state, "devices.manage")?;
    let view = act(state.clone(), Action::Add { new }).await?;
    let title = view.get("title").and_then(|t| t.as_str()).unwrap_or_default();
    state.journal.info("devices", &format!("{} added {title}", who.user));
    Ok(Json(view))
}

async fn change(
    State(state): State<Shared>,
    who: Authed,
    Path(device): Path<String>,
    Json(change): Json<Change>,
) -> Result<Json<serde_json::Value>, ApiError> {
    who.require(&state, "devices.manage")?;
    act(state, Action::Set { device, change }).await.map(Json)
}

async fn forget(State(state): State<Shared>, who: Authed, Path(device): Path<String>) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "devices.manage")?;
    let gone = act(state.clone(), Action::Forget { device }).await?;
    let title = gone.get("title").and_then(|t| t.as_str()).unwrap_or_default();
    state.journal.info("devices", &format!("{} removed {title} from the list", who.user));
    Ok(Json(Changed { ok: true, warning: None }))
}

async fn scan(State(state): State<Shared>, who: Authed) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "devices.manage")?;
    state.devices.ask_scan();
    Ok(Json(Changed { ok: true, warning: None }))
}

async fn accept(State(state): State<Shared>, who: Authed) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "devices.manage")?;
    act(state.clone(), Action::Accept).await?;
    state.journal.info("devices", &format!("{} accepted every device", who.user));
    Ok(Json(Changed { ok: true, warning: None }))
}

#[derive(Serialize)]
struct Woken {
    networks: usize,
}

async fn wake(State(state): State<Shared>, who: Authed, Path(id): Path<String>) -> Result<Json<Woken>, ApiError> {
    who.require(&state, "devices.manage")?;
    blocking(move || {
        let (view, _) = state.devices.show(&state.state_dir, &id).map_err(refused)?;
        let mac = view
            .mac
            .and_then(|m| m.parse().ok())
            .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "the hardware address of this device is not known"))?;
        let networks = tools::wake(state.runner.as_ref(), mac, &view.ips)
            .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
        state.journal.info("devices", &format!("{} woke {}", who.user, view.title));
        Ok(Json(Woken { networks }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct PingBody {
    count: u32,
}

impl Default for PingBody {
    fn default() -> Self {
        Self { count: 4 }
    }
}

async fn ping(
    State(state): State<Shared>,
    who: Authed,
    Path(id): Path<String>,
    Json(body): Json<PingBody>,
) -> Result<Json<tools::Ping>, ApiError> {
    who.require(&state, "devices.manage")?;
    let (view, ip) = target(&state, id).await?;
    let _place = place()?;
    let answer = blocking(move || Ok(tools::ping(state.runner.as_ref(), ip, body.count))).await?;
    Ok(Json(match answer {
        Ok(p) => p,
        // no program `ping` here
        Err(_) => tools::ping_tcp(ip, body.count, &view.ports).await,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PortsBody {
    /// `22,80,8000-8010`.
    ports: String,
    /// More than a thousand ports are looked at only when it is confirmed.
    #[serde(default)]
    confirm: bool,
}

#[derive(Serialize)]
struct Open {
    looked: usize,
    open: Vec<u16>,
}

async fn ports(
    State(state): State<Shared>,
    who: Authed,
    Path(id): Path<String>,
    Json(body): Json<PortsBody>,
) -> Result<Json<Open>, ApiError> {
    who.require(&state, "devices.manage")?;
    let ports = tools::parse_ports(&body.ports, tools::MAX_PORTS).map_err(refused)?;
    if ports.is_empty() {
        return Err(refused("which ports?".to_owned()));
    }
    if ports.len() > tools::WIDE && !body.confirm {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!("{} ports: this has to be confirmed", ports.len()),
        ));
    }
    let (view, ip) = target(&state, id).await?;
    let _place = place()?;
    let open = tools::open_ports(ip, &ports).await.map_err(refused)?;
    state.journal.info(
        "devices",
        &format!("{} looked at {} ports of {}", who.user, ports.len(), view.title),
    );
    let kept = Action::Ports {
        device: view.id,
        looked: body.ports,
        open: open.clone(),
    };
    act(state, kept).await?;
    Ok(Json(Open {
        looked: ports.len(),
        open,
    }))
}

async fn trace(State(state): State<Shared>, who: Authed, Path(id): Path<String>) -> Result<Json<Vec<tools::Hop>>, ApiError> {
    who.require(&state, "devices.manage")?;
    let (_, ip) = target(&state, id).await?;
    let _place = place()?;
    blocking(move || {
        tools::trace(state.runner.as_ref(), ip)
            .map(Json)
            .map_err(|e| ApiError::new(StatusCode::NOT_IMPLEMENTED, e))
    })
    .await
}

async fn export(State(state): State<Shared>, who: Authed, Path(format): Path<String>) -> Result<Response, ApiError> {
    who.require(&state, "devices.view")?;
    let all = blocking(move || Ok(state.devices.overview(&state.state_dir).devices)).await?;
    let (mime, name, text) = match format.as_str() {
        "csv" => ("text/csv; charset=utf-8", "attachment; filename=\"devices.csv\"", to_csv(&all)),
        "json" => (
            "application/json",
            "attachment; filename=\"devices.json\"",
            serde_json::to_string_pretty(&all).unwrap_or_default(),
        ),
        _ => return Err(ApiError::new(StatusCode::NOT_FOUND, "csv or json")),
    };
    Ok(([(header::CONTENT_TYPE, mime), (header::CONTENT_DISPOSITION, name)], text).into_response())
}
