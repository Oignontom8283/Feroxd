//! The command line talks to the running service through a socket of its own: what is under way, and stopping it.
//! The socket is in a folder only root can enter, so only root can use it.

use crate::api::Shared;
use serde::Deserialize;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What the command line asks.
#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub enum Request {
    /// What is under way, of one account or of all.
    List {
        #[serde(default)]
        user: Option<String>,
    },
    /// Stop what can be stopped.
    Cancel {
        #[serde(default)]
        user: Option<String>,
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        all: bool,
    },
    /// The devices of the network.
    Devices { action: crate::devices::Action },
}

fn folder(state_dir: &Path) -> PathBuf {
    state_dir.join("control")
}

fn socket(state_dir: &Path) -> PathBuf {
    folder(state_dir).join("feroxd.sock")
}

/// Answers a request.
fn answer(state: &crate::api::AppState, request: Request) -> serde_json::Value {
    match request {
        Request::List { user } => {
            let all = crate::operations::list(state);
            serde_json::json!(
                all.into_iter()
                    .filter(|o| user.as_ref().is_none_or(|u| *u == o.user))
                    .collect::<Vec<_>>()
            )
        }
        Request::Cancel { user, id, all } => {
            let filter = crate::operations::Filter { user, id, all };
            if !filter.is_given() {
                return serde_json::json!({ "error": "say what to stop: a user, an id, or all" });
            }
            serde_json::json!(crate::operations::cancel(
                state,
                &filter,
                "the command line"
            ))
        }
        Request::Devices { action } => state
            .devices
            .act(&state.state_dir, &action)
            .unwrap_or_else(|e| serde_json::json!({ "error": e })),
    }
}

/// Starts listening, in a thread of its own.
///
/// # Errors
/// If the folder or the socket cannot be made.
#[cfg(unix)]
pub fn serve(state: Shared, state_dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::os::unix::net::UnixListener;
    let dir = folder(state_dir);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let path = socket(state_dir);
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
            let mut line = String::new();
            let mut reader = BufReader::new(std::io::Read::take(&stream, 4096));
            if reader.read_line(&mut line).is_err() {
                continue;
            }
            let reply = match serde_json::from_str::<Request>(&line) {
                Ok(request) => answer(&state, request),
                Err(e) => serde_json::json!({ "error": format!("not understood: {e}") }),
            };
            let mut out = &stream;
            let _ = writeln!(out, "{reply}");
        }
    });
    Ok(())
}

/// Without Unix sockets there is no command line to answer.
#[cfg(not(unix))]
pub fn serve(_state: Shared, _state_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Removes the socket when the service stops.
pub fn forget(state_dir: &Path) {
    let _ = std::fs::remove_file(socket(state_dir));
}

/// Does the service run (and can it be asked)?
#[must_use]
pub fn is_running(state_dir: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::net::UnixStream::connect(socket(state_dir)).is_ok()
    }
    #[cfg(not(unix))]
    {
        let _ = state_dir;
        false
    }
}

/// Asks the running service something.
///
/// # Errors
/// If the service does not run, or does not answer, or refuses.
#[cfg(unix)]
pub fn ask(state_dir: &Path, request: &serde_json::Value) -> Result<serde_json::Value, String> {
    use std::os::unix::net::UnixStream;
    let mut stream = UnixStream::connect(socket(state_dir)).map_err(|_| {
        "the service is not running (or this is not root): nothing can be asked of it".to_owned()
    })?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    writeln!(stream, "{request}").map_err(|e| format!("cannot ask the service: {e}"))?;
    let mut line = String::new();
    BufReader::new(&stream)
        .read_line(&mut line)
        .map_err(|e| format!("the service did not answer: {e}"))?;
    let value: serde_json::Value =
        serde_json::from_str(&line).map_err(|e| format!("unreadable answer: {e}"))?;
    match value.get("error").and_then(|e| e.as_str()) {
        Some(e) => Err(e.to_owned()),
        None => Ok(value),
    }
}

/// Without Unix sockets there is no service to ask.
#[cfg(not(unix))]
pub fn ask(_state_dir: &Path, _request: &serde_json::Value) -> Result<serde_json::Value, String> {
    Err("the service cannot be asked on this system".to_owned())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_read_and_the_unknown_ones_refused() {
        let list: Request = serde_json::from_str(r#"{"op":"list","user":"anna"}"#).unwrap();
        assert!(matches!(list, Request::List { user: Some(u) } if u == "anna"));
        let cancel: Request = serde_json::from_str(r#"{"op":"cancel","all":true}"#).unwrap();
        assert!(matches!(cancel, Request::Cancel { all: true, .. }));
        assert!(serde_json::from_str::<Request>(r#"{"op":"reboot"}"#).is_err());
        assert!(serde_json::from_str::<Request>(r#"{"op":"list","x":1}"#).is_err());
    }
}
