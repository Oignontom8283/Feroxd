#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use axum::body::Body;
use axum::http::Request;
use feroxd_sys::source::FakeFs;
use http_body_util::BodyExt;
use serde_json::Value;
use std::path::Path;
use tower::ServiceExt;

const PASSWORD: &str = "a long test password";

/// The reference NAS: the system is the `debian` directory of the RAID volume `md0`, which is built on
/// the third partition of both disks. A third, untouched disk has just been plugged in.
fn reference_nas() -> FakeFs {
    reference_nas_without_room().with_usage(
        "/media/md0",
        500_000_000_000,
        120_000_000_000,
        380_000_000_000,
    )
}

/// The same machine, but the room left on its volume cannot be read.
fn reference_nas_without_room() -> FakeFs {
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
        crate::config::Config::default().settings(Path::new("/etc/feroxd/config.toml")),
        PathBuf::from("/nonexistent/feroxd/config.toml"),
        Arc::new(source),
        Arc::new(feroxd_sys::exec::fake::FakeRunner::new()),
        Duration::from_secs(3600),
        vec![
            Anchor::system("/", "the running system"),
            Anchor::new("/var/lib/feroxd", "the data of Feroxd"),
        ],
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

// -------------------------------------------------------------------------------------------------- Samba

fn request(method: &str, uri: &str, cookie: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        b = b.header("cookie", c);
    }
    match body {
        Some(json) => b
            .header("content-type", "application/json")
            .body(Body::from(json.to_string()))
            .unwrap(),
        None => b.body(Body::empty()).unwrap(),
    }
}

/// An application whose Samba is a fake one, prepared (or not) for Feroxd, on the reference NAS where
/// `/media/md0/Public` is a folder of the data volume and `/media/md0/debian` is the system.
fn samba_app(dir: &Path, prepared: bool) -> (Router, Shared) {
    use crate::samba::testing::{SMB_CONF, include_in, main_in, samba_runner};
    std::fs::write(main_in(dir), SMB_CONF).unwrap();
    let source = reference_nas().with("/media/md0/Public/readme.txt", "");
    let mut state = state_with(source, password());
    {
        let inner = Arc::get_mut(&mut state).unwrap();
        inner.runner = Arc::new(samba_runner(dir, "4.17.12"));
        inner.samba_files = (main_in(dir), include_in(dir));
        inner.shares = crate::shares::ShareFile::new(dir.join("shares.toml"));
    }
    if prepared {
        samba_of(&state).enable(false).unwrap();
    }
    (router(state.clone()), state)
}

fn photos_body(path: &str) -> Value {
    serde_json::json!({
        "name": "Photos",
        "path": path,
        "description": "Family photos",
        "access": { "maman": "r" }
    })
}

#[tokio::test(flavor = "current_thread")]
async fn the_samba_endpoints_need_a_session() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = samba_app(dir.path(), true);
    for (method, uri) in [
        ("GET", "/api/samba"),
        ("POST", "/api/shares"),
        ("DELETE", "/api/shares/Public"),
    ] {
        let body = (method == "POST").then(|| photos_body("/media/md0/Public"));
        let (status, _, _) = send(&app, request(method, uri, None, body)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_share_is_created_listed_and_removed_through_the_api() {
    let dir = tempfile::tempdir().unwrap();
    let (app, state) = samba_app(dir.path(), true);
    let cookie = logged_in(&app).await;

    let (status, _, overview) = send(&app, get("/api/samba", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(overview["status"]["support"], "full");
    assert_eq!(overview["status"]["include_enabled"], true);
    assert!(overview["shares"].as_array().unwrap().is_empty());
    assert_eq!(
        overview["foreign"][0]["name"], "Public",
        "a share written in smb.conf by hand"
    );
    assert!(overview["file"].as_str().unwrap().ends_with("shares.toml"));

    let create = request(
        "POST",
        "/api/shares",
        Some(&cookie),
        Some(photos_body("/media/md0/Public")),
    );
    let (status, _, body) = send(&app, create).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true);

    let (_, _, overview) = send(&app, get("/api/samba", Some(&cookie))).await;
    let shares = overview["shares"].as_array().unwrap();
    let photos = shares.iter().find(|s| s["name"] == "Photos").unwrap();
    assert_eq!(photos["path"], "/media/md0/Public");
    assert_eq!(photos["access"]["maman"], "r");
    assert_eq!(photos["services"][0], "smb");
    let written = std::fs::read_to_string(dir.path().join("shares.toml")).unwrap();
    assert!(
        written.contains("[share.Photos]") && written.contains("maman = \"r\""),
        "{written}"
    );
    let samba = std::fs::read_to_string(crate::samba::testing::include_in(dir.path())).unwrap();
    assert!(
        samba.contains("valid users = maman") && samba.contains("read only = yes"),
        "{samba}"
    );

    let remove = request("DELETE", "/api/shares/Photos", Some(&cookie), None);
    let (status, _, _) = send(&app, remove).await;
    assert_eq!(status, StatusCode::OK);
    let (_, _, overview) = send(&app, get("/api/samba", Some(&cookie))).await;
    assert!(overview["shares"].as_array().unwrap().is_empty());

    let journal = state.journal.recent(50);
    assert!(
        journal
            .iter()
            .any(|e| e.source == "shares" && e.message.contains("created"))
    );
    assert!(
        journal
            .iter()
            .any(|e| e.source == "shares" && e.message.contains("removed"))
    );
}

#[tokio::test(flavor = "current_thread")]
async fn the_guard_decides_which_places_can_be_shared() {
    let dir = tempfile::tempdir().unwrap();
    let (app, state) = samba_app(dir.path(), true);
    let cookie = logged_in(&app).await;
    for path in [
        "/media/md0/debian",
        "/media/md0/debian/etc",
        "/media/md0",
        "/",
    ] {
        let create = request(
            "POST",
            "/api/shares",
            Some(&cookie),
            Some(photos_body(path)),
        );
        let (status, _, body) = send(&app, create).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {body}");
        assert!(
            body["error"].as_str().unwrap().contains("protected"),
            "{body}"
        );
    }
    let missing = request(
        "POST",
        "/api/shares",
        Some(&cookie),
        Some(photos_body("/media/md0/nothing")),
    );
    let (status, _, body) = send(&app, missing).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        samba_of(&state)
            .shares()
            .unwrap()
            .iter()
            .all(|s| s.name != "Photos"),
        "a refused request changes nothing"
    );
    assert!(
        state
            .journal
            .recent(50)
            .iter()
            .any(|e| e.message.contains("refused"))
    );
}

#[tokio::test(flavor = "current_thread")]
async fn mistakes_get_the_right_status() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = samba_app(dir.path(), true);
    let cookie = logged_in(&app).await;
    let post = |body: Value| request("POST", "/api/shares", Some(&cookie), Some(body));

    let mut bad_name = photos_body("/media/md0/Public");
    bad_name["name"] = "a/b".into();
    assert_eq!(send(&app, post(bad_name)).await.0, StatusCode::BAD_REQUEST);

    let mut taken = photos_body("/media/md0/Public");
    taken["name"] = "public".into();
    assert_eq!(send(&app, post(taken)).await.0, StatusCode::CONFLICT);

    let mut unknown = photos_body("/media/md0/Public");
    unknown["writeable"] = true.into();
    assert!(send(&app, post(unknown)).await.0.is_client_error());

    let not_ours = request("DELETE", "/api/shares/Public", Some(&cookie), None);
    assert_eq!(
        send(&app, not_ours).await.0,
        StatusCode::NOT_FOUND,
        "a share of smb.conf is not one of ours"
    );
    let missing = request("DELETE", "/api/shares/Nothing", Some(&cookie), None);
    assert_eq!(send(&app, missing).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "current_thread")]
async fn an_unprepared_samba_explains_what_to_do() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = samba_app(dir.path(), false);
    let cookie = logged_in(&app).await;
    let (status, _, overview) = send(&app, get("/api/samba", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(overview["status"]["include_enabled"], false);
    let create = request(
        "POST",
        "/api/shares",
        Some(&cookie),
        Some(photos_body("/media/md0/Public")),
    );
    let (status, _, body) = send(&app, create).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the share is kept for when Samba is ready"
    );
    assert!(
        body["warning"].as_str().unwrap().contains("not prepared"),
        "{body}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_machine_without_samba_still_answers() {
    let app = router(state_with(reference_nas(), password()));
    let cookie = logged_in(&app).await;
    let (status, _, overview) = send(&app, get("/api/samba", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(overview["status"]["installed"], false);
    assert!(overview["shares"].as_array().unwrap().is_empty());
    assert!(overview["error"].is_null());
}

// ------------------------------------------------------------------------------------------ the interface

async fn raw(app: &Router, request: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = app.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    (
        parts.status,
        parts.headers,
        body.collect().await.unwrap().to_bytes().to_vec(),
    )
}

#[tokio::test(flavor = "current_thread")]
async fn the_interface_is_served_without_a_login() {
    let app = router(state_with(reference_nas(), password()));
    let (status, headers, body) = raw(&app, get("/", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert!(String::from_utf8(body).unwrap().contains("/app.js"));
    let csp = headers["content-security-policy"].to_str().unwrap();
    assert!(
        csp.contains("default-src 'none'") && csp.contains("script-src 'self'"),
        "{csp}"
    );
    assert!(!csp.contains("unsafe"), "{csp}");

    let (status, headers, _) = raw(&app, get("/pages/shares.js", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/javascript")
    );
    let (status, headers, _) = raw(&app, get("/style.css", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/css")
    );
}

#[tokio::test(flavor = "current_thread")]
async fn unknown_addresses_and_methods_are_refused() {
    let app = router(state_with(reference_nas(), password()));
    assert_eq!(
        raw(&app, get("/nothing-here", None)).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        raw(&app, get("/../etc/passwd", None)).await.0,
        StatusCode::NOT_FOUND
    );
    let (status, _, body) = send(&app, get("/api/nothing", None)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body["error"].is_string());
    let post = Request::builder()
        .method("POST")
        .uri("/")
        .body(Body::empty())
        .unwrap();
    assert_eq!(raw(&app, post).await.0, StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test(flavor = "current_thread")]
async fn samba_can_be_prepared_from_the_interface() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = samba_app(dir.path(), false);
    let (status, _, _) = send(&app, request("POST", "/api/samba/enable", None, None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let cookie = logged_in(&app).await;
    let (status, _, body) = send(
        &app,
        request("POST", "/api/samba/enable", Some(&cookie), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, _, overview) = send(&app, get("/api/samba", Some(&cookie))).await;
    assert_eq!(overview["status"]["include_enabled"], true);
}

// ------------------------------------------------------------------------------------ settings, volumes

#[tokio::test(flavor = "current_thread")]
async fn the_settings_are_shown_without_any_password() {
    let app = router(state_with(reference_nas(), password()));
    let (status, _, _) = send(&app, get("/api/settings", None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let cookie = logged_in(&app).await;
    let (status, raw_headers, body) = send(&app, get("/api/settings", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK);
    drop(raw_headers);
    assert_eq!(body["settings"]["bind"], "0.0.0.0:8080");
    assert_eq!(body["settings"]["auth"], "password");
    assert_eq!(body["settings"]["session_hours"], 8760);
    assert_eq!(body["settings"]["session"], "hours");
    assert!(body["version"].is_string());
    assert!(
        !body.to_string().contains("argon2"),
        "no hash either: {body}"
    );
}

fn state_with_config(dir: &Path) -> (Router, Shared, PathBuf) {
    let path = dir.join("config.toml");
    std::fs::write(&path, "bind = \"0.0.0.0:8080\"\nhashed_password = \"x\"\n").unwrap();
    let mut state = state_with(reference_nas(), password());
    Arc::get_mut(&mut state).unwrap().config_path = path.clone();
    (router(state.clone()), state, path)
}

#[tokio::test(flavor = "current_thread")]
async fn the_password_can_be_changed_and_applies_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let (app, state, path) = state_with_config(dir.path());
    let mine = logged_in(&app).await;
    let other = logged_in(&app).await;

    let change = |cookie: &str, pw: &str| {
        request(
            "POST",
            "/api/me/password",
            Some(cookie),
            Some(serde_json::json!({ "current": PASSWORD, "password": pw })),
        )
    };
    let (status, _, body) = send(&app, change(&mine, "tiny")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, _, body) = send(&app, change(&mine, "a brand new password")).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // written in the file, as a hash, and the rest of the file is kept
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("bind = \"0.0.0.0:8080\"") && !text.contains("a brand new password"),
        "{text}"
    );
    let config = crate::config::Config::from_toml(&text).unwrap();
    assert!(crate::auth::verify_password(
        config.hashed_password.as_ref().unwrap(),
        "a brand new password"
    ));

    // the new password works at once, the old one no longer does
    assert_eq!(
        send(&app, login_request(PASSWORD)).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&app, login_request("a brand new password")).await.0,
        StatusCode::OK
    );
    // this browser stays logged in, the other one does not
    assert_eq!(
        send(&app, get("/api/summary", Some(&mine))).await.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, get("/api/summary", Some(&other))).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert!(
        state
            .journal
            .recent(20)
            .iter()
            .any(|e| e.message.contains("password of admin changed"))
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_password_that_cannot_be_saved_is_not_applied() {
    // the configuration file is in a place that cannot be written: its "directory" is a file
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, "x").unwrap();
    let mut state = state_with(reference_nas(), password());
    Arc::get_mut(&mut state).unwrap().config_path = blocker.join("config.toml");
    let app = router(state);
    let cookie = logged_in(&app).await;
    let body = serde_json::json!({ "current": PASSWORD, "password": "a brand new password" });
    let (status, _, _) = send(
        &app,
        request("POST", "/api/me/password", Some(&cookie), Some(body)),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        send(&app, login_request(PASSWORD)).await.0,
        StatusCode::OK,
        "the old password still works"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn there_is_no_password_to_change_without_a_login() {
    let app = router(state_with(reference_nas(), Credentials::Open));
    let body = serde_json::json!({ "current": PASSWORD, "password": "a brand new password" });
    let (status, _, body) = send(&app, request("POST", "/api/me/password", None, Some(body))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
}

#[tokio::test(flavor = "current_thread")]
async fn the_summary_tells_how_much_room_the_volumes_have() {
    let source = reference_nas().with_usage(
        "/media/md0",
        500_000_000_000,
        120_000_000_000,
        380_000_000_000,
    );
    let app = router(state_with(source, password()));
    let cookie = logged_in(&app).await;
    let (_, _, body) = send(&app, get("/api/summary", Some(&cookie))).await;
    let volumes = body["volumes"].as_array().unwrap();
    // md0 is mounted twice (as the system and as the volume): it counts once, by the mount of the whole volume
    assert_eq!(volumes.len(), 1, "{volumes:?}");
    assert_eq!(volumes[0]["mount_point"], "/media/md0");
    assert_eq!(volumes[0]["source"], "/dev/md0");
    assert_eq!(volumes[0]["fs_type"], "ext4");
    assert_eq!(volumes[0]["used_bytes"], 120_000_000_000_u64);
    assert_eq!(volumes[0]["available_bytes"], 380_000_000_000_u64);
}

#[tokio::test(flavor = "current_thread")]
async fn a_volume_whose_room_cannot_be_read_is_reported_not_invented() {
    let app = router(state_with(reference_nas_without_room(), password()));
    let cookie = logged_in(&app).await;
    let (_, _, body) = send(&app, get("/api/summary", Some(&cookie))).await;
    assert!(body["volumes"].as_array().unwrap().is_empty());
    assert!(body["warnings"].as_array().unwrap().iter().any(|w| {
        w.as_str()
            .unwrap()
            .starts_with("volumes: room on /media/md0")
    }));
}

// ------------------------------------------------------------------------------------------- accounts

pub(crate) fn accounts_app() -> (Router, Shared, tempfile::TempDir) {
    accounts_app_with_policy(auth::PasswordPolicy::default())
}

fn accounts_app_with_policy(policy: auth::PasswordPolicy) -> (Router, Shared, tempfile::TempDir) {
    use crate::accounts::testing::{fake, group, passwd};
    use crate::samba::testing::{include_in, main_in};
    let f = fake("4.17.12");
    let dir = f.dir;
    let source = reference_nas().with("/media/md0/Public/readme.txt", "");
    let mut state = state_with(source, password());
    {
        let inner = Arc::get_mut(&mut state).unwrap();
        inner.runner = Arc::new(f.runner);
        inner.samba_files = (main_in(dir.path()), include_in(dir.path()));
        inner.account_files = (passwd(dir.path()), group(dir.path()));
        inner.webusers = crate::webusers::WebUsers::new(dir.path().join("users.toml"));
        inner.shares = crate::shares::ShareFile::new(dir.path().join("shares.toml"));
        inner.state_dir = dir.path().join("state");
        inner.set_policy(policy);
    }
    samba_of(&state).enable(false).unwrap();
    (router(state.clone()), state, dir)
}

fn post_json(uri: &str, cookie: &str, body: Value) -> Request<Body> {
    request("POST", uri, Some(cookie), Some(body))
}

#[tokio::test(flavor = "current_thread")]
async fn the_account_endpoints_need_a_session() {
    let (app, _, _dir) = accounts_app();
    for (method, uri) in [
        ("GET", "/api/accounts"),
        ("POST", "/api/users"),
        ("DELETE", "/api/users/anna"),
        ("POST", "/api/groups"),
        ("PUT", "/api/groups/family/members/anna"),
        ("PUT", "/api/shares/Photos"),
    ] {
        let body = (method == "POST" || method == "PUT").then(|| serde_json::json!({}));
        let (status, _, _) = send(&app, request(method, uri, None, body)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn users_and_groups_are_created_listed_and_removed() {
    let (app, state, _dir) = accounts_app();
    let cookie = logged_in(&app).await;

    let (status, _, body) = send(
        &app,
        post_json(
            "/api/groups",
            &cookie,
            serde_json::json!({ "name": "family" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let user =
        serde_json::json!({ "name": "anna", "password": "a good password", "groups": ["family"] });
    let (status, _, body) = send(&app, post_json("/api/users", &cookie, user)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.to_string().contains("a good password"));

    let (_, _, overview) = send(&app, get("/api/accounts", Some(&cookie))).await;
    assert_eq!(overview["users"][0]["name"], "anna");
    assert_eq!(overview["users"][0]["samba"], true);
    assert_eq!(overview["users"][0]["groups"][0], "family");
    assert_eq!(overview["groups"][0]["name"], "family");
    assert_eq!(overview["groups"][0]["members"][0], "anna");

    let path = "/api/users/anna/password";
    let (status, _, _) = send(
        &app,
        post_json(
            path,
            &cookie,
            serde_json::json!({ "password": "another password" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, _) = send(
        &app,
        request(
            "DELETE",
            "/api/groups/family/members/anna",
            Some(&cookie),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(
        &app,
        request(
            "PUT",
            "/api/groups/family/members/anna",
            Some(&cookie),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, _) = send(
        &app,
        request("DELETE", "/api/users/anna", Some(&cookie), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(
        &app,
        request("DELETE", "/api/groups/family", Some(&cookie), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, _, overview) = send(&app, get("/api/accounts", Some(&cookie))).await;
    assert!(
        overview["users"].as_array().unwrap().is_empty()
            && overview["groups"].as_array().unwrap().is_empty()
    );

    let journal: String = state
        .journal
        .recent(50)
        .iter()
        .map(|e| e.message.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        journal.contains("user anna created") && journal.contains("group family removed"),
        "{journal}"
    );
    assert!(
        !journal.contains("a good password") && !journal.contains("another password"),
        "no password in the journal"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn account_mistakes_get_the_right_status() {
    let (app, _, _dir) = accounts_app();
    let cookie = logged_in(&app).await;
    let create = |name: &str, password: &str| {
        post_json(
            "/api/users",
            &cookie,
            serde_json::json!({ "name": name, "password": password }),
        )
    };
    assert_eq!(
        send(&app, create("Anna", "a good password")).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(&app, create("anna", "tiny")).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(&app, create("maman", "a good password")).await.0,
        StatusCode::CONFLICT,
        "a user of the system"
    );
    assert_eq!(
        send(&app, create("failsmb", "a good password")).await.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    let unknown = post_json(
        "/api/users",
        &cookie,
        serde_json::json!({ "name": "anna", "password": "a good password", "admin": true }),
    );
    assert!(send(&app, unknown).await.0.is_client_error());
    assert_eq!(
        send(
            &app,
            request("DELETE", "/api/users/maman", Some(&cookie), None)
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        send(
            &app,
            request("DELETE", "/api/users/ghost", Some(&cookie), None)
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &app,
            request("DELETE", "/api/groups/staff", Some(&cookie), None)
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    let (_, _, overview) = send(&app, get("/api/accounts", Some(&cookie))).await;
    assert!(
        overview["users"].as_array().unwrap().is_empty(),
        "nothing was left by the refused requests"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn who_can_use_a_share_can_be_changed_and_blocks_the_removal_of_its_users() {
    let (app, _, _dir) = accounts_app();
    let cookie = logged_in(&app).await;
    let user = serde_json::json!({ "name": "anna", "password": "a good password" });
    assert_eq!(
        send(&app, post_json("/api/users", &cookie, user)).await.0,
        StatusCode::OK
    );
    let share = photos_body("/media/md0/Public");
    assert_eq!(
        send(&app, post_json("/api/shares", &cookie, share)).await.0,
        StatusCode::OK
    );

    let mut changed = photos_body("/media/md0/Public");
    changed["access"] = serde_json::json!({ "anna": "rw" });
    let put = request("PUT", "/api/shares/Photos", Some(&cookie), Some(changed));
    let (status, _, body) = send(&app, put).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, _, overview) = send(&app, get("/api/samba", Some(&cookie))).await;
    let photos = overview["shares"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "Photos")
        .unwrap()
        .clone();
    assert_eq!(photos["access"]["anna"], "rw");
    assert!(photos["access"].get("maman").is_none());

    let (status, _, body) = send(
        &app,
        request("DELETE", "/api/users/anna", Some(&cookie), None),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(body["error"].as_str().unwrap().contains("Photos"), "{body}");

    let mut bad = photos_body("/media/md0/Public");
    bad["access"] = serde_json::json!({ "a b": "r" });
    let bad = request("PUT", "/api/shares/Photos", Some(&cookie), Some(bad));
    assert_eq!(send(&app, bad).await.0, StatusCode::BAD_REQUEST);
    let mut other = photos_body("/media/md0/Public");
    other["name"] = "Public".into();
    let other = request("PUT", "/api/shares/Public", Some(&cookie), Some(other));
    assert_eq!(
        send(&app, other).await.0,
        StatusCode::NOT_FOUND,
        "a share of smb.conf is left alone"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn an_existing_account_can_be_given_access_through_the_api() {
    let (app, _, _dir) = accounts_app();
    let cookie = logged_in(&app).await;
    let (_, _, overview) = send(&app, get("/api/accounts", Some(&cookie))).await;
    assert_eq!(overview["others"][0]["name"], "maman");
    assert_eq!(overview["others"][0]["samba"], false);

    let grant = |name: &str| {
        post_json(
            &format!("/api/others/{name}/access"),
            &cookie,
            serde_json::json!({ "password": "a good password" }),
        )
    };
    assert_eq!(send(&app, grant("maman")).await.0, StatusCode::OK);
    let (_, _, overview) = send(&app, get("/api/accounts", Some(&cookie))).await;
    assert_eq!(overview["others"][0]["samba"], true);
    assert_eq!(send(&app, grant("root")).await.0, StatusCode::CONFLICT);
    assert_eq!(send(&app, grant("ghost")).await.0, StatusCode::NOT_FOUND);

    assert_eq!(
        send(
            &app,
            request("DELETE", "/api/others/maman/access", Some(&cookie), None)
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &app,
            request("DELETE", "/api/others/maman/access", Some(&cookie), None)
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &app,
            request(
                "POST",
                "/api/others/maman/access",
                None,
                Some(serde_json::json!({ "password": "a good password" }))
            )
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
}

// ------------------------------------------------------------------------------------------ permissions

fn login_as(user: &str, password: &str) -> Request<Body> {
    request(
        "POST",
        "/api/login",
        None,
        Some(serde_json::json!({ "username": user, "password": password })),
    )
}

async fn cookie_of(app: &Router, user: &str, password: &str) -> String {
    let (status, headers, body) = send(app, login_as(user, password)).await;
    assert_eq!(status, StatusCode::OK, "{user}: {body}");
    headers
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

/// The administrator creates anna, who has a login and no permission.
async fn app_with_anna() -> (Router, tempfile::TempDir, String, String) {
    let (app, _, dir) = accounts_app();
    let admin = logged_in(&app).await;
    let user = serde_json::json!({ "name": "anna", "password": "anna password 1" });
    assert_eq!(
        send(&app, post_json("/api/users", &admin, user)).await.0,
        StatusCode::OK
    );
    let anna = cookie_of(&app, "anna", "anna password 1").await;
    (app, dir, admin, anna)
}

async fn give(app: &Router, admin: &str, user: &str, list: &[&str]) -> StatusCode {
    let body = serde_json::json!({ "permissions": list });
    send(
        app,
        request(
            "PUT",
            &format!("/api/users/{user}/permissions"),
            Some(admin),
            Some(body),
        ),
    )
    .await
    .0
}

#[tokio::test(flavor = "current_thread")]
async fn a_new_user_can_log_in_and_sees_only_their_shares() {
    let (app, _dir, _admin, anna) = app_with_anna().await;
    let (status, _, me) = send(&app, get("/api/me", Some(&anna))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (me["user"].as_str(), me["admin"].as_bool()),
        (Some("anna"), Some(false))
    );
    assert_eq!(
        me["permissions"],
        serde_json::json!(["files.browse", "shares.stats"]),
        "the defaults"
    );
    for uri in [
        "/api/summary",
        "/api/journal",
        "/api/tasks",
        "/api/samba",
        "/api/accounts",
        "/api/settings",
    ] {
        let (status, _, body) = send(&app, get(uri, Some(&anna))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {body}");
        assert!(
            body["error"].as_str().unwrap().contains("permission"),
            "{body}"
        );
    }
    let share = post_json("/api/shares", &anna, photos_body("/media/md0/Public"));
    assert_eq!(send(&app, share).await.0, StatusCode::FORBIDDEN);
    let user = post_json(
        "/api/users",
        &anna,
        serde_json::json!({ "name": "evil", "password": "evil password 1" }),
    );
    assert_eq!(send(&app, user).await.0, StatusCode::FORBIDDEN);
    // seeing the catalog and logging out need nothing
    assert_eq!(
        send(&app, get("/api/permissions", Some(&anna))).await.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, request("POST", "/api/logout", Some(&anna), None))
            .await
            .0,
        StatusCode::OK
    );
}

#[tokio::test(flavor = "current_thread")]
async fn only_known_users_with_the_right_password_log_in() {
    let (app, _dir, _admin, _anna) = app_with_anna().await;
    assert_eq!(
        send(&app, login_as("anna", "wrong password")).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&app, login_as("ghost", "anna password 1")).await.0,
        StatusCode::UNAUTHORIZED
    );
    // a Linux account that never got a login for the interface cannot log in either
    assert_eq!(
        send(&app, login_as("maman", "anna password 1")).await.0,
        StatusCode::UNAUTHORIZED
    );
    // the administrator logs in with its own name or without one
    assert_eq!(
        send(&app, login_as("admin", PASSWORD)).await.0,
        StatusCode::OK
    );
    assert_eq!(send(&app, login_request(PASSWORD)).await.0, StatusCode::OK);
    // and the password of a user is not the one of the administrator
    assert_eq!(
        send(&app, login_as("admin", "anna password 1")).await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test(flavor = "current_thread")]
async fn permissions_open_exactly_what_they_say() {
    let (app, _dir, admin, anna) = app_with_anna().await;
    assert_eq!(
        give(&app, &admin, "anna", &["logs.view", "shares.manage"]).await,
        StatusCode::OK
    );
    // the permissions apply at once, in the session already open
    for uri in ["/api/journal", "/api/tasks", "/api/samba", "/api/summary"] {
        assert_eq!(
            send(&app, get(uri, Some(&anna))).await.0,
            StatusCode::OK,
            "{uri}"
        );
    }
    let (_, _, me) = send(&app, get("/api/me", Some(&anna))).await;
    assert_eq!(
        me["permissions"],
        serde_json::json!(["logs.view", "shares.manage"])
    );
    // managing shares lets her pick users, but not see what the others may do
    let (status, _, overview) = send(&app, get("/api/accounts", Some(&anna))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        overview["users"][0]["permissions"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let share = post_json("/api/shares", &anna, photos_body("/media/md0/Public"));
    assert_eq!(send(&app, share).await.0, StatusCode::OK);
    // what she was not given stays closed
    assert_eq!(
        send(&app, get("/api/settings", Some(&anna))).await.0,
        StatusCode::FORBIDDEN
    );
    let user = post_json(
        "/api/users",
        &anna,
        serde_json::json!({ "name": "evil", "password": "evil password 1" }),
    );
    assert_eq!(send(&app, user).await.0, StatusCode::FORBIDDEN);
    // taking the permissions away closes it again at once
    assert_eq!(give(&app, &admin, "anna", &[]).await, StatusCode::OK);
    assert_eq!(
        send(&app, get("/api/journal", Some(&anna))).await.0,
        StatusCode::FORBIDDEN
    );
    // the administrator sees who has a login
    let (_, _, overview) = send(&app, get("/api/accounts", Some(&admin))).await;
    assert_eq!(overview["users"][0]["web_login"], true);
}

#[tokio::test(flavor = "current_thread")]
async fn nobody_can_give_what_they_do_not_have() {
    let (app, _dir, admin, anna) = app_with_anna().await;
    let paul = serde_json::json!({ "name": "paul", "password": "paul password 1" });
    assert_eq!(
        send(&app, post_json("/api/users", &admin, paul)).await.0,
        StatusCode::OK
    );
    assert_eq!(
        give(
            &app,
            &admin,
            "anna",
            &[
                "users.manage",
                "shares.view",
                "files.browse",
                "shares.stats"
            ]
        )
        .await,
        StatusCode::OK
    );

    assert_eq!(
        give(&app, &anna, "paul", &["*"]).await,
        StatusCode::FORBIDDEN,
        "not even the star"
    );
    assert_eq!(
        give(&app, &anna, "paul", &["shares.manage"]).await,
        StatusCode::FORBIDDEN,
        "more than hers"
    );
    assert_eq!(
        give(&app, &anna, "paul", &["shares.*"]).await,
        StatusCode::FORBIDDEN,
        "a group is more than one of its words"
    );
    assert_eq!(
        give(&app, &anna, "anna", &["shares.view"]).await,
        StatusCode::FORBIDDEN,
        "not her own"
    );
    assert_eq!(
        give(&app, &anna, "paul", &["nonsense"]).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        give(&app, &anna, "ghost", &["shares.view"]).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        give(
            &app,
            &anna,
            "paul",
            &["shares.view", "files.browse", "shares.stats"]
        )
        .await,
        StatusCode::OK,
        "what she has she can give"
    );
    let paul_cookie = cookie_of(&app, "paul", "paul password 1").await;
    let (_, _, me) = send(&app, get("/api/me", Some(&paul_cookie))).await;
    assert_eq!(
        me["permissions"],
        serde_json::json!(["files.browse", "shares.stats", "shares.view"])
    );
    // the administrator can give anything, the star included
    assert_eq!(give(&app, &admin, "paul", &["*"]).await, StatusCode::OK);
}

#[tokio::test(flavor = "current_thread")]
async fn everybody_can_change_their_own_password_and_the_others_sessions_end() {
    let (app, _dir, _admin, anna) = app_with_anna().await;
    let other_session = cookie_of(&app, "anna", "anna password 1").await;
    let change = |current: &str, new: &str| {
        request(
            "POST",
            "/api/me/password",
            Some(&anna),
            Some(serde_json::json!({ "current": current, "password": new })),
        )
    };
    assert_eq!(
        send(&app, change("not my password", "a new password 1"))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(&app, change("anna password 1", "tiny")).await.0,
        StatusCode::BAD_REQUEST
    );
    let (status, _, body) = send(&app, change("anna password 1", "a new password 1")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        send(&app, login_as("anna", "anna password 1")).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&app, login_as("anna", "a new password 1")).await.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, get("/api/me", Some(&anna))).await.0,
        StatusCode::OK,
        "this session stays"
    );
    assert_eq!(
        send(&app, get("/api/me", Some(&other_session))).await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_removed_user_is_logged_out_and_cannot_come_back() {
    let (app, _dir, admin, anna) = app_with_anna().await;
    assert_eq!(
        send(&app, get("/api/me", Some(&anna))).await.0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &app,
            request("DELETE", "/api/users/anna", Some(&admin), None)
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, get("/api/me", Some(&anna))).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&app, login_as("anna", "anna password 1")).await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test(flavor = "current_thread")]
async fn the_name_of_the_administrator_is_not_for_a_user() {
    let (app, _, _dir) = accounts_app();
    let admin = logged_in(&app).await;
    let user = serde_json::json!({ "name": "admin", "password": "a good password" });
    assert_eq!(
        send(&app, post_json("/api/users", &admin, user)).await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test(flavor = "current_thread")]
async fn without_a_login_everybody_is_the_administrator() {
    let app = router(state_with(reference_nas(), Credentials::Open));
    let (_, _, me) = send(&app, get("/api/me", None)).await;
    assert_eq!(
        (me["user"].as_str(), me["admin"].as_bool()),
        (Some("admin"), Some(true))
    );
    assert_eq!(me["permissions"], serde_json::json!(["*"]));
}

#[tokio::test(flavor = "current_thread")]
async fn a_user_taken_out_of_the_file_by_hand_is_logged_out_after_a_reload() {
    let (app, state, dir) = accounts_app();
    let admin = logged_in(&app).await;
    let user = serde_json::json!({ "name": "anna", "password": "anna password 1" });
    assert_eq!(
        send(&app, post_json("/api/users", &admin, user)).await.0,
        StatusCode::OK
    );
    let anna = cookie_of(&app, "anna", "anna password 1").await;
    // the file is edited behind the back of the running service: nothing changes until it is told to reload
    crate::webusers::WebUsers::new(dir.path().join("users.toml"))
        .remove("anna")
        .unwrap();
    assert_eq!(
        send(&app, get("/api/me", Some(&anna))).await.0,
        StatusCode::OK
    );
    state.reload();
    assert_eq!(
        send(&app, get("/api/me", Some(&anna))).await.0,
        StatusCode::UNAUTHORIZED
    );
}

// ------------------------------------------------------------------------------------------ monitoring

fn nas_with_sensors_and_raid() -> FakeFs {
    reference_nas()
        .with("/sys/class/hwmon/hwmon0/name", "adt7475\n")
        .with("/sys/class/hwmon/hwmon0/temp1_input", "41500\n")
        .with("/sys/class/hwmon/hwmon0/fan1_input", "2310\n")
        .with("/sys/block/md0/md/level", "raid1\n")
        .with("/sys/block/md0/md/array_state", "active\n")
        .with("/sys/block/md0/md/raid_disks", "2\n")
        .with("/sys/block/md0/md/degraded", "1\n")
        .with("/sys/block/md0/md/sync_action", "recover\n")
        .with("/sys/block/md0/md/sync_completed", "1000 / 4000\n")
        .with("/sys/block/md0/md/sync_speed", "40000\n")
        .with("/sys/block/md0/md/dev-sda3/slot", "0\n")
        .with("/sys/block/md0/md/dev-sda3/state", "in_sync\n")
        .with("/sys/block/md0/md/dev-sdb3/state", "spare\n")
}

#[tokio::test(flavor = "current_thread")]
async fn the_summary_shows_what_the_raid_is_doing_now() {
    let app = router(state_with(nas_with_sensors_and_raid(), password()));
    let cookie = logged_in(&app).await;
    let (_, _, body) = send(&app, get("/api/summary", Some(&cookie))).await;
    let raid = &body["raids"][0];
    assert_eq!(raid["name"], "md0");
    assert_eq!(raid["level"], "raid1");
    assert_eq!(raid["degraded"], 1);
    assert_eq!(raid["activity"]["action"], "recover");
    assert_eq!(raid["activity"]["percent"], 25.0);
    assert_eq!(raid["members"][0]["device"], "sda3");
    assert_eq!(raid["members"][1]["state"], "spare");
}

#[tokio::test(flavor = "current_thread")]
async fn the_home_page_gets_its_history_sensors_and_last_alert() {
    let state = state_with(nas_with_sensors_and_raid(), password());
    let app = router(state.clone());
    assert_eq!(
        send(&app, get("/api/metrics", None)).await.0,
        StatusCode::UNAUTHORIZED
    );
    let cookie = logged_in(&app).await;
    state.metrics.sample(state.source.as_ref());
    state.journal.info("test", "nothing wrong");
    state.journal.warn("samba", "something odd");
    state.journal.info("test", "fine again");
    let (status, _, body) = send(&app, get("/api/metrics", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["interval_seconds"], 5);
    assert_eq!(body["memory"].as_array().unwrap().len(), 1);
    assert_eq!(body["temperatures"][0]["celsius"], 41.5);
    assert_eq!(body["fans"][0]["rpm"], 2310);
    assert_eq!(body["last_alert"]["level"], "WARN");
    assert_eq!(body["last_alert"]["message"], "something odd");
}

#[tokio::test(flavor = "current_thread")]
async fn the_metrics_need_a_permission() {
    let (app, _dir, admin, anna) = app_with_anna().await;
    assert_eq!(
        send(&app, get("/api/metrics", Some(&anna))).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        give(&app, &admin, "anna", &["home.view"]).await,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, get("/api/metrics", Some(&anna))).await.0,
        StatusCode::OK
    );
}

// ------------------------------------------------------------------------------------- home widgets

#[tokio::test(flavor = "current_thread")]
async fn everybody_chooses_what_their_own_home_page_shows() {
    let (app, _dir, admin, anna) = app_with_anna().await;
    let (status, _, view) = send(&app, get("/api/me/home", Some(&anna))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["chosen"], false);
    assert!(
        view["widgets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w == "cpu_graph"),
        "the default set"
    );
    assert!(view["catalog"].as_array().unwrap().len() > view["widgets"].as_array().unwrap().len());

    // no permission is needed to choose for oneself
    let put = |cookie: &str, list: serde_json::Value| {
        request(
            "PUT",
            "/api/me/home",
            Some(cookie),
            Some(serde_json::json!({ "widgets": list })),
        )
    };
    assert_eq!(
        send(
            &app,
            put(&anna, serde_json::json!(["memory_bar", "uptime"]))
        )
        .await
        .0,
        StatusCode::OK
    );
    let (_, _, view) = send(&app, get("/api/me/home", Some(&anna))).await;
    assert_eq!(
        (view["chosen"].clone(), view["widgets"].clone()),
        (
            serde_json::json!(true),
            serde_json::json!(["memory_bar", "uptime"])
        )
    );
    // ... and it is theirs only
    let (_, _, other) = send(&app, get("/api/me/home", Some(&admin))).await;
    assert_eq!(other["chosen"], false);
    // nonsense and repeats are refused
    assert_eq!(
        send(&app, put(&anna, serde_json::json!(["nonsense"])))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(&app, put(&anna, serde_json::json!(["uptime", "uptime"])))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    // an empty page is a valid choice
    assert_eq!(
        send(&app, put(&anna, serde_json::json!([]))).await.0,
        StatusCode::OK
    );
    let (_, _, view) = send(&app, get("/api/me/home", Some(&anna))).await;
    assert!(view["chosen"] == true && view["widgets"].as_array().unwrap().is_empty());
    assert_eq!(
        send(&app, get("/api/me/home", None)).await.0,
        StatusCode::UNAUTHORIZED
    );
}

// ----------------------------------------------------------------------------------------------- storage

/// The reference NAS plus a second blank disk (sdd); the tools are pretend ones that always work.
fn storage_app() -> (
    Router,
    Shared,
    tempfile::TempDir,
    Arc<feroxd_sys::exec::fake::FakeRunner>,
) {
    let source = reference_nas()
        .with("/sys/block/sdd/size", "1953525168\n")
        .with("/sys/block/sdd/dev", "8:48\n")
        .with("/sys/block/md0/md/level", "raid1\n")
        .with("/sys/block/md0/md/array_state", "clean\n");
    let runner = Arc::new(
        feroxd_sys::exec::fake::FakeRunner::new()
            .on("sfdisk --version", 0, "sfdisk from util-linux 2.38.1\n", "")
            .on("mdadm --version", 0, "", "mdadm - v4.2 - 2021-12-30\n")
            .on("mkfs.ext4 -V", 0, "", "mke2fs 1.47.0 (5-Feb-2023)\n")
            .on("sfdisk --wipe", 0, "", "")
            .on("mdadm --create", 0, "", "")
            .on("mdadm /dev", 0, "", "")
            .on("mkfs.ext4 -F", 0, "", "")
            .on("blkid", 0, "1c3d6b8e-0a52-4d58-9f1b-3c7a1f0e9d11\n", "")
            .on("mount", 0, "", "")
            .on("umount", 0, "", "")
            .on("udevadm", 0, "", ""),
    );
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("fstab"), "# system\n").unwrap();
    let mut state = state_with(source, password());
    {
        let inner = Arc::get_mut(&mut state).unwrap();
        inner.runner = runner.clone();
        inner.fstab = dir.path().join("fstab");
        inner.volumes_dir = dir.path().join("volumes");
        inner.storage_settle = Duration::ZERO;
    }
    (router(state.clone()), state, dir, runner)
}

async fn finished(state: &Shared, started: &Value) -> feroxd_core::tasks::Task {
    let id = feroxd_core::tasks::TaskId(u32::try_from(started["task"].as_u64().unwrap()).unwrap());
    for _ in 0..100 {
        if let Some(task) = state.tasks.get(id) {
            if task.state.is_finished() {
                return task;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the task did not end");
}

fn confirm_body(extra: Value, confirm: &str) -> Value {
    let mut body = extra;
    body["confirm"] = confirm.into();
    body
}

#[tokio::test(flavor = "current_thread")]
async fn a_free_disk_is_partitioned_in_a_task_after_a_typed_confirmation() {
    let (app, state, _dir, runner) = storage_app();
    let admin = logged_in(&app).await;
    let layout = serde_json::json!({ "partitions": [{ "size_mib": 100 }, {}] });
    let wrong = post_json(
        "/api/disks/sdd/partition",
        &admin,
        confirm_body(layout.clone(), "sdc"),
    );
    let (status, _, body) = send(&app, wrong).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        runner.calls().is_empty(),
        "nothing runs without the right confirmation"
    );

    let (status, _, started) = send(
        &app,
        post_json(
            "/api/disks/sdd/partition",
            &admin,
            confirm_body(layout, "sdd"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{started}");
    let task = finished(&state, &started).await;
    assert!(
        format!("{:?}", task.state).contains("Succeeded"),
        "{task:?}"
    );
    assert!(task.title.contains("Partition sdd"));
    let inputs = runner.inputs();
    assert_eq!(inputs[0].1, "label: gpt\nsize=100MiB, type=L\ntype=L\n");
}

#[tokio::test(flavor = "current_thread")]
async fn what_carries_the_system_is_refused_with_the_reasons_and_nothing_runs() {
    let (app, _state, _dir, runner) = storage_app();
    let admin = logged_in(&app).await;
    for (uri, name, body) in [
        (
            "/api/disks/sda/partition",
            "sda",
            serde_json::json!({ "partitions": [{}] }),
        ),
        (
            "/api/devices/sda3/format",
            "sda3",
            serde_json::json!({ "label": "x" }),
        ),
        ("/api/devices/md0/format", "md0", serde_json::json!({})),
    ] {
        let (status, _, answer) =
            send(&app, post_json(uri, &admin, confirm_body(body, name))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {answer}");
        assert!(
            answer["error"].as_str().unwrap().contains("not free"),
            "{answer}"
        );
    }
    let (status, _, _) = send(
        &app,
        post_json(
            "/api/devices/nothing/format",
            &admin,
            confirm_body(serde_json::json!({}), "nothing"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(runner.calls().is_empty(), "{:?}", runner.calls());
}

#[tokio::test(flavor = "current_thread")]
async fn a_raid_array_is_created_from_free_disks_and_mistakes_are_immediate_errors() {
    let (app, state, _dir, runner) = storage_app();
    let admin = logged_in(&app).await;
    let create = |level: &str, devices: Value, name: &str| {
        post_json(
            "/api/raid",
            &admin,
            confirm_body(
                serde_json::json!({ "name": name, "level": level, "devices": devices }),
                name,
            ),
        )
    };
    let (status, _, started) =
        send(&app, create("1", serde_json::json!(["sdc", "sdd"]), "md2")).await;
    assert_eq!(status, StatusCode::OK, "{started}");
    let task = finished(&state, &started).await;
    assert!(
        format!("{:?}", task.state).contains("Succeeded"),
        "{task:?}"
    );
    assert!(
        runner
            .calls()
            .iter()
            .any(|c| c.contains("mdadm --create /dev/md2") && c.contains("/dev/sdc /dev/sdd"))
    );

    assert_eq!(
        send(&app, create("1", serde_json::json!(["sda3", "sdd"]), "md3"))
            .await
            .0,
        StatusCode::FORBIDDEN,
        "a disk of the system"
    );
    assert_eq!(
        send(&app, create("1", serde_json::json!(["sdc", "sdd"]), "md0"))
            .await
            .0,
        StatusCode::CONFLICT,
        "the name exists"
    );
    assert_eq!(
        send(&app, create("9", serde_json::json!(["sdc", "sdd"]), "md3"))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(&app, create("5", serde_json::json!(["sdc", "sdd"]), "md3"))
            .await
            .0,
        StatusCode::BAD_REQUEST,
        "too few disks"
    );
    assert_eq!(
        send(
            &app,
            create("1", serde_json::json!(["sdc", "sdd"]), "disk1")
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_disk_can_be_added_to_the_array_of_the_system_but_that_array_cannot_be_stopped() {
    let (app, state, _dir, runner) = storage_app();
    let admin = logged_in(&app).await;
    let add = post_json(
        "/api/raid/md0/add",
        &admin,
        confirm_body(serde_json::json!({ "device": "sdd" }), "sdd"),
    );
    let (status, _, started) = send(&app, add).await;
    assert_eq!(status, StatusCode::OK, "{started}");
    finished(&state, &started).await;
    assert!(
        runner
            .calls()
            .iter()
            .any(|c| c == "mdadm /dev/md0 --add /dev/sdd")
    );
    let (status, _, body) = send(
        &app,
        post_json("/api/raid/md0/stop", &admin, serde_json::json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(runner.calls().iter().all(|c| !c.contains("--stop")));
    let (status, _, _) = send(
        &app,
        post_json("/api/raid/md9/stop", &admin, serde_json::json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "current_thread")]
async fn a_volume_is_created_listed_and_removed() {
    let (app, state, dir, _runner) = storage_app();
    let admin = logged_in(&app).await;
    let create = post_json(
        "/api/volumes",
        &admin,
        confirm_body(
            serde_json::json!({ "name": "data", "device": "sdd" }),
            "sdd",
        ),
    );
    let (status, _, started) = send(&app, create).await;
    assert_eq!(status, StatusCode::OK, "{started}");
    let task = finished(&state, &started).await;
    assert!(
        format!("{:?}", task.state).contains("Succeeded"),
        "{task:?}"
    );
    let (_, _, volumes) = send(&app, get("/api/volumes", Some(&admin))).await;
    assert_eq!(volumes[0]["name"], "data");
    assert_eq!(
        volumes[0]["mounted"], false,
        "the pretend machine does not really mount"
    );
    assert!(
        std::fs::read_to_string(dir.path().join("fstab"))
            .unwrap()
            .contains("feroxd:volume data")
    );
    let bad = post_json(
        "/api/volumes",
        &admin,
        confirm_body(serde_json::json!({ "name": "a b", "device": "sdc" }), "sdc"),
    );
    assert_eq!(send(&app, bad).await.0, StatusCode::BAD_REQUEST);
    let (status, _, started) = send(
        &app,
        request("DELETE", "/api/volumes/data", Some(&admin), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    finished(&state, &started).await;
    assert!(
        !std::fs::read_to_string(dir.path().join("fstab"))
            .unwrap()
            .contains("feroxd:volume")
    );
    assert_eq!(
        send(
            &app,
            request("DELETE", "/api/volumes/data", Some(&admin), None)
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test(flavor = "current_thread")]
async fn changing_the_disks_needs_its_own_permissions() {
    let (app, _dir, admin, anna) = app_with_anna().await;
    let partition = |cookie: &str| {
        post_json(
            "/api/disks/sdc/partition",
            cookie,
            confirm_body(serde_json::json!({ "partitions": [{}] }), "sdc"),
        )
    };
    assert_eq!(send(&app, partition(&anna)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(
        give(&app, &admin, "anna", &["disks.view"]).await,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, partition(&anna)).await.0,
        StatusCode::FORBIDDEN,
        "seeing is not changing"
    );
    let raid = post_json(
        "/api/raid",
        &anna,
        confirm_body(
            serde_json::json!({ "name": "md2", "level": "1", "devices": ["a", "b"] }),
            "md2",
        ),
    );
    assert_eq!(send(&app, raid).await.0, StatusCode::FORBIDDEN);
    let volume = post_json(
        "/api/volumes",
        &anna,
        confirm_body(serde_json::json!({ "name": "x", "device": "sdc" }), "sdc"),
    );
    assert_eq!(send(&app, volume).await.0, StatusCode::FORBIDDEN);
    assert_eq!(
        send(&app, get("/api/volumes", Some(&anna))).await.0,
        StatusCode::OK,
        "the list needs only disks.view"
    );
    // managing includes seeing
    assert_eq!(
        give(&app, &admin, "anna", &["raid.manage"]).await,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, get("/api/volumes", Some(&anna))).await.0,
        StatusCode::OK
    );
}

fn login_from_with_code(ip: [u8; 4], username: &str, password: &str, code: &str) -> Request<Body> {
    let mut request = login_with_code(username, password, code);
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(crate::limits::Peer(
            std::net::IpAddr::from(ip),
            std::time::Instant::now(),
        )));
    request
}

fn login_from(ip: [u8; 4], username: &str, password: &str) -> Request<Body> {
    let mut request = Request::builder()
        .method("POST")
        .uri("/api/login")
        .header("content-type", "application/json")
        // a header that claims another address must change nothing
        .header("x-forwarded-for", "10.9.9.9")
        .body(Body::from(
            serde_json::json!({ "username": username, "password": password }).to_string(),
        ))
        .unwrap();
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(crate::limits::Peer(
            std::net::IpAddr::from(ip),
            std::time::Instant::now(),
        )));
    request
}

#[tokio::test(flavor = "current_thread")]
async fn a_failed_login_is_logged_for_fail2ban_and_punishes_only_its_address() {
    let mut state = state_with(reference_nas(), password());
    Arc::get_mut(&mut state).unwrap().limiter = LoginLimiter::new(2, Duration::from_secs(60));
    let journal = state.journal.clone();
    let app = router(state);
    for _ in 0..2 {
        let (status, _, _) = send(&app, login_from([192, 168, 1, 50], "admin", "wrong")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let lines: Vec<String> = journal
        .recent(10)
        .iter()
        .map(|e| e.message.clone())
        .collect();
    assert_eq!(
        lines[0], "login failed from 192.168.1.50 user \"admin\"",
        "{lines:?}"
    );

    let (status, _, _) = send(&app, login_from([192, 168, 1, 50], "admin", PASSWORD)).await;
    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "this address is paused"
    );
    assert!(
        journal
            .recent(10)
            .iter()
            .any(|e| e.message == "login blocked from 192.168.1.50: too many wrong passwords")
    );
    let (status, _, _) = send(&app, login_from([192, 168, 1, 51], "admin", PASSWORD)).await;
    assert_eq!(status, StatusCode::OK, "another address is not punished");

    // a name that looks like a log line cannot pass for another address
    let (_, _, _) = send(
        &app,
        login_from(
            [192, 168, 1, 52],
            "x\" from 1.2.3.4 user \"y\nINJECTED",
            "wrong",
        ),
    )
    .await;
    let last = journal.recent(10).last().unwrap().message.clone();
    assert!(
        last.starts_with("login failed from 192.168.1.52 user \""),
        "{last}"
    );
    assert!(!last.contains('\n') && !last.contains("\" from"), "{last}");
}

#[tokio::test(flavor = "current_thread")]
async fn the_length_of_passwords_follows_the_configuration_and_the_forms_know_it() {
    let (app, state, _dir) = accounts_app_with_policy(auth::PasswordPolicy {
        min: 3,
        max: 6,
        ..auth::PasswordPolicy::default()
    });
    let _ = state;
    let admin = logged_in(&app).await;
    let (_, _, me) = send(&app, get("/api/me", Some(&admin))).await;
    assert_eq!(
        (
            me["password_min_length"].as_u64(),
            me["password_max_length"].as_u64()
        ),
        (Some(3), Some(6))
    );
    let create = |password: &str| {
        post_json(
            "/api/users",
            &admin,
            serde_json::json!({ "name": "bob", "password": password }),
        )
    };
    assert_eq!(
        send(&app, create("ab")).await.0,
        StatusCode::BAD_REQUEST,
        "too short"
    );
    let (status, _, body) = send(&app, create("abcdefg")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "too long");
    assert!(
        body["error"].as_str().unwrap().contains("at most 6"),
        "{body}"
    );
    assert_eq!(send(&app, create("abc")).await.0, StatusCode::OK);
}

#[tokio::test(flavor = "current_thread")]
async fn many_addresses_each_under_its_limit_do_not_pause_the_others() {
    let mut state = state_with(reference_nas(), password());
    Arc::get_mut(&mut state).unwrap().limiter = LoginLimiter::new(5, Duration::from_secs(60));
    let app = router(state);
    for last in 1..=60u8 {
        let (status, _, _) = send(&app, login_from([203, 0, 113, last], "admin", "wrong")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, _, _) = send(&app, login_from([192, 168, 1, 9], "admin", PASSWORD)).await;
    assert_eq!(status, StatusCode::OK, "somebody else is not locked out");
}

#[tokio::test(flavor = "current_thread")]
async fn guesses_sent_together_are_counted_before_they_are_examined() {
    let mut state = state_with(reference_nas(), password());
    Arc::get_mut(&mut state).unwrap().limiter = LoginLimiter::new(3, Duration::from_secs(60));
    let app = router(state);
    let mut tries = Vec::new();
    for _ in 0..20 {
        let app = app.clone();
        tries.push(tokio::spawn(async move {
            send(&app, login_from([198, 51, 100, 7], "admin", "wrong"))
                .await
                .0
        }));
    }
    let mut refused = 0;
    for t in tries {
        if t.await.unwrap() == StatusCode::TOO_MANY_REQUESTS {
            refused += 1;
        }
    }
    assert_eq!(refused, 17, "only three were worked out");
}

#[tokio::test(flavor = "current_thread")]
async fn partitions_are_added_and_deleted_only_where_nothing_is_in_use() {
    let (app, _state, _dir, runner) = storage_app();
    let admin = logged_in(&app).await;
    let (_, _, summary) = send(&app, get("/api/summary", Some(&admin))).await;
    let sda = summary["disks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "sda")
        .unwrap();
    assert!(
        sda["add_partition_blocked"].is_null(),
        "the system disk has room: {sda}"
    );
    let region = &sda["free_regions"][0];
    assert!(
        region["start_sector"].as_u64().unwrap() % 2048 == 0,
        "{region}"
    );

    let add = |disk: &str, start: u64| {
        post_json(
            &format!("/api/disks/{disk}/partitions"),
            &admin,
            serde_json::json!({ "start_sector": start, "size_mib": 100 }),
        )
    };
    assert_eq!(
        send(&app, add("sda", 4096)).await.0,
        StatusCode::CONFLICT,
        "no room starts there"
    );
    assert_eq!(
        send(&app, add("sdc", 2048)).await.0,
        StatusCode::FORBIDDEN,
        "a disk without partitions is prepared as a whole"
    );
    assert_eq!(send(&app, add("nope", 2048)).await.0, StatusCode::NOT_FOUND);

    let delete = |name: &str, confirm: &str| {
        post_json(
            &format!("/api/partitions/{name}/delete"),
            &admin,
            serde_json::json!({ "confirm": confirm }),
        )
    };
    assert_eq!(
        send(&app, delete("sda3", "sda3")).await.0,
        StatusCode::FORBIDDEN,
        "it carries the system"
    );
    assert_eq!(
        send(&app, delete("sda1", "sdb1")).await.0,
        StatusCode::BAD_REQUEST,
        "the name is typed again"
    );
    assert_eq!(
        send(&app, delete("sdc", "sdc")).await.0,
        StatusCode::BAD_REQUEST,
        "a disk is not a partition"
    );

    let dissolve = |name: &str| {
        post_json(
            &format!("/api/raid/{name}/dissolve"),
            &admin,
            serde_json::json!({ "confirm": name }),
        )
    };
    assert_eq!(
        send(&app, dissolve("md0")).await.0,
        StatusCode::FORBIDDEN,
        "the system array"
    );
    assert_eq!(send(&app, dissolve("md9")).await.0, StatusCode::NOT_FOUND);
    assert!(
        runner.calls().iter().all(|c| !c.contains("sfdisk --append")
            && !c.contains("--delete")
            && !c.contains("zero-superblock")),
        "{:?}",
        runner.calls()
    );
}

#[tokio::test(flavor = "current_thread")]
async fn adding_and_deleting_partitions_need_the_disk_permission() {
    let (app, _dir, admin, anna) = app_with_anna().await;
    let add = |cookie: &str| {
        post_json(
            "/api/disks/sda/partitions",
            cookie,
            serde_json::json!({ "start_sector": 2048 }),
        )
    };
    assert_eq!(send(&app, add(&anna)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(
        give(&app, &admin, "anna", &["disks.view"]).await,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, add(&anna)).await.0,
        StatusCode::FORBIDDEN,
        "seeing is not changing"
    );
    let delete = post_json(
        "/api/partitions/sdc1/delete",
        &anna,
        serde_json::json!({ "confirm": "sdc1" }),
    );
    assert_eq!(send(&app, delete).await.0, StatusCode::FORBIDDEN);
    let dissolve = post_json(
        "/api/raid/md1/dissolve",
        &anna,
        serde_json::json!({ "confirm": "md1" }),
    );
    assert_eq!(send(&app, dissolve).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "current_thread")]
async fn the_administrator_is_turned_off_after_three_confirmations_and_only_the_file_brings_it_back()
 {
    let dir = tempfile::tempdir().unwrap();
    let (app, state, path) = state_with_config(dir.path());
    std::fs::write(
        &path,
        format!(
            "bind = \"0.0.0.0:8080\"\nhashed_password = \"{}\"\n",
            crate::auth::hash_password(PASSWORD).unwrap()
        ),
    )
    .unwrap();
    let admin = logged_in(&app).await;
    let remove = |n: u8| {
        request(
            "DELETE",
            "/api/admin",
            Some(&admin),
            Some(serde_json::json!({ "confirmations": n })),
        )
    };
    assert_eq!(
        send(&app, remove(2)).await.0,
        StatusCode::BAD_REQUEST,
        "three are needed"
    );
    let (status, _, body) = send(&app, remove(3)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("admin_enabled = false")
    );
    assert_eq!(
        send(&app, get("/api/me", Some(&admin))).await.0,
        StatusCode::UNAUTHORIZED,
        "logged out"
    );
    assert_eq!(
        send(&app, login_request(PASSWORD)).await.0,
        StatusCode::UNAUTHORIZED,
        "the password no longer works"
    );
    // back on by hand, then a reload
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("admin_enabled = false", "admin_enabled = true");
    std::fs::write(&path, text).unwrap();
    state.reload();
    assert_eq!(send(&app, login_request(PASSWORD)).await.0, StatusCode::OK);
}

#[tokio::test(flavor = "current_thread")]
async fn only_who_holds_everything_can_remove_the_administrator() {
    let (app, _dir, admin, anna) = app_with_anna().await;
    assert_eq!(
        give(&app, &admin, "anna", &["users.manage"]).await,
        StatusCode::OK
    );
    let remove = request(
        "DELETE",
        "/api/admin",
        Some(&anna),
        Some(serde_json::json!({ "confirmations": 3 })),
    );
    assert_eq!(send(&app, remove).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "current_thread")]
async fn whoever_manages_the_accounts_cannot_reach_an_account_that_can_do_more() {
    let (app, _dir, admin, anna) = app_with_anna().await;
    let chef = serde_json::json!({ "name": "chef", "password": "chef password 1" });
    assert_eq!(
        send(&app, post_json("/api/users", &admin, chef)).await.0,
        StatusCode::OK
    );
    assert_eq!(give(&app, &admin, "chef", &["*"]).await, StatusCode::OK);
    assert_eq!(
        give(&app, &admin, "anna", &["users.manage"]).await,
        StatusCode::OK
    );
    let new_password = serde_json::json!({ "password": "taken over 123" });
    for (method, uri, body) in [
        (
            "POST",
            "/api/users/chef/password",
            Some(new_password.clone()),
        ),
        ("POST", "/api/users/admin/password", Some(new_password)),
        ("DELETE", "/api/users/chef", None),
        (
            "POST",
            "/api/users/chef/link",
            Some(serde_json::json!({ "base": "https://nas.example.org" })),
        ),
        (
            "POST",
            "/api/users/admin/link",
            Some(serde_json::json!({ "base": "https://nas.example.org" })),
        ),
        (
            "PUT",
            "/api/users/chef/requirements",
            Some(serde_json::json!({ "password_level": null, "totp": "exempt" })),
        ),
        (
            "PUT",
            "/api/users/chef/permissions",
            Some(serde_json::json!({ "permissions": [] })),
        ),
    ] {
        let (status, _, body) = send(&app, request(method, uri, Some(&anna), body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}: {body}");
    }
    // the password of chef is still the one chef chose
    let _ = cookie_of(&app, "chef", "chef password 1").await;
    // somebody who holds as much can still manage
    assert_eq!(
        give(&app, &admin, "anna", &["users.manage", "files.browse"]).await,
        StatusCode::OK
    );
    let ok = serde_json::json!({ "password": "another one 12" });
    assert_eq!(
        send(&app, post_json("/api/users/anna/password", &anna, ok))
            .await
            .0,
        StatusCode::OK
    );
}

#[tokio::test(flavor = "current_thread")]
async fn the_settings_that_run_commands_as_root_are_not_changed_from_the_interface() {
    let (app, _dir, admin, _anna) = app_with_anna().await;
    for key in ["updates.command", "state_dir", "log_dir", "notify_mail_password"] {
        let body = serde_json::json!({ key: if key == "updates.command" { serde_json::json!(["/bin/sh"]) } else { serde_json::json!("/tmp/x") } });
        let (status, _, answer) = send(
            &app,
            request("PUT", "/api/settings", Some(&admin), Some(body)),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{key}: {answer}");
    }
    let (_, _, view) = send(&app, get("/api/settings", Some(&admin))).await;
    let editable = view["editable"].as_array().unwrap();
    assert!(!editable.iter().any(|k| k == "updates.command"));
    assert!(editable.iter().any(|k| k == "session_hours"));
}

#[tokio::test(flavor = "current_thread")]
async fn the_session_cookie_travels_only_over_https_when_the_login_came_that_way() {
    let app = router(state_with(reference_nas(), password()));
    let (_, plain, _) = send(&app, login_request(PASSWORD)).await;
    let plain = plain
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(!plain.contains("Secure"), "{plain}");
    let mut request = login_request(PASSWORD);
    request.extensions_mut().insert(Secure);
    let (status, headers, _) = send(&app, request).await;
    assert_eq!(status, StatusCode::OK);
    let cookie = headers.get("set-cookie").unwrap().to_str().unwrap();
    assert!(
        cookie.contains("; Secure")
            && cookie.contains("HttpOnly")
            && cookie.contains("SameSite=Strict"),
        "{cookie}"
    );
    // the wrapper of the HTTPS port does both, and asks browsers to stay on HTTPS
    let secure = over_https(router(state_with(reference_nas(), password())));
    let (_, headers, _) = send(&secure, login_request(PASSWORD)).await;
    assert!(
        headers
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("; Secure")
    );
    assert!(headers.get("strict-transport-security").is_some());
}

#[tokio::test(flavor = "current_thread")]
async fn guessing_the_code_of_an_account_from_everywhere_closes_it_for_a_while() {
    let (app, _state, _dir) = accounts_app();
    let admin = logged_in(&app).await;
    let user = serde_json::json!({ "name": "anna", "password": "anna password 1" });
    assert_eq!(
        send(&app, post_json("/api/users", &admin, user)).await.0,
        StatusCode::OK
    );
    let anna = cookie_of(&app, "anna", "anna password 1").await;
    let (secret, _) = enroll(&app, &anna).await;
    let now = crate::auth::unix_now();
    // five wrong codes, each from another address
    for last in 1..=5u8 {
        let (status, _, _) = send(
            &app,
            login_from_with_code([203, 0, 113, last], "anna", "anna password 1", "123456"),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    // the right code, from one more address, is not taken any more
    let right = crate::totp::code_now(&secret, now + 30);
    let (status, headers, _) = send(
        &app,
        login_from_with_code([203, 0, 113, 99], "anna", "anna password 1", &right),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.get("set-cookie").is_none());
}

#[tokio::test(flavor = "current_thread")]
async fn asking_for_an_account_that_has_no_login_is_a_404() {
    let (app, _dir, admin, _anna) = app_with_anna().await;
    let body = serde_json::json!({ "password_level": null });
    let (status, _, answer) = send(
        &app,
        request(
            "PUT",
            "/api/users/nobody/requirements",
            Some(&admin),
            Some(body),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
}

// ------------------------------------------------------------------------------------------------- the explorer

async fn body_text(app: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = response.into_parts();
    (
        parts.status,
        parts.headers,
        body.collect().await.unwrap().to_bytes().to_vec(),
    )
}

#[tokio::test(flavor = "current_thread")]
async fn the_explorer_opens_only_the_shares_open_to_the_person_with_their_rights() {
    let (app, state, dir) = accounts_app();
    let folder = dir.path().join("photos");
    std::fs::create_dir_all(folder.join("2024")).unwrap();
    std::fs::write(folder.join("a.txt"), "hello").unwrap();
    let photos = crate::shares::ShareDef {
        name: "Photos".to_owned(),
        path: folder.display().to_string(),
        description: String::new(),
        services: vec!["smb".to_owned()],
        guest: false,
        access: [("anna".to_owned(), crate::shares::Right::Read)]
            .into_iter()
            .collect(),
        recycle: true,
        smb_encrypt: true,
        time_machine: false,
        nfs_clients: std::collections::BTreeMap::new(),
        nfs_squash: crate::nfs::Squash::Root,
        webdav_port: None,
        enabled: true,
        quota: None,
    };
    let secret = crate::shares::ShareDef {
        name: "Secret".to_owned(),
        access: Default::default(),
        ..photos.clone()
    };
    state.shares.save(&[photos, secret]).unwrap();
    let admin = logged_in(&app).await;
    let user = serde_json::json!({ "name": "anna", "password": "anna password 1" });
    assert_eq!(
        send(&app, post_json("/api/users", &admin, user)).await.0,
        StatusCode::OK
    );
    let anna = cookie_of(&app, "anna", "anna password 1").await;

    // her shares: Photos only, to read
    let (_, _, mine) = send(&app, get("/api/me/shares", Some(&anna))).await;
    assert_eq!(mine.as_array().unwrap().len(), 1, "{mine}");
    let (status, _, listing) = send(&app, get("/api/files/Photos", Some(&anna))).await;
    assert_eq!(status, StatusCode::OK, "{listing}");
    assert_eq!(listing["right"], "r");
    assert_eq!(listing["entries"][0]["name"], "2024");
    assert_eq!(
        send(&app, get("/api/files/Secret", Some(&anna))).await.0,
        StatusCode::NOT_FOUND
    );
    let (status, headers, bytes) =
        body_text(&app, get("/api/files/Photos/raw?path=a.txt", Some(&anna))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, b"hello");
    assert!(
        headers["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("attachment")
    );
    for escape in ["../photos", "/etc/passwd", "2024/../../x"] {
        let (status, _, _) = body_text(
            &app,
            get(&format!("/api/files/Photos/raw?path={escape}"), Some(&anna)),
        )
        .await;
        assert!(status.is_client_error(), "{escape}: {status}");
    }
    // reading only: no change
    let up = Request::builder()
        .method("PUT")
        .uri("/api/files/Photos/upload?path=new.txt")
        .header("cookie", &anna)
        .body(Body::from("x"))
        .unwrap();
    assert_eq!(body_text(&app, up).await.0, StatusCode::FORBIDDEN);
    assert!(!folder.join("new.txt").exists());

    // the administrator may do everything
    let up = Request::builder()
        .method("PUT")
        .uri("/api/files/Photos/upload?path=2024%2Fnew.txt")
        .header("cookie", &admin)
        .body(Body::from("written"))
        .unwrap();
    let (status, _, b) = body_text(&app, up).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    assert_eq!(
        std::fs::read_to_string(folder.join("2024/new.txt")).unwrap(),
        "written"
    );
    let again = Request::builder()
        .method("PUT")
        .uri("/api/files/Photos/upload?path=2024%2Fnew.txt")
        .header("cookie", &admin)
        .body(Body::from("x"))
        .unwrap();
    assert_eq!(
        body_text(&app, again).await.0,
        StatusCode::CONFLICT,
        "nothing is replaced unless asked"
    );
    assert_eq!(
        send(
            &app,
            post_json(
                "/api/files/Photos/mkdir",
                &admin,
                serde_json::json!({ "path": "docs" })
            )
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &app,
            post_json(
                "/api/files/Photos/rename",
                &admin,
                serde_json::json!({ "from": "a.txt", "to": "docs/b.txt" })
            )
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &app,
            post_json(
                "/api/files/Photos/paste",
                &admin,
                serde_json::json!({ "from_share": "Photos", "paths": ["docs/b.txt"], "to": "2024" })
            )
        )
        .await
        .0,
        StatusCode::OK
    );
    assert!(folder.join("2024/b.txt").exists() && folder.join("docs/b.txt").exists());
    let (status, headers, tar) = body_text(
        &app,
        get(
            "/api/files/Photos/archive?path=&names=%5B%222024%22%5D",
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers["content-disposition"]
            .to_str()
            .unwrap()
            .contains("2024.tar")
    );
    assert!(
        tar.windows(12).any(|w| w == b"2024/new.txt"),
        "the folder is in the archive"
    );
    let (status, _, deleted) = send(
        &app,
        post_json(
            "/api/files/Photos/delete",
            &admin,
            serde_json::json!({ "paths": ["docs", "2024/b.txt"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert!(!folder.join("docs").exists());
    // where they went in the bin: enough to put them back (Ctrl+Z)
    let in_bin = deleted["in_bin"].as_array().unwrap().clone();
    assert_eq!(in_bin.len(), 2, "{deleted}");
    let (status, _, restored) = send(
        &app,
        post_json(
            "/api/files/Photos/restore",
            &admin,
            serde_json::json!({ "paths": in_bin }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert!(folder.join("docs").exists() && folder.join("2024/b.txt").exists());
    // anna without the permission sees nothing
    assert_eq!(give(&app, &admin, "anna", &[]).await, StatusCode::OK);
    assert_eq!(
        send(&app, get("/api/files/Photos", Some(&anna))).await.0,
        StatusCode::FORBIDDEN
    );
}

/// The SHA-256 of bytes, in hexadecimal.
fn sha(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    crate::uploads::hex(&Sha256::digest(bytes))
}

#[tokio::test(flavor = "current_thread")]
async fn a_big_file_arrives_in_blocks_each_checked_goes_on_after_a_cut_and_takes_its_name_whole() {
    const MIB: usize = 1024 * 1024;
    let (app, state, dir) = accounts_app();
    let folder = dir.path().join("docs");
    std::fs::create_dir_all(&folder).unwrap();
    state
        .shares
        .save(&[crate::shares::ShareDef {
            name: "Docs".to_owned(),
            path: folder.display().to_string(),
            description: String::new(),
            services: vec!["smb".to_owned()],
            guest: false,
            access: Default::default(),
            recycle: true,
            smb_encrypt: true,
            time_machine: false,
            nfs_clients: std::collections::BTreeMap::new(),
            nfs_squash: crate::nfs::Squash::Root,
            webdav_port: None,
            enabled: true,
            quota: None,
        }])
        .unwrap();
    let admin = logged_in(&app).await;
    // 2.5 MiB: three blocks of 1 MiB, the last one half
    let data: Vec<u8> = (0..(5 * MIB / 2)).map(|i| (i * 7 % 251) as u8).collect();
    let blocks: Vec<&[u8]> = data.chunks(MIB).collect();
    let hashes: Vec<String> = blocks.iter().map(|b| sha(b)).collect();
    let whole = crate::uploads::tree_hash(&hashes).unwrap();
    let start = serde_json::json!({
        "path": "film.bin", "size": data.len(), "modified": 4_300_000_000_i64, "block": MIB
    });
    let (status, _, info) = send(
        &app,
        post_json("/api/files/Docs/uploads", &admin, start.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{info}");
    assert_eq!(
        (info["blocks"].as_u64(), info["block"].as_u64()),
        (Some(3), Some(MIB as u64))
    );
    assert_eq!(info["resumed"], false);
    let id = info["id"].as_str().unwrap().to_owned();
    let put = |n: usize, bytes: &[u8], hash: &str| {
        Request::builder()
            .method("PUT")
            .uri(format!("/api/files/Docs/uploads/{id}/blocks/{n}"))
            .header("cookie", &admin)
            .header("x-feroxd-sha256", hash)
            .body(Body::from(bytes.to_vec()))
            .unwrap()
    };
    // nothing is seen under its name while it arrives
    assert_eq!(
        body_text(&app, put(0, blocks[0], &hashes[0])).await.0,
        StatusCode::OK
    );
    assert!(!folder.join("film.bin").exists());
    let hidden: Vec<String> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        hidden.len() == 1 && hidden[0].starts_with(".film.bin.feroxd-"),
        "{hidden:?}"
    );
    // a damaged block is refused and does not count; so is one of the wrong length or one that does not exist
    let (status, _, text) = body_text(&app, put(1, blocks[1], &hashes[0])).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        String::from_utf8_lossy(&text)
    );
    assert_eq!(
        body_text(&app, put(1, &blocks[1][..100], &hashes[1]))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        body_text(&app, put(3, blocks[2], &hashes[2])).await.0,
        StatusCode::BAD_REQUEST
    );
    let no_header = Request::builder()
        .method("PUT")
        .uri(format!("/api/files/Docs/uploads/{id}/blocks/1"))
        .header("cookie", &admin)
        .body(Body::from(blocks[1].to_vec()))
        .unwrap();
    assert_eq!(body_text(&app, no_header).await.0, StatusCode::BAD_REQUEST);
    let (_, _, got) = send(
        &app,
        get(&format!("/api/files/Docs/uploads/{id}"), Some(&admin)),
    )
    .await;
    assert_eq!(got["hashes"], serde_json::json!([hashes[0], "", ""]));
    assert_eq!(got["received"], MIB);
    // finishing with a block missing is refused
    let finish = format!("/api/files/Docs/uploads/{id}/finish");
    let (status, _, b) = send(
        &app,
        post_json(&finish, &admin, serde_json::json!({ "sha256": whole })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{b}");
    // the same file sent again (another page, after a cut) finds its session and what is already there
    let (_, _, again) = send(&app, post_json("/api/files/Docs/uploads", &admin, start)).await;
    assert_eq!(
        (again["id"].as_str(), again["resumed"].as_bool()),
        (Some(id.as_str()), Some(true))
    );
    assert_eq!(again["hashes"][0], hashes[0]);
    // the others arrive (one of them twice: it replaces itself)
    assert_eq!(
        body_text(&app, put(2, blocks[2], &hashes[2])).await.0,
        StatusCode::OK
    );
    assert_eq!(
        body_text(&app, put(1, blocks[1], &hashes[1])).await.0,
        StatusCode::OK
    );
    assert_eq!(
        body_text(&app, put(1, blocks[1], &hashes[1])).await.0,
        StatusCode::OK
    );
    // a fingerprint of the whole that is not the blocks' is caught before the file takes its name
    let wrong = sha(b"not it");
    let (status, _, b) = send(
        &app,
        post_json(&finish, &admin, serde_json::json!({ "sha256": wrong })),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{b}");
    let poll = || async {
        for _ in 0..200 {
            let (_, _, s) = send(
                &app,
                get(&format!("/api/files/Docs/uploads/{id}"), Some(&admin)),
            )
            .await;
            if s["state"] != "verifying" {
                return s;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("the check does not end");
    };
    let failed = poll().await;
    assert_eq!(failed["state"], "failed", "{failed}");
    assert!(
        failed["error"].as_str().unwrap().contains("differs"),
        "{failed}"
    );
    assert!(!folder.join("film.bin").exists());
    // finishing again with the right one
    let (status, _, b) = send(
        &app,
        post_json(&finish, &admin, serde_json::json!({ "sha256": whole })),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{b}");
    let done = poll().await;
    assert_eq!(
        (done["state"].as_str(), done["verified"].as_u64()),
        (Some("done"), Some(data.len() as u64))
    );
    assert_eq!(std::fs::read(folder.join("film.bin")).unwrap(), data);
    let mtime = rustix::fs::stat(folder.join("film.bin")).unwrap().st_mtime;
    assert_eq!(
        mtime, 4_300_000_000,
        "the date of the computer it came from, after 2038 too"
    );
    assert_eq!(
        std::fs::read_dir(&folder).unwrap().count(),
        1,
        "no hidden file left"
    );
    // asked again, it says it ended; sent again after that it is a new upload and the name is taken
    let (status, _, b) = send(
        &app,
        post_json(&finish, &admin, serde_json::json!({ "sha256": whole })),
    )
    .await;
    assert_eq!(
        (status, b["state"].as_str()),
        (StatusCode::ACCEPTED, Some("done"))
    );
    let (status, _, _) = send(
        &app,
        post_json(
            "/api/files/Docs/uploads",
            &admin,
            serde_json::json!({ "path": "film.bin", "size": 1 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    // a file of no byte has no block and the fingerprint of nothing
    let (_, _, empty) = send(
        &app,
        post_json(
            "/api/files/Docs/uploads",
            &admin,
            serde_json::json!({ "path": "empty.txt", "size": 0 }),
        ),
    )
    .await;
    assert_eq!(empty["blocks"], 0);
    let eid = empty["id"].as_str().unwrap().to_owned();
    let nothing = crate::uploads::tree_hash(&[]).unwrap();
    let (status, _, _) = send(
        &app,
        post_json(
            &format!("/api/files/Docs/uploads/{eid}/finish"),
            &admin,
            serde_json::json!({ "sha256": nothing }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    for _ in 0..100 {
        if folder.join("empty.txt").exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(std::fs::read(folder.join("empty.txt")).unwrap(), b"");
    // more than the disk holds: refused at once
    let huge = serde_json::json!({ "path": "huge.bin", "size": u64::MAX / 2 });
    let (status, _, _) = send(&app, post_json("/api/files/Docs/uploads", &admin, huge)).await;
    assert!(
        status == StatusCode::INSUFFICIENT_STORAGE || status == StatusCode::PAYLOAD_TOO_LARGE,
        "{status}"
    );
    // given up: the hidden file goes
    let other = serde_json::json!({ "path": "gone.bin", "size": 4, "replace": true });
    let (_, _, started) = send(&app, post_json("/api/files/Docs/uploads", &admin, other)).await;
    let gone = started["id"].as_str().unwrap().to_owned();
    let cancel = Request::builder()
        .method("DELETE")
        .uri(format!("/api/files/Docs/uploads/{gone}"))
        .header("cookie", &admin)
        .body(Body::empty())
        .unwrap();
    assert_eq!(body_text(&app, cancel).await.0, StatusCode::OK);
    assert!(
        std::fs::read_dir(&folder).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("gone")),
        "the hidden file of a given-up upload is deleted"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_file_goes_out_in_blocks_each_with_its_fingerprint_and_a_mark_of_its_version() {
    const MIB: usize = 1024 * 1024;
    let (app, state, dir) = accounts_app();
    let folder = dir.path().join("docs");
    std::fs::create_dir_all(&folder).unwrap();
    state
        .shares
        .save(&[crate::shares::ShareDef {
            name: "Docs".to_owned(),
            path: folder.display().to_string(),
            description: String::new(),
            services: vec!["smb".to_owned()],
            guest: false,
            access: Default::default(),
            recycle: true,
            smb_encrypt: true,
            time_machine: false,
            nfs_clients: std::collections::BTreeMap::new(),
            nfs_squash: crate::nfs::Squash::Root,
            webdav_port: None,
            enabled: true,
            quota: None,
        }])
        .unwrap();
    let data: Vec<u8> = (0..(5 * MIB / 2)).map(|i| (i * 13 % 247) as u8).collect();
    std::fs::write(folder.join("film.bin"), &data).unwrap();
    let admin = logged_in(&app).await;
    let (status, _, m) = send(
        &app,
        get(
            &format!("/api/files/Docs/blocks?path=film.bin&block={MIB}"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{m}");
    assert_eq!(
        (m["size"].as_u64(), m["blocks"].as_u64()),
        (Some(data.len() as u64), Some(3))
    );
    let etag = m["etag"].as_str().unwrap().to_owned();
    for n in 0..3 {
        let (status, headers, bytes) = body_text(
            &app,
            get(
                &format!("/api/files/Docs/blocks/{n}?path=film.bin&block={MIB}&etag={etag}"),
                Some(&admin),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let want = &data[n * MIB..data.len().min((n + 1) * MIB)];
        let (block, fingerprint) = bytes.split_at(bytes.len() - 32);
        assert_eq!(block, want, "block {n}");
        assert_eq!(
            fingerprint
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            sha(want)
        );
        assert_eq!(
            headers.get("x-feroxd-etag").unwrap().to_str().unwrap(),
            etag
        );
    }
    // past the end, and a file that changed meanwhile
    let (status, _, _) = body_text(
        &app,
        get(
            &format!("/api/files/Docs/blocks/3?path=film.bin&block={MIB}"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    std::fs::write(folder.join("film.bin"), b"changed").unwrap();
    let (status, _, _) = body_text(
        &app,
        get(
            &format!("/api/files/Docs/blocks/0?path=film.bin&block={MIB}&etag={etag}"),
            Some(&admin),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED);
    // what is outside the share is not reachable, and nobody logged in gets nothing
    let (status, _, _) = body_text(
        &app,
        get("/api/files/Docs/blocks/0?path=..%2Fx", Some(&admin)),
    )
    .await;
    assert!(status.is_client_error());
    assert_eq!(
        send(&app, get("/api/files/Docs/blocks?path=film.bin", None))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
}

#[test]
fn a_browser_page_of_another_site_cannot_change_anything() {
    let with = |pairs: &[(&str, &str)]| {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(
                axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        super::from_elsewhere(&h)
    };
    assert!(!with(&[]), "a command or a script");
    assert!(!with(&[("sec-fetch-site", "same-origin")]));
    assert!(!with(&[("sec-fetch-site", "none")]));
    assert!(
        with(&[("sec-fetch-site", "same-site")]),
        "another port of the NAS"
    );
    assert!(with(&[("sec-fetch-site", "cross-site")]));
    // the browser's word wins over the rest
    assert!(with(&[
        ("sec-fetch-site", "same-site"),
        ("origin", "http://nas:8080"),
        ("host", "nas:8080")
    ]));
    // an older browser: Origin against the address asked
    assert!(!with(&[
        ("origin", "http://nas:8080"),
        ("host", "NAS:8080")
    ]));
    assert!(with(&[("origin", "http://nas:9000"), ("host", "nas:8080")]));
    assert!(!with(&[
        ("origin", "https://nas.example.org"),
        ("host", "127.0.0.1:8080"),
        ("x-forwarded-host", "nas.example.org")
    ]));
    assert!(
        with(&[("origin", "null"), ("host", "nas:8080")]),
        "a sandbox"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_change_asked_from_another_site_is_refused_but_reading_is_not() {
    let (app, _, _dir) = accounts_app();
    let admin = logged_in(&app).await;
    let mut req = post_json(
        "/api/groups",
        &admin,
        serde_json::json!({ "name": "family" }),
    );
    req.headers_mut()
        .insert("sec-fetch-site", HeaderValue::from_static("same-site"));
    assert_eq!(send(&app, req).await.0, StatusCode::FORBIDDEN);
    let mut req = request("GET", "/api/accounts", Some(&admin), None);
    req.headers_mut()
        .insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
    assert_eq!(send(&app, req).await.0, StatusCode::OK);
    let mut req = post_json(
        "/api/groups",
        &admin,
        serde_json::json!({ "name": "family" }),
    );
    req.headers_mut()
        .insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
    assert_eq!(send(&app, req).await.0, StatusCode::OK);
}

#[tokio::test(flavor = "current_thread")]
async fn webdav_serves_the_shares_of_a_person_with_their_rights() {
    let (app, state, dir) = accounts_app();
    let folder = dir.path().join("docs");
    std::fs::create_dir_all(&folder).unwrap();
    let docs = crate::shares::ShareDef {
        name: "Docs".to_owned(),
        path: folder.display().to_string(),
        description: String::new(),
        services: vec!["webdav".to_owned()],
        guest: false,
        access: [
            ("anna".to_owned(), crate::shares::Right::Write),
            ("bob".to_owned(), crate::shares::Right::Read),
        ]
        .into_iter()
        .collect(),
        recycle: true,
        smb_encrypt: true,
        time_machine: false,
        nfs_clients: std::collections::BTreeMap::new(),
        nfs_squash: crate::nfs::Squash::Root,
        webdav_port: None,
        enabled: true,
        quota: None,
    };
    let admin = logged_in(&app).await;
    for (name, pw) in [("anna", "anna password 1"), ("bob", "bob password 1")] {
        let user = serde_json::json!({ "name": name, "password": pw });
        assert_eq!(
            send(&app, post_json("/api/users", &admin, user)).await.0,
            StatusCode::OK
        );
    }
    // nothing at all while no share is served by WebDAV
    let dav = |method: &str, uri: &str, who: Option<(&str, &str)>, body: &str| {
        let mut b = Request::builder().method(method).uri(uri);
        if let Some((n, p)) = who {
            let token = crate::sftp::encode_base64_for_tests(format!("{n}:{p}").as_bytes());
            b = b.header("authorization", format!("Basic {token}"));
        }
        if method == "PROPFIND" {
            b = b.header("depth", "1");
        }
        b.body(Body::from(body.to_owned())).unwrap()
    };
    let anna = Some(("anna", "anna password 1"));
    let status = |r: axum::response::Response| r.status();
    assert_eq!(
        status(
            app.clone()
                .oneshot(dav("PROPFIND", "/dav/", anna, ""))
                .await
                .unwrap()
        ),
        StatusCode::NOT_FOUND
    );
    state.shares.save(&[docs]).unwrap();
    assert_eq!(
        status(
            app.clone()
                .oneshot(dav("PROPFIND", "/dav/", None, ""))
                .await
                .unwrap()
        ),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status(
            app.clone()
                .oneshot(dav("PROPFIND", "/dav/", Some(("anna", "wrong")), ""))
                .await
                .unwrap()
        ),
        StatusCode::UNAUTHORIZED
    );
    let r = app
        .clone()
        .oneshot(dav("PROPFIND", "/dav/", anna, ""))
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 207);
    let listing =
        String::from_utf8(r.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(listing.contains("/dav/Docs/"), "{listing}");
    assert_eq!(
        status(
            app.clone()
                .oneshot(dav("PUT", "/dav/Docs/a.txt", anna, "hello"))
                .await
                .unwrap()
        ),
        StatusCode::CREATED
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("a.txt")).unwrap(),
        "hello"
    );
    assert_eq!(
        status(
            app.clone()
                .oneshot(dav("MKCOL", "/dav/Docs/sub", anna, ""))
                .await
                .unwrap()
        ),
        StatusCode::CREATED
    );
    assert!(folder.join("sub").is_dir());
    let r = app
        .clone()
        .oneshot(dav("GET", "/dav/Docs/a.txt", anna, ""))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let csp = r.headers().get("content-security-policy").unwrap();
    assert!(csp.to_str().unwrap().starts_with("sandbox"), "{csp:?}");
    assert_eq!(
        r.headers().get("x-content-type-options").unwrap(),
        "nosniff"
    );
    assert_eq!(
        &r.into_body().collect().await.unwrap().to_bytes()[..],
        b"hello"
    );
    // bob may only read
    let bob = Some(("bob", "bob password 1"));
    assert_eq!(
        status(
            app.clone()
                .oneshot(dav("PUT", "/dav/Docs/b.txt", bob, "x"))
                .await
                .unwrap()
        ),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status(
            app.clone()
                .oneshot(dav("DELETE", "/dav/Docs/a.txt", bob, ""))
                .await
                .unwrap()
        ),
        StatusCode::FORBIDDEN
    );
    // what is deleted goes to the recycle bin of the person
    let r = app
        .clone()
        .oneshot(dav("DELETE", "/dav/Docs/a.txt", anna, ""))
        .await
        .unwrap();
    assert!(r.status().is_success(), "{}", r.status());
    assert!(!folder.join("a.txt").exists());
    assert!(folder.join(".recycle/anna/a.txt").exists());
    // nothing outside the share
    let r = app
        .clone()
        .oneshot(dav("GET", "/dav/Docs/../../etc/passwd", anna, ""))
        .await
        .unwrap();
    // refused by the library as an illegal path (it answers 502)
    assert!(!r.status().is_success(), "{}", r.status());
    let body = r.into_body().collect().await.unwrap().to_bytes();
    assert!(!String::from_utf8_lossy(&body).contains("root:"));
}

#[tokio::test(flavor = "current_thread")]
async fn a_share_with_its_own_webdav_port_is_the_root_of_that_port_only() {
    let (app, state, dir) = accounts_app();
    let folder = dir.path().join("music");
    std::fs::create_dir_all(&folder).unwrap();
    let music = crate::shares::ShareDef {
        name: "Music".to_owned(),
        path: folder.display().to_string(),
        description: String::new(),
        services: vec!["webdav".to_owned()],
        guest: false,
        access: [("anna".to_owned(), crate::shares::Right::Write)]
            .into_iter()
            .collect(),
        recycle: true,
        smb_encrypt: true,
        time_machine: false,
        nfs_clients: std::collections::BTreeMap::new(),
        nfs_squash: crate::nfs::Squash::Root,
        webdav_port: Some(8443),
        enabled: true,
        quota: None,
    };
    let admin = logged_in(&app).await;
    let user = serde_json::json!({ "name": "anna", "password": "anna password 1" });
    assert_eq!(
        send(&app, post_json("/api/users", &admin, user)).await.0,
        StatusCode::OK
    );
    state.shares.save(&[music]).unwrap();
    let token = crate::sftp::encode_base64_for_tests(b"anna:anna password 1");
    let dav = |method: &str, uri: &str, body: &str| {
        Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Basic {token}"))
            .header("depth", "1")
            .body(Body::from(body.to_owned()))
            .unwrap()
    };
    // on the interface, nothing is served under /dav/ (the only share has a port of its own)
    let r = app
        .clone()
        .oneshot(dav("PROPFIND", "/dav/", ""))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    // on its port, it is the root
    let own = crate::api::webdav_router(state.clone(), "Music".to_owned());
    let put = own
        .clone()
        .oneshot(dav("PUT", "/song.txt", "la"))
        .await
        .unwrap();
    assert_eq!(put.status(), StatusCode::CREATED);
    assert_eq!(
        std::fs::read_to_string(folder.join("song.txt")).unwrap(),
        "la"
    );
    let r = own.clone().oneshot(dav("PROPFIND", "/", "")).await.unwrap();
    assert_eq!(r.status().as_u16(), 207);
    let listing =
        String::from_utf8(r.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(listing.contains("/song.txt"), "{listing}");
    assert!(!listing.contains("/Music/"), "{listing}");
    // a browser (a plain GET on the folder) gets a list, not "405"
    let r = own.clone().oneshot(dav("GET", "/", "")).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let page =
        String::from_utf8(r.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(page.contains("song.txt"), "{page}");
    // another share's port shows nothing of this one
    let other = crate::api::webdav_router(state, "Other".to_owned());
    let r = other.oneshot(dav("PROPFIND", "/", "")).await.unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "current_thread")]
async fn restarting_feroxd_needs_a_login_and_the_settings_permission() {
    let (app, _state, _dir) = accounts_app();
    let anonymous = request("POST", "/api/restart", None, None);
    assert_eq!(send(&app, anonymous).await.0, StatusCode::UNAUTHORIZED);
    let admin = logged_in(&app).await;
    assert_eq!(
        send(
            &app,
            post_json("/api/restart", &admin, serde_json::json!({}))
        )
        .await
        .0,
        StatusCode::OK
    );
}

#[tokio::test(flavor = "current_thread")]
async fn passwords_reach_the_global_level_and_an_account_can_ask_for_more_or_be_exempt() {
    let (app, _state, _dir) = accounts_app_with_policy(auth::PasswordPolicy {
        level: auth::PasswordLevel::Medium,
        ..auth::PasswordPolicy::default()
    });
    let admin = logged_in(&app).await;
    // too weak for the level: the answer says what is missing
    let weak = serde_json::json!({ "name": "anna", "password": "abcdefgh" });
    let (status, _, body) = send(&app, post_json("/api/users", &admin, weak)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.to_string().contains("letter and a digit"), "{body}");
    let good = serde_json::json!({ "name": "anna", "password": "abcdefg1" });
    assert_eq!(
        send(&app, post_json("/api/users", &admin, good)).await.0,
        StatusCode::OK
    );
    let reset = |pw: &str| {
        post_json(
            "/api/users/anna/password",
            &admin,
            serde_json::json!({ "password": pw }),
        )
    };
    assert_eq!(send(&app, reset("abc12")).await.0, StatusCode::BAD_REQUEST);
    // exempt: only the length counts for this account
    let rule = |v: Value| {
        request(
            "PUT",
            "/api/users/anna/requirements",
            Some(&admin),
            Some(serde_json::json!({ "password_level": v })),
        )
    };
    assert_eq!(
        send(&app, rule(serde_json::json!("exempt"))).await.0,
        StatusCode::OK
    );
    assert_eq!(send(&app, reset("abc12")).await.0, StatusCode::OK);
    // asking for high, the account needs more than the global level
    assert_eq!(
        send(&app, rule(serde_json::json!("high"))).await.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, reset("abcdefg1")).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(send(&app, reset("Abcdefghij1!")).await.0, StatusCode::OK);
    // nothing more asked
    assert_eq!(send(&app, rule(Value::Null)).await.0, StatusCode::OK);
}

#[tokio::test(flavor = "current_thread")]
async fn nobody_is_exempt_from_a_level_that_is_weak() {
    let (app, _state, _dir) = accounts_app();
    let admin = logged_in(&app).await;
    let user = serde_json::json!({ "name": "anna", "password": "anna password 1" });
    assert_eq!(
        send(&app, post_json("/api/users", &admin, user)).await.0,
        StatusCode::OK
    );
    let exempt = request(
        "PUT",
        "/api/users/anna/requirements",
        Some(&admin),
        Some(serde_json::json!({ "password_level": "exempt" })),
    );
    assert_eq!(send(&app, exempt).await.0, StatusCode::BAD_REQUEST);
}

fn login_with_code(user: &str, password: &str, code: &str) -> Request<Body> {
    request(
        "POST",
        "/api/login",
        None,
        Some(serde_json::json!({ "username": user, "password": password, "code": code })),
    )
}

/// Sets up an authenticator for a logged-in account; gives the secret and the recovery codes.
async fn enroll(app: &Router, cookie: &str) -> (String, Vec<String>) {
    let (status, _, begun) = send(
        app,
        post_json("/api/me/totp/begin", cookie, serde_json::json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{begun}");
    let secret = begun["secret"].as_str().unwrap().to_owned();
    assert!(
        begun["uri"]
            .as_str()
            .unwrap()
            .starts_with("otpauth://totp/Feroxd:")
    );
    assert!(begun["qr"].as_str().unwrap().starts_with("<svg"));
    let code = crate::totp::code_now(&secret, crate::auth::unix_now());
    let (status, _, done) = send(
        app,
        post_json(
            "/api/me/totp/confirm",
            cookie,
            serde_json::json!({ "code": code }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{done}");
    let recovery = done["recovery"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect();
    (secret, recovery)
}

#[tokio::test(flavor = "current_thread")]
async fn an_account_with_a_one_time_code_must_give_it_and_cannot_use_it_twice() {
    let (app, _state, _dir) = accounts_app();
    let admin = logged_in(&app).await;
    let user = serde_json::json!({ "name": "anna", "password": "anna password 1" });
    assert_eq!(
        send(&app, post_json("/api/users", &admin, user)).await.0,
        StatusCode::OK
    );
    let anna = cookie_of(&app, "anna", "anna password 1").await;
    // a wrong code does not turn it on
    let wrong = post_json("/api/me/totp/begin", &anna, serde_json::json!({}));
    assert_eq!(send(&app, wrong).await.0, StatusCode::OK);
    let bad = post_json(
        "/api/me/totp/confirm",
        &anna,
        serde_json::json!({ "code": "000000" }),
    );
    assert_eq!(send(&app, bad).await.0, StatusCode::BAD_REQUEST);
    let (secret, recovery) = enroll(&app, &anna).await;
    assert_eq!(recovery.len(), 8);
    // without the code: asked for it, no session
    let (status, headers, body) = send(&app, login_as("anna", "anna password 1")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["totp"], true);
    assert!(
        headers.get("set-cookie").is_none(),
        "no session before the code"
    );
    // with the right code of the next step (the one of the confirmation is used)
    let now = crate::auth::unix_now();
    let next = crate::totp::code_now(&secret, now + 30);
    let (status, headers, _) = send(&app, login_with_code("anna", "anna password 1", &next)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get("set-cookie").is_some());
    // the same code cannot be used again
    let (status, _, _) = send(&app, login_with_code("anna", "anna password 1", &next)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // a wrong password with a right code gets nothing
    let (status, _, _) = send(
        &app,
        login_with_code(
            "anna",
            "wrong password",
            &crate::totp::code_now(&secret, now + 60),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // a recovery code opens the account once
    let (status, _, _) = send(
        &app,
        login_with_code("anna", "anna password 1", &recovery[0]),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(
        &app,
        login_with_code("anna", "anna password 1", &recovery[0]),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // turning it off needs the password
    let off = |pw: &str| {
        post_json(
            "/api/me/totp/disable",
            &anna,
            serde_json::json!({ "password": pw }),
        )
    };
    assert_eq!(send(&app, off("wrong")).await.0, StatusCode::FORBIDDEN);
    assert_eq!(send(&app, off("anna password 1")).await.0, StatusCode::OK);
    let (_, _, body) = send(&app, login_as("anna", "anna password 1")).await;
    assert_eq!(body["ok"], true);
}

#[tokio::test(flavor = "current_thread")]
async fn where_the_code_is_required_nothing_works_until_it_is_set_up() {
    let (app, state, _dir) = accounts_app();
    let admin = logged_in(&app).await;
    for name in ["anna", "bob"] {
        let user = serde_json::json!({ "name": name, "password": format!("{name} password 1") });
        assert_eq!(
            send(&app, post_json("/api/users", &admin, user)).await.0,
            StatusCode::OK
        );
    }
    // the exemption exists only where it is required of everybody
    let exempt = |name: &str| {
        request(
            "PUT",
            &format!("/api/users/{name}/requirements"),
            Some(&admin),
            Some(serde_json::json!({ "password_level": null, "totp": "exempt" })),
        )
    };
    assert_eq!(send(&app, exempt("bob")).await.0, StatusCode::BAD_REQUEST);
    state.set_require_totp(true);
    // the administrator is asked too: everything waits until they have set theirs up
    let (_, _, me) = send(&app, get("/api/me", Some(&admin))).await;
    assert_eq!(me["must_enroll"], true);
    enroll(&app, &admin).await;
    assert_eq!(send(&app, exempt("bob")).await.0, StatusCode::OK);
    // anna logs in, but only the setting up is open to her
    let anna = cookie_of(&app, "anna", "anna password 1").await;
    let (_, _, me) = send(&app, get("/api/me", Some(&anna))).await;
    assert_eq!(me["must_enroll"], true);
    let (status, _, body) = send(&app, get("/api/me/home", Some(&anna))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.to_string().contains("one-time code"), "{body}");
    let (secret, _) = enroll(&app, &anna).await;
    let (status, _, _) = send(&app, get("/api/me/home", Some(&anna))).await;
    assert_eq!(status, StatusCode::OK);
    let (_, _, me) = send(&app, get("/api/me", Some(&anna))).await;
    assert_eq!(me["must_enroll"], false);
    // required, it cannot be turned off
    let off = post_json(
        "/api/me/totp/disable",
        &anna,
        serde_json::json!({ "password": "anna password 1" }),
    );
    assert_eq!(send(&app, off).await.0, StatusCode::CONFLICT);
    // bob is exempt: no code, no obligation
    let (_, _, body) = send(&app, login_as("bob", "bob password 1")).await;
    assert_eq!(body["ok"], true);
    // and the secret really is anna's
    let ok = login_with_code(
        "anna",
        "anna password 1",
        &crate::totp::code_now(&secret, crate::auth::unix_now() + 30),
    );
    assert_eq!(send(&app, ok).await.0, StatusCode::OK);
}

fn link_body(minutes: Option<u32>, reset_totp: bool) -> Value {
    serde_json::json!({ "minutes": minutes, "base": "https://nas.example.org/", "reset_totp": reset_totp })
}

fn token_of(url: &str) -> String {
    url.rsplit("/#/link/").next().unwrap().to_owned()
}

#[tokio::test(flavor = "current_thread")]
async fn a_one_time_link_lets_somebody_choose_a_new_password_once() {
    let (app, state, _dir) = accounts_app_with_policy(auth::PasswordPolicy {
        level: auth::PasswordLevel::Medium,
        ..auth::PasswordPolicy::default()
    });
    let admin = logged_in(&app).await;
    let user = serde_json::json!({ "name": "anna", "password": "annapass1" });
    assert_eq!(
        send(&app, post_json("/api/users", &admin, user)).await.0,
        StatusCode::OK
    );
    let anna = cookie_of(&app, "anna", "annapass1").await;
    enroll(&app, &anna).await;
    // somebody who may not manage users cannot make a link; nor for somebody who does not exist
    let nobody = post_json("/api/users/anna/link", &anna, link_body(None, false));
    assert_eq!(send(&app, nobody).await.0, StatusCode::FORBIDDEN);
    let ghost = post_json("/api/users/ghost/link", &admin, link_body(None, false));
    assert_eq!(send(&app, ghost).await.0, StatusCode::NOT_FOUND);
    // the address must be one that can be opened
    let bad = serde_json::json!({ "base": "javascript:alert(1)" });
    assert_eq!(
        send(&app, post_json("/api/users/anna/link", &admin, bad))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    // a link for anna, that forgets her one-time code
    let (status, _, made) = send(
        &app,
        post_json("/api/users/anna/link", &admin, link_body(Some(30), true)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let url = made["url"].as_str().unwrap();
    assert!(url.starts_with("https://nas.example.org/#/link/"), "{url}");
    assert!(made["qr"].as_str().unwrap().starts_with("<svg"));
    let token = token_of(url);
    // the page learns whose it is, without logging in
    let (status, _, who) = send(&app, get(&format!("/api/link/{token}"), None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(who["user"], "anna");
    assert_eq!(who["password_level"], "medium");
    // a password that is too weak is refused, and the link is not used up
    let redeem = |pw: &str| {
        request(
            "POST",
            "/api/link/redeem",
            None,
            Some(serde_json::json!({ "token": token, "password": pw })),
        )
    };
    assert_eq!(
        send(&app, redeem("abcdefgh")).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(send(&app, redeem("newpass12")).await.0, StatusCode::OK);
    // once only
    assert_eq!(
        send(&app, redeem("another12")).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(&app, get(&format!("/api/link/{token}"), None)).await.0,
        StatusCode::NOT_FOUND
    );
    // the new password works and the old one does not; the one-time code is forgotten; her old login ended
    assert_eq!(
        send(&app, login_as("anna", "annapass1")).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, _, body) = send(&app, login_as("anna", "newpass12")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true, "no code is asked any more: {body}");
    assert_eq!(
        send(&app, get("/api/me", Some(&anna))).await.0,
        StatusCode::UNAUTHORIZED
    );
    // a made-up token gets nothing
    let (status, _, _) = send(&app, get("/api/link/not-a-token", None)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let _ = state;
}

#[tokio::test(flavor = "current_thread")]
async fn a_link_for_the_administrator_needs_the_administrator_and_sets_the_password_of_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "auth = \"password\"\n").unwrap();
    let mut state = state_with(reference_nas(), password());
    {
        let inner = Arc::get_mut(&mut state).unwrap();
        inner.config_path = config.clone();
        inner.state_dir = dir.path().join("state");
    }
    let app = router(state);
    let admin = logged_in(&app).await;
    let (status, _, made) = send(
        &app,
        post_json("/api/users/admin/link", &admin, link_body(Some(5), false)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let token = token_of(made["url"].as_str().unwrap());
    let redeem = request(
        "POST",
        "/api/link/redeem",
        None,
        Some(serde_json::json!({ "token": token, "password": "brand-new-admin" })),
    );
    assert_eq!(send(&app, redeem).await.0, StatusCode::OK);
    assert!(
        std::fs::read_to_string(&config)
            .unwrap()
            .contains("hashed_password")
    );
    assert_eq!(
        send(&app, login_as("admin", PASSWORD)).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&app, login_as("admin", "brand-new-admin")).await.0,
        StatusCode::OK
    );
}

#[tokio::test(flavor = "current_thread")]
async fn whoever_manages_the_accounts_sees_what_is_under_way_and_stops_what_can_be_stopped() {
    let (app, state, _dir) = accounts_app();
    let admin = logged_in(&app).await;
    for name in ["anna", "paul"] {
        let user = serde_json::json!({ "name": name, "password": "a good password 1" });
        assert_eq!(
            send(&app, post_json("/api/users", &admin, user)).await.0,
            StatusCode::OK
        );
    }
    let anna = cookie_of(&app, "anna", "a good password 1").await;
    // anna copies, paul has a disk operation, the system updates
    let copy = state.tasks.start_for("a.iso → Main/iso", "anna");
    copy.set_cancellable();
    copy.progress(40);
    let disk = state.tasks.start_for("Format /dev/sdc1", "paul");
    let _update = state.tasks.start("Package update");
    let done = state.tasks.start_for("old", "anna");
    done.succeed();

    // nobody without the right sees or stops anything
    assert_eq!(
        send(&app, get("/api/operations", Some(&anna))).await.0,
        StatusCode::FORBIDDEN
    );
    let stop = |cookie: &str, body: Value| {
        request("POST", "/api/operations/cancel", Some(cookie), Some(body))
    };
    assert_eq!(
        send(&app, stop(&anna, serde_json::json!({ "all": true })))
            .await
            .0,
        StatusCode::FORBIDDEN
    );

    let (status, _, list) = send(&app, get("/api/operations", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 3, "what ended is not listed: {list:?}");
    let of = |user: &str| list.iter().filter(|o| o["user"] == user).count();
    assert_eq!((of("anna"), of("paul"), of("")), (1, 1, 1));
    let mine = list.iter().find(|o| o["user"] == "anna").unwrap();
    assert_eq!(
        (mine["progress"].as_u64(), mine["cancellable"].as_bool()),
        (Some(40), Some(true))
    );
    assert_eq!(
        list.iter().find(|o| o["user"] == "paul").unwrap()["cancellable"],
        false
    );

    // nothing said is nothing stopped
    let (status, _, _) = send(&app, stop(&admin, serde_json::json!({}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // one account: what can be stopped is, the rest is said
    let (status, _, out) = send(&app, stop(&admin, serde_json::json!({ "user": "paul" }))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(out["cancelled"], serde_json::json!([]));
    assert_eq!(out["kept"].as_array().unwrap().len(), 1);
    assert!(!state.tasks.get(disk.id()).unwrap().cancel_asked);

    let (_, _, out) = send(&app, stop(&admin, serde_json::json!({ "all": true }))).await;
    assert_eq!(out["cancelled"].as_array().unwrap().len(), 1, "{out}");
    assert_eq!(out["kept"].as_array().unwrap().len(), 2, "{out}");
    assert!(state.tasks.get(copy.id()).unwrap().cancel_asked);
    assert!(
        state
            .journal
            .recent(50)
            .iter()
            .any(|e| e.source == "operations" && e.message.contains("admin stopped a.iso"))
    );
}

#[tokio::test]
async fn webdav_refuses_the_password_of_an_account_with_a_one_time_code_and_takes_its_keys() {
    let (app, state, dir) = accounts_app();
    let folder = dir.path().join("docs");
    std::fs::create_dir_all(&folder).unwrap();
    let docs = crate::shares::ShareDef {
        name: "Docs".to_owned(),
        path: folder.display().to_string(),
        description: String::new(),
        services: vec!["webdav".to_owned()],
        guest: false,
        access: [("anna".to_owned(), crate::shares::Right::Write)]
            .into_iter()
            .collect(),
        recycle: true,
        smb_encrypt: true,
        time_machine: false,
        nfs_clients: std::collections::BTreeMap::new(),
        nfs_squash: crate::nfs::Squash::Root,
        webdav_port: None,
        enabled: true,
        quota: None,
    };
    state.shares.save(&[docs]).unwrap();
    let admin = logged_in(&app).await;
    let user = serde_json::json!({ "name": "anna", "password": "anna password 1" });
    assert_eq!(
        send(&app, post_json("/api/users", &admin, user)).await.0,
        StatusCode::OK
    );
    let dav = |who: (&str, &str)| {
        let token = crate::sftp::encode_base64_for_tests(format!("{}:{}", who.0, who.1).as_bytes());
        Request::builder()
            .method("PROPFIND")
            .uri("/dav/")
            .header("depth", "1")
            .header("authorization", format!("Basic {token}"))
            .body(Body::empty())
            .unwrap()
    };
    let code = |r: axum::response::Response| r.status();
    assert_eq!(
        code(app.clone().oneshot(dav(("anna", "anna password 1"))).await.unwrap()),
        StatusCode::MULTI_STATUS
    );
    // the account sets up a one-time code: its password stops opening WebDAV
    state
        .webusers
        .set_second_step("anna", |s| s.secret = crate::totp::new_secret().unwrap())
        .unwrap();
    crate::webdav::remembered().forget_all();
    assert_eq!(
        code(app.clone().oneshot(dav(("anna", "anna password 1"))).await.unwrap()),
        StatusCode::UNAUTHORIZED
    );
    // a key opens it, and only for that account
    let secret = crate::appkeys::AppKeys::in_dir(&state.state_dir)
        .create("anna", "office", 1)
        .unwrap()
        .1;
    assert_eq!(
        code(app.clone().oneshot(dav(("anna", &secret))).await.unwrap()),
        StatusCode::MULTI_STATUS
    );
    assert_eq!(
        code(app.clone().oneshot(dav(("bob", &secret))).await.unwrap()),
        StatusCode::UNAUTHORIZED
    );
    // taken back: it stops at once, even where it was remembered
    let id = crate::appkeys::AppKeys::in_dir(&state.state_dir).list("anna")[0]
        .id
        .clone();
    crate::appkeys::AppKeys::in_dir(&state.state_dir)
        .revoke("anna", &id)
        .unwrap();
    crate::webdav::remembered().forget_all();
    assert_eq!(
        code(app.clone().oneshot(dav(("anna", &secret))).await.unwrap()),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test(flavor = "current_thread")]
async fn an_rsync_key_is_for_who_may_open_a_share_served_by_rsync_and_goes_with_the_account() {
    let (app, state, dir) = accounts_app();
    let admin = logged_in(&app).await;
    let user = serde_json::json!({ "name": "anna", "password": "anna password 1" });
    let (status, _, _) = send(&app, post_json("/api/users", &admin, user)).await;
    assert_eq!(status, StatusCode::OK);
    let anna = cookie_of(&app, "anna", "anna password 1").await;
    let key = "/api/me/rsync-key";
    let make = || post_json(key, &anna, serde_json::json!({}));
    // no share is served by rsync: there is nothing to have a key for
    let (_, _, seen) = send(&app, get(key, Some(&anna))).await;
    assert_eq!(seen, serde_json::json!({ "available": false, "created": null }));
    assert_eq!(send(&app, make()).await.0, StatusCode::CONFLICT);
    let folder = dir.path().join("docs");
    std::fs::create_dir_all(&folder).unwrap();
    let text = format!(
        "[share.Docs]\npath = {:?}\nservices = [\"rsync\"]\n[share.Docs.access]\n\"*\" = \"r\"\n",
        folder.display().to_string()
    );
    std::fs::write(state.shares.path(), text).unwrap();
    state.shares.reload().unwrap();
    let (status, _, made) = send(&app, make()).await;
    assert_eq!(status, StatusCode::OK);
    let secret = made["secret"].as_str().unwrap();
    let keys = crate::rsync::Keys::beside(state.shares.path());
    let kept = || std::fs::read_to_string(keys.path()).unwrap();
    assert!(kept().contains(&format!("anna:{secret}\n")));
    // seen again without the secret
    let (_, _, seen) = send(&app, get(key, Some(&anna))).await;
    assert!(seen["available"] == true && seen["created"].is_u64());
    assert!(!seen.to_string().contains(secret));
    let delete = || request("DELETE", key, Some(&anna), None);
    assert_eq!(send(&app, delete()).await.0, StatusCode::OK);
    assert_eq!(send(&app, delete()).await.0, StatusCode::NOT_FOUND);
    // an account that is removed leaves no key behind
    assert_eq!(send(&app, make()).await.0, StatusCode::OK);
    let gone = request("DELETE", "/api/users/anna", Some(&admin), None);
    assert_eq!(send(&app, gone).await.0, StatusCode::OK);
    assert!(!kept().contains("anna"));
    // the settings: only networks are taken
    let networks = |n: &str| {
        let body = serde_json::json!({ "networks": [n] });
        request("PUT", "/api/rsync/settings", Some(&admin), Some(body))
    };
    let (bad, _, _) = send(&app, networks("10.0.0.0/8\nuid = root")).await;
    assert_eq!(bad, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "current_thread")]
async fn keys_are_made_listed_and_taken_back_through_the_api_and_never_shown_again() {
    let (app, _state, _dir) = accounts_app();
    let admin = logged_in(&app).await;
    let (status, _, made) = send(
        &app,
        post_json("/api/me/keys", &admin, serde_json::json!({ "label": "phone" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let secret = made["secret"].as_str().unwrap().to_owned();
    assert!(secret.starts_with("fx-"));
    let (_, _, listed) = send(&app, get("/api/me/keys", Some(&admin))).await;
    assert_eq!(listed[0]["label"], "phone");
    assert!(!listed.to_string().contains(&secret));
    let (bad, _, _) = send(
        &app,
        post_json("/api/me/keys", &admin, serde_json::json!({ "label": "" })),
    )
    .await;
    assert_eq!(bad, StatusCode::BAD_REQUEST);
    let id = made["id"].as_str().unwrap();
    let uri = format!("/api/me/keys/{id}");
    let delete = || request("DELETE", &uri, Some(&admin), None);
    assert_eq!(send(&app, delete()).await.0, StatusCode::OK);
    assert_eq!(send(&app, delete()).await.0, StatusCode::NOT_FOUND);
    let (status, _, bytes) = send(&app, get("/api/random?bytes=16", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes["hex"].as_str().unwrap().len(), 32);
    let (many, _, _) = send(&app, get("/api/random?bytes=100000", Some(&admin))).await;
    assert_eq!(many, StatusCode::BAD_REQUEST);
    assert_eq!(
        send(&app, get("/api/random?bytes=16", None)).await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test(flavor = "current_thread")]
async fn an_account_refused_the_web_interface_cannot_log_in_and_is_put_out() {
    let (app, state, _dir) = accounts_app();
    let admin = logged_in(&app).await;
    let user = serde_json::json!({ "name": "anna", "password": "anna password 1" });
    assert_eq!(
        send(&app, post_json("/api/users", &admin, user)).await.0,
        StatusCode::OK
    );
    // allowed by default
    let (status, headers, _) = send(&app, login_as("anna", "anna password 1")).await;
    assert_eq!(status, StatusCode::OK);
    let cookie = headers
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    assert_eq!(send(&app, get("/api/me", Some(&cookie))).await.0, StatusCode::OK);
    let set = |web: bool| {
        request(
            "PUT",
            "/api/users/anna/requirements",
            Some(&admin),
            Some(serde_json::json!({ "web": web })),
        )
    };
    assert_eq!(send(&app, set(false)).await.0, StatusCode::OK);
    // the session that was open is closed, and a new login is refused (only once the password is right)
    assert_eq!(
        send(&app, get("/api/me", Some(&cookie))).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, _, body) = send(&app, login_as("anna", "anna password 1")).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        send(&app, login_as("anna", "wrong password")).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert!(state.webusers.get("anna").unwrap().unwrap().web_disabled);
    // allowed again
    assert_eq!(send(&app, set(true)).await.0, StatusCode::OK);
    assert_eq!(
        send(&app, login_as("anna", "anna password 1")).await.0,
        StatusCode::OK
    );
    // the administrator of the file cannot be refused
    let on_admin = request(
        "PUT",
        "/api/users/admin/requirements",
        Some(&admin),
        Some(serde_json::json!({ "web": false })),
    );
    assert_ne!(send(&app, on_admin).await.0, StatusCode::OK);
}

#[tokio::test(flavor = "current_thread")]
async fn the_terminal_needs_its_permission() {
    let (app, _state, _dir) = accounts_app();
    let admin = logged_in(&app).await;
    let user = serde_json::json!({ "name": "anna", "password": "anna password 1" });
    assert_eq!(
        send(&app, post_json("/api/users", &admin, user)).await.0,
        StatusCode::OK
    );
    let (_, headers, _) = send(&app, login_as("anna", "anna password 1")).await;
    let cookie = headers
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let open = || {
        post_json(
            "/api/terminal",
            &cookie,
            serde_json::json!({ "cols": 80, "rows": 24 }),
        )
    };
    assert_eq!(send(&app, open()).await.0, StatusCode::FORBIDDEN);
    assert_eq!(
        send(&app, get("/api/terminal/abc?from=0", Some(&cookie))).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(&app, get("/api/terminal/abc?from=0", None)).await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test(flavor = "current_thread")]
async fn smart_is_read_and_a_self_test_started_for_whole_disks_only() {
    let runner = Arc::new(
        feroxd_sys::exec::fake::FakeRunner::new()
            .on(
                "smartctl -j -a /dev/sda",
                0,
                r#"{"model_name":"M","serial_number":"S","smart_status":{"passed":true},"temperature":{"current":30}}"#,
                "",
            )
            .on("smartctl -t short /dev/sda", 0, "Test has begun\n", ""),
    );
    let mut state = state_with(reference_nas(), password());
    Arc::get_mut(&mut state).unwrap().runner = runner;
    let app = router(state);
    let cookie = logged_in(&app).await;
    let (status, _, body) = send(&app, get("/api/disks/sda/smart", Some(&cookie))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["model"], "M");
    assert_eq!(body["passed"], true);
    // a partition, or something that is no disk, is refused before anything runs
    for bad in ["sda1", "md0", "..%2Fsda"] {
        let (status, _, _) = send(&app, get(&format!("/api/disks/{bad}/smart"), Some(&cookie))).await;
        assert!(status == StatusCode::BAD_REQUEST || status == StatusCode::NOT_FOUND, "{bad}: {status}");
    }
    let test = |kind: &str| {
        post_json("/api/disks/sda/smart/test", &cookie, serde_json::json!({ "kind": kind }))
    };
    assert_eq!(send(&app, test("short")).await.0, StatusCode::OK);
    assert_eq!(send(&app, test("weird")).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        send(&app, get("/api/disks/sda/smart", None)).await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test(flavor = "current_thread")]
async fn backups_are_saved_listed_and_removed_through_the_api() {
    let (app, _state, _dir) = accounts_app();
    let admin = logged_in(&app).await;
    let job = |source: &str| {
        serde_json::json!({ "name": "docs", "source": source, "dest": "/srv/volumes/backup/docs", "days": 1, "hour": 3, "keep": 7 })
    };
    let (status, _, _) = send(&app, post_json("/api/backups", &admin, job("/etc"))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = send(&app, post_json("/api/backups", &admin, job("/srv/volumes/data/docs"))).await;
    assert_eq!(status, StatusCode::OK);
    let (_, _, listed) = send(&app, get("/api/backups", Some(&admin))).await;
    assert_eq!(listed[0]["name"], "docs");
    assert_eq!(listed[0]["snapshots"], 0);
    assert_eq!(send(&app, get("/api/backups", None)).await.0, StatusCode::UNAUTHORIZED);
    let (status, _, _) = send(&app, request("DELETE", "/api/backups/docs", Some(&admin), None)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(&app, request("DELETE", "/api/backups/docs", Some(&admin), None)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "current_thread")]
async fn the_iscsi_targets_need_the_right_and_a_bad_one_is_refused() {
    let (app, _state, _dir) = accounts_app();
    let admin = logged_in(&app).await;
    assert_eq!(send(&app, get("/api/iscsi", None)).await.0, StatusCode::UNAUTHORIZED);
    let (status, _, seen) = send(&app, get("/api/iscsi", Some(&admin))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(seen["targets"], serde_json::json!([]));
    assert_eq!(seen["address"], "0.0.0.0:3260");
    let body = |initiators: Value| {
        serde_json::json!({ "name": "vm", "volume": "data", "size": 1_073_741_824_u64, "initiators": initiators })
    };
    // nobody in the list, and nothing that says it is meant
    let (status, _, e) = send(&app, post_json("/api/iscsi", &admin, body(serde_json::json!([])))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{e}");
    let (status, _, _) = send(&app, post_json("/api/iscsi", &admin, body(serde_json::json!(["pc"])))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    for (method, uri) in [("DELETE", "/api/iscsi/vm?delete_image=true"), ("POST", "/api/iscsi/vm/secret")] {
        let (status, _, _) = send(&app, request(method, uri, Some(&admin), None)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
    }
    let (status, _, _) =
        send(&app, post_json("/api/iscsi/vm", &admin, serde_json::json!({ "enabled": false }))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "current_thread")]
async fn a_link_gives_a_file_or_a_folder_to_whoever_has_the_address_within_its_limits() {
    let (app, state, dir) = accounts_app();
    let folder = dir.path().join("photos");
    std::fs::create_dir_all(folder.join("2024")).unwrap();
    std::fs::write(folder.join("a.txt"), "hello").unwrap();
    std::fs::write(dir.path().join("outside.txt"), "no").unwrap();
    let photos = crate::shares::ShareDef {
        name: "Photos".to_owned(),
        path: folder.display().to_string(),
        description: String::new(),
        services: vec!["smb".to_owned()],
        guest: false,
        access: Default::default(),
        recycle: true,
        smb_encrypt: true,
        time_machine: false,
        nfs_clients: std::collections::BTreeMap::new(),
        nfs_squash: crate::nfs::Squash::Root,
        webdav_port: None,
        enabled: true,
        quota: None,
    };
    state.shares.save(&[photos]).unwrap();
    let admin = logged_in(&app).await;
    let make = |body: Value| post_json("/api/share-links", &admin, body);

    // a file, one download
    let (status, _, file) = send(&app, make(serde_json::json!({ "share": "Photos", "path": "a.txt", "mode": "read", "max_downloads": 1 }))).await;
    assert_eq!(status, StatusCode::OK, "{file}");
    let token = file["token"].as_str().unwrap().to_owned();
    let (_, _, info) = send(&app, get(&format!("/api/public/{token}"), None)).await;
    assert_eq!((info["kind"].as_str(), info["remaining"].as_u64()), (Some("file"), Some(1)));
    let (status, headers, bytes) = body_text(&app, get(&format!("/api/public/{token}/raw"), None)).await;
    assert_eq!((status, bytes.as_slice()), (StatusCode::OK, b"hello".as_slice()));
    assert!(headers[header::CONTENT_DISPOSITION].to_str().unwrap().starts_with("attachment"));
    assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
    assert_eq!(send(&app, get(&format!("/api/public/{token}/raw"), None)).await.0, StatusCode::GONE);

    // a folder to read and to send to: nothing outside it, nothing replaced
    let (_, _, dirlink) = send(&app, make(serde_json::json!({ "share": "Photos", "path": "2024", "mode": "both" }))).await;
    let t2 = dirlink["token"].as_str().unwrap().to_owned();
    let put = |name: &str| {
        Request::builder().method("PUT").uri(format!("/api/public/{t2}/upload?name={name}")).body(Body::from("sent")).unwrap()
    };
    assert_eq!(body_text(&app, put("new.txt")).await.0, StatusCode::OK);
    assert_eq!(std::fs::read_to_string(folder.join("2024/new.txt")).unwrap(), "sent");
    assert_eq!(body_text(&app, put("new.txt")).await.0, StatusCode::CONFLICT);
    assert_eq!(body_text(&app, put("..%2Fx.txt")).await.0, StatusCode::BAD_REQUEST);
    let (_, _, listed) = send(&app, get(&format!("/api/public/{t2}"), None)).await;
    assert_eq!(listed["entries"][0]["name"], "new.txt");
    for up in ["..%2Fa.txt", "..%2F..%2Foutside.txt", "%2Fa.txt"] {
        let (status, _, _) = body_text(&app, get(&format!("/api/public/{t2}/raw?path={up}"), None)).await;
        assert!(status == StatusCode::BAD_REQUEST || status == StatusCode::NOT_FOUND, "{up}: {status}");
    }

    // a link that only reads cannot receive; an unknown address is nothing; a link that is turned off ends
    let (_, _, readonly) = send(&app, make(serde_json::json!({ "share": "Photos", "path": "2024", "mode": "read" }))).await;
    let t3 = readonly["token"].as_str().unwrap().to_owned();
    let up = Request::builder().method("PUT").uri(format!("/api/public/{t3}/upload?name=z")).body(Body::from("x")).unwrap();
    assert_eq!(body_text(&app, up).await.0, StatusCode::FORBIDDEN);
    assert_eq!(send(&app, get("/api/public/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", None)).await.0, StatusCode::NOT_FOUND);
    let off = request("PUT", &format!("/api/share-links/{t3}"), Some(&admin), Some(serde_json::json!({ "enabled": false })));
    assert_eq!(send(&app, off).await.0, StatusCode::OK);
    assert_eq!(send(&app, get(&format!("/api/public/{t3}"), None)).await.0, StatusCode::GONE);
    let (_, _, mine) = send(&app, get("/api/share-links", Some(&admin))).await;
    assert_eq!(mine.as_array().unwrap().len(), 3);
    // a file cannot be offered to receive
    let (status, _, _) = send(&app, make(serde_json::json!({ "share": "Photos", "path": "a.txt", "mode": "both" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "current_thread")]
async fn a_link_that_shows_the_explorer_reaches_its_folder_and_nothing_else() {
    let (app, state, dir) = accounts_app();
    let folder = dir.path().join("photos");
    std::fs::create_dir_all(folder.join("2024")).unwrap();
    std::fs::write(folder.join("a.txt"), "secret").unwrap();
    std::fs::write(folder.join("2024/b.txt"), "bee").unwrap();
    let photos = crate::shares::ShareDef {
        name: "Photos".to_owned(),
        path: folder.display().to_string(),
        description: String::new(),
        services: vec!["smb".to_owned()],
        guest: false,
        access: Default::default(),
        recycle: true,
        smb_encrypt: true,
        time_machine: false,
        nfs_clients: std::collections::BTreeMap::new(),
        nfs_squash: crate::nfs::Squash::Root,
        webdav_port: None,
        enabled: true,
        quota: None,
    };
    state.shares.save(&[photos]).unwrap();
    let admin = logged_in(&app).await;
    let make = |mode: &str| {
        post_json("/api/share-links", &admin, serde_json::json!({ "share": "Photos", "path": "2024", "mode": mode, "view": "explorer", "max_downloads": 2 }))
    };
    let (_, _, read) = send(&app, make("read")).await;
    let visitor = format!("fx_link={}", read["token"].as_str().unwrap());

    // the folder of the link is the whole share for the visitor
    let (_, _, mine) = send(&app, get("/api/me/shares", Some(&visitor))).await;
    assert_eq!(mine.as_array().unwrap().len(), 1, "{mine}");
    assert_eq!(mine[0]["right"], "r");
    let name = mine[0]["name"].as_str().unwrap().to_owned();
    let (status, _, listing) = send(&app, get(&format!("/api/files/{name}"), Some(&visitor))).await;
    assert_eq!(status, StatusCode::OK, "{listing}");
    assert_eq!(listing["entries"][0]["name"], "b.txt");
    for out in ["..%2Fa.txt", "..%2F..%2Fphotos%2Fa.txt", "%2Fa.txt"] {
        let (status, _, _) = body_text(&app, get(&format!("/api/files/{name}/raw?path={out}"), Some(&visitor))).await;
        assert!(status == StatusCode::BAD_REQUEST || status == StatusCode::NOT_FOUND, "{out}: {status}");
    }
    // downloads are counted and limited; reading only means nothing is written or removed
    for _ in 0..2 {
        let (status, _, bytes) = body_text(&app, get(&format!("/api/files/{name}/raw?path=b.txt"), Some(&visitor))).await;
        assert_eq!((status, bytes.as_slice()), (StatusCode::OK, b"bee".as_slice()));
    }
    let last = body_text(&app, get(&format!("/api/files/{name}/raw?path=b.txt"), Some(&visitor))).await.0;
    assert!(last == StatusCode::GONE || last == StatusCode::UNAUTHORIZED, "{last}");
    let (_, _, again) = send(&app, make("read")).await;
    let visitor = format!("fx_link={}", again["token"].as_str().unwrap());
    let up = Request::builder().method("PUT").uri(format!("/api/files/{name}/upload?path=x.txt")).header("cookie", &visitor).body(Body::from("x")).unwrap();
    assert_eq!(body_text(&app, up).await.0, StatusCode::FORBIDDEN);
    let del = post_json(&format!("/api/files/{name}/delete"), &visitor, serde_json::json!({ "paths": ["b.txt"] }));
    assert_eq!(send(&app, del).await.0, StatusCode::FORBIDDEN);
    // the rest of the interface is closed to a visitor
    for uri in ["/api/me", "/api/me/keys", "/api/settings", "/api/summary", "/api/me/archive-tools"] {
        let (status, _, _) = send(&app, get(uri, Some(&visitor))).await;
        assert!(status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN, "{uri}: {status}");
    }

    // a link that lets files be sent: they go in its folder, and still nothing can be removed
    let (_, _, both) = send(&app, make("both")).await;
    let visitor = format!("fx_link={}", both["token"].as_str().unwrap());
    let up = Request::builder().method("PUT").uri(format!("/api/files/{name}/upload?path=sent.txt")).header("cookie", &visitor).body(Body::from("sent")).unwrap();
    assert_eq!(body_text(&app, up).await.0, StatusCode::OK);
    assert_eq!(std::fs::read_to_string(folder.join("2024/sent.txt")).unwrap(), "sent");
    let del = post_json(&format!("/api/files/{name}/delete"), &visitor, serde_json::json!({ "paths": ["sent.txt"] }));
    assert_eq!(send(&app, del).await.0, StatusCode::FORBIDDEN);
    assert!(folder.join("2024/sent.txt").exists());
    // a link that is turned off stops at once
    let off = request("PUT", &format!("/api/share-links/{}", both["token"].as_str().unwrap()), Some(&admin), Some(serde_json::json!({ "enabled": false })));
    send(&app, off).await;
    assert_ne!(send(&app, get(&format!("/api/files/{name}"), Some(&visitor))).await.0, StatusCode::OK);
}

#[tokio::test(flavor = "current_thread")]
async fn notifications_are_tested_and_the_server_of_the_password_is_not_changed_from_the_interface() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "auth = \"none\"\n").unwrap();
    let runner = Arc::new(feroxd_sys::exec::fake::FakeRunner::new().on("curl", 0, "", ""));
    let mut state = state_with(reference_nas(), password());
    {
        let inner = Arc::get_mut(&mut state).unwrap();
        inner.runner = runner.clone();
        inner.config_path = file.clone();
        inner.state_dir = dir.path().join("state");
    }
    let app = router(state.clone());
    let admin = logged_in(&app).await;
    let test = || post_json("/api/notify/test", &admin, serde_json::json!({}));
    assert_eq!(send(&app, test()).await.0, StatusCode::CONFLICT, "nothing is set");
    let set = |url: &str| {
        crate::notify::Settings { url: url.to_owned(), format: "ntfy".to_owned(), ..crate::notify::Settings::default() }
    };
    state.set_notify(set("https://ntfy.sh/t"));
    assert_eq!(send(&app, test()).await.0, StatusCode::OK);
    assert!(runner.calls().iter().any(|c| c.contains("https://ntfy.sh/t")));

    std::fs::write(&file, "auth = \"none\"\nnotify_mail_server = \"smtps://good\"\nnotify_mail_password = \"secret\"\n").unwrap();
    let admin = logged_in(&app).await;
    let change = serde_json::json!({ "notify_mail_server": "smtps://elsewhere" });
    let (status, _, _) = send(&app, request("PUT", "/api/settings", Some(&admin), Some(change))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (_, _, view) = send(&app, get("/api/settings", Some(&admin))).await;
    assert_eq!(view["settings"]["notify_mail_password_set"], true);
    assert!(!view.to_string().contains("secret"), "{view}");
}

#[tokio::test(flavor = "current_thread")]
async fn tasks_are_scheduled_run_and_removed_with_the_permission_of_what_they_do() {
    let (app, state, _dir) = accounts_app();
    let admin = logged_in(&app).await;
    let task = |name: &str, action: &str| {
        serde_json::json!({ "name": name, "action": action, "older_than": 30, "every": "mon,thu", "at": "03:30" })
    };
    let (status, _, body) = send(&app, post_json("/api/schedule", &admin, task("links", "cleanup-links"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for bad in [
        task("links", "reboot"),
        task("Bad name", "update"),
        task("raid", "scrub-raid"),
        serde_json::json!({ "name": "x", "action": "update", "every": "* * * * *" }),
        serde_json::json!({ "name": "x", "action": "update", "every": "1d", "command": "sh" }),
    ] {
        let (status, _, _) = send(&app, post_json("/api/schedule", &admin, bad.clone())).await;
        assert!(status.is_client_error(), "{bad}");
    }
    let (_, _, listed) = send(&app, get("/api/schedule", Some(&admin))).await;
    assert_eq!(listed["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(listed["tasks"][0]["every"], "mon,thu");
    assert_eq!(listed["tasks"][0]["at"], "03:30");
    assert!(listed["tasks"][0]["next"].as_i64().unwrap() > feroxd_core::time::now());
    assert_eq!(listed["tasks"][0]["last"], Value::Null);
    assert_eq!(listed["disks"], serde_json::json!(["sda", "sdb", "sdc"]));
    assert_eq!(send(&app, get("/api/schedule", None)).await.0, StatusCode::UNAUTHORIZED);

    // somebody who may schedule, but not touch the links of the others
    let user = serde_json::json!({ "name": "anna", "password": "anna password 1" });
    assert_eq!(send(&app, post_json("/api/users", &admin, user)).await.0, StatusCode::OK);
    assert_eq!(give(&app, &admin, "anna", &["schedule.manage", "updates.manage"]).await, StatusCode::OK);
    let anna = cookie_of(&app, "anna", "anna password 1").await;
    let (_, _, seen) = send(&app, get("/api/schedule", Some(&anna))).await;
    assert_eq!(seen["disks"], serde_json::json!([]));
    assert_eq!(send(&app, post_json("/api/schedule", &anna, task("up", "update"))).await.0, StatusCode::OK);
    for request in [
        post_json("/api/schedule", &anna, task("mine", "cleanup-links")),
        post_json("/api/schedule", &anna, task("links", "update")),
        post_json("/api/schedule/links/run", &anna, serde_json::json!({})),
        request("DELETE", "/api/schedule/links", Some(&anna), None),
    ] {
        assert_eq!(send(&app, request).await.0, StatusCode::FORBIDDEN);
    }

    let (status, _, _) = send(&app, post_json("/api/schedule/links/run", &admin, serde_json::json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    let store = crate::schedule::Store::in_dir(&state.state_dir);
    for _ in 0..200 {
        if store.last("links").time != 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(store.last("links").ok, "{}", store.last("links").summary);
    assert_eq!(send(&app, request("DELETE", "/api/schedule/links", Some(&admin), None)).await.0, StatusCode::OK);
    assert_eq!(send(&app, request("DELETE", "/api/schedule/links", Some(&admin), None)).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "current_thread")]
async fn previous_versions_are_listed_read_and_restored_with_the_rights_of_the_share() {
    let (app, mut state, dir) = accounts_app();
    drop(app);
    let root = std::fs::canonicalize(dir.path()).unwrap().join("volumes");
    Arc::get_mut(&mut state).unwrap().volumes_dir = root.clone();
    let app = router(state.clone());
    let docs = root.join("data/docs");
    std::fs::create_dir_all(docs.join("sub")).unwrap();
    std::fs::create_dir_all(docs.join(".recycle/bob")).unwrap();
    std::fs::write(docs.join(".recycle/bob/secret"), "s").unwrap();
    std::fs::write(docs.join("a.txt"), "old").unwrap();
    std::fs::write(docs.join("sub/b.txt"), "bee").unwrap();
    let job = crate::backup::Job {
        name: "all".to_owned(),
        source: root.join("data").display().to_string(),
        dest: root.join("backup/all").display().to_string(),
        days: 1,
        hour: 3,
        keep: 5,
        enabled: true,
    };
    std::fs::create_dir_all(&state.state_dir).unwrap();
    std::fs::write(state.state_dir.join("backups"), format!("all\t{}\t{}\t1\t3\t5\t1\n", job.source, job.dest)).unwrap();
    let share = |name: &str, path: &Path, anna: crate::shares::Right| crate::shares::ShareDef {
        name: name.to_owned(),
        path: path.display().to_string(),
        description: String::new(),
        services: vec!["smb".to_owned()],
        guest: false,
        access: [("anna".to_owned(), anna)].into_iter().collect(),
        recycle: true,
        smb_encrypt: true,
        time_machine: false,
        nfs_clients: std::collections::BTreeMap::new(),
        nfs_squash: crate::nfs::Squash::Root,
        webdav_port: None,
        enabled: true,
        quota: None,
    };
    let admin = logged_in(&app).await;
    let user = serde_json::json!({ "name": "anna", "password": "anna password 1" });
    assert_eq!(send(&app, post_json("/api/users", &admin, user)).await.0, StatusCode::OK);
    assert_eq!(give(&app, &admin, "anna", &["files.browse"]).await, StatusCode::OK);
    let anna = cookie_of(&app, "anna", "anna password 1").await;
    use crate::shares::Right::{Read, Write};
    std::fs::create_dir_all(root.join("backup")).unwrap();
    state.shares.save(&[share("Docs", &docs, Read)]).unwrap();

    // no snapshot yet: nothing to offer
    let (status, _, listing) = send(&app, get("/api/files/Docs", Some(&anna))).await;
    assert_eq!((status, &listing["backed_up"]), (StatusCode::OK, &serde_json::json!([])));
    let task = state.tasks.start("backup");
    crate::backup::run_in(&root, &job, &task, 1_800_000_000).unwrap();
    std::fs::write(docs.join("a.txt"), "newer").unwrap();

    // no permission about the backups is needed, only the share
    let (_, _, listing) = send(&app, get("/api/files/Docs", Some(&anna))).await;
    assert_eq!(listing["backed_up"], serde_json::json!([""]));
    let (status, _, found) = send(&app, get("/api/files/Docs/versions?path=a.txt", Some(&anna))).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    let version = &found["versions"][0];
    assert_eq!((version["size"].as_u64(), version["same"].as_bool()), (Some(3), Some(false)));
    assert_eq!((version["time"].as_i64(), &version["place"]), (Some(1_800_000_000), &Value::Null));
    let id = version["id"].as_str().unwrap().to_owned();
    let at = |what: &str, path: &str| format!("/api/files/Docs/versions/{id}/{what}?path={path}");
    let (status, _, bytes) = body_text(&app, get(&at("raw", "a.txt"), Some(&anna))).await;
    assert_eq!((status, bytes.as_slice()), (StatusCode::OK, b"old".as_slice()));
    let (_, _, top) = send(&app, get(&at("list", ""), Some(&anna))).await;
    let names: Vec<_> = top["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["sub", "a.txt"], "the recycle bins are not shown");
    let (status, headers, tar) = body_text(&app, get(&at("raw", ""), Some(&anna))).await;
    assert_eq!((status, &headers[header::CONTENT_TYPE]), (StatusCode::OK, &HeaderValue::from_static("application/x-tar")));
    let tar = String::from_utf8_lossy(&tar);
    assert!(tar.contains("Docs/sub/b.txt") && !tar.contains("secret"));

    // nothing out of the share, of its snapshot, or of the bins of the others
    for bad in ["..%2F..%2Fdocs", "..", ".recycle%2Fbob%2Fsecret", ".recycle"] {
        for what in ["raw", "list"] {
            let status = body_text(&app, get(&at(what, bad), Some(&anna))).await.0;
            assert!(status == StatusCode::BAD_REQUEST || status == StatusCode::NOT_FOUND, "{what} {bad}: {status}");
        }
    }
    let other = body_text(&app, get("/api/files/Docs/versions/all@..%2F..%2Fdata/list", Some(&anna))).await.0;
    assert_eq!(other, StatusCode::NOT_FOUND);
    assert_eq!(send(&app, get("/api/files/Docs/versions?path=a.txt", None)).await.0, StatusCode::UNAUTHORIZED);

    // reading the share is not enough to restore
    let back = |beside: bool| {
        let body = serde_json::json!({ "path": "a.txt", "beside": beside });
        post_json(&format!("/api/files/Docs/versions/{id}/restore"), &anna, body)
    };
    assert_eq!(send(&app, back(false)).await.0, StatusCode::FORBIDDEN);
    // the snapshots are in a share she may only read: the explorer can go there
    let backups = root.join("backup");
    state.shares.save(&[share("Docs", &docs, Write), share("Backups", &backups, Read)]).unwrap();
    let (_, _, found) = send(&app, get("/api/files/Docs/versions?path=sub", Some(&anna))).await;
    assert_eq!(found["versions"][0]["place"]["share"], "Backups");
    assert_eq!(found["versions"][0]["place"]["path"], "all/2027-01-15_080000/docs/sub");
    let (status, _, done) = send(&app, back(true)).await;
    assert_eq!((status, done["path"].as_str()), (StatusCode::OK, Some("a (restored 2027-01-15 08.00).txt")), "{done}");
    assert_eq!(std::fs::read_to_string(docs.join("a.txt")).unwrap(), "newer");
    assert_eq!(send(&app, back(false)).await.0, StatusCode::OK);
    assert_eq!(std::fs::read_to_string(docs.join("a.txt")).unwrap(), "old");
    assert_eq!(std::fs::read_to_string(docs.join(".recycle/anna/a.txt")).unwrap(), "newer");
    // a share she has no right on has no versions for her
    state.shares.save(&[crate::shares::ShareDef { access: Default::default(), ..share("Docs", &docs, Read) }]).unwrap();
    assert_eq!(send(&app, get("/api/files/Docs/versions?path=a.txt", Some(&anna))).await.0, StatusCode::NOT_FOUND);

    // the visitor of a link sees the folder as it is now, nothing else
    let link = serde_json::json!({ "share": "Docs", "path": "sub", "mode": "both", "view": "explorer" });
    let (_, _, made) = send(&app, post_json("/api/share-links", &admin, link)).await;
    let visitor = format!("fx_link={}", made["token"].as_str().unwrap());
    let (status, _, listing) = send(&app, get("/api/files/sub", Some(&visitor))).await;
    assert_eq!((status, &listing["backed_up"]), (StatusCode::OK, &serde_json::json!([])), "{listing}");
    for uri in ["versions?path=b.txt".to_owned(), format!("versions/{id}/raw?path=b.txt"), format!("versions/{id}/list")] {
        let status = body_text(&app, get(&format!("/api/files/sub/{uri}"), Some(&visitor))).await.0;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
    }
    let body = serde_json::json!({ "path": "b.txt", "beside": true });
    let restore = post_json(&format!("/api/files/sub/versions/{id}/restore"), &visitor, body);
    assert_eq!(send(&app, restore).await.0, StatusCode::FORBIDDEN);
}

fn network_app() -> (Router, tempfile::TempDir) {
    const KEY: &str = "aFakeKeyAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    let dir = tempfile::tempdir().unwrap();
    let mut state = state_with(reference_nas(), password());
    {
        let inner = Arc::get_mut(&mut state).unwrap();
        inner.state_dir = dir.path().to_owned();
        inner.runner = Arc::new(
            feroxd_sys::exec::fake::FakeRunner::new()
                .on("nft", 0, "", "")
                .on("wg show", 0, "a\tb\t51820\toff\n", "")
                .on("wg", 0, KEY, "")
                .on("systemctl", 0, "", "")
                .on("ip -o addr", 0, "2: eth0    inet 192.168.1.200/24 scope global eth0\n", ""),
        );
    }
    (router(state), dir)
}

#[tokio::test(flavor = "current_thread")]
async fn firewall_rules_are_confirmed_through_a_connection_opened_after_them() {
    let (app, _dir) = network_app();
    let admin = logged_in(&app).await;
    assert_eq!(send(&app, get("/api/firewall", None)).await.0, StatusCode::UNAUTHORIZED);
    let (_, _, view) = send(&app, get("/api/firewall", Some(&admin))).await;
    assert_eq!((&view["on"], &view["installed"], &view["lan"][0]), (&Value::Bool(false), &Value::Bool(true), &Value::from("192.168.1.0/24")));
    let rule = |ports: &str| post_json("/api/firewall/rules", &admin, serde_json::json!({ "ports": ports, "source": "any" }));
    assert_eq!(send(&app, rule("80; drop")).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(send(&app, rule("8000-8010/tcp")).await.0, StatusCode::OK);
    let old = std::time::Instant::now();
    tokio::time::sleep(Duration::from_millis(20)).await;
    let (status, _, waiting) = send(&app, post_json("/api/firewall/apply", &admin, serde_json::json!({}))).await;
    assert_eq!((status, &waiting["seconds"]), (StatusCode::OK, &Value::from(60)));
    let confirm = |opened: std::time::Instant| {
        let mut r = post_json("/api/firewall/confirm", &admin, serde_json::json!({ "id": waiting["id"] }));
        r.extensions_mut().insert(axum::extract::ConnectInfo(crate::limits::Peer([192, 168, 1, 7].into(), opened)));
        r
    };
    let (status, headers, _) = send(&app, confirm(old)).await;
    assert_eq!((status, headers.get("connection").unwrap().to_str().unwrap()), (StatusCode::TOO_EARLY, "close"));
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(send(&app, confirm(std::time::Instant::now())).await.0, StatusCode::OK);
    let (_, _, view) = send(&app, get("/api/firewall", Some(&admin))).await;
    assert_eq!((&view["on"], &view["pending"], &view["changed"]), (&Value::Bool(true), &Value::Null, &Value::Bool(false)));
    // its program is not removed while its rules are there
    let remove = || request("POST", "/api/services/nftables/remove", Some(&admin), None);
    assert_eq!(send(&app, remove()).await.0, StatusCode::CONFLICT);
    assert_eq!(send(&app, post_json("/api/firewall/off", &admin, serde_json::json!({}))).await.0, StatusCode::OK);
    let (_, _, view) = send(&app, get("/api/firewall", Some(&admin))).await;
    assert_eq!(view["on"], false);
}

#[tokio::test(flavor = "current_thread")]
async fn the_vpn_gives_the_file_of_a_client_once_and_never_the_key_of_the_server() {
    let (app, _dir) = network_app();
    let admin = logged_in(&app).await;
    let settings = |port: u16| {
        let body = serde_json::json!({ "enabled": true, "port": port, "subnet": "10.88.0.0/24", "endpoint": "nas.example.org" });
        request("PUT", "/api/vpn/settings", Some(&admin), Some(body))
    };
    assert_eq!(send(&app, settings(0)).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(send(&app, settings(51820)).await.0, StatusCode::OK);
    let (status, _, made) = send(&app, post_json("/api/vpn/peers", &admin, serde_json::json!({ "name": "phone", "scope": "nas" }))).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    assert!(made["config"].as_str().unwrap().contains("Endpoint = nas.example.org:51820"));
    assert!(made["qr"].as_str().unwrap().starts_with("<svg"));
    let (_, _, view) = send(&app, get("/api/vpn", Some(&admin))).await;
    assert_eq!((&view["running"], &view["peers"][0]["name"]), (&Value::Bool(true), &Value::from("phone")));
    assert!(view.get("private").is_none() && view["peers"][0].get("preshared").is_none());
    assert_eq!(send(&app, get("/api/vpn/peers/phone/config", None)).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(send(&app, request("DELETE", "/api/vpn/peers/phone", Some(&admin), None)).await.0, StatusCode::OK);
    assert_eq!(send(&app, get("/api/vpn/peers/phone/config", Some(&admin))).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "current_thread")]
async fn the_copy_of_the_configuration_is_for_the_administrator_alone() {
    let (app, state, _dir) = accounts_app();
    let admin = logged_in(&app).await;
    let user = serde_json::json!({ "name": "anna", "password": "anna password 1" });
    assert_eq!(send(&app, post_json("/api/users", &admin, user)).await.0, StatusCode::OK);
    assert_eq!(give(&app, &admin, "anna", &["settings.view", "settings.manage"]).await, StatusCode::OK);
    let anna = cookie_of(&app, "anna", "anna password 1").await;
    assert_eq!(body_text(&app, get("/api/settings/backup", Some(&anna))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(body_text(&app, get("/api/settings/backup", None)).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(send(&app, post_json("/api/settings/restore", &anna, serde_json::json!({}))).await.0, StatusCode::FORBIDDEN);
    let (status, headers, copy) = body_text(&app, get("/api/settings/backup", Some(&admin))).await;
    assert_eq!((status, headers[header::CACHE_CONTROL].to_str().unwrap()), (StatusCode::OK, "no-store"));
    assert!(String::from_utf8(copy).unwrap().contains("feroxd_configuration"));
    let (status, _, _) = send(&app, post_json("/api/settings/restore", &admin, serde_json::json!({ "files": {} }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    drop(state);
}
