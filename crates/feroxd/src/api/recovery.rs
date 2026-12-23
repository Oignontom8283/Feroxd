//! One-time links to choose a new password (see `links`): made by an administrator for an account, opened by the
//! person it is for without logging in.

use super::{
    ApiError, Authed, Changed, Client, Shared, blocking, config, log_failed_login, samba_error,
    samba_of,
};
use crate::accounts::Accounts;
use crate::auth::{self, Credentials};
use crate::links::{DEFAULT_MINUTES, Links};
use crate::webusers::ADMIN;
use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// The routes of the links.
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/users/{name}/link", post(make))
        .route("/api/link/{token}", get(look))
        .route("/api/link/redeem", post(redeem))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MakeBody {
    /// How long it works, in minutes (a quarter of an hour by default).
    #[serde(default)]
    minutes: Option<u32>,
    /// The address of the interface as the person will reach it (`https://nas.example.org`, `http://192.168.1.200`).
    base: String,
    /// Opening it also forgets the one-time code of the account.
    #[serde(default)]
    reset_totp: bool,
}

#[derive(Serialize)]
struct Made {
    /// The address to send.
    url: String,
    /// The same, as a QR code (an SVG image).
    qr: String,
    /// When it ends (seconds since 1970).
    expires: u64,
}

/// Checks the address the link is built on: one that can be opened, nothing that could be a trick in a text.
pub fn check_base(base: &str) -> Result<String, String> {
    let base = base.trim().trim_end_matches('/');
    let good = (base.starts_with("http://") || base.starts_with("https://"))
        && base.len() <= 200
        && base.len() > 8
        && !base.contains(['#', '?', ' ', '"', '\'', '<', '>', '\\'])
        && base.chars().all(|c| !c.is_control());
    if good {
        Ok(base.to_owned())
    } else {
        Err(
            "the address must look like https://nas.example.org or http://192.168.1.200:8080"
                .to_owned(),
        )
    }
}

/// The address of a link.
#[must_use]
pub fn url_of(base: &str, token: &str) -> String {
    format!("{base}/#/link/{token}")
}

async fn make(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(body): Json<MakeBody>,
) -> Result<Json<Made>, ApiError> {
    who.require(&state, "users.manage")?;
    // an account is opened only by somebody who can do all it can do (the administrator can do everything)
    who.outranks(&state, &name)?;
    if name == ADMIN {
        if !state.admin_enabled() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "the administrator is turned off (admin_enabled in the configuration file)",
            ));
        }
    } else if state.webusers.get(&name).ok().flatten().is_none() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("{name} has no login for the interface"),
        ));
    }
    let base = check_base(&body.base).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    let minutes = body.minutes.unwrap_or(DEFAULT_MINUTES);
    let (token, expires) = Links::in_dir(&state.state_dir)
        .create(&name, minutes, body.reset_totp, auth::unix_now())
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    state.journal.warn(
        "accounts",
        &format!(
            "{} made a one-time link for {name} ({minutes} minutes)",
            who.user
        ),
    );
    let url = url_of(&base, &token);
    let qr =
        crate::qr::qr_svg(&url).map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(Made { url, qr, expires }))
}

#[derive(Serialize)]
struct Looked {
    /// Whose it is.
    user: String,
    /// When it ends (seconds since 1970).
    expires: u64,
    /// How a password must be, for the form.
    password_min_length: u16,
    password_max_length: u16,
    password_level: auth::PasswordLevel,
}

/// A wrong token counts like a wrong password: it cannot be guessed at.
fn refuse(state: &Shared, ip: std::net::IpAddr) -> ApiError {
    log_failed_login(state, ip, "(one-time link)");
    ApiError::new(StatusCode::NOT_FOUND, "this link does not work (any more)")
}

fn too_many(wait: Duration) -> ApiError {
    let mut err = ApiError::new(
        StatusCode::TOO_MANY_REQUESTS,
        "too many attempts, try again later",
    );
    err.retry_after = Some(wait.as_secs() + 1);
    err
}

/// Whose a link is, so that the page can say it before the password is chosen.
async fn look(
    State(state): State<Shared>,
    Client(ip): Client,
    Path(token): Path<String>,
) -> Result<Json<Looked>, ApiError> {
    state.limiter.check(ip).map_err(too_many)?;
    let Some(link) = Links::in_dir(&state.state_dir).peek(&token, auth::unix_now()) else {
        return Err(refuse(&state, ip));
    };
    // a link that exists is not a guess
    state.limiter.refund(ip);
    let policy = state.policy_for(&link.user);
    Ok(Json(Looked {
        user: link.user,
        expires: link.expires,
        password_min_length: policy.min,
        password_max_length: policy.max,
        password_level: policy.level,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RedeemBody {
    token: String,
    password: String,
}

/// Chooses a new password with a link. The link is used up, the other logins of the account end.
async fn redeem(
    State(state): State<Shared>,
    Client(ip): Client,
    Json(body): Json<RedeemBody>,
) -> Result<Json<Changed>, ApiError> {
    state.limiter.check(ip).map_err(too_many)?;
    blocking(move || {
        let links = Links::in_dir(&state.state_dir);
        let Some(link) = links.peek(&body.token, auth::unix_now()) else {
            return Err(refuse(&state, ip));
        };
        // a link that exists is not a guess
        state.limiter.refund(ip);
        let user = link.user.clone();
        // a password that is too weak is told before the link is used up
        state
            .policy_for(&user)
            .check(&body.password)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
        if user == ADMIN && !state.admin_enabled() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "the administrator is turned off",
            ));
        }
        if links.consume(&body.token, auth::unix_now()).is_none() {
            return Err(refuse(&state, ip));
        }
        let internal = |e: String| {
            state
                .journal
                .error("accounts", &format!("one-time link of {user}: {e}"));
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e)
        };
        if user == ADMIN {
            let hash = auth::hash_password(&body.password).map_err(|e| internal(e.to_string()))?;
            config::store_hashed_password(&state.config_path, &hash)
                .map_err(|e| internal(e.to_string()))?;
            state.set_credentials(Credentials::Password(hash));
            if let Err(e) =
                crate::accounts::sync_admin_account(state.runner.as_ref(), &body.password, false)
            {
                state.journal.warn(
                    "accounts",
                    &format!("the password of the administrator for the shares: {e}"),
                );
            }
        } else {
            let samba = samba_of(&state);
            Accounts::new(
                state.runner.as_ref(),
                &samba,
                &state.webusers,
                state.account_files.0.clone(),
                state.account_files.1.clone(),
            )
            .with_policy(state.policy())
            .with_require_totp(state.totp_global())
            .with_shares(&state.shares)
            .set_password(&user, &body.password, true)
            .map_err(|e| {
                state
                    .journal
                    .warn("accounts", &format!("one-time link of {user}: {e}"));
                samba_error(e)
            })?;
        }
        if link.reset_totp {
            state
                .webusers
                .set_second_step(&user, |s| *s = crate::webusers::SecondStep::default())
                .map_err(internal)?;
        }
        state.sessions.revoke_user(&user);
        crate::webdav::remembered().forget_all();
        state.journal.warn(
            "accounts",
            &format!("{user} chose a new password with a one-time link"),
        );
        Ok(Json(Changed {
            ok: true,
            warning: None,
        }))
    })
    .await
}
