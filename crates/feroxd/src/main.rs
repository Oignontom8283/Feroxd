//! The Feroxd daemon.

#[allow(dead_code)]
mod auth;
mod config;

use config::{Config, DEFAULT_CONFIG_PATH};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
Usage: feroxd [--config FILE] [COMMAND]

Commands:
  check-config   Read the configuration, report what it means and exit
  --version      Print the version
  --help         Print this help

Without a command nothing is started yet.
The configuration file defaults to /etc/feroxd/feroxd.toml; a missing file means the defaults.";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Version,
    Help,
    CheckConfig(PathBuf),
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let mut config = PathBuf::from(DEFAULT_CONFIG_PATH);
    let mut command: Option<Command> = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--version" | "-V" => return Ok(Command::Version),
            "--help" | "-h" => return Ok(Command::Help),
            "--config" | "-c" => {
                config = PathBuf::from(it.next().ok_or("--config needs a file name")?);
            }
            "check-config" => command = Some(Command::CheckConfig(PathBuf::new())),
            other => return Err(format!("unknown argument {other:?} (try --help)")),
        }
    }
    match command {
        Some(Command::CheckConfig(_)) => Ok(Command::CheckConfig(config)),
        _ => Ok(Command::Help),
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
            Err(err) => {
                eprintln!("feroxd: {err}");
                ExitCode::FAILURE
            }
        },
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
    fn check_config_uses_the_default_or_the_given_path() {
        assert_eq!(
            parse_args(&args(&["check-config"])),
            Ok(Command::CheckConfig(PathBuf::from(DEFAULT_CONFIG_PATH)))
        );
        assert_eq!(
            parse_args(&args(&["--config", "/tmp/x.toml", "check-config"])),
            Ok(Command::CheckConfig(PathBuf::from("/tmp/x.toml")))
        );
    }

    #[test]
    fn mistakes_are_reported() {
        assert!(parse_args(&args(&["--config"])).is_err());
        assert!(parse_args(&args(&["frobnicate"])).is_err());
    }
}
