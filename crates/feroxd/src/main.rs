//! The Feroxd daemon.

mod api;
mod auth;
mod config;

use auth::{PasswordStore, write_private_file};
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
  set-password   Set the administrator password (reads one line on the standard input)
  check-config   Read the configuration, report what it means and exit
  --version      Print the version
  --help         Print this help

The configuration file defaults to /etc/feroxd/feroxd.toml; a missing file means the defaults.
On the first start a random administrator password is created and written to
<data_dir>/initial-password.txt (readable by root only).";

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
    anchors.push(Anchor::new(resolve(&config.data_dir), "the data of Feroxd"));
    anchors.push(Anchor::new(
        resolve(&config.log_dir),
        "the journal of Feroxd",
    ));
    anchors.push(Anchor::new(
        resolve(config_path),
        "the configuration of Feroxd",
    ));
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
    let config = match load_config(config_path) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let store = PasswordStore::new(config.data_dir.join("admin.hash"));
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
    if let Err(e) = store.set_password(password) {
        return fail(&e.to_string());
    }
    // The generated first-start password is obsolete now.
    let initial = config.data_dir.join("initial-password.txt");
    if initial.exists() && std::fs::remove_file(&initial).is_err() {
        eprintln!(
            "feroxd: could not delete {}; please delete it",
            initial.display()
        );
    }
    println!(
        "administrator password updated ({})",
        store.path().display()
    );
    ExitCode::SUCCESS
}

fn run(config_path: &Path) -> ExitCode {
    let config = match load_config(config_path) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let addr = match config.listen_addr() {
        Ok(a) => a,
        Err(e) => return fail(&e.to_string()),
    };
    let journal = open_journal(&config);
    journal.info(
        "feroxd",
        &format!("starting version {}", env!("CARGO_PKG_VERSION")),
    );

    let store = PasswordStore::new(config.data_dir.join("admin.hash"));
    match store.ensure_initial() {
        Ok(Some(password)) => {
            let file = config.data_dir.join("initial-password.txt");
            let note = format!(
                "Initial administrator password of Feroxd (change it with `feroxd set-password`):\n{password}\n"
            );
            if let Err(e) = write_private_file(&file, &note) {
                journal.error("feroxd", &format!("cannot write {}: {e}", file.display()));
                return fail(
                    "a first password was created but could not be saved; refusing to start",
                );
            }
            journal.info(
                "feroxd",
                &format!("first start: the initial password is in {}", file.display()),
            );
            eprintln!(
                "feroxd: first start: the initial password is in {}",
                file.display()
            );
        }
        Ok(None) => {}
        Err(e) => {
            journal.error("feroxd", &e.to_string());
            return fail(&e.to_string());
        }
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
        store,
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
        Ok(Command::CheckConfig(path)) => match Config::load(&path) {
            Ok(config) => {
                println!("configuration ok ({}):\n{config:#?}", path.display());
                ExitCode::SUCCESS
            }
            Err(err) => fail(&err.to_string()),
        },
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
