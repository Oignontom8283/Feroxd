//! FTP and FTPS: the shares for the devices and programs that speak nothing else (scanners, cameras, old software).
//!
//! It is served by Feroxd itself, only while a share uses it. The connection is encrypted with the certificate of the
//! interface (`AUTH TLS`, the "explicit" FTPS); clients that do not encrypt are refused unless `ftp_plain` lets them
//! in. A person logs in as for WebDAV: with their password, or with a key when the account has a one-time code. `/`
//! lists the shares served by FTP that they may use.

mod disk;
mod listing;
mod session;
#[cfg(test)]
mod tests;
mod wire;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::serve::Listener;
use tokio::net::TcpListener;
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::TlsAcceptor;

use crate::api::Shared;
use crate::config::Config;
use session::{Session, Settings};

/// How many clients are served at once.
const MAX_SESSIONS: usize = 32;
/// How many connections one address may hold (a client opens several to send small files faster).
const MAX_PER_ADDRESS: usize = 16;
/// A session watches its own silences (they are normal during a transfer): this limit is only the last one.
const LONGEST: Duration = Duration::from_secs(30 * 24 * 3600);
/// How often the shares and the settings are looked at.
const EVERY: Duration = Duration::from_secs(3);

/// Why FTP cannot be served with this configuration, if it cannot (`certificate`: HTTPS has one that works).
#[must_use]
pub fn problem(config: &Config, certificate: bool) -> Option<&'static str> {
    (!certificate && !config.ftp_plain).then_some(
        "FTP is not served: it needs the certificate of HTTPS (Certificates), or ftp_plain = true to let it work without encryption",
    )
}

/// What the listener was started with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Wanted {
    at: SocketAddr,
    ports: (u16, u16),
    plain: bool,
    tls: bool,
}

/// The encryption of the commands and of the transfers. A client goes on for its transfers with the keys agreed for
/// its commands (a ticket): the costly part of a handshake is done once.
fn acceptor(slot: Arc<crate::tls::Slot>) -> Result<TlsAcceptor, String> {
    let mut c = crate::tls::server_config(slot)?;
    // not HTTP
    c.alpn_protocols.clear();
    c.ticketer = rustls::crypto::ring::Ticketer::new().map_err(|e| e.to_string())?;
    Ok(TlsAcceptor::from(Arc::new(c)))
}

/// Serves the clients of a listener, until it is dropped: their sessions end with it.
async fn listen(state: Shared, settings: Settings, listener: TcpListener) {
    let settings = Arc::new(settings);
    let mut limited = crate::limits::Limited::new(listener, MAX_SESSIONS, MAX_PER_ADDRESS, LONGEST);
    let mut sessions = JoinSet::new();
    loop {
        tokio::select! {
            (stream, peer) = limited.accept() => {
                if let Some(s) = Session::new(state.clone(), settings.clone(), stream, peer) {
                    sessions.spawn(s.run());
                }
            }
            Some(_) = sessions.join_next(), if !sessions.is_empty() => {}
        }
    }
}

/// The configuration file, read again only when it changed.
struct Watched {
    path: PathBuf,
    seen: Option<(std::time::SystemTime, u64)>,
    config: Config,
}

impl Watched {
    fn look(&mut self) -> &Config {
        let now = std::fs::metadata(&self.path)
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        if now != self.seen {
            self.seen = now;
            // a file that is not acceptable changes nothing (the reload says what is wrong with it)
            if let Ok(c) = Config::load(&self.path) {
                self.config = c;
            }
        }
        &self.config
    }
}

/// Keeps FTP as the shares and the settings say, for as long as the service runs: it listens while a share uses it.
pub async fn run(state: Shared, config_path: PathBuf) {
    let mut watched = Watched {
        path: config_path,
        seen: None,
        config: Config::default(),
    };
    let mut running: Option<(Wanted, JoinHandle<()>)> = None;
    // what was said last about something wrong: it is not repeated
    let mut told = String::new();
    loop {
        let used = state
            .shares
            .all()
            .unwrap_or_default()
            .iter()
            .any(|s| s.served_by("ftp"));
        let wanted = if used {
            let config = watched.look();
            let tls = crate::tls::slot().is_set();
            match (problem(config, tls), config.ftp_addr(), config.ftp_ports()) {
                (Some(p), _, _) => Err(p.to_owned()),
                (None, Ok(at), Ok(ports)) => Ok(Some(Wanted {
                    at,
                    ports,
                    plain: config.ftp_plain,
                    tls,
                })),
                (None, Err(e), _) | (None, _, Err(e)) => Err(e.to_string()),
            }
        } else {
            Ok(None)
        };
        let target = wanted.as_ref().ok().copied().flatten();
        if let Some((now, task)) = running.take() {
            if Some(now) == target && !task.is_finished() {
                running = Some((now, task));
            } else {
                task.abort();
                // its port is free once it has ended
                let _ = task.await;
                state
                    .journal
                    .info("ftp", &format!("no longer listening on {}", now.at));
            }
        }
        let mut trouble = wanted.err();
        if let (Some(w), None) = (target, &running) {
            match start(&state, w).await {
                Ok(task) => running = Some((w, task)),
                Err(e) => trouble = Some(e),
            }
        }
        let trouble = trouble.unwrap_or_default();
        if trouble != told {
            if !trouble.is_empty() {
                state.journal.error("ftp", &trouble);
            }
            told = trouble;
        }
        tokio::time::sleep(EVERY).await;
    }
}

async fn start(state: &Shared, w: Wanted) -> Result<JoinHandle<()>, String> {
    let tls = if w.tls {
        Some(acceptor(crate::tls::slot())?)
    } else {
        None
    };
    let listener = TcpListener::bind(w.at)
        .await
        .map_err(|e| format!("FTP cannot be served on {}: {e}", w.at))?;
    state.journal.info(
        "ftp",
        &format!(
            "listening on {} ({}, transfers on the ports {} to {})",
            w.at,
            if w.tls { "FTPS" } else { "FTP" },
            w.ports.0,
            w.ports.1
        ),
    );
    if w.plain {
        state.journal.warn(
            "ftp",
            "ftp_plain = true: the passwords of the clients that do not encrypt go in clear",
        );
    }
    let settings = Settings {
        ports: w.ports,
        plain: w.plain,
        tls,
    };
    Ok(tokio::spawn(listen(state.clone(), settings, listener)))
}
