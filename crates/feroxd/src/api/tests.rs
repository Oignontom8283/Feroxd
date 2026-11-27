#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use axum::body::Body;
use axum::http::Request;
use feroxd_sys::source::FakeFs;
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

const PASSWORD: &str = "a long test password";

/// The reference NAS: the system is the `debian` directory of the RAID volume `md0`, which is built on
/// the third partition of both disks. A third, untouched disk has just been plugged in.
fn reference_nas() -> FakeFs {
    let mut fs = FakeFs::new()
        .with("/proc/sys/kernel/hostname", "nas\n")
        .with("/proc/uptime", "3600.50 3000.00\n")
        .with("/proc/loadavg", "0.10 0.20 0.30 1/100 999\n")
        .with(
            "/proc/meminfo",
            "MemTotal: 511504 kB\nMemFree: 200000 kB\nMemAvailable: 400000 kB\nSwapTotal: 1048572 kB\nSwapFree: 1048000 kB\n",
        )
        .with(
            "/proc/self/mountinfo",
            "22 1 9:0 /debian / rw - ext4 /dev/md0 rw\n35 22 9:0 / /media/md0 rw - ext4 /dev/md0 rw\n",
        )
        .with("/sys/block/md0/size", "33554432\n")
        .with("/sys/block/md0/dev", "9:0\n");
    for (disk, minor) in [("sda", 0_u32), ("sdb", 16)] {
        let b = format!("/sys/block/{disk}");
        fs = fs
            .with(&format!("{b}/size"), "976773168\n")
            .with(&format!("{b}/dev"), &format!("8:{minor}\n"));
        for (n, start, size) in [(1_u32, 2048, 33_554_432_u64), (3, 33_818_624, 942_954_544)] {
            let p = format!("{b}/{disk}{n}");
            fs = fs
                .with(&format!("{p}/partition"), &format!("{n}\n"))
                .with(&format!("{p}/dev"), &format!("8:{}\n", minor + n))
                .with(&format!("{p}/start"), &format!("{start}\n"))
                .with(&format!("{p}/size"), &format!("{size}\n"));
            if n == 3 {
                fs = fs.with(&format!("{p}/holders/md0"), "");
            }
        }
    }
    fs.with("/sys/block/sdc/size", "1953525168\n")
        .with("/sys/block/sdc/dev", "8:32\n")
}

fn password() -> Credentials {
    Credentials::Password(crate::auth::hash_password(PASSWORD).unwrap())
}

fn state_with(source: FakeFs, credentials: Credentials) -> Shared {
    AppState::new(
        Journal::memory_only(),
        credentials,
        Arc::new(source),
        Duration::from_secs(3600),
        vec![Anchor::new("/var/lib/feroxd", "the data of Feroxd")],
    )
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, HeaderMap, Value) {
    let response = app.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (parts.status, parts.headers, json)
}

fn login_request(password: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/api/login")
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({ "password": password }).to_string(),
        ))
        .unwrap()
}

fn get(uri: &str, cookie: Option<&str>) -> Request<Body> {
    let mut b = Request::builder().method("GET").uri(uri);
    if let Some(c) = cookie {
        b = b.header("cookie", c);
    }
    b.body(Body::empty()).unwrap()
}

async fn logged_in(app: &Router) -> String {
    let (status, headers, _) = send(app, login_request(PASSWORD)).await;
    assert_eq!(status, StatusCode::OK);
    let set = headers.get("set-cookie").unwrap().to_str().unwrap();
    set.split(';').next().unwrap().to_owned()
}

#[tokio::test(flavor = "current_thread")]
async fn health_is_public() {
    let app = router(state_with(reference_nas(), password()));
    let (status, _, body) = send(&app, get("/api/health", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
}

#[tokio::test(flavor = "current_thread")]
async fn everything_else_needs_a_session() {
    let app = router(state_with(reference_nas(), password()));
    for uri in ["/api/summary", "/api/journal", "/api/tasks"] {
        let (status, _, body) = send(&app, get(uri, None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
        assert_eq!(body["error"], "login required");
        let (status, _, _) = send(&app, get(uri, Some("feroxd_session=forged"))).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{uri} with a forged cookie"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_wrong_password_is_refused_without_a_cookie() {
    let app = router(state_with(reference_nas(), password()));
    let (status, headers, _) = send(&app, login_request("not the password")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.get("set-cookie").is_none());
}

#[tokio::test(flavor = "current_thread")]
async fn a_good_login_opens_the_summary_and_logout_closes_it() {
    let app = router(state_with(reference_nas(), password()));
    let cookie = logged_in(&app).await;

    let (status, headers, body) = send(&app, get("/api/summary", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get("cache-control").unwrap(), "no-store");
    assert_eq!(body["hostname"], "nas");
    assert_eq!(body["uptime_seconds"], 3600);
    assert_eq!(body["memory"]["total_kib"], 511_504);
    assert_eq!(body["memory"]["used_kib"], 511_504 - 400_000);
    assert!((body["load"][0].as_f64().unwrap() - 0.1).abs() < 1e-9);
    assert_eq!(body["warnings"].as_array().unwrap().len(), 0);

    let (status, _, _) = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/logout")
            .header("cookie", &cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(&app, get("/api/summary", Some(&cookie))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "current_thread")]
async fn the_disk_in_use_is_protected_and_the_new_disk_is_not() {
    let app = router(state_with(reference_nas(), password()));
    let cookie = logged_in(&app).await;
    let (_, _, body) = send(&app, get("/api/summary", Some(&cookie))).await;
    let disks = body["disks"].as_array().unwrap();
    let by_name = |n: &str| disks.iter().find(|d| d["name"] == n).unwrap();

    // md0: the running system, mounted twice.
    let md0 = by_name("md0");
    assert_eq!(md0["kind"], "raid");
    assert_eq!(md0["protected"], true);
    assert_eq!(md0["mounted_at"], serde_json::json!(["/", "/media/md0"]));

    // sda and sdb: nothing is mounted from them directly, but their third partition is a RAID member.
    for name in ["sda", "sdb"] {
        let d = by_name(name);
        assert_eq!(d["protected"], true, "{name} carries the system volume");
        assert_eq!(d["mounted_at"], serde_json::json!([]));
        let p3 = &d["partitions"][1];
        assert_eq!(p3["held_by"], serde_json::json!(["md0"]));
        assert_eq!(d["partitions"][0]["held_by"], serde_json::json!([]));
    }

    // The reasons are explained to the user.
    let reasons = |v: &Value| -> Vec<String> {
        v["protected_reasons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r.as_str().unwrap().to_owned())
            .collect()
    };
    assert!(
        reasons(md0)
            .iter()
            .any(|r| r.contains("the running system"))
    );
    assert!(
        reasons(md0)
            .iter()
            .any(|r| r.contains("the data of Feroxd"))
    );
    let sda = by_name("sda");
    assert!(
        reasons(sda).iter().any(|r| r.contains("sda3")),
        "{:?}",
        reasons(sda)
    );
    let sda3 = &sda["partitions"][1];
    assert_eq!(sda3["protected"], true);
    assert!(reasons(sda3).iter().any(|r| r.contains("(through md0)")));
    assert!(reasons(sda3).iter().any(|r| r == "used by md0"));
    // the first partition is free even though its disk carries the system
    assert_eq!(sda["partitions"][0]["protected"], false);
    assert!(reasons(&sda["partitions"][0]).is_empty());
    assert_eq!(body["protected_places"][0]["path"], "/");
    assert!(
        body["protected_places"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["path"] == "/var/lib/feroxd")
    );

    // sdc: untouched, free to use.
    let sdc = by_name("sdc");
    assert_eq!(sdc["protected"], false);
    assert!(reasons(sdc).is_empty());
    assert_eq!(sdc["size_bytes"], 1_953_525_168_u64 * 512);
}

#[tokio::test(flavor = "current_thread")]
async fn nothing_is_called_free_when_the_mount_table_cannot_be_read() {
    let source = FakeFs::new()
        .with("/sys/block/sdc/size", "1953525168\n")
        .with("/sys/block/sdc/dev", "8:32\n");
    let app = router(state_with(source, password()));
    let cookie = logged_in(&app).await;
    let (status, _, body) = send(&app, get("/api/summary", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["disks"][0]["protected"], true);
    let warnings: Vec<&str> = body["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        warnings.iter().any(|w| w.starts_with("mounts:")),
        "{warnings:?}"
    );
    assert!(warnings.iter().any(|w| w.starts_with("hostname:")));
    assert!(body["hostname"].is_null() && body["memory"].is_null());
}

#[tokio::test(flavor = "current_thread")]
async fn too_many_wrong_passwords_pause_logins_even_for_the_right_one() {
    let mut state = state_with(reference_nas(), password());
    Arc::get_mut(&mut state).unwrap().limiter = LoginLimiter::new(2, Duration::from_secs(60));
    let app = router(state);
    for _ in 0..2 {
        let (status, _, _) = send(&app, login_request("wrong")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, headers, _) = send(&app, login_request(PASSWORD)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(headers.get("retry-after").is_some());
}

#[tokio::test(flavor = "current_thread")]
async fn without_authentication_everything_is_open() {
    let app = router(state_with(reference_nas(), Credentials::Open));
    let (status, _, body) = send(&app, get("/api/health", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["auth"], "none");
    for uri in ["/api/summary", "/api/journal", "/api/tasks"] {
        let (status, _, _) = send(&app, get(uri, None)).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
    }
    // logging in is harmless and needs no password
    let (status, headers, _) = send(&app, login_request("")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get("set-cookie").is_none());
}

#[tokio::test(flavor = "current_thread")]
async fn health_tells_how_people_log_in() {
    let app = router(state_with(reference_nas(), password()));
    let (_, _, body) = send(&app, get("/api/health", None)).await;
    assert_eq!(body["auth"], "password");
}

#[tokio::test(flavor = "current_thread")]
async fn a_malformed_login_is_a_client_error() {
    let app = router(state_with(reference_nas(), password()));
    let request = Request::builder()
        .method("POST")
        .uri("/api/login")
        .header("content-type", "application/json")
        .body(Body::from("{\"pass\": 1}"))
        .unwrap();
    let (status, _, _) = send(&app, request).await;
    assert!(status.is_client_error(), "{status}");
}

#[tokio::test(flavor = "current_thread")]
async fn tasks_and_journal_are_visible_to_the_administrator() {
    let state = state_with(reference_nas(), password());
    let task = state.tasks.start("Create share Public");
    task.log("writing the configuration");
    task.stop("Samba is a version Feroxd does not know");
    let app = router(state);
    let cookie = logged_in(&app).await;

    let (_, _, tasks) = send(&app, get("/api/tasks", Some(&cookie))).await;
    assert_eq!(tasks[0]["title"], "Create share Public");
    assert_eq!(tasks[0]["state"], "stopped");
    assert_eq!(
        tasks[0]["detail"],
        "Samba is a version Feroxd does not know"
    );

    let (_, _, journal) = send(&app, get("/api/journal?limit=3", Some(&cookie))).await;
    assert!(journal.as_array().unwrap().len() <= 3);
    let (_, _, all) = send(&app, get("/api/journal?limit=1000", Some(&cookie))).await;
    assert!(
        all.as_array()
            .unwrap()
            .iter()
            .any(|e| e["source"] == "login")
    );
}

#[test]
fn cookies_are_found_among_others() {
    let mut headers = HeaderMap::new();
    headers.append(
        header::COOKIE,
        HeaderValue::from_static("a=1; feroxd_session=abc; b=2"),
    );
    headers.append(header::COOKIE, HeaderValue::from_static("c=3"));
    assert_eq!(
        cookie_value(&headers, "feroxd_session").as_deref(),
        Some("abc")
    );
    assert_eq!(cookie_value(&headers, "c").as_deref(), Some("3"));
    assert_eq!(cookie_value(&headers, "missing"), None);
    assert_eq!(cookie_value(&HeaderMap::new(), "a"), None);
}

fn status_json(src: &FakeFs) -> String {
    serde_json::to_string_pretty(&crate::machine::collect_summary(src, Duration::ZERO, &[]))
        .unwrap()
}

#[test]
fn the_status_command_prints_valid_json_even_when_nothing_can_be_read() {
    let full: Value = serde_json::from_str(&status_json(&reference_nas())).unwrap();
    assert_eq!(full["hostname"], "nas");
    assert!(full["disks"].as_array().unwrap().len() >= 3);
    let empty: Value = serde_json::from_str(&status_json(&FakeFs::new())).unwrap();
    assert!(empty["hostname"].is_null());
    assert!(!empty["warnings"].as_array().unwrap().is_empty());
}
