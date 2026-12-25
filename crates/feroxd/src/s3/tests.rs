//! The service from end to end, without the network: signed requests in, answers out.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::api::tests::accounts_app;
use crate::shares::parse;
use axum::Router;
use http_body_util::BodyExt;
use ring::{digest, hmac};
use tower::util::ServiceExt;

struct Client {
    app: Router,
    id: String,
    secret: String,
}

struct Answer {
    status: u16,
    headers: HeaderMap,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", |v| v.to_str().unwrap())
    }

    fn all(&self, name: &str) -> Vec<String> {
        self.body
            .split(&format!("<{name}>"))
            .skip(1)
            .map(|p| p.split("</").next().unwrap().replace("&quot;", "\""))
            .collect()
    }
}

fn mac(key: &[u8], data: &str) -> Vec<u8> {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), data.as_bytes())
        .as_ref()
        .to_vec()
}

impl Client {
    /// Sends a request signed as a client does; `uri` is already encoded, its query in order.
    async fn send(&self, method: &str, uri: &str, headers: &[(&str, &str)], body: &[u8]) -> Answer {
        let t = UtcTime::from_unix(u64::try_from(feroxd_core::time::now()).unwrap());
        let day = t.date_string().replace('-', "");
        let date = format!("{day}T{:02}{:02}{:02}Z", t.hour, t.minute, t.second);
        let sha = |b: &[u8]| sigv4::hex(digest::digest(&digest::SHA256, b).as_ref());
        let hash = sha(body);
        let length = body.len().to_string();
        let mut all = vec![
            ("host", "nas:9000"),
            ("x-amz-content-sha256", &hash),
            ("x-amz-date", &date),
            ("content-length", &length),
        ];
        all.extend(headers);
        all.sort_unstable();
        let names: Vec<&str> = all.iter().map(|(k, _)| *k).collect();
        let lines: String = all.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
        let (path, query) = uri.split_once('?').unwrap_or((uri, ""));
        let text = format!("{method}\n{path}\n{query}\n{lines}\n{}\n{hash}", names.join(";"));
        let scope = format!("{day}/us-east-1/s3/aws4_request");
        let to_sign = format!("AWS4-HMAC-SHA256\n{date}\n{scope}\n{}", sha(text.as_bytes()));
        let mut key = mac(format!("AWS4{}", self.secret).as_bytes(), &day);
        for step in ["us-east-1", "s3", "aws4_request"] {
            key = mac(&key, step);
        }
        let signature = sigv4::hex(&mac(&key, &to_sign));
        let mut request = Request::builder().method(method).uri(uri).header(
            "authorization",
            format!(
                "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={}, Signature={signature}",
                self.id,
                names.join(";")
            ),
        );
        for (k, v) in all {
            request = request.header(k, v);
        }
        ask(&self.app, request.body(Body::from(body.to_vec())).unwrap()).await
    }

    async fn get(&self, uri: &str) -> Answer {
        self.send("GET", uri, &[], b"").await
    }
}

async fn ask(app: &Router, request: Request) -> Answer {
    let (parts, body) = app.clone().oneshot(request).await.unwrap().into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    Answer {
        status: parts.status.as_u16(),
        headers: parts.headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

/// Two shares served by S3 (anna writes both, bob reads the first), one that is not, and the keys of anna and bob.
fn setup() -> (Client, Client, Shared, tempfile::TempDir) {
    setup_with(crate::auth::DEFAULT_FAILURES_PER_ADDRESS)
}

/// The same, with another number of refused signatures before an address has to wait.
fn setup_with(failures: u16) -> (Client, Client, Shared, tempfile::TempDir) {
    let (_, mut state, dir) = accounts_app();
    std::sync::Arc::get_mut(&mut state).unwrap().limiter =
        crate::auth::LoginLimiter::new(failures, std::time::Duration::from_secs(60));
    let mut text = String::new();
    for (name, services, bob) in [
        ("My Files", "\"s3\"", "bob = \"r\""),
        ("backups", "\"smb\", \"s3\"", ""),
        ("Private", "\"smb\"", ""),
    ] {
        let path = dir.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        text += &format!(
            "[share.\"{name}\"]\npath = {:?}\nservices = [{services}]\nrecycle = {}\n[share.\"{name}\".access]\nanna = \"rw\"\n{bob}\n",
            path.display().to_string(),
            name == "My Files",
        );
    }
    state.shares.save(&parse(&text).unwrap()).unwrap();
    for who in ["anna", "bob"] {
        state.webusers.set_password_hash(who, "$argon2id$x").unwrap();
    }
    let keys = keys::S3Keys::in_dir(&state.state_dir);
    let client = |who: &str| {
        let (key, secret) = keys.create(who, "test", 1).unwrap();
        Client {
            app: router(state.clone()),
            id: key.id,
            secret,
        }
    };
    (client("anna"), client("bob"), state.clone(), dir)
}

#[tokio::test(flavor = "current_thread")]
async fn an_object_is_a_file_of_the_share() {
    let (anna, _, _, dir) = setup();
    let share = dir.path().join("My Files");
    let r = anna.get("/").await;
    assert_eq!(r.all("Name"), ["backups", "my-files"], "{}", r.body);

    let r = anna
        .send(
            "PUT",
            "/my-files/a/b%20c/%C3%A9.txt",
            &[("content-type", "text/plain"), ("x-amz-meta-mtime", "1700000000.25"), ("x-amz-meta-who", "me")],
            b"hello world",
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let tag = r.header("etag").to_owned();
    assert_eq!(std::fs::read(share.join("a/b c/é.txt")).unwrap(), b"hello world");

    let r = anna.get("/my-files/a/b%20c/%C3%A9.txt").await;
    assert_eq!((r.status, r.body.as_str()), (200, "hello world"));
    assert_eq!(r.header("etag"), tag);
    assert_eq!(r.header("x-amz-meta-mtime"), if r.header("x-amz-meta-who") == "me" { "1700000000.25" } else { "1700000000.250000000" });
    assert_eq!(r.header("last-modified"), "Tue, 14 Nov 2023 22:13:20 GMT");
    let r = anna.send("GET", "/my-files/a/b%20c/%C3%A9.txt", &[("range", "bytes=6-")], b"").await;
    assert_eq!((r.status, r.body.as_str(), r.header("content-range")), (206, "world", "bytes 6-10/11"));
    let r = anna.send("GET", "/my-files/a/b%20c/%C3%A9.txt", &[("range", "bytes=50-")], b"").await;
    assert_eq!((r.status, r.header("content-range")), (416, "bytes */11"));
    let r = anna.send("GET", "/my-files/a/b%20c/%C3%A9.txt", &[("if-none-match", &tag)], b"").await;
    assert_eq!((r.status, r.body.as_str()), (304, ""));
    let r = anna.send("HEAD", "/my-files/a/b%20c/%C3%A9.txt", &[], b"").await;
    assert_eq!((r.status, r.header("content-length"), r.body.as_str()), (200, "11", ""));

    let r = anna.get("/my-files?list-type=2&prefix=a%2F").await;
    assert_eq!(r.all("Key"), ["a/b c/é.txt"]);
    assert_eq!(r.all("ETag"), [tag]);
    let r = anna.get("/my-files?delimiter=%2F&encoding-type=url&prefix=a%2F").await;
    assert!(r.body.contains("<CommonPrefixes><Prefix>a/b%20c/</Prefix>"), "{}", r.body);

    // the share has a recycle bin, which S3 does not show
    let r = anna.send("DELETE", "/my-files/a/b%20c/%C3%A9.txt", &[], b"").await;
    assert_eq!(r.status, 204);
    assert!(share.join(".recycle/anna/a/b c/é.txt").exists());
    assert_eq!(anna.get("/my-files/a/b%20c/%C3%A9.txt").await.status, 404);
    assert_eq!(anna.get("/my-files/.recycle/anna/a/b%20c/%C3%A9.txt").await.status, 400);
    assert_eq!(anna.send("DELETE", "/my-files/nothing", &[], b"").await.status, 204);
}

#[tokio::test(flavor = "current_thread")]
async fn the_rights_are_those_of_the_account() {
    let (anna, bob, state, dir) = setup();
    assert_eq!(bob.get("/").await.all("Name"), ["my-files"]);
    std::fs::write(dir.path().join("My Files/f"), "x").unwrap();
    assert_eq!(bob.get("/my-files/f").await.body, "x");
    for (method, uri) in [
        ("PUT", "/my-files/g"),
        ("DELETE", "/my-files/f"),
        ("POST", "/my-files/g?uploads="),
        ("POST", "/my-files?delete="),
    ] {
        assert_eq!(bob.send(method, uri, &[], b"").await.status, 403, "{method} {uri}");
    }
    for uri in ["/backups/f", "/private/f", "/nothing/f"] {
        let r = bob.get(uri).await;
        assert_eq!((r.status, r.all("Code")), (404, vec!["NoSuchBucket".to_owned()]), "{uri}");
    }
    let r = bob.send("PUT", "/my-files/copy", &[("x-amz-copy-source", "/backups/f")], b"").await;
    assert_ne!(r.status, 200);
    // a bucket is neither made nor removed here
    assert_eq!(anna.send("PUT", "/new-one", &[], b"").await.status, 403);
    assert_eq!(anna.send("PUT", "/backups", &[], b"").await.status, 409);
    assert_eq!(anna.send("DELETE", "/backups", &[], b"").await.status, 403);
    // a share that is closed, a key taken back
    let mut all = state.shares.all().unwrap();
    all.iter_mut().for_each(|s| s.enabled = false);
    state.shares.save(&all).unwrap();
    assert_eq!(bob.get("/my-files/f").await.status, 404);
    keys::S3Keys::in_dir(&state.state_dir).revoke("bob", &bob.id).unwrap();
    assert_eq!(bob.get("/").await.all("Code"), ["InvalidAccessKeyId"]);
}

#[tokio::test(flavor = "current_thread")]
async fn nothing_outside_of_the_share_is_reached() {
    // the many refusals here are not somebody guessing a secret
    let (anna, _, _, dir) = setup_with(100);
    std::fs::write(dir.path().join("secret"), "s").unwrap();
    std::os::unix::fs::symlink(dir.path(), dir.path().join("backups/out")).unwrap();
    std::os::unix::fs::symlink(dir.path().join("secret"), dir.path().join("backups/link")).unwrap();
    for uri in [
        "/backups/../secret",
        "/backups/%2E%2E/secret",
        "/backups/a/%2E%2E/%2E%2E/secret",
        "/backups//etc/passwd",
        "/backups/out/secret",
        "/backups/link",
        "/backups/a%00b",
    ] {
        let r = anna.get(uri).await;
        assert!((400..500).contains(&r.status), "{uri}: {}", r.status);
        let r = anna.send("PUT", uri, &[], b"overwritten").await;
        if uri != "/backups/link" {
            assert!((400..500).contains(&r.status), "{uri}: {}", r.status);
        }
        anna.send("DELETE", uri, &[], b"").await;
    }
    assert_eq!(std::fs::read_to_string(dir.path().join("secret")).unwrap(), "s");
    assert!(!anna.get("/backups?list-type=2").await.body.contains("out/"));
}

#[tokio::test(flavor = "current_thread")]
async fn a_wrong_content_leaves_nothing() {
    let (anna, _, _, dir) = setup();
    let share = dir.path().join("backups");
    let r = anna
        .send("PUT", "/backups/f", &[("content-md5", "JfnnlDI7RTiF9RgfG2JNCw==")], b"not it")
        .await;
    assert_eq!((r.status, r.all("Code")), (400, vec!["BadDigest".to_owned()]));
    let r = anna.send("PUT", "/backups/f?acl=", &[], b"<Acl/>").await;
    assert_eq!(r.status, 501, "not an object called f");
    let r = anna.send("PUT", "/backups/f?surprise=1", &[], b"x").await;
    assert_eq!(r.status, 501);
    assert!(!share.join("f").exists());
    assert_eq!(std::fs::read_dir(share.join(objects::WORK)).unwrap().count(), 0);

    // a file is not written over a folder, nor under a file
    assert_eq!(anna.send("PUT", "/backups/d/f", &[], b"1").await.status, 200);
    assert_eq!(anna.send("PUT", "/backups/d", &[], b"1").await.status, 400);
    assert_eq!(anna.send("PUT", "/backups/d/f/g", &[], b"1").await.status, 400);
    // conditions
    let r = anna.send("PUT", "/backups/d/f", &[("if-none-match", "*")], b"2").await;
    assert_eq!(r.status, 412);
    let r = anna.send("PUT", "/backups/d/g", &[("if-none-match", "*")], b"2").await;
    assert_eq!(r.status, 200);
    assert_eq!(std::fs::read(share.join("d/f")).unwrap(), b"1");
    // folders
    assert_eq!(anna.send("PUT", "/backups/empty/", &[], b"").await.status, 200);
    assert_eq!(anna.get("/backups?list-type=2").await.all("Key"), ["d/f", "d/g", "empty/"]);
    assert_eq!(anna.send("DELETE", "/backups/d/", &[], b"").await.status, 204);
    assert_eq!(anna.send("DELETE", "/backups/empty/", &[], b"").await.status, 204);
    assert!(share.join("d/f").exists() && !share.join("empty").exists());
}

#[tokio::test(flavor = "current_thread")]
async fn an_object_is_sent_in_parts() {
    let (anna, bob, _, dir) = setup();
    let r = anna.send("POST", "/my-files/big?uploads=", &[], b"").await;
    let id = r.all("UploadId").remove(0);
    let mut tags = Vec::new();
    for (n, text) in [(2, "second"), (1, "first ")] {
        let r = anna.send("PUT", &format!("/my-files/big?partNumber={n}&uploadId={id}"), &[], text.as_bytes()).await;
        assert_eq!(r.status, 200, "{}", r.body);
        tags.push((n, r.header("etag").to_owned()));
    }
    tags.sort();
    let r = anna.get(&format!("/my-files/big?uploadId={id}")).await;
    assert_eq!(r.all("PartNumber"), ["1", "2"]);
    assert_eq!(anna.get("/my-files?uploads=").await.all("UploadId"), std::slice::from_ref(&id));
    assert_eq!(anna.get("/my-files?list-type=2").await.all("Key"), Vec::<String>::new());
    let parts: String = tags
        .iter()
        .map(|(n, t)| format!("<Part><PartNumber>{n}</PartNumber><ETag>{t}</ETag></Part>"))
        .collect();
    let doc = format!("<CompleteMultipartUpload>{parts}</CompleteMultipartUpload>");
    let uri = format!("/my-files/big?uploadId={id}");
    assert_eq!(bob.send("POST", &uri, &[], doc.as_bytes()).await.status, 403);
    let r = anna.send("POST", &uri, &[], doc.as_bytes()).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.all("ETag")[0].ends_with("-1\""));
    assert_eq!(std::fs::read_to_string(dir.path().join("My Files/big")).unwrap(), "first second");
    assert_eq!(anna.send("POST", &uri, &[], doc.as_bytes()).await.all("Code"), ["NoSuchUpload"]);
    // given up
    let r = anna.send("POST", "/my-files/other?uploads=", &[], b"").await;
    let uri = format!("/my-files/other?uploadId={}", r.all("UploadId")[0]);
    assert_eq!(anna.send("DELETE", &uri, &[], b"").await.status, 204);
    assert_eq!(anna.send("DELETE", &uri, &[], b"").await.status, 404);
}

#[tokio::test(flavor = "current_thread")]
async fn objects_are_copied_and_deleted_together() {
    let (anna, _, _, dir) = setup();
    anna.send("PUT", "/backups/a%20b", &[("x-amz-meta-mtime", "1600000000")], b"content").await;
    let r = anna.send("PUT", "/my-files/x/y", &[("x-amz-copy-source", "backups/a%20b")], b"").await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(std::fs::read(dir.path().join("My Files/x/y")).unwrap(), b"content");
    assert_eq!(r.all("LastModified"), ["2020-09-13T12:26:40.000Z"]);
    // onto itself: only to change what is said of it
    let same = ("x-amz-copy-source", "/my-files/x/y");
    assert_eq!(anna.send("PUT", "/my-files/x/y", &[same], b"").await.status, 400);
    let r = anna
        .send("PUT", "/my-files/x/y", &[same, ("x-amz-meta-mtime", "1500000000"), ("x-amz-metadata-directive", "REPLACE")], b"")
        .await;
    assert_eq!(r.status, 200);
    assert_eq!(anna.get("/my-files/x/y").await.header("last-modified"), "Fri, 14 Jul 2017 02:40:00 GMT");

    let doc = "<Delete><Object><Key>a b</Key></Object><Object><Key>gone</Key></Object><Object><Key>../x</Key></Object></Delete>";
    let r = anna.send("POST", "/backups?delete=", &[], doc.as_bytes()).await;
    assert_eq!(r.all("Key"), ["a b", "gone", "../x"]);
    assert_eq!(r.all("Code"), ["InvalidArgument"]);
    assert!(!dir.path().join("backups/a b").exists(), "this share has no bin");
}

#[tokio::test(flavor = "current_thread")]
async fn wrong_signatures_are_told_and_pause_the_address() {
    let (mut anna, _, state, _dir) = setup();
    let r = ask(&anna.app, Request::builder().uri("/").body(Body::empty()).unwrap()).await;
    assert_eq!((r.status, r.all("Code")), (403, vec!["AccessDenied".to_owned()]));
    anna.secret = "wrong".to_owned();
    for _ in 0..crate::auth::DEFAULT_FAILURES_PER_ADDRESS {
        assert_eq!(anna.get("/").await.all("Code"), ["SignatureDoesNotMatch"]);
    }
    assert_eq!(anna.get("/").await.status, 503);
    let line = format!("login failed from 127.0.0.1 user \"{}\"", anna.id);
    assert!(state.journal.recent(20).iter().any(|e| e.message == line));
}

#[test]
fn a_share_gives_its_name_to_its_bucket() {
    assert_eq!(bucket_name("My Photos_2024").unwrap(), "my-photos-2024");
    assert_eq!(bucket_name("nas.docs").unwrap(), "nas.docs");
    for bad in ["ab", "-abc", "abc-", "a..b", "été", "10.0.0.1", &"a".repeat(64)] {
        assert!(bucket_name(bad).is_err(), "{bad}");
    }
    let two = |a: &str, b: &str| {
        parse(&format!(
            "[share.\"{a}\"]\npath = \"/srv/a\"\nservices = [\"s3\"]\n[share.\"{b}\"]\npath = \"/srv/b\"\nservices = [\"s3\"]\n"
        ))
    };
    assert!(two("My Photos", "photos").is_ok());
    assert!(two("My Photos", "my-photos").is_err());
    assert!(two("ab", "photos").is_err());
}

#[test]
fn dates_are_written_and_read() {
    assert_eq!(http_date(1_369_353_600), "Fri, 24 May 2013 00:00:00 GMT");
    assert_eq!(parse_http_date("Fri, 24 May 2013 00:00:00 GMT"), Some(1_369_353_600));
    assert_eq!(parse_http_date("yesterday"), None);
    assert_eq!(iso(0), "1970-01-01T00:00:00.000Z");
}
