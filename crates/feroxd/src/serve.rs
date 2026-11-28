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
    if config.wants_https() {
        return fail(
            "cert and cert_key are set but HTTPS is not available yet: remove them to serve plain HTTP",
        );
    }
    let journal = open_journal(&config);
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
        inner.state_dir = config.state_dir.clone();
        inner.policy = config.password_policy();
        inner.limiter = crate::auth::LoginLimiter::new(
            config.login_failures_per_address,
            config.login_failures_total,
            Duration::from_secs(60),
        );
    }
    let sampled = state.clone();
    let updating = state.clone();
    let result = runtime.block_on(async {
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
                        let u =
                            crate::updates::Updater::new(shared.runner.as_ref(), &shared.state_dir);
                        let _ = u.run(&shared.updates, task, crate::updates::now());
                    });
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
        let listener = tokio::net::TcpListener::bind(addr).await?;
        journal.info("web", &format!("listening on http://{addr}"));
        let listener = crate::limits::Limited::new(
            listener,
            crate::limits::MAX_CONNECTIONS,
            crate::limits::MAX_PER_ADDRESS,
            crate::limits::IDLE_TIMEOUT,
        );
        axum::serve(
            listener,
            api::router(state).into_make_service_with_connect_info::<crate::limits::Peer>(),
        )
        .with_graceful_shutdown(shutdown_signal())
        .await
    });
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

async fn shutdown_signal() {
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
