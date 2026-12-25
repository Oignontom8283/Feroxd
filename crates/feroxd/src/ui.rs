//! The web interface: a few static files, embedded in the program so that nothing else has to be installed.

use axum::body::Body;
use axum::http::{Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

struct Asset {
    path: &'static str,
    mime: &'static str,
    body: &'static [u8],
    /// `gzip` when the file is kept compressed (the browser undoes it).
    encoding: Option<&'static str>,
}

macro_rules! asset {
    ($path:literal, $mime:expr, $file:literal) => {
        Asset {
            path: $path,
            mime: $mime,
            body: include_bytes!(concat!("../ui/", $file)),
            encoding: None,
        }
    };
    ($path:literal, $mime:expr, $file:literal, gzip) => {
        Asset {
            path: $path,
            mime: $mime,
            body: include_bytes!(concat!("../ui/", $file)),
            encoding: Some("gzip"),
        }
    };
}

const HTML: &str = "text/html; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";
/// The scripts of others (xterm.js): the checks of the program's own scripts do not read them.
const VENDOR_JS: &str = "application/javascript";

const ASSETS: &[Asset] = &[
    asset!("/", HTML, "index.html"),
    asset!("/style.css", "text/css; charset=utf-8", "style.css"),
    asset!("/logo.svg", "image/svg+xml", "logo.svg"),
    asset!("/app.js", JS, "app.js"),
    asset!("/api.js", JS, "api.js"),
    asset!("/components.js", JS, "components.js"),
    asset!("/dom.js", JS, "dom.js"),
    asset!("/format.js", JS, "format.js"),
    asset!("/perm.js", JS, "perm.js"),
    asset!("/splitter.js", JS, "splitter.js"),
    asset!("/contextmenu.js", JS, "contextmenu.js"),
    asset!("/access-tags.js", JS, "access-tags.js"),
    asset!("/disk-model.js", JS, "disk-model.js"),
    asset!("/widgets.js", JS, "widgets.js"),
    asset!("/i18n.js", JS, "i18n.js"),
    asset!("/icons.js", JS, "icons.js"),
    asset!("/explorer/model.js", JS, "explorer/model.js"),
    asset!("/explorer/view.js", JS, "explorer/view.js"),
    asset!("/explorer/viewers.js", JS, "explorer/viewers.js"),
    asset!("/explorer/groups.js", JS, "explorer/groups.js"),
    asset!("/explorer/transfers.js", JS, "explorer/transfers.js"),
    asset!("/transfer/blocks.js", JS, "transfer/blocks.js"),
    asset!("/transfer/download.js", JS, "transfer/download.js"),
    asset!("/transfer/http.js", JS, "transfer/http.js"),
    asset!("/transfer/index.js", JS, "transfer/index.js"),
    asset!("/transfer/sha256.js", JS, "transfer/sha256.js"),
    asset!("/transfer/sinks.js", JS, "transfer/sinks.js"),
    asset!("/transfer/upload.js", JS, "transfer/upload.js"),
    asset!("/explorer/undo.js", JS, "explorer/undo.js"),
    asset!("/explorer/versions.js", JS, "explorer/versions.js"),
    asset!("/sshkeys.js", JS, "sshkeys.js"),
    asset!("/appkeys.js", JS, "appkeys.js"),
    asset!("/passgen.js", JS, "passgen.js"),
    asset!("/totp.js", JS, "totp.js"),
    asset!("/explorer/explorer.js", JS, "explorer/explorer.js"),
    // the file and folder icons of the explorer (Material Icon Theme, see tools/icons/update.py), kept compressed
    asset!(
        "/icons/material.json.gz",
        "application/json",
        "icons/material.json.gz",
        gzip
    ),
    asset!(
        "/icons/LICENSE-material.txt",
        "text/plain; charset=utf-8",
        "icons/LICENSE-material.txt"
    ),
    asset!("/pages/account.js", JS, "pages/account.js"),
    asset!("/pages/terminal.js", JS, "pages/terminal.js"),
    asset!("/terminal.html", HTML, "terminal.html"),
    asset!("/share.html", HTML, "share.html"),
    asset!("/share-page.js", JS, "share-page.js"),
    asset!("/pages/links.js", JS, "pages/links.js"),
    asset!("/terminal-frame.js", JS, "terminal-frame.js"),
    // the terminal (xterm.js, MIT, see /vendor/LICENSE-xterm.txt)
    asset!("/vendor/xterm.mjs.gz", VENDOR_JS, "vendor/xterm.mjs.gz", gzip),
    asset!("/vendor/addon-fit.mjs", VENDOR_JS, "vendor/addon-fit.mjs"),
    asset!("/vendor/xterm.css", "text/css; charset=utf-8", "vendor/xterm.css"),
    asset!(
        "/vendor/LICENSE-xterm.txt",
        "text/plain; charset=utf-8",
        "vendor/LICENSE-xterm.txt"
    ),
    asset!("/pages/disks.js", JS, "pages/disks.js"),
    asset!("/pages/files.js", JS, "pages/files.js"),
    asset!("/pages/home.js", JS, "pages/home.js"),
    asset!("/pages/journal.js", JS, "pages/journal.js"),
    asset!("/pages/settings.js", JS, "pages/settings.js"),
    asset!("/pages/shares.js", JS, "pages/shares.js"),
    asset!("/pages/certs.js", JS, "pages/certs.js"),
    asset!("/pages/storage-actions.js", JS, "pages/storage-actions.js"),
    asset!("/pages/backups.js", JS, "pages/backups.js"),
    asset!("/pages/schedule.js", JS, "pages/schedule.js"),
    asset!("/pages/devices.js", JS, "pages/devices.js"),
    asset!("/pages/device-tools.js", JS, "pages/device-tools.js"),
    asset!("/ssh-window.js", JS, "ssh-window.js"),
    asset!("/term-window.js", JS, "term-window.js"),
    asset!("/shell.js", JS, "shell.js"),
    asset!("/palette.js", JS, "palette.js"),
    asset!("/problems.js", JS, "problems.js"),
    asset!("/pages/firewall.js", JS, "pages/firewall.js"),
    asset!("/pages/vpn.js", JS, "pages/vpn.js"),
    asset!("/pages/ups.js", JS, "pages/ups.js"),
    asset!("/pages/time.js", JS, "pages/time.js"),
    asset!("/pages/iscsi.js", JS, "pages/iscsi.js"),
    asset!("/pages/smart-dialog.js", JS, "pages/smart-dialog.js"),
    asset!("/pages/storage-wizards.js", JS, "pages/storage-wizards.js"),
    asset!(
        "/pages/operations-model.js",
        JS,
        "pages/operations-model.js"
    ),
    asset!("/pages/operations.js", JS, "pages/operations.js"),
    asset!("/pages/users.js", JS, "pages/users.js"),
];

/// Answers every request that is not an API call: the file asked for, or "not found".
pub async fn serve(method: Method, uri: Uri) -> Response {
    let path = uri.path();
    if path.starts_with("/api/") {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": "no such API call" })),
        )
            .into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    // the page of a link to share (`/s/TOKEN`): the same page for every address, the token is read by its script
    let shared_page = path.starts_with("/s/") && path.len() > 3;
    let path = if path == "/index.html" {
        "/"
    } else if shared_page {
        "/share.html"
    } else {
        path
    };
    match ASSETS.iter().find(|a| a.path == path) {
        Some(asset) => {
            let body = if method == Method::HEAD {
                Body::empty()
            } else {
                Body::from(asset.body)
            };
            let mut response = Response::new(body);
            if let Ok(value) = header::HeaderValue::from_str(asset.mime) {
                response.headers_mut().insert(header::CONTENT_TYPE, value);
            }
            if let Some(encoding) = asset.encoding {
                response.headers_mut().insert(
                    header::CONTENT_ENCODING,
                    header::HeaderValue::from_static(encoding),
                );
            }
            if shared_page {
                let h = response.headers_mut();
                h.insert(header::REFERRER_POLICY, header::HeaderValue::from_static("no-referrer"));
                h.insert(
                    header::HeaderName::from_static("x-robots-tag"),
                    header::HeaderValue::from_static("noindex, nofollow"),
                );
            }
            if path == "/terminal.html" {
                // the terminal (xterm.js) sets styles of its own: it lives in a page of its own, shown in a frame of
                // the interface, where that is allowed and nothing else is
                let h = response.headers_mut();
                h.insert(
                    header::CONTENT_SECURITY_POLICY,
                    header::HeaderValue::from_static(
                        "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; \
                         connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'self'",
                    ),
                );
                h.insert(
                    header::X_FRAME_OPTIONS,
                    header::HeaderValue::from_static("SAMEORIGIN"),
                );
            }
            response
        }
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    fn files_in(dir: &Path, base: &Path, out: &mut BTreeSet<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files_in(&path, base, out);
            } else {
                let rel = path.strip_prefix(base).unwrap();
                out.insert(format!("/{}", rel.to_string_lossy().replace('\\', "/")));
            }
        }
    }

    #[test]
    fn every_file_of_the_interface_is_embedded_and_nothing_else() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
        let mut on_disk = BTreeSet::new();
        files_in(&base, &base, &mut on_disk);
        let embedded: BTreeSet<String> = ASSETS
            .iter()
            .map(|a| {
                if a.path == "/" {
                    "/index.html".to_owned()
                } else {
                    a.path.to_owned()
                }
            })
            .collect();
        assert_eq!(on_disk, embedded);
        assert!(ASSETS.iter().all(|a| !a.body.is_empty()));
    }

    #[test]
    fn every_module_the_pages_import_exists() {
        for asset in ASSETS.iter().filter(|a| a.mime == JS) {
            let text = std::str::from_utf8(asset.body).unwrap();
            let dir = asset.path.rsplit_once('/').map_or("", |(d, _)| d);
            for line in text
                .lines()
                .filter(|l| l.trim_start().starts_with("import "))
            {
                let target = line.split('"').nth(1).unwrap();
                let resolved = if let Some(rest) = target.strip_prefix("./") {
                    format!("{dir}/{rest}")
                } else if let Some(rest) = target.strip_prefix("../") {
                    let parent = dir.rsplit_once('/').map_or("", |(d, _)| d);
                    format!("{parent}/{rest}")
                } else {
                    panic!("{}: unexpected import {target}", asset.path);
                };
                assert!(
                    ASSETS.iter().any(|a| a.path == resolved),
                    "{} imports {target}, which is not served ({resolved})",
                    asset.path
                );
            }
        }
    }

    #[test]
    fn the_page_loads_only_its_own_files() {
        let index = std::str::from_utf8(ASSETS[0].body).unwrap();
        assert!(index.contains("src=\"/app.js\"") && index.contains("href=\"/style.css\""));
        assert!(!index.contains("http://") && !index.contains("https://"));
        assert!(
            !index.contains("style=\""),
            "inline styles are forbidden by the security policy"
        );
        assert!(
            !index.contains("onclick"),
            "inline scripts are forbidden by the security policy"
        );
    }

    #[test]
    fn the_scripts_never_build_markup_from_text() {
        for asset in ASSETS.iter().filter(|a| a.mime == JS) {
            let text = std::str::from_utf8(asset.body).unwrap();
            for forbidden in [
                "innerHTML",
                "outerHTML",
                "insertAdjacentHTML",
                "document.write",
                "eval(",
                "new Function",
            ] {
                assert!(!text.contains(forbidden), "{} uses {forbidden}", asset.path);
            }
        }
    }

    #[test]
    fn every_text_the_pages_ask_for_exists() {
        let dictionary =
            std::str::from_utf8(ASSETS.iter().find(|a| a.path == "/i18n.js").unwrap().body)
                .unwrap();
        let mut wanted = BTreeSet::new();
        for asset in ASSETS
            .iter()
            .filter(|a| a.mime == JS && a.path != "/i18n.js")
        {
            let text = std::str::from_utf8(asset.body).unwrap();
            for opener in ["t(\"", "label: \"", "[\"tasks\", \"", "[\"journal\", \""] {
                for (at, _) in text.match_indices(opener) {
                    let rest = &text[at + opener.len()..];
                    let key = &rest[..rest.find('"').unwrap()];
                    if key.contains('.') {
                        wanted.insert(key.to_owned());
                    }
                }
            }
        }
        wanted.insert("perm.*".to_owned());
        for p in crate::permissions::CATALOG {
            wanted.insert(format!("perm.{}", p.id));
        }
        for action in crate::schedule::Action::ALL {
            wanted.insert(format!("schedule.do.{}", action.word()));
        }
        for event in crate::notify::Event::ALL {
            wanted.insert(format!("settings.notify_events.{}", event.word()));
        }
        for kind in ["disk", "raid", "virtual"] {
            wanted.insert(format!("disks.kind.{kind}"));
        }
        for state in ["running", "succeeded", "failed", "stopped"] {
            wanted.insert(format!("tasks.state.{state}"));
        }
        assert!(wanted.len() > 60, "{}", wanted.len());
        for key in wanted {
            assert!(
                dictionary.contains(&format!("\"{key}\":")),
                "the interface asks for the text {key}, which does not exist"
            );
        }
    }

    #[test]
    fn every_french_text_exists_in_english_and_the_other_way() {
        // the dictionaries are plain JavaScript objects: compare their keys
        let text = std::str::from_utf8(ASSETS.iter().find(|a| a.path == "/i18n.js").unwrap().body)
            .unwrap();
        let keys = |start: &str, end: &str| -> BTreeSet<String> {
            let from = text.find(start).unwrap();
            let to = text[from..].find(end).map_or(text.len(), |p| from + p);
            text[from..to]
                .lines()
                .filter_map(|l| {
                    let l = l.trim();
                    l.strip_prefix('"')
                        .and_then(|r| r.split_once("\":"))
                        .map(|(k, _)| k.to_owned())
                })
                .collect()
        };
        let en = keys("  en: {", "  fr: {");
        let fr = keys("  fr: {", "const KEY");
        assert!(en.len() > 100);
        assert_eq!(
            en.difference(&fr).collect::<Vec<_>>(),
            Vec::<&String>::new()
        );
        assert_eq!(
            fr.difference(&en).collect::<Vec<_>>(),
            Vec::<&String>::new()
        );
    }
}
