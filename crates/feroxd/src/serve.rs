//! `feroxd run`: the web interface as a long-running service.

use crate::api;
use crate::auth::Credentials;
use crate::cli::fail;
use crate::config::{self, Config};
use crate::machine::anchors_for;
use feroxd_core::journal::{Journal, Retention};
use feroxd_sys::exec::RealRunner;
use feroxd_sys::source::RealFs;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

/// Opens the journal. Never refuses to start only because logs cannot be written: says so and keeps them in
/// memory.
pub fn open_journal(config: &Config) -> Journal {
    let retention = Retention {
        max_age_days: config.log_retention_days,
        max_total_bytes: config.log_max_megabytes.saturating_mul(1024 * 1024),
    };
    match Journal::open(&config.log_dir, retention) {
        Ok(journal) => journal,
        Err(e) => {
            eprintln!(
                "feroxd: cannot use the log directory {}: {e} (keeping the journal in memory only)",
                config.log_dir.display()
            );
            Journal::memory_only()
        }
    }
}

/// Starts the web interface and returns when it is stopped.
pub fn run(config_path: &Path) -> ExitCode {
    match config::create_if_missing(config_path) {
        Ok(Some(_)) => eprintln!(
            "feroxd: {} did not exist: created it with a random administrator password",
            config_path.display()
        ),
        Ok(None) => {}
        Err(e) => return fail(&e.to_string()),
    }
    let config = match Config::load(config_path) {
        Ok(c) => c,
        Err(e) => return fail(&e.to_string()),
    };
    let addr = match config.bind_addr() {
        Ok(a) => a,
        Err(e) => return fail(&e.to_string()),
    };
    let credentials = match config.credentials() {
        Ok(c) => c,
        Err(e) => return fail(&e.to_string()),
    };
    let journal = open_journal(&config);
    if config.random_beacons {
        crate::random::start_beacons();
    }
    crate::limits::set_proxies(config.proxies());
    // HTTPS when a certificate is given and can be read; else plain HTTP only, said in the journal (the interface must
    // stay reachable to choose another one)
    let https = match config.cert_files(config_path) {
        Some((cert, key)) => match (crate::tls::load_into_slot(&cert, &key), config.https_addr()) {
            (Ok(()), Ok(addr)) => Some(addr),
            (Err(e), _) | (_, Err(crate::config::ConfigError::Invalid(e))) => {
                journal.error("web", &format!("HTTPS not served: {e}"));
                eprintln!("feroxd: HTTPS not served: {e}");
                None
            }
            (_, Err(e)) => {
                journal.error("web", &format!("HTTPS not served: {e}"));
                None
            }
        },
        None => None,
    };
    let http_mode = if https.is_some() {
        config.http
    } else {
        crate::config::HttpMode::Serve
    };
    journal.info(
        "feroxd",
        &format!("starting version {}", env!("CARGO_PKG_VERSION")),
    );
    journal.info(
        "feroxd",
        &format!(
            "configuration: {} (login: {})",
            config_path.display(),
            credentials.method()
        ),
    );
    if credentials == Credentials::Open {
        journal.warn(
            "feroxd",
            "auth = \"none\": anybody who can reach the interface can use it",
        );
        eprintln!(
            "feroxd: warning: auth = \"none\": anybody who can reach the interface can use it"
        );
    }

    // one thread for everything, and a few more only while something blocks (a password hash, a command): the
    // default allows hundreds, which a small machine could not carry
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(4)
        .build()
    {
        Ok(r) => r,
        Err(e) => return fail(&format!("cannot start the runtime: {e}")),
    };
    let state = api::AppState::new(
        journal.clone(),
        credentials,
        config.settings(config_path),
        config_path.to_owned(),
        Arc::new(RealFs::new()),
        Arc::new(RealRunner::new()),
        Duration::from_secs(u64::from(config.session_hours) * 3600),
        anchors_for(&config, config_path),
    );
    let mut state = state;
    if let Some(inner) = Arc::get_mut(&mut state) {
        inner.updates = config.updates.clone();
        inner.set_notify(config.notify());
        inner.iscsi_bind = config.iscsi_bind;
        inner.sessions = crate::auth::Sessions::from_settings(config.session, config.session_hours)
            .with_store(config.state_dir.join("sessions"));
        inner.state_dir = config.state_dir.clone();
        inner.set_policy(config.password_policy());
        inner.set_require_totp(config.require_totp);
        inner.set_admin_enabled(config.admin_enabled);
        inner.limiter = crate::auth::LoginLimiter::new(
            config.login_failures_per_address,
            Duration::from_secs(60),
        );
    }
    // the shares: those Feroxd made before shares.toml existed are written into it once, then Samba is made to serve
    // what the file says
    {
        let samba = crate::samba::Samba::new(
            state.runner.as_ref(),
            state.samba_files.0.clone(),
            state.samba_files.1.clone(),
        );
        let check = |path: &str| {
            crate::machine::authorize_share_directory(state.source.as_ref(), &state.anchors, path)
                .map(|a| a.path().to_owned())
                .map_err(|e| e.to_string())
        };
        let manager = crate::shares::Manager::new(&state.shares, &samba, &check);
        match manager.import_if_new() {
            Ok(0) => {}
            Ok(n) => journal.info(
                "shares",
                &format!(
                    "{n} shares made before were written into {}",
                    state.shares.path().display()
                ),
            ),
            Err(e) => journal.warn("shares", &e),
        }
        match manager.apply_file(false) {
            Ok(outcome) => outcome
                .warnings
                .iter()
                .for_each(|w| journal.warn("shares", w)),
            Err(e) => journal.error("shares", &e),
        }
    }
    if let Err(e) = crate::daemon::write_pid(&config.state_dir) {
        journal.warn(
            "feroxd",
            &format!("cannot write the process number in {}: {e} (`feroxd reload` will not reach this service)", config.state_dir.display()),
        );
    }
    if let Err(e) = crate::control::serve(state.clone(), &config.state_dir) {
        journal.warn(
            "feroxd",
            &format!("cannot listen for the command line ({e}): `feroxd operations` will not reach this service"),
        );
    }
    let sampled = state.clone();
    let updating = state.clone();
    let reloading = state.clone();
    let web = config.web;
    let s3 = config.s3_addr().ok().flatten();
    let result = runtime.block_on(async {
        // `feroxd reload` (or `systemctl reload feroxd`) sends SIGHUP: the files are read again
        #[cfg(unix)]
        tokio::spawn(async move {
            use tokio::signal::unix::{SignalKind, signal};
            let Ok(mut hangup) = signal(SignalKind::hangup()) else {
                return;
            };
            while hangup.recv().await.is_some() {
                let shared = reloading.clone();
                let _ = tokio::task::spawn_blocking(move || shared.reload()).await;
            }
        });
        // every ten minutes: is an update due? It runs apart, in a thread, so the interface never waits for it
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(600)).await;
                let due = {
                    let u =
                        crate::updates::Updater::new(updating.runner.as_ref(), &updating.state_dir);
                    u.due(&updating.updates, crate::updates::now())
                };
                if due {
                    let shared = updating.clone();
                    std::thread::spawn(move || {
                        let task = shared.tasks.start("Package update");
                        shared.journal.info("updates", "the weekly update starts");
                        crate::updates::run_and_tell(&shared, task);
                    });
                }
            }
        });
        // every ten minutes: is a backup due?
        let backing = state.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(600)).await;
                let shared = backing.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let store = crate::backup::Store::in_dir(&shared.state_dir);
                    for job in store.list() {
                        if store.due(&job, feroxd_core::time::now()) {
                            shared.journal.info("backups", &format!("{} starts", job.name));
                            let _ = crate::backup::launch(&shared, job, None);
                        }
                    }
                })
                .await;
            }
        });
        // every minute: is a scheduled task due?
        let scheduling = state.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let shared = scheduling.clone();
                let _ = tokio::task::spawn_blocking(move || crate::schedule::tick(&shared)).await;
            }
        });
        // the packet filter: what was in force is loaded, rules nobody confirms in time are taken back, and every ten
        // minutes the rules follow the addresses and the ports of the machine
        let guarding = state.clone();
        let _ = std::thread::Builder::new().name("firewall".to_owned()).spawn(move || {
            use crate::firewall::{Firewall, start, watch};
            if let Err(e) = crate::wireguard::Vpn::new(guarding.runner.as_ref(), &guarding.state_dir, guarding.config_path()).restart() {
                guarding.journal.warn("vpn", &e);
            }
            start(&guarding);
            let (mut seen, mut looks, mut told) = (None, 0_u32, String::new());
            loop {
                std::thread::sleep(Duration::from_secs(2));
                let firewall = Firewall::of(&guarding);
                match watch(&firewall, &mut seen, std::time::Instant::now()) {
                    Ok(false) => {}
                    Ok(true) => guarding.journal.warn("firewall", "nobody confirmed the new rules: those in force before are back"),
                    Err(e) => guarding.journal.error("firewall", &format!("the rules in force before could not be loaded, none are: {e}")),
                }
                looks += 1;
                if looks >= 300 {
                    looks = 0;
                    // said once, not every ten minutes
                    let problem = firewall.refresh().err().unwrap_or_default();
                    if !problem.is_empty() && problem != told {
                        guarding.journal.error("firewall", &problem);
                    }
                    told = problem;
                }
            }
        });
        // every minute: the kernel forgets the iSCSI targets when the machine or the service stops, and a volume may be
        // mounted late. It costs a few reads when nothing is missing; the same problem is told once
        let targets = state.clone();
        tokio::spawn(async move {
            let mut told: Vec<String> = Vec::new();
            loop {
                let shared = targets.clone();
                if let Ok(now) =
                    tokio::task::spawn_blocking(move || crate::api::iscsi::of(&shared).sync()).await
                {
                    for problem in now.iter().filter(|p| !told.contains(p)) {
                        targets.journal.warn("iscsi", problem);
                    }
                    told = now;
                }
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        });
        // every six hours: does a disk report a problem? It is told once, to the notification address
        let watching = state.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(600)).await;
                let shared = watching.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let mut send = |title: &str, text: &str| {
                        shared.journal.warn("disks", &format!("{title}: {text}"));
                        crate::notify::event(&shared, crate::notify::Event::SmartWarning, title, text);
                    };
                    crate::smart::check_and_tell(shared.runner.as_ref(), &shared.state_dir, &crate::smart::disks_present(), &mut send);
                })
                .await;
                tokio::time::sleep(Duration::from_secs(6 * 3600 - 600)).await;
            }
        });
        // twice a minute, when a UPS is configured: did the power fail, is it back?
        let ups_watch = state.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(crate::ups::POLL).await;
                let shared = ups_watch.clone();
                let _ = tokio::task::spawn_blocking(move || crate::ups::watch(&shared)).await;
            }
        });
        let warming = state.clone();
        tokio::task::spawn_blocking(move || crate::api::warm_up(&warming));
        // every hour: the uploads nobody went on with for a day are given up, the recycle bins are emptied of what is old
        let sweeping = state.clone();
        tokio::spawn(async move {
            loop {
                let shared = sweeping.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    crate::api::files::sweep_uploads(&shared);
                    crate::s3::sweep(&shared);
                    crate::api::files::purge_bins(&shared);
                    crate::api::files::sweep_thumbs(&shared);
                    crate::api::renew_certificates(&shared);
                })
                .await;
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
        });
        // the fan of a machine that only a regulator drives: if it stopped, it is started again and the journal says so
        let fan_watch = state.clone();
        tokio::spawn(async move {
            let mut was_down = false;
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let shared = fan_watch.clone();
                let told = tokio::task::spawn_blocking(move || {
                    let told = crate::fans::watch(
                        shared.source.as_ref(),
                        shared.runner.as_ref(),
                        &mut was_down,
                    );
                    (told, was_down)
                })
                .await;
                if let Ok((told, down)) = told {
                    was_down = down;
                    if let Some(message) = told {
                        if down {
                            fan_watch.journal.error("fans", &message);
                        } else {
                            fan_watch.journal.warn("fans", &message);
                        }
                    }
                }
            }
        });
        // a point of the history every few seconds, for as long as the service runs
        tokio::spawn(async move {
            loop {
                sampled.metrics.sample(sampled.source.as_ref());
                tokio::time::sleep(crate::metrics::INTERVAL).await;
            }
        });
        // being found on the network (multicast DNS, WS-Discovery): with or without the web interface
        tokio::spawn(crate::discovery::run(
            state.clone(),
            config_path.to_owned(),
            crate::discovery::Ports {
                http: (web && http_mode == crate::config::HttpMode::Serve).then(|| addr.port()),
                https: web.then(|| https.map(|a| a.port())).flatten(),
            },
        ));
        // FTP, while a share uses it: with or without the web interface
        tokio::spawn(crate::ftp::run(state.clone(), config_path.to_owned()));
        // the devices of the local network
        tokio::spawn(crate::devices::run(state.clone(), config_path.to_owned()));
        if let Some(at) = s3 {
            tokio::spawn(serve_s3(state.clone(), at));
        }
        if !web {
            journal.info(
                "web",
                "web = false: no web interface, the service only keeps the configuration",
            );
            shutdown_signal().await;
            return Ok(());
        }
        let limited = |l| {
            crate::limits::Limited::new(
                l,
                crate::limits::MAX_CONNECTIONS,
                crate::limits::MAX_PER_ADDRESS,
                crate::limits::IDLE_TIMEOUT,
            )
        };
        // the shares that have a WebDAV port of their own: one listener each, started and stopped as the shares change
        tokio::spawn(serve_webdav_ports(
            state.clone(),
            addr.ip(),
            https.is_some(),
            [Some(addr.port()), https.map(|a| a.port()), s3.map(|a| a.port())]
                .into_iter()
                .flatten()
                .collect(),
        ));
        let app = api::router(state);
        let plain = async {
            match http_mode {
                crate::config::HttpMode::Off => std::future::pending().await,
                crate::config::HttpMode::Serve => {
                    let l = tokio::net::TcpListener::bind(addr).await?;
                    journal.info("web", &format!("listening on http://{addr}"));
                    axum::serve(
                        limited(l),
                        app.clone()
                            .into_make_service_with_connect_info::<crate::limits::Peer>(),
                    )
                    .with_graceful_shutdown(shutdown_signal())
                    .await
                }
                crate::config::HttpMode::Redirect => {
                    let l = tokio::net::TcpListener::bind(addr).await?;
                    let port = https.map_or(443, |a| a.port());
                    journal.info(
                        "web",
                        &format!("http://{addr} sends every request to HTTPS"),
                    );
                    axum::serve(limited(l), redirect_to_https(port).into_make_service())
                        .with_graceful_shutdown(shutdown_signal())
                        .await
                }
            }
        };
        let secure = async {
            let Some(at) = https else {
                return std::future::pending().await;
            };
            let config =
                crate::tls::server_config(crate::tls::slot()).map_err(std::io::Error::other)?;
            let l = tokio::net::TcpListener::bind(at).await?;
            journal.info("web", &format!("listening on https://{at}"));
            let l = crate::tls::TlsListener::new(limited(l), Arc::new(config))?;
            axum::serve(
                l,
                api::over_https(app.clone())
                    .into_make_service_with_connect_info::<crate::limits::Peer>(),
            )
            .with_graceful_shutdown(shutdown_signal())
            .await
        };
        tokio::select! {
            r = plain => r,
            r = secure => r,
        }
    });
    crate::daemon::forget_pid(&config.state_dir);
    crate::control::forget(&config.state_dir);
    match result {
        Ok(()) => {
            journal.info("feroxd", "stopped");
            ExitCode::SUCCESS
        }
        Err(e) => {
            journal.error("web", &format!("the web server stopped: {e}"));
            fail(&format!("the web server stopped: {e}"))
        }
    }
}

/// The S3 service, on its own address, for as long as Feroxd runs. If it cannot listen, the journal says so and the
/// rest works.
async fn serve_s3(state: api::Shared, at: std::net::SocketAddr) {
    let journal = state.journal.clone();
    let serving = async {
        let limited = crate::limits::Limited::new(
            tokio::net::TcpListener::bind(at).await?,
            crate::limits::MAX_CONNECTIONS,
            crate::limits::MAX_PER_ADDRESS,
            crate::limits::IDLE_TIMEOUT,
        );
        let listener = crate::tls::EitherListener::new(limited, crate::tls::slot())?;
        let https = crate::tls::slot().is_set();
        journal.info(
            "s3",
            &format!("listening on http://{at}{}", if https { " (and https)" } else { "" }),
        );
        axum::serve(
            listener,
            crate::s3::router(state).into_make_service_with_connect_info::<crate::limits::Peer>(),
        )
        .await
    };
    if let Err(e) = serving.await {
        journal.error("s3", &format!("S3 cannot be served on {at}: {e}"));
        eprintln!("feroxd: S3 cannot be served on {at}: {e}");
    }
}

/// Keeps one listener per share that has a WebDAV port of its own (`webdav_port` in `shares.toml`): it starts when the
/// share is given a port, stops when it loses it or is removed, and follows the file when it changes. Each serves
/// that share alone, over HTTPS with the certificate of the interface when there is one.
async fn serve_webdav_ports(
    state: api::Shared,
    host: std::net::IpAddr,
    tls: bool,
    taken: Vec<u16>,
) {
    use std::collections::{BTreeMap, BTreeSet};
    let mut running: BTreeMap<u16, (String, tokio::task::JoinHandle<()>)> = BTreeMap::new();
    let mut refused: BTreeSet<(u16, String)> = BTreeSet::new();
    let mut warned_plain = false;
    loop {
        let wanted: BTreeMap<u16, String> = state
            .shares
            .all()
            .unwrap_or_default()
            .iter()
            .filter_map(|s| s.own_webdav_port().map(|p| (p, s.name.clone())))
            .collect();
        running.retain(|port, (name, task)| {
            let keep = wanted.get(port) == Some(name) && !task.is_finished();
            if !keep {
                task.abort();
                state.journal.info(
                    "web",
                    &format!("WebDAV of {name} no longer served on port {port}"),
                );
            }
            keep
        });
        refused.retain(|(port, name)| wanted.get(port) == Some(name));
        for (port, name) in wanted {
            if running.contains_key(&port) || refused.contains(&(port, name.clone())) {
                continue;
            }
            let at = std::net::SocketAddr::new(host, port);
            let problem = if taken.contains(&port) {
                Some("it is a port of the interface".to_owned())
            } else {
                None
            };
            let listener = match problem {
                Some(p) => Err(p),
                None => tokio::net::TcpListener::bind(at)
                    .await
                    .map_err(|e| e.to_string()),
            };
            let listener = match listener {
                Ok(l) => l,
                Err(e) => {
                    state.journal.error(
                        "web",
                        &format!("WebDAV of {name} cannot be served on port {port}: {e}"),
                    );
                    refused.insert((port, name));
                    continue;
                }
            };
            let config = if tls {
                match crate::tls::server_config(crate::tls::slot()) {
                    Ok(c) => Some(Arc::new(c)),
                    Err(e) => {
                        state
                            .journal
                            .error("web", &format!("WebDAV of {name}: {e}"));
                        refused.insert((port, name));
                        continue;
                    }
                }
            } else {
                None
            };
            if config.is_none() && !warned_plain {
                warned_plain = true;
                state.journal.warn(
                    "web",
                    "WebDAV is served without HTTPS (no certificate): passwords go in clear, and Windows refuses it",
                );
            }
            let app = api::webdav_router(state.clone(), name.clone())
                .into_make_service_with_connect_info::<crate::limits::Peer>();
            let limited = crate::limits::Limited::new(
                listener,
                crate::limits::MAX_CONNECTIONS,
                crate::limits::MAX_PER_ADDRESS,
                crate::limits::IDLE_TIMEOUT,
            );
            let journal = state.journal.clone();
            let label = name.clone();
            let task = tokio::spawn(async move {
                let result = match config {
                    Some(config) => match crate::tls::TlsListener::new(limited, config) {
                        Ok(l) => axum::serve(l, app).await,
                        Err(e) => Err(std::io::Error::other(e.to_string())),
                    },
                    None => axum::serve(limited, app).await,
                };
                if let Err(e) = result {
                    journal.error("web", &format!("WebDAV of {label} stopped: {e}"));
                }
            });
            state.journal.info(
                "web",
                &format!(
                    "WebDAV of {name} on {}://{at}",
                    if tls { "https" } else { "http" }
                ),
            );
            running.insert(port, (name, task));
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

/// A server that answers every request with the same page over HTTPS (the host of the request, the port of HTTPS).
fn redirect_to_https(port: u16) -> axum::Router {
    axum::Router::new().fallback(
        move |headers: axum::http::HeaderMap, uri: axum::http::Uri| async move {
            let host = headers
                .get(axum::http::header::HOST)
                .and_then(|h| h.to_str().ok())
                .unwrap_or("localhost");
            // without its port: "[::1]:8080" → "[::1]", "nas:8080" → "nas"
            let name = match host.strip_prefix('[') {
                Some(rest) => format!("[{}]", rest.split(']').next().unwrap_or("")),
                None => host.split(':').next().unwrap_or(host).to_owned(),
            };
            let path = uri
                .path_and_query()
                .map_or("/", axum::http::uri::PathAndQuery::as_str);
            let target = if port == 443 {
                format!("https://{name}{path}")
            } else {
                format!("https://{name}:{port}{path}")
            };
            axum::response::Redirect::permanent(&target)
        },
    )
}

pub(crate) async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let terminate = signal(SignalKind::terminate());
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            () = async {
                match terminate {
                    Ok(mut s) => { s.recv().await; }
                    Err(_) => std::future::pending::<()>().await,
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
