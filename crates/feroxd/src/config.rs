//! The configuration file (`/etc/feroxd/config.toml` by default).
//!
//! It is one small TOML file meant to be edited by hand: where to listen, how to log in, the certificate. What
//! the machine shares and which disks it has are not here: they are the Samba configuration and the devices of
//! the system, which Feroxd reads and modifies in place.
//!
//! A file that contains an unknown setting, a wrong type or an impossible value is refused: Feroxd does not
//! start on a configuration it cannot fully understand.

use crate::auth::{self, Credentials, PasswordPolicy};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, value};

/// Default location of the configuration file.
pub const DEFAULT_CONFIG_PATH: &str = "/etc/feroxd/config.toml";

/// How people log in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthMethod {
    /// One administrator password.
    Password,
    /// No login at all: anybody who reaches the interface can do everything.
    None,
}

impl AuthMethod {
    /// The word used in the configuration file.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::None => "none",
        }
    }
}

/// A text that must never be printed (a password).
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    /// The hidden text.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<hidden>)")
    }
}

/// The automatic updates of the packages.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpdatesConfig {
    /// Turned on. It only runs if the machine can do it (apt found, or a command given).
    pub enabled: bool,
    /// Days between two updates.
    pub interval_days: u32,
    /// The hour (UTC, 0 to 23) the update starts at.
    pub hour: u32,
    /// A command that replaces apt: the program, then its arguments. Empty means apt.
    pub command: Vec<String>,
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_days: 7,
            hour: 3,
            command: Vec::new(),
        }
    }
}

/// What plain HTTP does once HTTPS is served.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum HttpMode {
    /// The interface on both.
    #[default]
    Serve,
    /// Every request sent to the same page over HTTPS.
    Redirect,
    /// Nothing listens on `bind`.
    Off,
}

/// How long a login lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SessionMode {
    /// `session_hours` hours after the last use.
    #[default]
    Hours,
    /// Never: the login stays until the person logs out (or their password changes).
    Never,
    /// Until the browser is closed: nothing is remembered once it is.
    Browser,
}

impl SessionMode {
    /// The word of the configuration file.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hours => "hours",
            Self::Never => "never",
            Self::Browser => "browser",
        }
    }
}

/// All settings.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Address and port the web interface listens on.
    pub bind: String,
    /// Serve the web interface. Without it the service only keeps the configuration (Samba...) and the command line
    /// does everything.
    pub web: bool,
    /// How people log in.
    pub auth: AuthMethod,
    /// The account `admin` of this file can log in. Once it is turned off from the interface, only this file turns it
    /// back on.
    pub admin_enabled: bool,
    /// The administrator password, in clear. Feroxd only keeps its hash in memory.
    pub password: Option<Secret>,
    /// The administrator password as an Argon2id hash (`$argon2id$...`), written by `feroxd set-password`.
    pub hashed_password: Option<String>,
    /// A certificate of the Certificates page (`certs/NAME` beside this file) to serve HTTPS with.
    pub certificate: Option<String>,
    /// Or the files of a certificate (PEM, the chain after it) and of its private key made elsewhere (certbot...).
    pub cert: Option<PathBuf>,
    /// Private key (PEM) of `cert`.
    pub cert_key: Option<PathBuf>,
    /// Where HTTPS is served, when there is a certificate.
    pub https_bind: String,
    /// What plain HTTP does once HTTPS is served: `serve` the interface too, `redirect` to HTTPS, or `off`.
    pub http: HttpMode,
    /// Addresses of reverse proxies (Cloudflare tunnel, nginx, Caddy) whose `X-Forwarded-For` tells the address of
    /// the client; without them, every request seems to come from the proxy.
    pub trusted_proxies: Vec<String>,
    /// How long a login lasts: `hours` (see `session_hours`), `never` or `browser` (until it is closed).
    pub session: SessionMode,
    /// With `session = "hours"`, a login stays valid this many hours (a year by default).
    pub session_hours: u32,
    /// Fewest characters in a password (at least 1).
    pub password_min_length: u16,
    /// Most characters in a password.
    pub password_max_length: u16,
    /// How strong a password must be: `weak` (its length only), `medium` or `high`.
    pub password_level: auth::PasswordLevel,
    /// Every account must set up an authenticator application (a one-time code at each login). An account can be
    /// exempt (Users, Requirements).
    pub require_totp: bool,
    /// Login attempts per minute from one address (an IPv6 /64 counts as one) before it is paused.
    pub login_failures_per_address: u16,
    /// Kept so that an old configuration file is still read: it has no effect any more (one address cannot pause
    /// the logins of the others).
    pub login_failures_total: u16,
    /// Where the journal files go.
    pub log_dir: PathBuf,
    /// Where Feroxd keeps the little it must remember (when the last update ran).
    pub state_dir: PathBuf,
    /// The automatic updates of the packages.
    pub updates: UpdatesConfig,
    /// Journal files older than this many days are deleted (0 = keep by size only).
    pub log_retention_days: u32,
    /// The journal is trimmed to this many megabytes (0 = keep by age only).
    pub log_max_megabytes: u64,
    /// What is in the recycle bins of the shares for longer than this many days is deleted (0 = never).
    pub recycle_days: u32,
    /// Size in MiB of the blocks files are sent and received in (1 to 64).
    pub transfer_block_mib: u32,
    /// Read a sent file again from the disk and check it before it takes its name.
    pub verify_uploads: bool,
    /// Answer multicast DNS: `NAME.local` and the services of the shares (Mac, Linux, recent Windows).
    pub mdns: bool,
    /// Mix the latest values of public random beacons (drand, NIST) into the random numbers of the keys and the
    /// generated passwords. They only add to the random generator of the system.
    pub random_beacons: bool,
    /// Where messages about what went wrong (a backup, a disk) are sent: an `http(s)://` address. Empty: nowhere.
    pub notify_url: String,
    /// How they are sent: `ntfy` (the text as the body, the title in a header) or `json` (`{title, text, message}`).
    pub notify_format: String,
    /// Which events are sent (see `notify::Event`).
    pub notify_events: Vec<String>,
    /// The server the e-mails go through: `smtp://HOST[:PORT]` or `smtps://HOST[:PORT]`. Empty: no e-mail.
    pub notify_mail_server: String,
    /// Who the e-mails are from.
    pub notify_mail_from: String,
    /// Who the e-mails go to.
    pub notify_mail_to: Vec<String>,
    /// The login of the server, if it asks for one.
    pub notify_mail_username: String,
    /// Its password. Only this file has it.
    pub notify_mail_password: Option<Secret>,
    /// The address the iSCSI targets are served on (port 3260).
    pub iscsi_bind: std::net::IpAddr,
    /// Answer WS-Discovery: the machine in the "Network" of Windows Explorer.
    pub wsd: bool,
    /// Where FTP listens, while a share is served by it.
    pub ftp_bind: String,
    /// The ports the transfers of FTP use: `FIRST-LAST`.
    pub ftp_passive_ports: String,
    /// Let FTP clients in without encryption too (passwords and files go in clear).
    pub ftp_plain: bool,
    /// Look at the local network by itself to list its devices.
    pub devices_scan: bool,
    /// Minutes between two looks.
    pub devices_scan_minutes: u32,
    /// The ports tried on each device: `22,80,8000-8010`.
    pub devices_ports: String,
    /// Tell (journal, notification) about a device never seen before.
    pub devices_alert_new: bool,
    /// Address and port of the S3 service. Empty: it is off.
    pub s3_bind: String,
    /// The name of the region the S3 clients sign with.
    pub s3_region: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0:8080".to_owned(),
            web: true,
            auth: AuthMethod::Password,
            admin_enabled: true,
            password: None,
            hashed_password: None,
            certificate: None,
            cert: None,
            cert_key: None,
            https_bind: "0.0.0.0:8443".to_owned(),
            http: HttpMode::Serve,
            trusted_proxies: Vec::new(),
            session: SessionMode::Hours,
            session_hours: 24 * 365,
            password_min_length: auth::DEFAULT_PASSWORD_MIN,
            password_max_length: auth::DEFAULT_PASSWORD_MAX,
            password_level: auth::PasswordLevel::Weak,
            require_totp: false,
            login_failures_per_address: auth::DEFAULT_FAILURES_PER_ADDRESS,
            login_failures_total: 50,
            log_dir: PathBuf::from("/var/log/feroxd"),
            state_dir: PathBuf::from("/var/lib/feroxd"),
            updates: UpdatesConfig::default(),
            log_retention_days: 7,
            log_max_megabytes: 20,
            recycle_days: 7,
            transfer_block_mib: 25,
            verify_uploads: true,
            mdns: true,
            random_beacons: true,
            notify_url: String::new(),
            notify_format: "ntfy".to_owned(),
            notify_events: crate::notify::default_events(),
            notify_mail_server: String::new(),
            notify_mail_from: String::new(),
            notify_mail_to: Vec::new(),
            notify_mail_username: String::new(),
            notify_mail_password: None,
            iscsi_bind: std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            wsd: true,
            ftp_bind: "0.0.0.0:21".to_owned(),
            ftp_passive_ports: "30000-30099".to_owned(),
            ftp_plain: false,
            devices_scan: true,
            devices_scan_minutes: 5,
            devices_ports: crate::devices::DEFAULT_PORTS.to_owned(),
            devices_alert_new: true,
            s3_bind: String::new(),
            s3_region: "us-east-1".to_owned(),
        }
    }
}

/// Why a configuration was refused.
#[derive(Debug)]
pub enum ConfigError {
    /// The file exists but cannot be read.
    Read(PathBuf, std::io::Error),
    /// The file cannot be written.
    Write(PathBuf, std::io::Error),
    /// The text is not valid or contains something unknown.
    Parse(String),
    /// A value is not acceptable.
    Invalid(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(path, err) => write!(f, "cannot read {}: {err}", path.display()),
            Self::Write(path, err) => write!(f, "cannot write {}: {err}", path.display()),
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

fn invalid(message: &str) -> ConfigError {
    ConfigError::Invalid(message.to_owned())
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
    /// If `bind` is not an `address:port`.
    pub fn bind_addr(&self) -> Result<SocketAddr, ConfigError> {
        self.bind.parse().map_err(|_| {
            ConfigError::Invalid(format!(
                "bind = {:?} is not an address:port such as \"0.0.0.0:8080\"",
                self.bind
            ))
        })
    }

    /// How the password is written in the file, without revealing it.
    #[must_use]
    pub fn password_state(&self) -> &'static str {
        match (&self.password, &self.hashed_password) {
            (Some(_), _) => "set in clear",
            (None, Some(_)) => "set (hashed)",
            (None, None) => "not set",
        }
    }

    /// Whether HTTPS was asked for.
    #[must_use]
    pub fn wants_https(&self) -> bool {
        self.cert.is_some() || self.certificate.is_some()
    }

    /// The files of the certificate to serve, if any: `certificate` (in `certs/` beside `path`) or `cert`/`cert_key`.
    #[must_use]
    pub fn cert_files(&self, path: &Path) -> Option<(PathBuf, PathBuf)> {
        match (&self.certificate, &self.cert, &self.cert_key) {
            (Some(name), _, _) => {
                Some(crate::certs::Store::new(crate::certs::dir_beside(path)).paths(name))
            }
            (None, Some(c), Some(k)) => Some((c.clone(), k.clone())),
            _ => None,
        }
    }

    /// The address of HTTPS.
    ///
    /// # Errors
    /// If `https_bind` is not an address and a port.
    pub fn https_addr(&self) -> Result<SocketAddr, ConfigError> {
        self.https_bind.parse().map_err(|_| {
            ConfigError::Invalid(format!(
                "https_bind = {:?} is not an address:port such as \"0.0.0.0:8443\"",
                self.https_bind
            ))
        })
    }

    /// The address of FTP.
    ///
    /// # Errors
    /// If `ftp_bind` is not an address and a port.
    pub fn ftp_addr(&self) -> Result<SocketAddr, ConfigError> {
        self.ftp_bind
            .parse()
            .ok()
            .filter(|a: &SocketAddr| a.port() != 0)
            .ok_or_else(|| {
                ConfigError::Invalid(format!(
                    "ftp_bind = {:?} is not an address:port such as \"0.0.0.0:21\"",
                    self.ftp_bind
                ))
            })
    }

    /// The first and the last port of the transfers of FTP.
    ///
    /// # Errors
    /// If `ftp_passive_ports` is not two ports from 1024 up, the first not above the last.
    pub fn ftp_ports(&self) -> Result<(u16, u16), ConfigError> {
        self.ftp_passive_ports
            .split_once('-')
            .and_then(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?)))
            .filter(|(first, last): &(u16, u16)| *first >= 1024 && first <= last)
            .ok_or_else(|| {
                ConfigError::Invalid(format!(
                    "ftp_passive_ports = {:?} is not a range of ports from 1024 up such as \"30000-30099\"",
                    self.ftp_passive_ports
                ))
            })
    }

    /// The address of the S3 service, when it is on.
    ///
    /// # Errors
    /// If `s3_bind` is not an address and a port.
    pub fn s3_addr(&self) -> Result<Option<SocketAddr>, ConfigError> {
        if self.s3_bind.is_empty() {
            return Ok(None);
        }
        self.s3_bind.parse().map(Some).map_err(|_| {
            ConfigError::Invalid(format!(
                "s3_bind = {:?} is not an address:port such as \"0.0.0.0:9000\"",
                self.s3_bind
            ))
        })
    }

    /// The reverse proxies trusted to tell the address of the client.
    #[must_use]
    pub fn proxies(&self) -> Vec<std::net::IpAddr> {
        self.trusted_proxies
            .iter()
            .filter_map(|p| p.trim().parse().ok())
            .collect()
    }

    /// The paths of the files that belong to Feroxd and are named in the configuration.
    #[must_use]
    pub fn own_files(&self) -> Vec<&Path> {
        [self.cert.as_deref(), self.cert_key.as_deref()]
            .into_iter()
            .flatten()
            .collect()
    }

    fn validate(&self) -> Result<(), ConfigError> {
        self.bind_addr()?;
        if self.session_hours == 0 || self.session_hours > 24 * 3650 {
            return Err(invalid(
                "session_hours must be between 1 and 87600 (ten years)",
            ));
        }
        if self.password_min_length == 0 || self.password_min_length > self.password_max_length {
            return Err(invalid(
                "password_min_length must be at least 1 and not more than password_max_length",
            ));
        }
        if self.login_failures_per_address == 0 || self.login_failures_total == 0 {
            return Err(invalid(
                "login_failures_per_address and login_failures_total must be at least 1",
            ));
        }
        if self.log_retention_days > 3650 {
            return Err(invalid("log_retention_days is above ten years"));
        }
        if self.recycle_days > 3650 {
            return Err(invalid("recycle_days is above ten years"));
        }
        if !(1..=64).contains(&self.transfer_block_mib) {
            return Err(invalid("transfer_block_mib must be from 1 to 64"));
        }
        if !is_absolute(&self.log_dir) || !is_absolute(&self.state_dir) {
            return Err(invalid("log_dir and state_dir must be absolute paths"));
        }
        let u = &self.updates;
        if u.interval_days == 0 || u.interval_days > 365 {
            return Err(invalid("updates.interval_days must be between 1 and 365"));
        }
        if u.hour > 23 {
            return Err(invalid("updates.hour must be between 0 and 23"));
        }
        if u.command
            .first()
            .is_some_and(|p| p.is_empty() || p.contains('\0'))
            || u.command.iter().any(|a| a.contains('\0'))
        {
            return Err(invalid("updates.command must start with a program name"));
        }
        if !(1..=1440).contains(&self.devices_scan_minutes) {
            return Err(invalid("devices_scan_minutes must be from 1 to 1440"));
        }
        crate::devices::tools::parse_ports(&self.devices_ports, 64)
            .map_err(|e| invalid(&format!("devices_ports: {e}")))?;
        crate::notify::check(&self.notify_url, &self.notify_format).map_err(|e| invalid(&e))?;
        crate::notify::check_events(&self.notify_events).map_err(|e| invalid(&e))?;
        crate::notify::check_mail(&self.notify().mail).map_err(|e| invalid(&e))?;
        if self.cert.is_some() != self.cert_key.is_some() {
            return Err(invalid("cert and cert_key must be given together"));
        }
        if self.certificate.is_some() && self.cert.is_some() {
            return Err(invalid(
                "give either certificate or cert and cert_key, not both",
            ));
        }
        if let Some(name) = &self.certificate {
            crate::certs::check_name(name).map_err(|e| invalid(&format!("certificate: {e}")))?;
        }
        self.https_addr()?;
        self.ftp_addr()?;
        self.ftp_ports()?;
        if self.wants_https() && self.https_addr().ok() == self.bind_addr().ok() {
            return Err(invalid("https_bind and bind must be different addresses"));
        }
        if let Some(s3) = self.s3_addr()? {
            let https = self.https_addr().ok().filter(|_| self.wants_https());
            if [self.bind_addr().ok(), https]
                .into_iter()
                .flatten()
                .any(|a| a.port() == s3.port())
            {
                return Err(invalid("s3_bind needs a port of its own, not one of the interface"));
            }
        }
        crate::s3::check_region(&self.s3_region).map_err(|e| invalid(&e))?;
        if let Some(bad) = self
            .trusted_proxies
            .iter()
            .find(|p| p.trim().parse::<std::net::IpAddr>().is_err())
        {
            return Err(invalid(&format!(
                "trusted_proxies: {bad:?} is not an IP address"
            )));
        }
        if self.own_files().iter().any(|p| !is_absolute(p)) {
            return Err(invalid("cert and cert_key must be absolute paths"));
        }
        if self.password.is_some() && self.hashed_password.is_some() {
            return Err(invalid("give either password or hashed_password, not both"));
        }
        if let Some(password) = &self.password {
            self.password_policy()
                .check(password.expose())
                .map_err(|e| ConfigError::Invalid(e.to_string()))?;
        }
        if let Some(hash) = &self.hashed_password {
            if !auth::is_valid_hash(hash) {
                return Err(invalid(
                    "hashed_password is not an Argon2 hash (create one with `feroxd set-password`)",
                ));
            }
        }
        Ok(())
    }

    /// Where messages are sent, and which.
    #[must_use]
    pub fn notify(&self) -> crate::notify::Settings {
        crate::notify::Settings {
            url: self.notify_url.clone(),
            format: self.notify_format.clone(),
            events: self.notify_events.clone(),
            mail: crate::notify::Mail {
                server: self.notify_mail_server.clone(),
                from: self.notify_mail_from.clone(),
                to: self.notify_mail_to.clone(),
                username: self.notify_mail_username.clone(),
                password: self.notify_mail_password.as_ref().map(|p| p.expose().to_owned()).unwrap_or_default(),
            },
        }
    }

    /// The ports tried on each device of the network.
    #[must_use]
    pub fn device_ports(&self) -> Vec<u16> {
        crate::devices::tools::parse_ports(&self.devices_ports, 64).unwrap_or_default()
    }

    /// How long a password must be.
    #[must_use]
    pub fn password_policy(&self) -> PasswordPolicy {
        PasswordPolicy {
            min: self.password_min_length,
            max: self.password_max_length,
            level: self.password_level,
        }
    }

    /// What is needed to check a login, built from `auth` and the password settings.
    ///
    /// # Errors
    /// If login by password is chosen but no password is set, or the password cannot be hashed.
    pub fn credentials(&self) -> Result<Credentials, ConfigError> {
        match self.auth {
            AuthMethod::None => Ok(Credentials::Open),
            AuthMethod::Password => {
                if let Some(hash) = &self.hashed_password {
                    Ok(Credentials::Password(hash.clone()))
                } else if let Some(password) = &self.password {
                    auth::hash_password(password.expose())
                        .map(Credentials::Password)
                        .map_err(|e| ConfigError::Invalid(e.to_string()))
                } else {
                    Err(invalid(
                        "auth = \"password\" but no password is set: add password = \"...\" or run `feroxd set-password`",
                    ))
                }
            }
        }
    }
}

/// What the configuration says, without the passwords, for the interface and the commands to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Settings {
    /// The configuration file.
    pub config_file: String,
    /// Where the interface listens.
    pub bind: String,
    /// The web interface is served.
    pub web: bool,
    /// `password` or `none`.
    pub auth: &'static str,
    /// How the password is written in the file (never the password itself).
    pub password: &'static str,
    /// How long a login lasts: in hours, never, or until the browser is closed.
    pub session: SessionMode,
    /// The hours of a login, when it lasts hours.
    pub session_hours: u32,
    /// Fewest characters in a password.
    pub password_min_length: u16,
    /// Most characters in a password.
    pub password_max_length: u16,
    /// How strong a password must be.
    pub password_level: auth::PasswordLevel,
    /// Every account must use a one-time code at login.
    pub require_totp: bool,
    /// Wrong passwords per minute from one address.
    pub login_failures_per_address: u16,
    /// Wrong passwords per minute from everybody together.
    pub login_failures_total: u16,
    /// Where the journal is kept.
    pub log_dir: String,
    /// Where Feroxd keeps what it must remember.
    pub state_dir: String,
    /// The automatic updates.
    pub updates: UpdatesConfig,
    /// Journal files older than this are deleted (0 = by size only).
    pub log_retention_days: u32,
    /// Size limit of the journal in megabytes (0 = by age only).
    pub log_max_megabytes: u64,
    /// Days things stay in the recycle bins of the shares (0 = until emptied by hand).
    pub recycle_days: u32,
    /// Size in MiB of the blocks of the transfers.
    pub transfer_block_mib: u32,
    /// Sent files are read again and checked.
    pub verify_uploads: bool,
    /// Multicast DNS is answered.
    pub mdns: bool,
    /// Public random beacons are mixed into the random numbers.
    pub random_beacons: bool,
    /// Where messages are sent.
    pub notify_url: String,
    /// How they are sent.
    pub notify_format: String,
    /// Which events are sent.
    pub notify_events: Vec<String>,
    /// The server of the e-mails, who they are from and to, and its login.
    pub notify_mail_server: String,
    pub notify_mail_from: String,
    pub notify_mail_to: Vec<String>,
    pub notify_mail_username: String,
    /// Whether the password of the server is in the file (never the password itself).
    pub notify_mail_password_set: bool,
    /// The address the iSCSI targets are served on.
    pub iscsi_bind: std::net::IpAddr,
    /// WS-Discovery is answered.
    pub wsd: bool,
    /// Where FTP listens.
    pub ftp_bind: String,
    /// The ports of its transfers.
    pub ftp_passive_ports: String,
    /// FTP without encryption is let in.
    pub ftp_plain: bool,
    /// The local network is looked at.
    pub devices_scan: bool,
    pub devices_scan_minutes: u32,
    pub devices_ports: String,
    pub devices_alert_new: bool,
    /// Where the S3 service listens (empty: it is off).
    pub s3_bind: String,
    /// The region of the S3 clients.
    pub s3_region: String,
    /// Certificate for HTTPS, if one is set.
    pub cert: Option<String>,
    /// Key of the certificate.
    pub cert_key: Option<String>,
    /// The certificate of the Certificates page served over HTTPS.
    pub certificate: Option<String>,
    pub https_bind: String,
    pub http: HttpMode,
    pub trusted_proxies: Vec<String>,
}

impl Config {
    /// The settings to show. The passwords are not part of them.
    #[must_use]
    pub fn settings(&self, path: &Path) -> Settings {
        Settings {
            config_file: path.display().to_string(),
            bind: self.bind.clone(),
            web: self.web,
            auth: self.auth.as_str(),
            password: self.password_state(),
            session: self.session,
            session_hours: self.session_hours,
            password_min_length: self.password_min_length,
            password_max_length: self.password_max_length,
            password_level: self.password_level,
            require_totp: self.require_totp,
            login_failures_per_address: self.login_failures_per_address,
            login_failures_total: self.login_failures_total,
            log_dir: self.log_dir.display().to_string(),
            state_dir: self.state_dir.display().to_string(),
            updates: self.updates.clone(),
            log_retention_days: self.log_retention_days,
            log_max_megabytes: self.log_max_megabytes,
            recycle_days: self.recycle_days,
            transfer_block_mib: self.transfer_block_mib,
            verify_uploads: self.verify_uploads,
            mdns: self.mdns,
            random_beacons: self.random_beacons,
            notify_url: self.notify_url.clone(),
            notify_format: self.notify_format.clone(),
            notify_events: self.notify_events.clone(),
            notify_mail_server: self.notify_mail_server.clone(),
            notify_mail_from: self.notify_mail_from.clone(),
            notify_mail_to: self.notify_mail_to.clone(),
            notify_mail_username: self.notify_mail_username.clone(),
            notify_mail_password_set: self.notify_mail_password.is_some(),
            iscsi_bind: self.iscsi_bind,
            wsd: self.wsd,
            ftp_bind: self.ftp_bind.clone(),
            ftp_passive_ports: self.ftp_passive_ports.clone(),
            ftp_plain: self.ftp_plain,
            devices_scan: self.devices_scan,
            devices_scan_minutes: self.devices_scan_minutes,
            devices_ports: self.devices_ports.clone(),
            devices_alert_new: self.devices_alert_new,
            s3_bind: self.s3_bind.clone(),
            s3_region: self.s3_region.clone(),
            cert: self.cert.as_ref().map(|p| p.display().to_string()),
            cert_key: self.cert_key.as_ref().map(|p| p.display().to_string()),
            certificate: self.certificate.clone(),
            https_bind: self.https_bind.clone(),
            http: self.http,
            trusted_proxies: self.trusted_proxies.clone(),
        }
    }
}

impl Settings {
    /// The port of the S3 service, when it is on.
    #[must_use]
    pub fn s3_port(&self) -> Option<u16> {
        self.s3_bind.parse::<SocketAddr>().ok().map(|a| a.port())
    }
}

/// The text of a new configuration file, with a first password.
#[must_use]
pub fn default_text(password: &str) -> String {
    format!(
        "\
# Configuration of Feroxd. Restart the service after changing it: systemctl restart feroxd

# Where the web interface listens.
bind = \"0.0.0.0:8080\"

# Serve the web interface. false: no web page at all, everything is done with the command line.
# web = true

# How people log in: \"password\" (one administrator password) or \"none\" (no login at all).
auth = \"password\"

# The administrator password. Change it with `feroxd set-password`, which replaces this line by a
# hashed_password line, or write another one here.
password = \"{password}\"

# HTTPS, with a certificate of the Certificates page (certs/NAME beside this file)...
# certificate = \"nas\"
# ...or with files made elsewhere (PEM: the certificate then its chain, and its private key):
# cert = \"/etc/letsencrypt/live/nas.example.org/fullchain.pem\"
# cert_key = \"/etc/letsencrypt/live/nas.example.org/privkey.pem\"
# https_bind = \"0.0.0.0:8443\"
# What plain HTTP (bind) does once HTTPS is served: \"serve\", \"redirect\" or \"off\".
# http = \"serve\"
# Reverse proxies (Cloudflare tunnel, nginx...) whose X-Forwarded-For gives the address of the client.
# trusted_proxies = [\"127.0.0.1\"]

# How long a login lasts.
# session = \"hours\"        # hours, never, or browser (until the browser is closed)
# session_hours = 8760     # with \"hours\": a year

# How many characters a password has: at least 1, at most 65535.
# password_min_length = 5
# password_max_length = 128
# How strong a password must be: \"weak\" (its length only), \"medium\" (8 characters, a letter and a digit) or
# \"high\" (12 characters, lower case, upper case, a digit and a symbol). An account can ask for more, or be exempt.
# password_level = \"weak\"

# Every account must set up an authenticator application: a one-time code is asked at each login of the interface.
# An account can be exempt (Users, Requirements).
# require_totp = false

# Protection against password guessing, per minute: wrong passwords from one address, and from everybody together
# (a botnet). Past the first, that address is paused; past the second, every login is paused.
# login_failures_per_address = 5

# Automatic updates of the packages (apt), about once a week, never the kernel. It only runs if this machine can.
# [updates]
# enabled = true
# interval_days = 7
# hour = 3                       # UTC
# command = [\"/usr/local/bin/my-update\"]   # replaces apt: the program, then its arguments

# Where Feroxd remembers when the last update ran.
# state_dir = \"/var/lib/feroxd\"

# The journal: where it is kept, and for how long.
# log_dir = \"/var/log/feroxd\"
# log_retention_days = 7
# log_max_megabytes = 20

# What is deleted from a share goes to its recycle bin (through Samba and the interface alike) and stays there this
# many days (0 = until it is emptied by hand). A share without a bin: recycle = false in shares.toml.
# recycle_days = 7

# Size in MiB of the blocks files are sent and received in by the web interface (1 to 64). A proxy that limits a
# request (Cloudflare: 100 MB) needs blocks under that limit.
# transfer_block_mib = 25
# A file that was sent is read again from the disk and checked before it takes its name. false: quicker, each block
# is still checked as it arrives.
# verify_uploads = true

# Being found on the network: multicast DNS (NAME.local and the services of the shares, for Mac, Linux and recent
# Windows) and WS-Discovery (the machine in the \"Network\" of Windows Explorer).
# mdns = true
# wsd = true

# FTP, for the shares that use it (services = [\"ftp\"]): encrypted with the certificate of HTTPS. The transfers use
# the ports of ftp_passive_ports. ftp_plain = true also lets in clients that do not encrypt: passwords and files then
# go in clear on the network.
# ftp_bind = \"0.0.0.0:21\"
# ftp_passive_ports = \"30000-30099\"
# ftp_plain = false

# The S3 service: the shares served by \"s3\" as buckets, for backup tools (aws, rclone, restic...). Off without an
# address. HTTP and, with a certificate, HTTPS answer on the same port.
# s3_bind = \"0.0.0.0:9000\"
# s3_region = \"us-east-1\"

# Keys and generated passwords come from the random generator of the system. With this, the latest values of public
# random beacons (drand, NIST) are mixed in: they only add to it, and need `curl` and internet.
# random_beacons = true

# Messages about what went wrong (a backup that failed, a disk that reports a problem) are sent to this address: an
# ntfy topic (https://ntfy.sh/MY-SECRET-TOPIC) or any web hook. Needs `curl`. Empty: nowhere.
# notify_url = \"\"
# notify_format = \"ntfy\"   # or \"json\"
# And by e-mail (smtps://, or smtp:// that turns to TLS). The password is only read from this file.
# notify_mail_server = \"smtps://mail.example.org:465\"
# notify_mail_from = \"nas@example.org\"
# notify_mail_to = [\"me@example.org\"]
# notify_mail_username = \"nas@example.org\"
# notify_mail_password = \"...\"
# Which events are sent: backup-failed, backup-ok, smart-warning, task-failed, update-failed, login-new-address, new-device, power.
# notify_events = [\"backup-failed\", \"smart-warning\", \"task-failed\", \"update-failed\", \"new-device\", \"power\"]

# The Devices page: the local network is looked at every few minutes, a few ports are tried on each device, and a
# device never seen before is told (journal, notifications).
# devices_scan = true
# devices_scan_minutes = 5
# devices_ports = \"22,53,80,139,443,445,554,631,1883,3389,5900,8006,8080,8123,8443,32400\"
# devices_alert_new = true


# The address the iSCSI targets are served on (port 3260): 0.0.0.0 is every address of the machine, 127.0.0.1 none of
# the network. iSCSI is not encrypted: give the address of a private network if there is one.
# iscsi_bind = \"0.0.0.0\"
"
    )
}

/// Creates the configuration file with a random first password when it does not exist yet. Returns that
/// password, or `None` if the file was already there.
///
/// # Errors
/// If the password cannot be generated or the file cannot be written.
pub fn create_if_missing(path: &Path) -> Result<Option<String>, ConfigError> {
    if path.exists() {
        return Ok(None);
    }
    let password = auth::generate_password().map_err(|e| ConfigError::Invalid(e.to_string()))?;
    crate::fsutil::write_private(path, &default_text(&password))
        .map_err(|e| ConfigError::Write(path.to_owned(), e))?;
    Ok(Some(password))
}

/// Puts `hashed_password` in the file, removes any clear `password` and makes sure `auth` asks for a password.
/// Comments and the other settings are kept as they are. A missing file is created.
///
/// # Errors
/// If the file cannot be read, is not valid TOML, or cannot be written.
pub fn store_hashed_password(path: &Path, hash: &str) -> Result<(), ConfigError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(ConfigError::Read(path.to_owned(), e)),
    };
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| ConfigError::Parse(e.to_string()))?;
    doc.remove("password");
    doc["hashed_password"] = value(hash);
    doc["auth"] = value("password");
    crate::fsutil::write_private(path, &doc.to_string())
        .map_err(|e| ConfigError::Write(path.to_owned(), e))
}

/// The settings the interface may change, and whether a change applies at once (on reload) or at the next start.
pub const EDITABLE: &[(&str, bool)] = &[
    ("bind", false),
    ("web", false),
    ("session", true),
    ("session_hours", true),
    ("password_min_length", true),
    ("password_max_length", true),
    ("password_level", true),
    ("require_totp", true),
    ("login_failures_per_address", false),
    ("login_failures_total", false),
    ("log_dir", false),
    ("log_retention_days", false),
    ("log_max_megabytes", false),
    ("recycle_days", false),
    ("transfer_block_mib", true),
    ("verify_uploads", true),
    ("mdns", true),
    ("random_beacons", false),
    ("notify_url", true),
    ("notify_format", true),
    ("notify_events", true),
    ("notify_mail_server", true),
    ("notify_mail_from", true),
    ("notify_mail_to", true),
    ("notify_mail_username", true),
    ("iscsi_bind", false),
    ("wsd", true),
    ("ftp_bind", true),
    ("ftp_passive_ports", true),
    ("ftp_plain", true),
    ("devices_scan", true),
    ("devices_scan_minutes", true),
    ("devices_ports", true),
    ("devices_alert_new", true),
    ("s3_bind", false),
    ("s3_region", false),
    // the certificate is replaced at once while HTTPS runs; starting or stopping HTTPS needs a restart
    ("certificate", true),
    ("https_bind", false),
    ("http", false),
    ("trusted_proxies", true),
    ("state_dir", false),
    ("updates.enabled", false),
    ("updates.interval_days", false),
    ("updates.hour", false),
    ("updates.command", false),
];

/// Settings that the interface never changes, even for somebody who may change the others: they decide what the
/// service runs as root (the command of the updates) or where it keeps and writes its files. They are changed in the
/// configuration file, by somebody who is on the machine. The password of the e-mails is a secret the interface neither
/// shows nor takes.
pub const FILE_ONLY: &[&str] = &["updates.command", "state_dir", "log_dir", "notify_mail_password"];

/// Writes settings into the file, keeping everything else (comments included). The result must be an acceptable
/// configuration, or nothing is written. `changes` maps a name of [`EDITABLE`] to its new value (JSON: a text, a
/// number, true/false, a list of texts).
///
/// # Errors
/// An unknown setting, a value of the wrong kind, a configuration the result would make unacceptable, or a file
/// that cannot be read or written.
pub fn store_settings(
    path: &Path,
    changes: &serde_json::Map<String, serde_json::Value>,
) -> Result<Config, ConfigError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(ConfigError::Read(path.to_owned(), e)),
    };
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| ConfigError::Parse(e.to_string()))?;
    for (key, json) in changes {
        if !EDITABLE.iter().any(|(k, _)| k == key) {
            return Err(invalid(&format!(
                "{key} cannot be changed from the interface"
            )));
        }
        let item = match json {
            serde_json::Value::Null => {
                // a setting taken away: its default
                match key.split_once('.') {
                    Some((table, name)) => {
                        if let Some(t) = doc.get_mut(table).and_then(toml_edit::Item::as_table_mut)
                        {
                            t.remove(name);
                        }
                    }
                    None => {
                        doc.remove(key);
                    }
                }
                continue;
            }
            serde_json::Value::Bool(b) => value(*b),
            serde_json::Value::String(t) => value(t.as_str()),
            serde_json::Value::Number(n) => match n.as_i64() {
                Some(i) => value(i),
                None => return Err(invalid(&format!("{key}: a whole number is expected"))),
            },
            serde_json::Value::Array(list) => {
                let mut array = toml_edit::Array::new();
                for v in list {
                    match v.as_str() {
                        Some(t) => array.push(t),
                        None => {
                            return Err(invalid(&format!("{key}: a list of texts is expected")));
                        }
                    }
                }
                value(array)
            }
            _ => {
                return Err(invalid(&format!(
                    "{key}: this kind of value is not accepted"
                )));
            }
        };
        match key.split_once('.') {
            Some((table, name)) => {
                let t = doc
                    .entry(table)
                    .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()))
                    .as_table_mut()
                    .ok_or_else(|| invalid(&format!("{table} is not a table in the file")))?;
                set_keeping(t, name, item);
            }
            None => set_keeping(doc.as_table_mut(), key, item),
        }
    }
    let out = doc.to_string();
    let config = Config::from_toml(&out)?;
    crate::fsutil::write_private(path, &out).map_err(|e| ConfigError::Write(path.to_owned(), e))?;
    Ok(config)
}

/// Sets a value in a table, keeping the comment written after it.
fn set_keeping(table: &mut toml_edit::Table, key: &str, item: toml_edit::Item) {
    // the comments before the line belong to the key, the one after it to the value: both stay
    if let (Some(old), Some(new)) = (
        table.get_mut(key).and_then(toml_edit::Item::as_value_mut),
        item.as_value(),
    ) {
        let decor = old.decor().clone();
        *old = new.clone();
        *old.decor_mut() = decor;
        return;
    }
    table.insert(key, item);
}

/// Turns the administrator of the file off (`admin_enabled = false`), keeping the rest of the file and its comments.
///
/// # Errors
/// If the file cannot be read, understood or written.
pub fn store_admin_disabled(path: &Path) -> Result<(), ConfigError> {
    let text = std::fs::read_to_string(path).map_err(|e| ConfigError::Read(path.to_owned(), e))?;
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| ConfigError::Parse(e.to_string()))?;
    doc["admin_enabled"] = value(false);
    if let Some(item) = doc
        .get_mut("admin_enabled")
        .and_then(toml_edit::Item::as_value_mut)
    {
        item.decor_mut().set_suffix(
            "   # turned off from the interface: set it to true (or remove the line) to log in as admin again",
        );
    }
    crate::fsutil::write_private(path, &doc.to_string())
        .map_err(|e| ConfigError::Write(path.to_owned(), e))
}

/// Turns the administrator of the file back on (`admin_enabled = true`), keeping the rest of the file.
///
/// # Errors
/// If the file cannot be read, understood or written.
pub fn store_admin_enabled(path: &Path) -> Result<(), ConfigError> {
    let text = std::fs::read_to_string(path).map_err(|e| ConfigError::Read(path.to_owned(), e))?;
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| ConfigError::Parse(e.to_string()))?;
    doc.remove("admin_enabled");
    crate::fsutil::write_private(path, &doc.to_string())
        .map_err(|e| ConfigError::Write(path.to_owned(), e))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_written_into_the_file_and_checked_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "# mine\nbind = \"0.0.0.0:8080\" # the port\npassword = \"long enough\"\n",
        )
        .unwrap();
        let change = |json: serde_json::Value| store_settings(&path, json.as_object().unwrap());
        let c = change(serde_json::json!({ "bind": "0.0.0.0:9090", "password_min_length": 8, "updates.hour": 4, "updates.command": ["/bin/up", "-q"] })).unwrap();
        assert_eq!(c.bind, "0.0.0.0:9090");
        assert_eq!(c.updates.hour, 4);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("# mine") && text.contains("# the port") && text.contains("[updates]"),
            "{text}"
        );
        // refused, and nothing written
        assert!(change(serde_json::json!({ "updates.hour": 30 })).is_err());
        assert!(
            change(serde_json::json!({ "password_min_length": 20 })).is_err(),
            "longer than the password of the file"
        );
        assert!(
            change(serde_json::json!({ "password": "x" })).is_err(),
            "not from the interface"
        );
        assert!(change(serde_json::json!({ "bind": 3 })).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn the_administrator_can_be_turned_off_and_back_on_by_hand() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "# mine\nbind = \"0.0.0.0:8080\"\npassword = \"long enough\"\n",
        )
        .unwrap();
        assert!(Config::load(&path).unwrap().admin_enabled);
        store_admin_disabled(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("# mine") && text.contains("admin_enabled = false"),
            "{text}"
        );
        assert!(!Config::load(&path).unwrap().admin_enabled);
        std::fs::write(
            &path,
            text.replace("admin_enabled = false", "admin_enabled = true"),
        )
        .unwrap();
        assert!(Config::load(&path).unwrap().admin_enabled);
    }

    #[test]
    fn an_empty_file_gives_the_defaults() {
        assert_eq!(Config::from_toml("").unwrap(), Config::default());
    }

    #[test]
    fn settings_override_the_defaults() {
        let c = Config::from_toml(
            "bind = \"127.0.0.1:9000\"\nlog_retention_days = 3\nsession_hours = 1\nauth = \"none\"\n",
        )
        .unwrap();
        assert_eq!(c.bind_addr().unwrap().port(), 9000);
        assert_eq!(c.log_retention_days, 3);
        assert_eq!(c.log_max_megabytes, 20);
        assert_eq!(c.auth, AuthMethod::None);
    }

    #[test]
    fn unknown_settings_are_refused_instead_of_ignored() {
        assert!(Config::from_toml("lissten = \"0.0.0.0:80\"\n").is_err());
        assert!(Config::from_toml("listen = \"0.0.0.0:80\"\n").is_err());
        assert!(Config::from_toml("data_dir = \"/var/lib/feroxd\"\n").is_err());
        assert!(Config::from_toml("auth = \"token\"\n").is_err());
    }

    #[test]
    fn wrong_types_and_impossible_values_are_refused() {
        assert!(Config::from_toml("session_hours = \"long\"\n").is_err());
        assert!(Config::from_toml("session_hours = 0\n").is_err());
        assert!(Config::from_toml("bind = \"somewhere\"\n").is_err());
        assert!(Config::from_toml("log_dir = \"relative/path\"\n").is_err());
        assert!(Config::from_toml("log_retention_days = 99999\n").is_err());
        assert!(Config::from_toml("this is not toml").is_err());
    }

    #[test]
    fn the_password_settings_are_checked() {
        assert!(Config::from_toml("password = \"tiny\"\n").is_err());
        assert!(Config::from_toml("hashed_password = \"plain text\"\n").is_err());
        assert!(
            Config::from_toml("password = \"a long password\"\nhashed_password = \"x\"\n").is_err()
        );
        let hash = auth::hash_password("a long password").unwrap();
        assert!(Config::from_toml(&format!("hashed_password = \"{hash}\"\n")).is_ok());
        assert!(Config::from_toml("password = \"a long password\"\n").is_ok());
    }

    #[test]
    fn the_length_of_passwords_and_the_login_limits_are_settings() {
        let c = Config::from_toml("").unwrap();
        assert_eq!((c.password_min_length, c.password_max_length), (5, 128));
        assert_eq!(
            (c.login_failures_per_address, c.login_failures_total),
            (5, 50)
        );
        let c = Config::from_toml(
            "password_min_length = 1
password_max_length = 65535
login_failures_per_address = 3
login_failures_total = 200
",
        )
        .unwrap();
        assert_eq!(c.password_policy().min, 1);
        assert_eq!(c.password_policy().max, u16::MAX);
        assert!(
            Config::from_toml(
                "password_min_length = 0
"
            )
            .is_err()
        );
        assert!(
            Config::from_toml(
                "password_min_length = 10
password_max_length = 9
"
            )
            .is_err()
        );
        assert!(
            Config::from_toml(
                "password_max_length = 65536
"
            )
            .is_err(),
            "more than a u16"
        );
        assert!(
            Config::from_toml(
                "password_min_length = -1
"
            )
            .is_err()
        );
        assert!(
            Config::from_toml(
                "login_failures_per_address = 0
"
            )
            .is_err()
        );
        assert!(
            Config::from_toml(
                "login_failures_total = 0
"
            )
            .is_err()
        );
        // the password of the file follows the rule too
        assert!(
            Config::from_toml(
                "password_min_length = 12
password = \"short one\"
"
            )
            .is_err()
        );
        assert!(
            Config::from_toml(
                "password_max_length = 8
password = \"much too long\"
"
            )
            .is_err()
        );
    }

    #[test]
    fn the_settings_of_ftp_are_encrypted_by_default_and_checked() {
        let c = Config::from_toml("").unwrap();
        assert!(!c.ftp_plain);
        assert_eq!(c.ftp_addr().unwrap().port(), 21);
        assert_eq!(c.ftp_ports().unwrap(), (30000, 30099));
        let c = Config::from_toml("ftp_passive_ports = \"40000 - 40000\"\n").unwrap();
        assert_eq!(c.ftp_ports().unwrap(), (40000, 40000));
        for bad in [
            "ftp_bind = \"21\"",
            "ftp_bind = \"0.0.0.0:0\"",
            "ftp_passive_ports = \"\"",
            "ftp_passive_ports = \"30000\"",
            "ftp_passive_ports = \"80-90\"",
            "ftp_passive_ports = \"30010-30000\"",
            "ftp_passive_ports = \"30000-70000\"",
            "ftp_plain = \"yes\"",
        ] {
            assert!(Config::from_toml(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_certificate_needs_its_key_and_absolute_paths() {
        assert!(Config::from_toml("cert = \"/etc/feroxd/cert.pem\"\n").is_err());
        assert!(Config::from_toml("cert_key = \"/etc/feroxd/key.pem\"\n").is_err());
        assert!(Config::from_toml("cert = \"c.pem\"\ncert_key = \"k.pem\"\n").is_err());
        let c = Config::from_toml("cert = \"/c.pem\"\ncert_key = \"/k.pem\"\n").unwrap();
        assert!(c.wants_https());
        assert_eq!(c.own_files().len(), 2);
        assert!(!Config::default().wants_https());
    }

    #[test]
    fn the_credentials_follow_the_authentication_method() {
        let none = Config::from_toml("auth = \"none\"\n").unwrap();
        assert!(matches!(none.credentials().unwrap(), Credentials::Open));
        // no password at all is an error, not a silent open door
        assert!(Config::default().credentials().is_err());
        let clear = Config::from_toml("password = \"a long password\"\n").unwrap();
        match clear.credentials().unwrap() {
            Credentials::Password(hash) => assert!(auth::verify_password(&hash, "a long password")),
            Credentials::Open => panic!("a password was set"),
        }
        let hash = auth::hash_password("another password").unwrap();
        let hashed = Config::from_toml(&format!("hashed_password = \"{hash}\"\n")).unwrap();
        match hashed.credentials().unwrap() {
            Credentials::Password(h) => assert_eq!(h, hash),
            Credentials::Open => panic!("a password was set"),
        }
    }

    #[test]
    fn a_password_is_never_printed() {
        let c = Config::from_toml("password = \"a long password\"\nnotify_mail_password = \"mail secret\"\n").unwrap();
        assert!(!format!("{c:?}").contains("a long password"));
        assert!(!format!("{c:?}").contains("mail secret"));
        let shown = serde_json::to_string(&c.settings(Path::new("/c"))).unwrap();
        assert!(!shown.contains("mail secret") && shown.contains("\"notify_mail_password_set\":true"), "{shown}");
        assert_eq!(c.notify().mail.password, "mail secret");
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

    #[test]
    fn the_first_start_writes_a_valid_file_with_a_password_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("etc").join("config.toml");
        let password = create_if_missing(&path).unwrap().unwrap();
        let config = Config::load(&path).unwrap();
        assert_eq!(config.password.as_ref().unwrap().expose(), password);
        assert!(config.credentials().is_ok());
        assert_eq!(create_if_missing(&path).unwrap(), None, "kept as it is");
        assert_eq!(
            Config::load(&path).unwrap().password.unwrap().expose(),
            password
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn setting_a_password_replaces_the_clear_one_and_keeps_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "# my notes\nbind = \"127.0.0.1:9000\"\nauth = \"none\"\npassword = \"a long password\"\n",
        )
        .unwrap();
        let hash = auth::hash_password("a new password").unwrap();
        store_hashed_password(&path, &hash).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# my notes"), "{text}");
        assert!(!text.contains("a long password"), "{text}");
        let config = Config::from_toml(&text).unwrap();
        assert_eq!(config.bind, "127.0.0.1:9000");
        assert_eq!(config.auth, AuthMethod::Password);
        assert_eq!(config.hashed_password.as_deref(), Some(hash.as_str()));
        assert!(config.password.is_none());
        assert!(!dir.path().join("config.tmp").exists());
    }

    #[test]
    fn setting_a_password_creates_a_missing_file_and_refuses_a_broken_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new.toml");
        let hash = auth::hash_password("a new password").unwrap();
        store_hashed_password(&path, &hash).unwrap();
        assert!(Config::load(&path).unwrap().credentials().is_ok());
        let broken = dir.path().join("broken.toml");
        std::fs::write(&broken, "this is not toml").unwrap();
        assert!(store_hashed_password(&broken, &hash).is_err());
        assert_eq!(
            std::fs::read_to_string(&broken).unwrap(),
            "this is not toml",
            "a broken file is left alone"
        );
    }
}
