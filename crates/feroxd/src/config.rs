//! The configuration file (`/etc/feroxd/feroxd.toml` by default).
//!
//! Every setting has a default, so a missing file is fine. A file that exists but contains an unknown
//! setting, a wrong type or an impossible value is refused: Feroxd does not start on a configuration it
//! cannot fully understand.

use serde::Deserialize;
use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

/// Default location of the configuration file.
pub const DEFAULT_CONFIG_PATH: &str = "/etc/feroxd/feroxd.toml";

/// All settings.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Address and port the web interface listens on.
    pub listen: String,
    /// Where Feroxd keeps its own state (password hash...).
    pub data_dir: PathBuf,
    /// Where the journal files go.
    pub log_dir: PathBuf,
    /// Journal files older than this many days are deleted (0 = keep by size only).
    pub log_retention_days: u32,
    /// The journal is trimmed to this many megabytes (0 = keep by age only).
    pub log_max_megabytes: u64,
    /// A login stays valid this many hours.
    pub session_hours: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: "0.0.0.0:8080".to_owned(),
            data_dir: PathBuf::from("/var/lib/feroxd"),
            log_dir: PathBuf::from("/var/log/feroxd"),
            log_retention_days: 7,
            log_max_megabytes: 20,
            session_hours: 12,
        }
    }
}

/// Why a configuration was refused.
#[derive(Debug)]
pub enum ConfigError {
    /// The file exists but cannot be read.
    Read(PathBuf, std::io::Error),
    /// The text is not valid or contains something unknown.
    Parse(String),
    /// A value is not acceptable.
    Invalid(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(path, err) => write!(f, "cannot read {}: {err}", path.display()),
            Self::Parse(msg) => write!(f, "invalid configuration: {msg}"),
            Self::Invalid(msg) => write!(f, "unacceptable configuration: {msg}"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// A path is absolute when it starts at the root, whatever the host (the daemon only runs on Unix).
fn is_absolute(path: &Path) -> bool {
    path.is_absolute() || path.to_string_lossy().starts_with('/')
}

impl Config {
    /// Parses and validates a configuration text.
    ///
    /// # Errors
    /// On a syntax error, an unknown key, a wrong type or an unacceptable value.
    pub fn from_toml(text: &str) -> Result<Self, ConfigError> {
        let config: Self = toml::from_str(text).map_err(|e| ConfigError::Parse(e.to_string()))?;
        config.validate()?;
        Ok(config)
    }

    /// Loads the file at `path`. A missing file gives the defaults; any other problem is an error.
    ///
    /// # Errors
    /// If the file exists but cannot be read, parsed or validated.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::from_toml(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(ConfigError::Read(path.to_owned(), e)),
        }
    }

    /// The parsed listening address.
    ///
    /// # Errors
    /// If `listen` is not an `address:port`.
    pub fn listen_addr(&self) -> Result<SocketAddr, ConfigError> {
        self.listen.parse().map_err(|_| {
            ConfigError::Invalid(format!(
                "listen = {:?} is not an address:port such as \"0.0.0.0:8080\"",
                self.listen
            ))
        })
    }

    fn validate(&self) -> Result<(), ConfigError> {
        self.listen_addr()?;
        if self.session_hours == 0 || self.session_hours > 24 * 30 {
            return Err(ConfigError::Invalid(
                "session_hours must be between 1 and 720".to_owned(),
            ));
        }
        if self.log_retention_days > 3650 {
            return Err(ConfigError::Invalid(
                "log_retention_days is above ten years".to_owned(),
            ));
        }
        if !is_absolute(&self.data_dir) || !is_absolute(&self.log_dir) {
            return Err(ConfigError::Invalid(
                "data_dir and log_dir must be absolute paths".to_owned(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_file_gives_the_defaults() {
        assert_eq!(Config::from_toml("").unwrap(), Config::default());
    }

    #[test]
    fn settings_override_the_defaults() {
        let c = Config::from_toml(
            "listen = \"127.0.0.1:9000\"\nlog_retention_days = 3\nsession_hours = 1\n",
        )
        .unwrap();
        assert_eq!(c.listen_addr().unwrap().port(), 9000);
        assert_eq!(c.log_retention_days, 3);
        assert_eq!(c.log_max_megabytes, 20);
    }

    #[test]
    fn unknown_settings_are_refused_instead_of_ignored() {
        assert!(Config::from_toml("lissten = \"0.0.0.0:80\"\n").is_err());
    }

    #[test]
    fn wrong_types_and_impossible_values_are_refused() {
        assert!(Config::from_toml("session_hours = \"long\"\n").is_err());
        assert!(Config::from_toml("session_hours = 0\n").is_err());
        assert!(Config::from_toml("listen = \"somewhere\"\n").is_err());
        assert!(Config::from_toml("data_dir = \"relative/path\"\n").is_err());
        assert!(Config::from_toml("log_retention_days = 99999\n").is_err());
        assert!(Config::from_toml("this is not toml").is_err());
    }

    #[test]
    fn a_missing_file_means_defaults_but_a_broken_one_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            Config::load(&dir.path().join("absent.toml")).unwrap(),
            Config::default()
        );
        let bad = dir.path().join("bad.toml");
        std::fs::write(&bad, "session_hours = -4\n").unwrap();
        assert!(Config::load(&bad).is_err());
        // a directory where a file is expected is not "missing"
        assert!(Config::load(dir.path()).is_err());
    }
}
