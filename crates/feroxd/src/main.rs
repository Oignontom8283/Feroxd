//! The Feroxd daemon.

mod api;
mod auth;
mod config;

use config::{Config, DEFAULT_CONFIG_PATH};
use feroxd_core::journal::{Journal, Retention};
use feroxd_sys::blockdev;
use feroxd_sys::guard::{Anchor, Guard};
use feroxd_sys::mounts;
use feroxd_sys::source::{RealFs, Source};
use std::io::{BufRead, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

const USAGE: &str = "\
Usage: feroxd [--config FILE] COMMAND

Commands:
  run            Start the web interface
  status         Print what Feroxd sees of this machine as JSON (no server, no login)
  check-path P   Say whether Feroxd would accept to delete, replace or share the place P
  set-password   Set the administrator password in the configuration file (reads one line on the
                 standard input)
  check-config   Read the configuration, report what it means and exit
  --version      Print the version
  --help         Print this help

The configuration file defaults to /etc/feroxd/config.toml. If it does not exist when the web
interface starts, it is created with a random administrator password (readable by root only).";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Version,
    Help,
    CheckConfig(PathBuf),
    SetPassword(PathBuf),
    Run(PathBuf),
    Status(PathBuf),
    CheckPath(PathBuf, String),
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let mut config = PathBuf::from(DEFAULT_CONFIG_PATH);
    let mut word: Option<&str> = None;
    let mut target: Option<String> = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--version" | "-V" => return Ok(Command::Version),
            "--help" | "-h" => return Ok(Command::Help),
            "--config" | "-c" => {
                config = PathBuf::from(it.next().ok_or("--config needs a file name")?);
            }
            w @ ("run" | "status" | "set-password" | "check-config" | "check-path") => {
                if word.is_some() {
                    return Err("only one command can be given".to_owned());
                }
                word = Some(w);
                if w == "check-path" {
                    target = Some(it.next().ok_or("check-path needs a path")?.clone());
                }
            }
            other => return Err(format!("unknown argument {other:?} (try --help)")),
        }
    }
    Ok(match word {
        Some("run") => Command::Run(config),
        Some("status") => Command::Status(config),
        Some("check-path") => Command::CheckPath(config, target.unwrap_or_default()),
        Some("set-password") => Command::SetPassword(config),
        Some("check-config") => Command::CheckConfig(config),
        _ => Command::Help,
    })
}

fn fail(message: &str) -> ExitCode {
    eprintln!("feroxd: {message}");
    ExitCode::FAILURE
}

fn load_config(path: &Path) -> Result<Config, ExitCode> {
    Config::load(path).map_err(|e| fail(&e.to_string()))
}

/// The places Feroxd must never delete, replace or share: the running system and its own files.
fn anchors_for(config: &Config, config_path: &Path) -> Vec<Anchor> {
    let resolve = |p: &Path| {
        std::fs::canonicalize(p)
            .unwrap_or_else(|_| p.to_owned())
            .to_string_lossy()
            .into_owned()
    };
    let mut anchors = vec![Anchor::system("/", "the running system")];
    if let Ok(exe) = std::env::current_exe() {
        anchors.push(Anchor::new(resolve(&exe), "the Feroxd program"));
    }
    anchors.push(Anchor::new(
        resolve(&config.log_dir),
        "the journal of Feroxd",
    ));
    anchors.push(Anchor::new(
        resolve(config_path),
        "the configuration of Feroxd",
    ));
    for file in config.own_files() {
        anchors.push(Anchor::new(resolve(file), "the certificate of Feroxd"));
    }
    anchors
}

/// Tells whether a place may be deleted, replaced or shared, and why not.
fn check_path(config_path: &Path, target: &str) -> ExitCode {
    let config = match load_config(config_path) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let src = RealFs::new();
    let mount_table = match src
        .read("/proc/self/mountinfo")
        .map_err(|e| e.to_string())
        .and_then(|t| mounts::parse_mountinfo(&t).map_err(|e| e.to_string()))
    {
        Ok(m) => m,
        Err(e) => return fail(&format!("cannot read the mounted file systems: {e}")),
    };
    let devices = match blockdev::list_devices(&src) {
        Ok(d) => d,
        Err(e) => return fail(&format!("cannot read the disks: {e}")),
    };
    let guard = Guard::new(&mount_table, &devices, &anchors_for(&config, config_path));
    // Symbolic links are resolved first, so a link cannot hide a protected place.
    let resolved = std::fs::canonicalize(target)
        .map_or_else(|_| target.to_owned(), |p| p.to_string_lossy().into_owned());
    match guard.authorize_path(&mount_table, &resolved) {
        Ok(_) => {
            println!("{resolved}: allowed");
            ExitCode::SUCCESS
        }
        Err(refusal) => {
            println!("{resolved}: REFUSED");
            for reason in &refusal.reasons {
                println!("  - {reason}");
            }
            ExitCode::FAILURE
        }
    }
}

fn open_journal(config: &Config) -> Journal {
    let retention = Retention {
        max_age_days: config.log_retention_days,
        max_total_bytes: config.log_max_megabytes.saturating_mul(1024 * 1024),
    };
    match Journal::open(&config.log_dir, retention) {
        Ok(journal) => journal,
        Err(e) => {
            // Never refuse to start only because logs cannot be written: say so and keep them in memory.
            eprintln!(
                "feroxd: cannot use the log directory {}: {e} (keeping the journal in memory only)",
                config.log_dir.display()
            );
            Journal::memory_only()
        }
    }
}

fn set_password(config_path: &Path) -> ExitCode {
    // The file must be understood before it is modified.
    if let Err(e) = Config::load(config_path) {
        return fail(&e.to_string());
    }
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        eprint!(
            "New administrator password (at least {} characters): ",
            auth::MIN_PASSWORD_LEN
        );
    }
    let mut line = String::new();
    if stdin.lock().read_line(&mut line).is_err() {
        return fail("cannot read the password");
    }
    let password = line.trim_end_matches(['\r', '\n']);
    let result = auth::check_new_password(password)
        .and_then(|()| auth::hash_password(password))
        .map_err(|e| e.to_string())
        .and_then(|hash| {
            config::store_hashed_password(config_path, &hash).map_err(|e| e.to_string())
        });
    if let Err(e) = result {
        return fail(&e);
    }
    println!(
        "administrator password updated ({}); restart Feroxd to apply it",
        config_path.display()
    );
    ExitCode::SUCCESS
}

fn run(config_path: &Path) -> ExitCode {
    match config::create_if_missing(config_path) {
        Ok(Some(_)) => eprintln!(
            "feroxd: {} did not exist: created it with a random administrator password",
            config_path.display()
        ),
        Ok(None) => {}
        Err(e) => return fail(&e.to_string()),
    }
    let config = match load_config(config_path) {
        Ok(c) => c,
        Err(code) => return code,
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
    if credentials == auth::Credentials::Open {
        journal.warn(
            "feroxd",
            "auth = \"none\": anybody who can reach the interface can use it",
        );
        eprintln!(
            "feroxd: warning: auth = \"none\": anybody who can reach the interface can use it"
        );
    }

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => return fail(&format!("cannot start the runtime: {e}")),
    };
    let state = api::AppState::new(
        journal.clone(),
        credentials,
        Arc::new(RealFs::new()),
        Duration::from_secs(u64::from(config.session_hours) * 3600),
        anchors_for(&config, config_path),
    );
    let result = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind(addr).await?;
        journal.info("web", &format!("listening on http://{addr}"));
        axum::serve(listener, api::router(state))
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

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args) {
        Ok(Command::Version) => {
            println!("feroxd {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Ok(Command::Help) => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Command::CheckConfig(path)) => {
            let loaded = Config::load(&path).and_then(|c| c.credentials().map(|cr| (c, cr)));
            match loaded {
                Ok((config, credentials)) => {
                    println!("configuration ok ({}):\n{config:#?}", path.display());
                    println!("login: {}", credentials.method());
                    ExitCode::SUCCESS
                }
                Err(err) => fail(&err.to_string()),
            }
        }
        Ok(Command::Status(path)) => {
            let config = match load_config(&path) {
                Ok(c) => c,
                Err(code) => return code,
            };
            println!(
                "{}",
                api::status_json(&RealFs::new(), &anchors_for(&config, &path))
            );
            ExitCode::SUCCESS
        }
        Ok(Command::CheckPath(path, target)) => check_path(&path, &target),
        Ok(Command::SetPassword(path)) => set_password(&path),
        Ok(Command::Run(path)) => run(&path),
        Err(message) => {
            eprintln!("feroxd: {message}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn simple_commands() {
        assert_eq!(parse_args(&args(&["--version"])), Ok(Command::Version));
        assert_eq!(parse_args(&args(&["--help"])), Ok(Command::Help));
        assert_eq!(parse_args(&[]), Ok(Command::Help));
    }

    #[test]
    fn commands_use_the_default_or_the_given_config_path() {
        let default = PathBuf::from(DEFAULT_CONFIG_PATH);
        assert_eq!(
            parse_args(&args(&["run"])),
            Ok(Command::Run(default.clone()))
        );
        assert_eq!(
            parse_args(&args(&["set-password"])),
            Ok(Command::SetPassword(default.clone()))
        );
        assert_eq!(
            parse_args(&args(&["check-config"])),
            Ok(Command::CheckConfig(default))
        );
        assert_eq!(
            parse_args(&args(&["--config", "/tmp/x.toml", "run"])),
            Ok(Command::Run(PathBuf::from("/tmp/x.toml")))
        );
        assert_eq!(
            parse_args(&args(&["run", "--config", "/tmp/y.toml"])),
            Ok(Command::Run(PathBuf::from("/tmp/y.toml")))
        );
    }

    #[test]
    fn status_needs_no_configuration() {
        assert_eq!(
            parse_args(&args(&["status"])),
            Ok(Command::Status(PathBuf::from(DEFAULT_CONFIG_PATH)))
        );
    }

    #[test]
    fn check_path_takes_a_path() {
        assert_eq!(
            parse_args(&args(&["check-path", "/media/md0"])),
            Ok(Command::CheckPath(
                PathBuf::from(DEFAULT_CONFIG_PATH),
                "/media/md0".to_owned()
            ))
        );
        assert!(parse_args(&args(&["check-path"])).is_err());
    }

    #[test]
    fn mistakes_are_reported() {
        assert!(parse_args(&args(&["--config"])).is_err());
        assert!(parse_args(&args(&["frobnicate"])).is_err());
        assert!(parse_args(&args(&["run", "check-config"])).is_err());
    }
}
