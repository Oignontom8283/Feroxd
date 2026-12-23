//! The second step of a login (a one-time code from an authenticator application), and setting it up.
//!
//! The code is asked after the password, for the accounts that have set one up. Where it is required (everywhere, or
//! for one account) and not set up yet, the login works but nothing else does until it is: `open_to_enrolling` lists
//! what stays open.

use super::{ApiError, Authed, Changed, Client, Shared, log_failed_login};
use crate::auth::{self, Credentials};
use crate::totp;
use crate::webusers::ADMIN;
use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::time::Duration;

/// What an account that must set up its code can still reach.
pub fn open_to_enrolling(path: &str) -> bool {
    path == "/api/me"
        || path == "/api/permissions"
        || path == "/api/logout"
        || path.starts_with("/api/me/totp")
}

/// The routes of the setting up.
pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/me/totp", get(status))
        .route("/api/me/totp/begin", post(begin))
        .route("/api/me/totp/confirm", post(confirm))
        .route("/api/me/totp/disable", post(disable))
        .route("/api/me/totp/recovery", post(recovery))
}

/// How the second step of a login went.
pub enum Step {
    /// Nothing more is asked, or the code was right.
    Pass,
    /// The code is asked.
    NeedCode,
    /// The code was wrong.
    Wrong,
}

/// Checking and using up a code happen under this lock: two requests with the same code cannot both pass.
static CODE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
const MAX_WRONG_CODES: u32 = 5;
const CODES_CLOSED_FOR: Duration = Duration::from_secs(15 * 60);

/// Wrong codes of each account, to stop a code being guessed from many addresses: five wrong ones close the second
/// step of that account for a quarter of an hour.
pub type WrongCodes =
    std::sync::Mutex<std::collections::HashMap<String, (std::time::Instant, u32)>>;

fn wrong_codes<T>(
    state: &Shared,
    work: impl FnOnce(&mut std::collections::HashMap<String, (std::time::Instant, u32)>) -> T,
) -> T {
    let mut map = state
        .wrong_codes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // an account that was left alone is forgotten
    map.retain(|_, (since, _)| since.elapsed() < CODES_CLOSED_FOR);
    work(&mut map)
}

/// Checks the one-time code of an account that has one (a recovery code does as well, once).
pub async fn second_step(state: &Shared, user: &str, code: &str, ip: IpAddr) -> Step {
    if state
        .webusers
        .get(user)
        .ok()
        .flatten()
        .filter(crate::webusers::Record::has_totp)
        .is_none()
    {
        return Step::Pass;
    }
    if code.trim().is_empty() {
        return Step::NeedCode;
    }
    if wrong_codes(state, |m| {
        m.get(user).is_some_and(|(_, n)| *n >= MAX_WRONG_CODES)
    }) {
        state.journal.warn(
            "login",
            &format!("the code of {user} is closed for a while: too many wrong ones"),
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        return Step::Wrong;
    }
    let passed = {
        let _one_at_a_time = CODE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // read again under the lock: what an earlier request used is seen
        let record = state
            .webusers
            .get(user)
            .ok()
            .flatten()
            .filter(crate::webusers::Record::has_totp);
        record.is_some_and(|record| {
            let fingerprint = totp::fingerprint(code);
            if let Some(step) = totp::verify(
                &record.totp_secret,
                code,
                auth::unix_now(),
                record.totp_last,
            ) {
                // a code that could not be marked as used is not accepted
                state
                    .webusers
                    .set_second_step(user, |s| s.last = step)
                    .is_ok()
            } else if record.totp_recovery.contains(&fingerprint) {
                let used = state
                    .webusers
                    .set_second_step(user, |s| s.recovery.retain(|f| *f != fingerprint))
                    .is_ok();
                if used {
                    state
                        .journal
                        .warn("login", &format!("{user} used a recovery code"));
                }
                used
            } else {
                false
            }
        })
    };
    if passed {
        wrong_codes(state, |m| m.remove(user));
        return Step::Pass;
    }
    wrong_codes(state, |m| {
        let entry = m
            .entry(user.to_owned())
            .or_insert((std::time::Instant::now(), 0));
        entry.1 += 1;
    });
    log_failed_login(state, ip, user);
    tokio::time::sleep(Duration::from_millis(300)).await;
    Step::Wrong
}

#[derive(Serialize)]
struct Status {
    /// An authenticator is set up.
    enabled: bool,
    /// The account must have one.
    required: bool,
    /// Recovery codes not used yet.
    recovery_left: usize,
}

async fn status(State(state): State<Shared>, who: Authed) -> Json<Status> {
    let record = state
        .webusers
        .get(&who.user)
        .ok()
        .flatten()
        .unwrap_or_default();
    Json(Status {
        enabled: record.has_totp(),
        required: state.totp_required_for(&who.user),
        recovery_left: record.totp_recovery.len(),
    })
}

#[derive(Serialize)]
struct Begun {
    /// The secret, to type in an application that cannot read the picture.
    secret: String,
    /// The address an application reads.
    uri: String,
    /// The same, as a QR code (an SVG image).
    qr: String,
}

fn internal(e: &str) -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e)
}

/// Makes a secret for an authenticator. Nothing changes for the login until a code of it is confirmed.
async fn begin(State(state): State<Shared>, who: Authed) -> Result<Json<Begun>, ApiError> {
    if state.credentials() == Credentials::Open {
        return Err(ApiError::new(StatusCode::CONFLICT, "login is disabled"));
    }
    if state.totp_enabled_for(&who.user) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "a one-time code is already set up: turn it off first",
        ));
    }
    let secret = totp::new_secret().map_err(|e| internal(&e))?;
    state
        .webusers
        .set_second_step(&who.user, |s| s.pending.clone_from(&secret))
        .map_err(|e| internal(&e))?;
    let uri = totp::otpauth_uri(&who.user, "Feroxd", &secret);
    let qr = crate::qr::qr_svg(&uri).map_err(|e| internal(&e))?;
    Ok(Json(Begun { secret, uri, qr }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CodeBody {
    code: String,
}

#[derive(Serialize)]
struct Confirmed {
    /// To keep: each opens the account once, if the authenticator is lost. Shown this once.
    recovery: Vec<String>,
}

/// Turns the code on once the person has typed one from their application.
async fn confirm(
    State(state): State<Shared>,
    who: Authed,
    Json(body): Json<CodeBody>,
) -> Result<Json<Confirmed>, ApiError> {
    let record = state
        .webusers
        .get(&who.user)
        .ok()
        .flatten()
        .unwrap_or_default();
    if record.totp_pending.is_empty() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "no secret is being set up: start again",
        ));
    }
    let Some(step) = totp::verify(&record.totp_pending, &body.code, auth::unix_now(), 0) else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "this code is not the right one: check the time of the phone and try the next code",
        ));
    };
    let (given, kept) = totp::new_recovery_codes().map_err(|e| internal(&e))?;
    state
        .webusers
        .set_second_step(&who.user, |s| {
            s.secret = std::mem::take(&mut s.pending);
            s.recovery = kept;
            s.last = step;
        })
        .map_err(|e| internal(&e))?;
    state
        .journal
        .info("login", &format!("{} set up a one-time code", who.user));
    Ok(Json(Confirmed { recovery: given }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordBody {
    password: String,
}

/// The password of the account, to check before something that weakens the login.
async fn password_is(
    state: &Shared,
    ip: IpAddr,
    user: &str,
    password: String,
) -> Result<(), ApiError> {
    if let Err(wait) = state.limiter.check(ip) {
        let mut err = ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too many attempts, try again later",
        );
        err.retry_after = Some(wait.as_secs() + 1);
        return Err(err);
    }
    let hash = if user == ADMIN {
        match state.credentials() {
            Credentials::Password(h) => Some(h),
            Credentials::Open => None,
        }
    } else {
        state
            .webusers
            .get(user)
            .ok()
            .flatten()
            .map(|r| r.hashed_password)
            .filter(|h| !h.is_empty())
    };
    let ok = match hash {
        Some(h) => auth::verify_gated(h, password).await.ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "busy, try again in a moment",
            )
        })?,
        None => false,
    };
    if ok {
        state.limiter.refund(ip);
        Ok(())
    } else {
        log_failed_login(state, ip, user);
        Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "the password is not the right one",
        ))
    }
}

/// Turns the code off (not where it is required).
async fn disable(
    State(state): State<Shared>,
    Client(ip): Client,
    who: Authed,
    Json(body): Json<PasswordBody>,
) -> Result<Json<Changed>, ApiError> {
    if state.totp_required_for(&who.user) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "the one-time code is required of this account",
        ));
    }
    password_is(&state, ip, &who.user, body.password).await?;
    state
        .webusers
        .set_second_step(&who.user, |s| *s = crate::webusers::SecondStep::default())
        .map_err(|e| internal(&e))?;
    state.journal.info(
        "login",
        &format!("{} turned the one-time code off", who.user),
    );
    Ok(Json(Changed {
        ok: true,
        warning: None,
    }))
}

/// New recovery codes (the old ones stop working).
async fn recovery(
    State(state): State<Shared>,
    Client(ip): Client,
    who: Authed,
    Json(body): Json<PasswordBody>,
) -> Result<Json<Confirmed>, ApiError> {
    if !state.totp_enabled_for(&who.user) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "no one-time code is set up",
        ));
    }
    password_is(&state, ip, &who.user, body.password).await?;
    let (given, kept) = totp::new_recovery_codes().map_err(|e| internal(&e))?;
    state
        .webusers
        .set_second_step(&who.user, |s| s.recovery = kept)
        .map_err(|e| internal(&e))?;
    Ok(Json(Confirmed { recovery: given }))
}
