//! The HTTP API: login, and read-only views of the machine for the interface.
//!
//! Everything except `/api/health` and `/api/login` needs a valid session cookie. Answers are JSON.
//! What cannot be read is reported in a `warnings` list instead of being invented.

use crate::accounts::{Accounts, Overview};
use crate::auth::{self, Credentials, LoginLimiter, Sessions, verify_password};
use crate::config::{self, Settings};
use crate::machine::{PlaceError, Summary, authorize_share_directory, collect_summary};
use crate::permissions;
use crate::samba::{ErrorKind as SambaErrorKind, Samba, SambaError, SambaStatus, Share};
use crate::webusers::{ADMIN, WebUsers};
use axum::Json;
use axum::Router;
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::map_response;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use feroxd_core::journal::Journal;
use feroxd_core::tasks::{TaskRegistry, TaskState};
use feroxd_sys::exec::Runner;
use feroxd_sys::guard::Anchor;
use feroxd_sys::source::Source;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

/// Name of the session cookie.
pub const SESSION_COOKIE: &str = "feroxd_session";
const MAX_JOURNAL_ROWS: usize = 500;

/// Everything the handlers share.
pub struct AppState {
    /// Journal of everything that happens.
    pub journal: Journal,
    /// Tasks started from the interface.
    pub tasks: TaskRegistry,
    /// What is being pasted now (share and path), so that it is not written twice at once.
    pub(crate) pasting: Mutex<std::collections::HashSet<String>>,
    /// Wrong one-time codes per account.
    pub(crate) wrong_codes: signin::WrongCodes,
    /// Logged-in browsers.
    pub sessions: Sessions,
    /// Limit on password guessing.
    pub limiter: LoginLimiter,
    /// How many characters a password has (it can change on reload).
    policy: RwLock<auth::PasswordPolicy>,
    /// Every account must use a one-time code at login (it can change on reload).
    require_totp: RwLock<bool>,
    /// How logins are checked (the password can be changed while running).
    credentials: RwLock<Credentials>,
    /// The account `admin` of the configuration file can log in.
    admin_enabled: RwLock<bool>,
    /// What the configuration says, and where the file is.
    pub settings: Settings,
    config_path: PathBuf,
    /// The users of the interface and their permissions.
    pub webusers: WebUsers,
    /// The shares (`shares.toml`).
    pub shares: crate::shares::ShareFile,
    /// The history of the processor and the memory.
    pub metrics: crate::metrics::Metrics,
    /// The automatic updates: what the configuration says, and where the record is kept.
    pub updates: crate::config::UpdatesConfig,
    /// Where messages are sent, and which (it can change on reload).
    notify: RwLock<crate::notify::Settings>,
    pub iscsi_bind: std::net::IpAddr,
    pub state_dir: PathBuf,
    /// The devices of the local network.
    pub devices: crate::devices::Registry,
    /// The list of file systems to mount, and the folder where the volumes of Feroxd are mounted.
    pub fstab: PathBuf,
    pub volumes_dir: PathBuf,
    /// How long to wait for the kernel to show what a disk tool just made.
    pub storage_settle: Duration,
    /// Where machine state is read from.
    pub source: Arc<dyn Source + Send + Sync>,
    /// Runs the programs of the system (Samba...).
    pub runner: Arc<dyn Runner>,
    /// The Samba configuration files: the main one, and the one of the shares Feroxd manages.
    pub samba_files: (PathBuf, PathBuf),
    /// The Linux lists of users and groups.
    pub account_files: (PathBuf, PathBuf),
    /// The folder of the configuration of Network UPS Tools, and the last state of the UPS.
    pub nut_dir: PathBuf,
    pub ups: crate::ups::Monitor,
    /// The files of the SNMP agent, and those of the clock.
    pub snmp_files: crate::snmp::Files,
    pub time_files: crate::timesync::Files,
    /// When the daemon started.
    pub started: Instant,
    /// The places that must never be altered: the running system and Feroxd's own files.
    pub anchors: Vec<Anchor>,
    last_warnings: Mutex<Vec<String>>,
}

/// The shared state.
pub type Shared = Arc<AppState>;

impl AppState {
    /// The configuration file.
    #[must_use]
    pub fn config_path(&self) -> &std::path::Path {
        &self.config_path
    }

    /// How logins are checked now.
    #[must_use]
    pub fn credentials(&self) -> Credentials {
        self.credentials
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The login of the administrator, from the configuration read again.
    fn reload_credentials(&self, config: &crate::config::Config, said: &mut Vec<String>) {
        match config.credentials() {
            Ok(c) => {
                self.set_admin_enabled(config.admin_enabled);
                self.set_policy(config.password_policy());
                self.set_require_totp(config.require_totp);
                if !config.admin_enabled {
                    self.sessions.revoke_user(ADMIN);
                }
                *self
                    .credentials
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = c;
            }
            Err(e) => said.push(format!("{}: {e}", self.config_path.display())),
        }
    }

    /// Reads the files again, as `feroxd reload` (or `SIGHUP`) asks: the login of the administrator, the certificate, the users of the
    /// interface, the shares (and what Samba serves). A file that is not acceptable is said and the memory keeps the
    /// last good one. Some settings (the address, the folders, the limits) take a restart: they are said too.
    pub fn reload(&self) -> Vec<String> {
        let mut said = Vec::new();
        match crate::config::Config::load(&self.config_path) {
            Ok(config) => {
                crate::limits::set_proxies(config.proxies());
                self.set_notify(config.notify());
                // a certificate changed or renewed: served from the next connection (starting HTTPS needs a restart)
                if let Some((cert, key)) = config.cert_files(&self.config_path)
                    && let Err(e) = crate::tls::load_into_slot(&cert, &key)
                {
                    said.push(format!(
                        "the certificate cannot be used: {e} (the one in force is kept)"
                    ));
                }
                self.reload_credentials(&config, &mut said);
                // an account may have changed from the command line
                crate::webdav::remembered().forget_all();
                self.sessions
                    .configure(config.session, config.session_hours);
            }
            Err(e) => said.push(format!(
                "{}: {e} (the settings in force are kept)",
                self.config_path.display()
            )),
        }
        if let Err(e) = self.webusers.reload() {
            said.push(format!("{e} (the users in force are kept)"));
        }
        match self.shares.reload() {
            Ok(_) => {
                let samba = Samba::new(
                    self.runner.as_ref(),
                    self.samba_files.0.clone(),
                    self.samba_files.1.clone(),
                );
                let check = |path: &str| {
                    authorize_share_directory(self.source.as_ref(), &self.anchors, path)
                        .map(|a| a.path().to_owned())
                        .map_err(|e| e.to_string())
                };
                match crate::shares::Manager::new(&self.shares, &samba, &check).apply_file(false) {
                    Ok(outcome) => said.extend(outcome.warnings),
                    Err(e) => said.push(format!("the shares could not be applied: {e}")),
                }
            }
            Err(e) => said.push(format!("{e} (the shares in force are kept)")),
        }
        for line in &said {
            self.journal.warn("reload", line);
        }
        self.journal
            .info("reload", "the configuration files were read again");
        said
    }

    /// How many characters a password has now.
    #[must_use]
    pub fn policy(&self) -> auth::PasswordPolicy {
        *self
            .policy
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The policy of one account: the global one, as what the account asks of its password changes it.
    #[must_use]
    pub fn policy_for(&self, user: &str) -> auth::PasswordPolicy {
        let rule = self
            .webusers
            .get(user)
            .ok()
            .flatten()
            .and_then(|r| r.password_level);
        self.policy().for_account(rule)
    }

    /// Sets the length of passwords.
    pub fn set_policy(&self, policy: auth::PasswordPolicy) {
        *self
            .policy
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = policy;
    }

    /// Where messages are sent, and which.
    #[must_use]
    pub fn notify(&self) -> crate::notify::Settings {
        self.notify
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Sets where messages are sent, and which.
    pub fn set_notify(&self, settings: crate::notify::Settings) {
        *self
            .notify
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = settings;
    }

    /// Can the account `admin` of the configuration file log in?
    #[must_use]
    pub fn admin_enabled(&self) -> bool {
        *self
            .admin_enabled
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Replaces how the administrator logs in (the password was changed).
    pub fn set_credentials(&self, credentials: Credentials) {
        *self
            .credentials
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = credentials;
    }

    /// Asks every account for a one-time code, or not.
    pub fn set_require_totp(&self, on: bool) {
        *self
            .require_totp
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = on;
    }

    /// Is the one-time code required of everybody?
    #[must_use]
    pub fn totp_global(&self) -> bool {
        *self
            .require_totp
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Does this account have to use a one-time code? What the account is asked, else what everybody is.
    #[must_use]
    pub fn totp_required_for(&self, user: &str) -> bool {
        let global = *self
            .require_totp
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match self.webusers.get(user).ok().flatten().and_then(|r| r.totp) {
            Some(crate::webusers::TotpRule::Required) => user != ADMIN || global,
            Some(crate::webusers::TotpRule::Exempt) => false,
            None => global,
        }
    }

    /// Has the account set up its authenticator?
    #[must_use]
    pub fn totp_enabled_for(&self, user: &str) -> bool {
        self.webusers
            .get(user)
            .ok()
            .flatten()
            .is_some_and(|r| r.has_totp())
    }

    /// Is this an account that may use its keys: in the list of the users, or the administrator while it can log in?
    #[must_use]
    pub fn is_account(&self, user: &str) -> bool {
        if user == ADMIN {
            self.admin_enabled()
        } else {
            self.webusers.get(user).ok().flatten().is_some()
        }
    }

    /// Must this account set up its authenticator before doing anything else?
    #[must_use]
    pub fn must_enroll(&self, user: &str) -> bool {
        self.credentials() != Credentials::Open
            && self.totp_required_for(user)
            && !self.totp_enabled_for(user)
    }

    /// Lets the account `admin` log in or not (from the configuration file).
    pub fn set_admin_enabled(&self, enabled: bool) {
        *self
            .admin_enabled
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = enabled;
    }

    /// What a user may do: everything for the administrator, what the file of the users says for the others.
    #[must_use]
    pub fn permissions_of(&self, user: &str) -> Vec<String> {
        if user == ADMIN {
            return vec![permissions::ALL.to_owned()];
        }
        self.webusers
            .get(user)
            .ok()
            .flatten()
            .map(|r| r.permissions)
            .unwrap_or_default()
    }

    /// Builds the shared state.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        journal: Journal,
        credentials: Credentials,
        settings: Settings,
        config_path: PathBuf,
        source: Arc<dyn Source + Send + Sync>,
        runner: Arc<dyn Runner>,
        session_ttl: Duration,
        anchors: Vec<Anchor>,
    ) -> Shared {
        Arc::new(Self {
            tasks: TaskRegistry::new(journal.clone()),
            pasting: Mutex::default(),
            wrong_codes: Mutex::default(),
            journal,
            sessions: Sessions::new(session_ttl),
            limiter: LoginLimiter::new(auth::DEFAULT_FAILURES_PER_ADDRESS, Duration::from_secs(60)),
            policy: RwLock::new(auth::PasswordPolicy::default()),
            require_totp: RwLock::new(false),
            credentials: RwLock::new(credentials),
            admin_enabled: RwLock::new(true),
            settings,
            webusers: WebUsers::new(WebUsers::beside(&config_path)),
            shares: crate::shares::ShareFile::new(crate::shares::ShareFile::beside(&config_path)),
            metrics: crate::metrics::Metrics::new(),
            updates: crate::config::UpdatesConfig::default(),
            notify: RwLock::new(crate::notify::Settings::default()),
            iscsi_bind: std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            state_dir: PathBuf::from("/var/lib/feroxd"),
            devices: crate::devices::Registry::default(),
            fstab: PathBuf::from(crate::storage::FSTAB),
            volumes_dir: PathBuf::from(crate::storage::VOLUMES_DIR),
            storage_settle: Duration::from_secs(10),
            config_path,
            source,
            runner,
            samba_files: (
                PathBuf::from(crate::samba::DEFAULT_MAIN_CONFIG),
                PathBuf::from(crate::samba::DEFAULT_INCLUDE),
            ),
            account_files: (
                PathBuf::from(crate::accounts::DEFAULT_PASSWD),
                PathBuf::from(crate::accounts::DEFAULT_GROUP),
            ),
            nut_dir: crate::ups::standard_dir(),
            ups: crate::ups::Monitor::default(),
            snmp_files: crate::snmp::Files::standard(),
            time_files: crate::timesync::Files::standard(),
            started: Instant::now(),
            anchors,
            last_warnings: Mutex::new(Vec::new()),
        })
    }
}

/// Makes again the certificates made here that end within a month, and serves the new one when it is the one of
/// HTTPS (once an hour).
pub fn renew_certificates(state: &AppState) {
    let store = crate::certs::Store::new(crate::certs::dir_beside(&state.config_path));
    let now = feroxd_core::time::now();
    for name in store.due(now) {
        match store.renew(&name, now) {
            Ok(_) => state
                .journal
                .info("certificates", &format!("{name} renewed")),
            Err(e) => state
                .journal
                .warn("certificates", &format!("{name} could not be renewed: {e}")),
        }
    }
    if let Ok(config) = crate::config::Config::load(&state.config_path)
        && let Some((cert, key)) = config.cert_files(&state.config_path)
        && let Err(e) = crate::tls::load_into_slot(&cert, &key)
    {
        state
            .journal
            .warn("certificates", &format!("the certificate of HTTPS: {e}"));
    }
}

/// Asks Samba once what it is and serves, right after the start: the first page that needs it does not wait for it
/// (seconds on a small processor).
pub fn warm_up(state: &AppState) {
    // the temperature of the disks comes from the kernel when this module is there
    if state.runner.is_real() && !std::path::Path::new("/sys/module/drivetemp").exists() {
        let _ = state
            .runner
            .run("modprobe", &["drivetemp"], Duration::from_secs(10));
    }
    let samba = samba_of(state);
    let _ = samba.status();
    let _ = samba.foreign_shares();
    let _ = samba.has_recycle_module();
}

/// The router with all routes.
pub fn router(state: Shared) -> Router {
    // what a request may weigh: enough for the longest password a configuration can allow
    let limit = usize::try_from(
        auth::PasswordPolicy {
            min: 1,
            max: u16::MAX,
            ..auth::PasswordPolicy::default()
        }
        .request_bytes(),
    )
    .unwrap_or(4096);
    Router::new()
        .route("/api/health", get(health))
        .route(
            "/api/login",
            post(login).layer(DefaultBodyLimit::max(limit)),
        )
        .route("/api/logout", post(logout))
        .route("/api/me", get(me))
        .route(
            "/api/me/password",
            post(change_own_password).layer(DefaultBodyLimit::max(limit)),
        )
        .route("/api/permissions", get(permission_catalog))
        .route(
            "/api/me/home",
            get(home_get)
                .put(home_put)
                .layer(DefaultBodyLimit::max(limit)),
        )
        .route(
            "/api/me/explorer",
            get(explorer_get)
                .put(explorer_put)
                .layer(DefaultBodyLimit::max(limit)),
        )
        .route("/api/summary", get(summary))
        .route("/api/journal", get(journal_entries))
        .route("/api/journal/info", get(journal_info))
        .route("/api/journal/export", get(journal_export))
        .route("/api/metrics", get(metrics))
        .route(
            "/api/disks/{name}/partition",
            post(disk_partition).layer(DefaultBodyLimit::max(limit)),
        )
        .route(
            "/api/devices/{name}/format",
            post(device_format).layer(DefaultBodyLimit::max(limit)),
        )
        .route(
            "/api/raid",
            post(raid_create).layer(DefaultBodyLimit::max(limit)),
        )
        .route(
            "/api/raid/{name}/add",
            post(raid_add).layer(DefaultBodyLimit::max(limit)),
        )
        .route("/api/raid/{name}/stop", post(raid_stop))
        .route(
            "/api/raid/{name}/dissolve",
            post(raid_dissolve).layer(DefaultBodyLimit::max(limit)),
        )
        .route("/api/disks/{name}/smart", get(disk_smart))
        .route("/api/disks/{name}/smart/test", post(disk_smart_test))
        .route(
            "/api/disks/{name}/partitions",
            post(partition_add).layer(DefaultBodyLimit::max(limit)),
        )
        .route(
            "/api/storage/{name}/resize",
            post(storage_resize).layer(DefaultBodyLimit::max(limit)),
        )
        .route(
            "/api/partitions/{name}/delete",
            post(partition_delete).layer(DefaultBodyLimit::max(limit)),
        )
        .route(
            "/api/volumes",
            get(volumes_list)
                .post(volume_create)
                .layer(DefaultBodyLimit::max(limit)),
        )
        .route("/api/volumes/{name}", delete(volume_remove))
        .route("/api/volumes/{name}/mount", post(volume_mount))
        .route("/api/devices/{name}/usage", get(device_usage))
        .route("/api/devices/{name}/unmount", post(device_unmount))
        .route("/api/updates", get(updates_status))
        .route("/api/updates/run", post(updates_run))
        .route("/api/notify/test", post(notify_test))
        .route("/api/power", get(power_abilities).post(power_do))
        .route("/api/restart", post(restart_service))
        .route("/api/services", get(services_list))
        .route(
            "/api/names",
            get(names_list)
                .put(names_set)
                .layer(DefaultBodyLimit::max(limit)),
        )
        .route("/api/me/shares", get(my_shares))
        .route("/api/services/{id}/{action}", post(service_act))
        .route("/api/tasks", get(tasks))
        .route("/api/operations", get(operations_list))
        .route("/api/operations/cancel", post(operations_cancel))
        .route("/api/me/tasks", get(my_tasks))
        .route("/api/me/tasks/{id}", get(my_task))
        .route("/api/me/tasks/{id}/cancel", post(my_task_cancel))
        .route(
            "/api/settings",
            get(settings)
                .put(settings_change)
                .layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route("/api/settings/backup", get(configuration_copy))
        .route("/api/settings/restore", post(configuration_restore).layer(DefaultBodyLimit::max(crate::configbackup::MAX_SIZE)))
        .route("/api/samba", get(samba_overview))
        .route("/api/samba/enable", post(samba_enable))
        .route("/api/samba/settings", put(samba_settings))
        .route("/api/certs", get(certs_list))
        .route("/api/certs/authority", post(cert_authority))
        .route("/api/certs/certificate", post(cert_create))
        .route(
            "/api/certs/import",
            post(cert_import).layer(DefaultBodyLimit::max(256 * 1024)),
        )
        .route("/api/certs/use", put(cert_use))
        .route("/api/certs/{name}", delete(cert_remove))
        .route("/api/certs/{name}/renew", post(cert_renew))
        .route("/api/certs/{name}/download", get(cert_download))
        .route("/api/sftp", get(sftp_overview))
        .route("/api/sftp/settings", put(sftp_settings))
        .route("/api/rsync", get(rsync_overview))
        .route("/api/rsync/settings", put(rsync_settings))
        .route(
            "/api/me/ssh-keys",
            get(own_keys)
                .put(set_own_keys)
                .layer(DefaultBodyLimit::max(64 * 1024)),
        )
        .route(
            "/api/users/{name}/ssh-keys",
            get(user_keys)
                .put(set_user_keys)
                .layer(DefaultBodyLimit::max(64 * 1024)),
        )
        .route("/api/shares/{name}/prepare", post(share_prepare))
        .route(
            "/api/shares/{name}/enabled",
            post(share_enabled).layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/api/admin",
            delete(admin_remove).layer(DefaultBodyLimit::max(limit)),
        )
        .route(
            "/api/shares",
            post(share_add).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/api/shares/{name}",
            delete(share_remove)
                .put(share_update)
                .layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route("/api/accounts", get(accounts_overview))
        .route(
            "/api/users",
            post(user_add).layer(DefaultBodyLimit::max(limit)),
        )
        .route("/api/users/{name}", delete(user_remove))
        .route(
            "/api/others/{name}/access",
            post(other_grant)
                .delete(other_revoke)
                .layer(DefaultBodyLimit::max(limit)),
        )
        .route(
            "/api/users/{name}/permissions",
            put(user_permissions).layer(DefaultBodyLimit::max(limit)),
        )
        .route(
            "/api/users/{name}/requirements",
            put(user_requirements).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/users/{name}/password",
            post(user_password).layer(DefaultBodyLimit::max(limit)),
        )
        .route("/api/groups", post(group_add))
        .route("/api/groups/{name}", delete(group_remove))
        .route(
            "/api/groups/{name}/members/{user}",
            put(member_add).delete(member_remove),
        )
        .merge(files::routes())
        .merge(versions::routes())
        .merge(signin::routes())
        .merge(recovery::routes())
        .merge(keys::routes())
        .merge(backups::routes())
        .merge(schedule::routes())
        .merge(firewall::routes())
        .merge(wireguard::routes())
        .merge(ups::routes())
        .merge(snmp::routes())
        .merge(time::routes())
        .merge(wol::routes())
        .merge(iscsi::routes())
        .merge(linkshare::routes())
        .merge(terminal::routes())
        .merge(devices::routes())
        .fallback(crate::ui::serve)
        .layer(map_response(security_headers))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            keep_session,
        ))
        .layer(axum::middleware::from_fn(same_site_only))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            webdav_first,
        ))
        .with_state(state)
}

/// `/dav/…` is WebDAV, with its own methods (PROPFIND, MKCOL, LOCK…) and its own login: it is answered before the
/// routes of the interface.
async fn webdav_first(
    State(state): State<Shared>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let path = request.uri().path();
    if path == crate::webdav::PREFIX || path.starts_with(&format!("{}/", crate::webdav::PREFIX)) {
        let mut response = webdav(state, request, None).await;
        // what a share holds is shown as an inert document on the origin of the interface: a page that a share
        // holds cannot run a script there, whoever opens it
        let h = response.headers_mut();
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("sandbox; default-src 'none'"),
        );
        h.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return response;
    }
    next.run(request).await
}

/// What serves a share that has a port of its own for WebDAV: that port shows this share and nothing else.
pub fn webdav_router(state: Shared, share: String) -> Router {
    Router::new()
        .fallback(move |request: axum::extract::Request| {
            let (state, share) = (state.clone(), share.clone());
            async move { webdav(state, request, Some(&share)).await }
        })
        .layer(map_response(security_headers))
}

/// The answer that asks a WebDAV client for a name and a password.
fn webdav_challenge() -> Response {
    let mut r = StatusCode::UNAUTHORIZED.into_response();
    r.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Basic realm=\"Feroxd\", charset=\"UTF-8\""),
    );
    r
}

/// WebDAV: `only` is the share of a port of its own (its content is the root), `None` is `/dav/` of the interface (the
/// shares that have no port of their own).
async fn webdav(state: Shared, request: axum::extract::Request, only: Option<&str>) -> Response {
    let wanted = |def: &crate::shares::ShareDef| match only {
        Some(name) => def.name == name && def.own_webdav_port().is_some(),
        None => def.served_by("webdav") && def.own_webdav_port().is_none(),
    };
    // nothing is served (not even a login) while no share uses WebDAV
    let served = state.shares.all().unwrap_or_default().iter().any(&wanted);
    if !served {
        return StatusCode::NOT_FOUND.into_response();
    }
    let peer = request
        .extensions()
        .get::<ConnectInfo<crate::limits::Peer>>()
        .map_or(IpAddr::V4(Ipv4Addr::LOCALHOST), |c| c.0.0);
    let ip = crate::limits::client_of(
        peer,
        request
            .headers()
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok()),
    );
    let Some((name, password)) = crate::webdav::basic(
        request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok()),
    ) else {
        return webdav_challenge();
    };
    match service_login(&state, ip, &name, &password).await {
        ServiceLogin::Right { .. } => {}
        ServiceLogin::Wrong => return webdav_challenge(),
        ServiceLogin::Paused => return StatusCode::TOO_MANY_REQUESTS.into_response(),
        ServiceLogin::Busy => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
    let places: Vec<crate::webdav::Place> = shares_of_user(&state, &name)
        .into_iter()
        .filter(|(def, _)| wanted(def))
        .map(|(def, right)| crate::webdav::Place { def, right })
        .collect();
    let uid = std::fs::read_to_string(&state.account_files.0)
        .ok()
        .and_then(|t| crate::files::uid_of(&t, &name));
    let all_bins = permissions::allows(&state.permissions_of(&name), permissions::ALL);
    let fs = crate::webdav::PersonFs::new(places, &name, crate::files::Owner { uid }, all_bins);
    let builder = dav_server::DavHandler::builder()
        .locksystem(dav_server::fakels::FakeLs::new())
        // a browser gets the list of the folder instead of "405 Method Not Allowed"
        .autoindex(true);
    let handler = if only.is_some() {
        builder.filesystem(Box::new(fs.rooted())).build_handler()
    } else {
        builder
            .filesystem(Box::new(fs))
            .strip_prefix(crate::webdav::PREFIX)
            .build_handler()
    };
    handler.handle(request).await.map(axum::body::Body::new)
}

/// What became of a name and a password given to a service of the shares that Feroxd serves itself (WebDAV, FTP).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ServiceLogin {
    /// They are right. `fresh`: they were not among those checked in the last minutes.
    Right { fresh: bool },
    /// They are not (the journal has it).
    Wrong,
    /// This address tried too often: nothing was examined.
    Paused,
    /// Too many passwords are being checked.
    Busy,
}

/// Checks a name and a password for WebDAV or FTP: a key of the account, or its password when it has no one-time code.
/// A wrong one counts for its address and goes to the journal.
pub(crate) async fn service_login(
    state: &Shared,
    ip: IpAddr,
    name: &str,
    password: &str,
) -> ServiceLogin {
    let remembered = crate::webdav::remembered();
    // remembered with what the login rests on: a password that opens nothing any more (it changed, a one-time code was
    // set up) is not one of those found right
    let stamp: String = login_stamp(state, name)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let seen = format!("{stamp}{password}");
    if remembered.knows(name, &seen) {
        return ServiceLogin::Right { fresh: false };
    }
    if crate::appkeys::AppKeys::in_dir(&state.state_dir).accepts(name, password) {
        remembered.keep(name, &seen);
        return ServiceLogin::Right { fresh: true };
    }
    if state.limiter.check(ip).is_err() {
        crate::firewall::too_many_attempts(state, ip);
        return ServiceLogin::Paused;
    }
    let ok = match service_hash(state, name) {
        Some(h) => match auth::verify_gated(h, password.to_owned()).await {
            Some(ok) => ok,
            None => return ServiceLogin::Busy,
        },
        None => {
            let _ = auth::verify_gated(dummy_hash(), password.to_owned()).await;
            false
        }
    };
    if !ok {
        log_failed_login(state, ip, name);
        tokio::time::sleep(Duration::from_millis(300)).await;
        return ServiceLogin::Wrong;
    }
    state.limiter.refund(ip);
    remembered.keep(name, &seen);
    ServiceLogin::Right { fresh: true }
}

/// The hash of the password that opens WebDAV and FTP for an account. None for an account with a one-time code, which
/// cannot be given there: it uses a key (see `appkeys`) instead of its password.
fn service_hash(state: &AppState, name: &str) -> Option<String> {
    if state.totp_enabled_for(name) {
        None
    } else if name == ADMIN {
        match state.credentials() {
            Credentials::Password(hash) if state.admin_enabled() => Some(hash),
            _ => None,
        }
    } else {
        state
            .webusers
            .get(name)
            .ok()
            .flatten()
            .map(|r| r.hashed_password)
            .filter(|h| !h.is_empty())
    }
}

/// What the logins of an account to the services of the shares rest on now: its password and its keys. It changes when
/// one of them does, or when the account goes; a session that lasts (FTP) compares it and ends then.
pub(crate) fn login_stamp(state: &AppState, name: &str) -> [u8; 32] {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    h.update(service_hash(state, name).unwrap_or_default());
    for key in crate::appkeys::AppKeys::in_dir(&state.state_dir).list(name) {
        h.update([0]);
        h.update(key.id);
    }
    h.finalize().into()
}

/// Refuses what changes something when a browser says it comes from another site: a page elsewhere, or a page of a
/// share (on another port of the NAS, or shown in a sandbox) that would act with the session of whoever opens it. The
/// cookie of the session is `SameSite=Strict`, but another port of the same machine is the same "site" for it.
async fn same_site_only(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    if !request.method().is_safe() && from_elsewhere(request.headers()) {
        return ApiError::new(
            StatusCode::FORBIDDEN,
            "refused: this request comes from another site",
        )
        .into_response();
    }
    next.run(request).await
}

/// Whether the headers a browser adds say the request comes from another origin. `Sec-Fetch-Site` (every browser of
/// the last years) is the browser's own word; without it, `Origin` is compared with the address asked (`Host`, or
/// `X-Forwarded-Host` behind a proxy). A request without either (a command, a script) is not from a browser page.
fn from_elsewhere(h: &HeaderMap) -> bool {
    let text = |name: &str| h.get(name).and_then(|v| v.to_str().ok()).map(str::trim);
    if let Some(site) = text("sec-fetch-site") {
        // "none": typed by the person (an address, a bookmark)
        return !(site.eq_ignore_ascii_case("same-origin") || site.eq_ignore_ascii_case("none"));
    }
    let Some(origin) = text("origin") else {
        return false;
    };
    let Some(authority) = origin
        .split_once("://")
        .map(|(_, a)| a.trim_end_matches('/'))
    else {
        // "null": a sandbox, a file
        return true;
    };
    ![text("host"), text("x-forwarded-host")]
        .into_iter()
        .flatten()
        .any(|asked| asked.eq_ignore_ascii_case(authority))
}

async fn security_headers(mut response: Response) -> Response {
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    // a file of a share sets its own, stricter rules (see api/files.rs): they are kept
    h.entry(header::X_FRAME_OPTIONS)
        .or_insert(HeaderValue::from_static("DENY"));
    // Only the program's own scripts and styles run; nothing is loaded from elsewhere. The windows of the explorer
    // show files of the shares (PDF, video…) from the same site.
    h.entry(header::CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static(
            "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; \
             media-src 'self'; frame-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
        ));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

/// An error answer: a status and a message for the user.
pub struct ApiError {
    status: StatusCode,
    message: String,
    retry_after: Option<u64>,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            retry_after: None,
        }
    }

    fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "login required")
    }
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    error: &'a str,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = (
            self.status,
            Json(ErrorBody {
                error: &self.message,
            }),
        )
            .into_response();
        if let Some(seconds) = self.retry_after {
            if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
        }
        response
    }
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_owned())
}

/// The address a request comes from, as the connection says it (never a header). Without one (the tests, which do
/// not open a connection) it is the machine itself.
struct Client(IpAddr);

impl<S: Send + Sync> FromRequestParts<S> for Client {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<crate::limits::Peer>>()
            .map_or(IpAddr::V4(Ipv4Addr::LOCALHOST), |c| c.0.0);
        let forwarded = parts
            .headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok());
        Ok(Self(crate::limits::client_of(peer, forwarded)))
    }
}

/// A user name as it is written in the journal: no control characters, not too long.
fn printable(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control() && *c != '"')
        .take(64)
        .collect()
}

/// Writes a failed login in the journal in the form that `fail2ban` reads (see `docs/fail2ban.md`). The address comes
/// first and the user name, which anybody can choose, comes last: it cannot pass for another address.
pub(crate) fn log_failed_login(state: &AppState, ip: IpAddr, user: &str) {
    state.journal.warn(
        "login",
        &format!("login failed from {ip} user \"{}\"", printable(user)),
    );
}

/// Who is making a request, once their session is checked.
struct Authed {
    token: String,
    user: String,
}

impl Authed {
    /// What this user may do.
    fn permissions(&self, state: &AppState) -> Vec<String> {
        // somebody who came with a link may use the explorer in the folder of the link, and nothing else
        if self.is_visitor() {
            return vec!["files.browse".to_owned()];
        }
        state.permissions_of(&self.user)
    }

    /// Came with a link to share (see `sharelinks`), not with an account.
    fn is_visitor(&self) -> bool {
        self.user.starts_with(crate::sharelinks::VISITOR)
    }

    /// Refuses (403) a visitor of a link: what changes or removes what is in the share is for accounts.
    fn deny_visitor(&self) -> Result<(), ApiError> {
        if self.is_visitor() {
            Err(ApiError::new(StatusCode::FORBIDDEN, "this link does not allow that"))
        } else {
            Ok(())
        }
    }

    /// Refuses (403) unless the user may do `needed`.
    fn require(&self, state: &AppState, needed: &str) -> Result<(), ApiError> {
        self.require_any(state, &[needed])
    }

    /// Refuses (403) unless this user holds every permission of `target`: somebody who manages the accounts cannot
    /// reach the account of somebody who can do more, or become them.
    fn outranks(&self, state: &AppState, target: &str) -> Result<(), ApiError> {
        if target == self.user {
            return Ok(());
        }
        let mine = self.permissions(state);
        if state
            .permissions_of(target)
            .iter()
            .all(|p| permissions::allows(&mine, p))
        {
            Ok(())
        } else {
            Err(ApiError::new(
                StatusCode::FORBIDDEN,
                format!(
                    "{target} can do more than you: only somebody with all their permissions can change this account"
                ),
            ))
        }
    }

    /// Refuses (403) unless the user may do at least one of these.
    fn require_any(&self, state: &AppState, needed: &[&str]) -> Result<(), ApiError> {
        if permissions::allows_any(&self.permissions(state), needed) {
            Ok(())
        } else {
            Err(ApiError::new(
                StatusCode::FORBIDDEN,
                format!("you do not have the permission {}", needed.join(" or ")),
            ))
        }
    }
}

impl FromRequestParts<Shared> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &Shared) -> Result<Self, ApiError> {
        let result = Self::of_account(parts, state);
        if result.is_err() && visitor_may_reach(parts.uri.path()) {
            // no session: somebody who opened a link that shows the explorer
            if let Some(user) = visitor_of(parts, state) {
                return Ok(Self { token: String::new(), user });
            }
        }
        result
    }
}

/// What a visitor of a link may call: the explorer's own calls, and the list of what it may open.
fn visitor_may_reach(path: &str) -> bool {
    path.starts_with("/api/files/") || path == "/api/me/shares"
}

/// The visitor that the link cookie stands for, if the link works now.
fn visitor_of(parts: &Parts, state: &AppState) -> Option<String> {
    let token = cookie_value(&parts.headers, "fx_link").filter(|t| crate::sharelinks::is_token(t))?;
    let store = crate::sharelinks::Store::in_dir(&state.state_dir);
    let link = store.get(&token)?;
    let working = link.view == crate::sharelinks::View::Explorer
        && link.state(&store.stats(&token), feroxd_core::time::now()) == crate::sharelinks::State::Active
        && permissions::allows(&state.permissions_of(&link.owner), "links.use");
    working.then(|| crate::sharelinks::Store::visitor_of(&link))
}

impl Authed {
    fn of_account(parts: &Parts, state: &Shared) -> Result<Self, ApiError> {
        if state.credentials() == Credentials::Open {
            // nobody has to log in: everybody is the administrator
            return Ok(Self {
                token: String::new(),
                user: ADMIN.to_owned(),
            });
        }
        let token =
            cookie_value(&parts.headers, SESSION_COOKIE).ok_or_else(ApiError::unauthorized)?;
        match state.sessions.user_of(&token) {
            // a user taken out of the file (by the command line, say) is logged out at their next request
            Some(user)
                if (user == ADMIN && !state.admin_enabled())
                    || (user != ADMIN && !matches!(state.webusers.get(&user), Ok(Some(_)))) =>
            {
                state.sessions.revoke(&token);
                Err(ApiError::unauthorized())
            }
            // an account that was refused the interface is put out at its next request
            Some(user)
                if user != ADMIN
                    && state
                        .webusers
                        .get(&user)
                        .ok()
                        .flatten()
                        .is_some_and(|r| r.web_disabled) =>
            {
                state.sessions.revoke(&token);
                Err(ApiError::unauthorized())
            }
            // asked for a one-time code and has none yet: only setting it up (and leaving) is possible
            Some(user)
                if state.must_enroll(&user) && !signin::open_to_enrolling(parts.uri.path()) =>
            {
                Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "set up the one-time code of your account first",
                ))
            }
            Some(user) => Ok(Self { token, user }),
            None => Err(ApiError::unauthorized()),
        }
    }
}

#[derive(Serialize)]
struct Health {
    status: &'static str,
    version: &'static str,
    /// How people log in: `password` or `none`.
    auth: &'static str,
}

async fn health(State(state): State<Shared>) -> Json<Health> {
    Json(Health {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        auth: state.credentials().method(),
    })
}

/// The copy of the configuration holds every secret of the machine: it is for the administrator alone.
fn administrator(who: &Authed) -> Result<(), ApiError> {
    who.deny_visitor()?;
    if who.user != ADMIN {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "only the administrator may do this"));
    }
    Ok(())
}

async fn configuration_copy(State(state): State<Shared>, who: Authed) -> Result<Response, ApiError> {
    administrator(&who)?;
    blocking(move || {
        let places = crate::configbackup::Places { config: &state.config_path, state_dir: &state.state_dir };
        let text = crate::configbackup::export(&places).map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        state.journal.warn("settings", &format!("{} downloaded a copy of the configuration", who.user));
        let headers = [
            (header::CONTENT_TYPE, "application/json"),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"feroxd-configuration.json\""),
            (header::CACHE_CONTROL, "no-store"),
        ];
        Ok((headers, text).into_response())
    })
    .await
}

async fn configuration_restore(State(state): State<Shared>, who: Authed, body: String) -> Result<Json<Changed>, ApiError> {
    administrator(&who)?;
    blocking(move || {
        let places = crate::configbackup::Places { config: &state.config_path, state_dir: &state.state_dir };
        let files = crate::configbackup::restore(&places, &body).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        state.journal.warn("settings", &format!("{} restored a copy of the configuration ({} files)", who.user, files.len()));
        Ok(Json(Changed { ok: true, warning: None }))
    })
    .await
}

#[derive(Deserialize)]
struct LoginBody {
    /// Who logs in; empty means the administrator.
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
    /// The one-time code, for an account that has set one up.
    #[serde(default)]
    code: String,
}

/// A hash to check against when the user does not exist, so that answering takes the same time either way.
static DUMMY_HASH: OnceLock<String> = OnceLock::new();

fn dummy_hash() -> String {
    DUMMY_HASH
        .get_or_init(|| auth::hash_password("nobody has this password").unwrap_or_default())
        .clone()
}

async fn login(
    State(state): State<Shared>,
    Client(ip): Client,
    Https(secure): Https,
    Json(body): Json<LoginBody>,
) -> Result<Response, ApiError> {
    if let Err(wait) = state.limiter.check(ip) {
        state.journal.warn(
            "login",
            &format!("login blocked from {ip}: too many wrong passwords"),
        );
        crate::firewall::too_many_attempts(&state, ip);
        let mut err = ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too many attempts, try again later",
        );
        err.retry_after = Some(wait.as_secs() + 1);
        return Err(err);
    }
    if state.credentials() == Credentials::Open {
        // nobody has to log in: there is nothing to check and no session to open
        return Ok(Json(serde_json::json!({ "ok": true })).into_response());
    }
    let username = match body.username.trim() {
        "" => ADMIN.to_owned(),
        name => name.to_owned(),
    };
    let hash: Option<String> = if username == ADMIN {
        match state.credentials() {
            Credentials::Password(hash) if state.admin_enabled() => Some(hash),
            _ => None,
        }
    } else {
        state
            .webusers
            .get(&username)
            .ok()
            .flatten()
            .map(|r| r.hashed_password)
            .filter(|h| !h.is_empty())
    };
    let password = body.password;
    let for_shares = (username == ADMIN).then(|| password.clone());
    let known = hash.is_some();
    let Some(right) = auth::verify_gated(hash.unwrap_or_else(dummy_hash), password).await else {
        let mut err = ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "too many logins at once, try again in a moment",
        );
        err.retry_after = Some(5);
        return Err(err);
    };
    if !(right && known) {
        log_failed_login(&state, ip, &username);
        tokio::time::sleep(Duration::from_millis(300)).await;
        return Err(ApiError::unauthorized());
    }
    // the second step: the code of an authenticator, for the accounts that have one
    match signin::second_step(&state, &username, &body.code, ip).await {
        signin::Step::Pass => {}
        signin::Step::NeedCode => {
            // the password was right: the attempt is given back, the code is what is guessed now
            state.limiter.refund(ip);
            return Ok(Json(serde_json::json!({ "ok": false, "totp": true })).into_response());
        }
        signin::Step::Wrong => return Err(ApiError::unauthorized()),
    }
    // refused the interface (said once the password and the code are right, so that nothing is learned by guessing)
    if username != ADMIN
        && state
            .webusers
            .get(&username)
            .ok()
            .flatten()
            .is_some_and(|r| r.web_disabled)
    {
        state.limiter.refund(ip);
        state.journal.warn(
            "login",
            &format!("{username} was refused: the web interface is not allowed to this account"),
        );
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "this account may not use the web interface",
        ));
    }
    state.limiter.refund(ip);
    // the administrator opens the shares with the same password: its account is made the first time it comes in
    if let Some(password) = for_shares.filter(|_| state.runner.is_real()) {
        let runner = state.runner.clone();
        let journal = state.journal.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = crate::accounts::sync_admin_account(runner.as_ref(), &password, true) {
                journal.warn(
                    "login",
                    &format!("the account of the administrator for the shares: {e}"),
                );
            }
        });
    }
    let token = state.sessions.create(&username).map_err(|e| {
        state.journal.error("login", &e.to_string());
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "cannot open a session")
    })?;
    state
        .journal
        .info("login", &format!("{username} logged in"));
    if state.notify().wants(crate::notify::Event::LoginNewAddress) {
        let (state, user) = (state.clone(), username.clone());
        std::thread::spawn(move || {
            if crate::notify::is_new_login_address(&state.state_dir, &user, ip) {
                crate::notify::event(
                    &state,
                    crate::notify::Event::LoginNewAddress,
                    &format!("New login of {user}"),
                    &format!("{user} logged in to the interface from an address never seen before: {ip}"),
                );
            }
        });
    }
    let cookie = session_cookie(&state.sessions, &token, secure);
    let mut response = Json(serde_json::json!({ "ok": true })).into_response();
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    Ok(response)
}

/// Marks a request that came in over HTTPS (set by [`over_https`]; the tests, which open no connection, have none).
#[derive(Clone, Copy)]
pub struct Secure;

/// Whether the request came in over HTTPS.
struct Https(bool);

impl<S: Send + Sync> FromRequestParts<S> for Https {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(parts.extensions.get::<Secure>().is_some()))
    }
}

/// What the interface does on its HTTPS port: the session cookie only travels over HTTPS, and browsers are told to
/// come back over HTTPS (for six months).
pub fn over_https(app: Router) -> Router {
    app.layer(axum::middleware::from_fn(
        |mut request: axum::extract::Request, next: axum::middleware::Next| async move {
            request.extensions_mut().insert(Secure);
            let mut response = next.run(request).await;
            response.headers_mut().insert(
                header::STRICT_TRANSPORT_SECURITY,
                HeaderValue::from_static("max-age=15552000"),
            );
            response
        },
    ))
}

/// The cookie that holds a session in the browser.
fn session_cookie(sessions: &auth::Sessions, token: &str, secure: bool) -> String {
    let lifetime = sessions
        .cookie_max_age()
        .map_or_else(String::new, |s| format!("; Max-Age={s}"));
    let secure = if secure { "; Secure" } else { "" };
    format!("{SESSION_COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/{secure}{lifetime}")
}

/// A session that is used does not end: each request pushes its end back, and the browser's cookie with it.
async fn keep_session(
    State(state): State<Shared>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let token = cookie_value(request.headers(), SESSION_COOKIE);
    let secure = request.extensions().get::<Secure>().is_some();
    let renewed = token.filter(|t| state.sessions.renew(t));
    let mut response = next.run(request).await;
    // not over what the request itself says of the cookie (logging out)
    if let Some(token) = renewed
        && !response.headers().contains_key(header::SET_COOKIE)
        && let Ok(value) = HeaderValue::from_str(&session_cookie(&state.sessions, &token, secure))
    {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

async fn logout(State(state): State<Shared>, Https(secure): Https, who: Authed) -> Response {
    state.sessions.revoke(&who.token);
    state
        .journal
        .info("login", &format!("{} logged out", who.user));
    let mut response = Json(serde_json::json!({ "ok": true })).into_response();
    let expired = format!(
        "{SESSION_COOKIE}=; HttpOnly; SameSite=Strict; Path=/{}; Max-Age=0",
        if secure { "; Secure" } else { "" }
    );
    if let Ok(value) = HeaderValue::from_str(&expired) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

#[derive(Serialize)]
struct Me {
    user: String,
    admin: bool,
    permissions: Vec<String>,
    hostname: Option<String>,
    /// How many characters a password has, for the forms.
    password_min_length: u16,
    password_max_length: u16,
    /// An account of the shares created by Feroxd: it can have SSH keys for SFTP.
    sftp: bool,
    /// The S3 service is on: the account can have access keys for it.
    s3: bool,
    /// The one-time code is required of this account and not set up yet: nothing else can be done before.
    must_enroll: bool,
}

/// Who is logged in, and what they may do. The interface shows only what they can use.
async fn me(State(state): State<Shared>, who: Authed) -> Json<Me> {
    Json(Me {
        permissions: who.permissions(&state),
        admin: who.user == ADMIN,
        sftp: who.user != ADMIN && sftp_account(&state, &who.user).is_ok(),
        s3: state.settings.s3_port().is_some(),
        must_enroll: state.must_enroll(&who.user),
        password_min_length: state.policy().min,
        password_max_length: state.policy().max,
        hostname: state
            .source
            .read("/proc/sys/kernel/hostname")
            .ok()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty()),
        user: who.user,
    })
}

#[derive(Serialize)]
struct HomeView {
    /// What this person sees, in order.
    widgets: Vec<String>,
    /// Did they choose, or is it the default?
    chosen: bool,
    /// Everything the home page can show.
    catalog: Vec<&'static str>,
}

/// The widgets of the home page of the person logged in.
async fn home_get(State(state): State<Shared>, who: Authed) -> Result<Json<HomeView>, ApiError> {
    let chosen = state
        .webusers
        .home_widgets(&who.user)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(HomeView {
        chosen: chosen.is_some(),
        widgets: chosen.unwrap_or_else(|| {
            crate::webusers::DEFAULT_HOME
                .iter()
                .map(|w| (*w).to_owned())
                .collect()
        }),
        catalog: crate::webusers::HOME_WIDGETS.to_vec(),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HomeBody {
    widgets: Vec<String>,
}

/// Chooses what the home page shows. Everybody may choose for themselves, whatever their permissions.
async fn home_put(
    State(state): State<Shared>,
    who: Authed,
    Json(body): Json<HomeBody>,
) -> Result<Json<Changed>, ApiError> {
    state
        .webusers
        .set_home_widgets(&who.user, &body.widgets)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(Changed {
        ok: true,
        warning: None,
    }))
}

/// How the person left the file explorer (`null` when they never changed anything).
async fn explorer_get(
    State(state): State<Shared>,
    who: Authed,
) -> Result<Json<Option<crate::webusers::ExplorerPrefs>>, ApiError> {
    state
        .webusers
        .explorer_prefs(&who.user)
        .map(Json)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))
}

/// Keeps how the person left the file explorer.
async fn explorer_put(
    State(state): State<Shared>,
    who: Authed,
    Json(body): Json<crate::webusers::ExplorerPrefs>,
) -> Result<Json<Changed>, ApiError> {
    state
        .webusers
        .set_explorer_prefs(&who.user, &body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(Changed {
        ok: true,
        warning: None,
    }))
}

#[derive(Serialize)]
struct PermissionView {
    #[serde(flatten)]
    permission: permissions::Permission,
    /// Ticked for a new user.
    default: bool,
}

async fn permission_catalog(_who: Authed) -> Json<Vec<PermissionView>> {
    Json(
        permissions::CATALOG
            .iter()
            .map(|p| PermissionView {
                permission: *p,
                default: permissions::DEFAULTS.contains(&p.id),
            })
            .collect(),
    )
}

async fn summary(State(state): State<Shared>, who: Authed) -> Result<Json<Summary>, ApiError> {
    who.require_any(&state, &["home.view", "disks.view", "shares.manage"])?;
    let result = collect_summary(
        state.source.as_ref(),
        state.started.elapsed(),
        &state.anchors,
    );
    // Say it in the journal once per change, not at every refresh of the page.
    let mut last = state
        .last_warnings
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *last != result.warnings {
        for w in &result.warnings {
            state.journal.warn("summary", w);
        }
        last.clone_from(&result.warnings);
    }
    drop(last);
    Ok(Json(result))
}

#[derive(Serialize)]
struct MetricsView {
    #[serde(flatten)]
    history: crate::metrics::Snapshot,
    temperatures: Vec<feroxd_sys::sensors::Temperature>,
    fans: Vec<feroxd_sys::sensors::Fan>,
    /// The regulator of a fan the kernel cannot read (QNAP boards): is it running, what it set.
    fan_regulation: Option<crate::fans::Regulation>,
    /// The last warning or error of the journal, if there is one.
    last_alert: Option<JournalRow>,
}

/// What the home page draws: the history, the sensors now, and the last thing that went wrong.
async fn metrics(State(state): State<Shared>, who: Authed) -> Result<Json<MetricsView>, ApiError> {
    who.require(&state, "home.view")?;
    let sensors = feroxd_sys::sensors::read_sensors(state.source.as_ref());
    let regulation = {
        let state = state.clone();
        blocking(move || {
            Ok(crate::fans::regulation(
                state.source.as_ref(),
                state.runner.as_ref(),
            ))
        })
        .await?
    };
    let mut temperatures = sensors.temperatures;
    // the temperature the regulator goes by is the one of the board
    if let Some(t) = regulation.as_ref().and_then(|r| r.temperature) {
        temperatures.insert(
            0,
            feroxd_sys::sensors::Temperature {
                chip: "board".to_owned(),
                label: "regulator".to_owned(),
                celsius: f64::from(t),
            },
        );
    }
    let last_alert = state
        .journal
        .recent(MAX_JOURNAL_ROWS)
        .into_iter()
        .rev()
        .find(|e| matches!(e.level.as_str(), "WARN" | "ERROR"))
        .map(|e| JournalRow {
            time: e.timestamp,
            level: e.level.as_str(),
            source: e.source,
            message: e.message,
        });
    Ok(Json(MetricsView {
        history: state.metrics.snapshot(),
        temperatures,
        fans: sensors.fans,
        fan_regulation: regulation,
        last_alert,
    }))
}

async fn updates_status(
    State(state): State<Shared>,
    who: Authed,
) -> Result<Json<crate::updates::Status>, ApiError> {
    who.require(&state, "updates.view")?;
    blocking(move || {
        Ok(Json(
            crate::updates::Updater::new(state.runner.as_ref(), &state.state_dir)
                .status(&state.updates),
        ))
    })
    .await
}

#[derive(Serialize)]
struct MyShare {
    name: String,
    path: String,
    description: String,
    /// `r` or `rw`.
    right: crate::shares::Right,
    services: Vec<String>,
    /// How full the file system of the folder is (`null` when it cannot be read).
    total_bytes: Option<u64>,
    used_bytes: Option<u64>,
    available_bytes: Option<u64>,
    /// The name of the machine on the network, to write the path of the share for Windows (`\\NAS\Share`) or
    /// macOS and Linux (`smb://NAS/Share`) when Samba serves it.
    host: Option<String>,
    /// What is deleted goes to a recycle bin (`.recycle/NAME` in the share, NAME the account).
    recycle: bool,
}

/// The shares the person logged in may open, with what they may do there, as `shares.toml` says. Whoever holds every
/// permission sees every share.
pub(crate) fn shares_of_user(
    state: &AppState,
    user: &str,
) -> Vec<(crate::shares::ShareDef, crate::shares::Right)> {
    // a disabled share is closed to everybody, the explorer included
    let all: Vec<_> = state
        .shares
        .all()
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.enabled)
        .collect();
    if permissions::allows(&state.permissions_of(user), permissions::ALL) {
        return all
            .into_iter()
            .map(|s| (s, crate::shares::Right::Write))
            .collect();
    }
    let groups = std::fs::read_to_string(&state.account_files.1)
        .map(|t| crate::shares::groups_of(&t, user))
        .unwrap_or_default();
    all.into_iter()
        .filter_map(|s| s.right_of(user, &groups).map(|r| (s, r)))
        .collect()
}

async fn my_shares(
    State(state): State<Shared>,
    who: Authed,
) -> Result<Json<Vec<MyShare>>, ApiError> {
    who.require_any(&state, &["shares.stats", "files.browse"])?;
    if who.is_visitor() {
        return visitor_share(&state, &who.user);
    }
    blocking(move || {
        let host = state
            .source
            .read("/proc/sys/kernel/hostname")
            .ok()
            .map(|h| h.trim().to_owned())
            .filter(|h| !h.is_empty());
        Ok(Json(
            shares_of_user(&state, &who.user)
                .into_iter()
                .map(|(s, right)| {
                    let usage = state.source.usage(&s.path).ok();
                    MyShare {
                        host: if s.services.iter().any(|x| x == "smb") {
                            host.clone()
                        } else {
                            None
                        },
                        recycle: s.recycle,
                        total_bytes: usage.as_ref().map(|u| u.total_bytes),
                        used_bytes: usage.as_ref().map(|u| u.used_bytes),
                        available_bytes: usage.as_ref().map(|u| u.available_bytes),
                        name: s.name,
                        path: s.path,
                        description: s.description,
                        right,
                        services: s.services,
                    }
                })
                .collect(),
        ))
    })
    .await
}

/// What somebody who came with a link may open: the folder of the link, as if it were a share.
fn visitor_share(state: &AppState, visitor: &str) -> Result<Json<Vec<MyShare>>, ApiError> {
    use crate::sharelinks::{Mode, Store};
    let link = Store::in_dir(&state.state_dir)
        .of_visitor(visitor)
        .ok_or_else(|| ApiError::new(StatusCode::GONE, "this link has ended"))?;
    let name = [link.label.as_str(), link.path.rsplit('/').next().unwrap_or(""), link.share.as_str()]
        .into_iter()
        .find(|n| !n.is_empty())
        .unwrap_or("Files")
        .to_owned();
    Ok(Json(vec![MyShare {
        name,
        path: String::new(),
        description: String::new(),
        right: if link.mode == Mode::Read { crate::shares::Right::Read } else { crate::shares::Right::Write },
        services: Vec::new(),
        host: None,
        recycle: false,
        total_bytes: None,
        used_bytes: None,
        available_bytes: None,
    }]))
}

async fn names_list(
    State(state): State<Shared>,
    who: Authed,
) -> Result<Json<std::collections::BTreeMap<String, String>>, ApiError> {
    who.require(&state, "disks.view")?;
    Ok(Json(crate::names::Names::new(&state.state_dir).all()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NameBody {
    id: String,
    name: String,
}

/// Names a disk, an array or a partition (an empty name takes the name away).
async fn names_set(
    State(state): State<Shared>,
    who: Authed,
    Json(body): Json<NameBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "disks.manage")?;
    crate::names::Names::new(&state.state_dir)
        .set(&body.id, &body.name)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(Changed {
        ok: true,
        warning: None,
    }))
}

/// The services that serve shares, and their state.
async fn services_list(
    State(state): State<Shared>,
    who: Authed,
) -> Result<Json<Vec<crate::services::State>>, ApiError> {
    who.require_any(&state, &["settings.view", "shares.view"])?;
    blocking(move || Ok(Json(crate::services::states(state.runner.as_ref())))).await
}

/// Installs, starts, stops or removes a service, as a task. Once Samba is there, it is prepared and serves
/// `shares.toml`.
async fn service_act(
    State(state): State<Shared>,
    who: Authed,
    Path((id, action)): Path<(String, String)>,
) -> Result<Json<Started>, ApiError> {
    who.require(&state, "settings.manage")?;
    let service = crate::services::find(&id).ok_or_else(|| {
        ApiError::new(StatusCode::NOT_FOUND, format!("there is no service {id:?}"))
    })?;
    let action: crate::services::Action =
        serde_json::from_value(serde_json::Value::String(action.clone())).map_err(|_| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                format!("{action:?} is not something a service can do"),
            )
        })?;
    // what these programs put in the kernel would stay there with nothing left to take it out
    if action == crate::services::Action::Remove {
        let state = state.clone();
        blocking(move || {
            let used = match service.id {
                "nftables" => crate::firewall::Firewall::of(&state).in_use(),
                "wireguard" => crate::wireguard::Vpn::new(state.runner.as_ref(), &state.state_dir, &state.config_path)
                    .state()
                    .is_ok_and(|s| s.server.enabled),
                _ => false,
            };
            if used {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "it is in use: turn the firewall and the VPN off first",
                ));
            }
            Ok(())
        })
        .await?;
    }
    let task = state.tasks.start_for(
        &format!(
            "{} – {}",
            service.label,
            format!("{action:?}").to_lowercase()
        ),
        &who.user,
    );
    let id = task.id().0;
    state.journal.info(
        "services",
        &format!("{} {:?} asked by {}", service.label, action, who.user),
    );
    let shared = state.clone();
    std::thread::spawn(move || {
        let result =
            crate::services::act(shared.runner.as_ref(), service, action, &|l| task.log(l));
        match result {
            Ok(()) => {
                if service.id == "smb"
                    && matches!(
                        action,
                        crate::services::Action::Install | crate::services::Action::Start
                    )
                {
                    let samba = samba_of(&shared);
                    match samba.enable(false) {
                        Ok(a) => a.warning.iter().for_each(|w| task.log(w)),
                        Err(e) => task.log(&e.message),
                    }
                    let check = folder_check(&shared);
                    match crate::shares::Manager::new(&shared.shares, &samba, &check)
                        .apply_file(false)
                    {
                        Ok(o) => o.warnings.iter().for_each(|w| task.log(w)),
                        Err(e) => task.log(&e),
                    }
                }
                // installed or started: what the shares say is served now
                if matches!(service.id, "nfs" | "dlna" | "rsync")
                    && matches!(
                        action,
                        crate::services::Action::Install | crate::services::Action::Start
                    )
                {
                    let samba = samba_of(&shared);
                    let check = folder_check(&shared);
                    match crate::shares::Manager::new(&shared.shares, &samba, &check)
                        .apply_file(false)
                    {
                        Ok(o) => o.warnings.iter().for_each(|w| task.log(w)),
                        Err(e) => task.log(&e),
                    }
                }
                // iSCSI too: its targets are given to the kernel again
                if service.id == "iscsi"
                    && matches!(
                        action,
                        crate::services::Action::Install | crate::services::Action::Start
                    )
                {
                    iscsi::of(&shared).sync().iter().for_each(|w| task.log(w));
                }
                task.succeed();
            }
            Err(e) => {
                shared.journal.warn("services", &e);
                task.fail(&e);
            }
        }
    });
    Ok(Json(Started { ok: true, task: id }))
}

/// What the power menu offers on this machine (empty without the permission).
async fn power_abilities(
    State(state): State<Shared>,
    who: Authed,
) -> Json<crate::power::Abilities> {
    if who.require(&state, "system.power").is_err() {
        return Json(crate::power::Abilities {
            actions: Vec::new(),
        });
    }
    Json(crate::power::abilities(state.source.as_ref()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PowerBody {
    action: crate::power::Action,
}

/// Turns the machine off, restarts it or puts it to sleep, a second after answering.
async fn power_do(
    State(state): State<Shared>,
    who: Authed,
    Json(body): Json<PowerBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "system.power")?;
    if !crate::power::abilities(state.source.as_ref())
        .actions
        .contains(&body.action)
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "this machine cannot do that",
        ));
    }
    state.journal.warn(
        "power",
        &format!("{} asked by {}", body.action.as_str(), who.user),
    );
    let shared = state.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(1));
        let (program, args) = crate::power::command(shared.runner.as_ref(), body.action);
        match shared.runner.run(program, &args, Duration::from_secs(30)) {
            Ok(out) if out.success() => {}
            Ok(out) => shared
                .journal
                .error("power", &format!("{program} failed: {}", out.explanation())),
            Err(e) => shared.journal.error("power", &format!("{program}: {e}")),
        }
    });
    Ok(Json(Changed {
        ok: true,
        warning: None,
    }))
}

/// Restarts Feroxd itself (the service manager starts it again), a second after answering. The shares keep being
/// served by Samba meanwhile; the interface is away for a few seconds.
async fn restart_service(
    State(state): State<Shared>,
    who: Authed,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "settings.manage")?;
    state
        .journal
        .warn("feroxd", &format!("restart asked by {}", who.user));
    let shared = state.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(1));
        // `--no-block`: the order is given and the call ends, even though this very process is what is stopped
        match shared.runner.run(
            "systemctl",
            &["--no-block", "restart", "feroxd.service"],
            Duration::from_secs(30),
        ) {
            Ok(out) if out.success() => {}
            Ok(out) => shared.journal.error(
                "feroxd",
                &format!("systemctl restart failed: {}", out.explanation()),
            ),
            Err(e) => shared.journal.error(
                "feroxd",
                &format!("systemctl: {e} (is Feroxd run by systemd?)"),
            ),
        }
    });
    Ok(Json(Changed {
        ok: true,
        warning: None,
    }))
}

/// Starts an update now. It runs in the background: the task shows how it goes.
async fn updates_run(State(state): State<Shared>, who: Authed) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "updates.manage")?;
    blocking(move || {
        let updater = crate::updates::Updater::new(state.runner.as_ref(), &state.state_dir);
        let status = updater.status(&state.updates);
        if !status.capable {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                status
                    .problem
                    .unwrap_or_else(|| "this machine cannot update".to_owned()),
            ));
        }
        if status.running {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "an update is already running",
            ));
        }
        state
            .journal
            .info("updates", &format!("update started by {}", who.user));
        let shared = state.clone();
        let user = who.user.clone();
        std::thread::spawn(move || {
            let task = shared.tasks.start_for("Package update", &user);
            crate::updates::run_and_tell(&shared, task);
        });
        Ok(Json(Changed {
            ok: true,
            warning: None,
        }))
    })
    .await
}

/// Sends a message everywhere the settings say, to check them.
async fn notify_test(State(state): State<Shared>, who: Authed) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "settings.manage")?;
    blocking(move || {
        crate::notify::test(state.runner.as_ref(), &state.notify())
            .map_err(|e| ApiError::new(StatusCode::CONFLICT, e))?;
        Ok(Json(Changed {
            ok: true,
            warning: None,
        }))
    })
    .await
}

#[derive(Deserialize)]
struct JournalQuery {
    limit: Option<usize>,
}

#[derive(Serialize)]
struct JournalInfo {
    /// Where the journal files are (`null`: the journal is kept in memory only).
    dir: Option<String>,
}

async fn journal_info(
    State(state): State<Shared>,
    who: Authed,
) -> Result<Json<JournalInfo>, ApiError> {
    who.require(&state, "logs.view")?;
    Ok(Json(JournalInfo {
        dir: state.journal.dir().map(|d| d.display().to_string()),
    }))
}

#[derive(Deserialize)]
struct ExportQuery {
    /// The last lines only; none means all of them.
    lines: Option<u32>,
}

/// The journal files as one text file to save: every line, or the last ones.
async fn journal_export(
    State(state): State<Shared>,
    who: Authed,
    Query(q): Query<ExportQuery>,
) -> Result<Response, ApiError> {
    who.require(&state, "logs.view")?;
    let text = blocking(move || {
        state.journal.export(q.lines).map_err(|e| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("cannot read the journal files: {e}"),
            )
        })
    })
    .await?;
    let name = match q.lines {
        Some(n) => format!("feroxd-logs-last-{n}.txt"),
        None => "feroxd-logs.txt".to_owned(),
    };
    let mut response = text.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    Ok(response)
}

#[derive(Serialize)]
struct JournalRow {
    time: String,
    level: &'static str,
    source: String,
    message: String,
}

async fn journal_entries(
    State(state): State<Shared>,
    who: Authed,
    Query(q): Query<JournalQuery>,
) -> Result<Json<Vec<JournalRow>>, ApiError> {
    who.require(&state, "logs.view")?;
    let limit = q.limit.unwrap_or(100).clamp(1, MAX_JOURNAL_ROWS);
    Ok(Json(
        state
            .journal
            .recent(limit)
            .into_iter()
            .map(|e| JournalRow {
                time: e.timestamp,
                level: e.level.as_str(),
                source: e.source,
                message: e.message,
            })
            .collect(),
    ))
}

#[derive(Serialize)]
struct TaskRow {
    id: u32,
    title: String,
    started: String,
    finished: Option<String>,
    state: &'static str,
    detail: Option<String>,
    lines: Vec<String>,
}

#[derive(Serialize)]
struct MyTask {
    state: &'static str,
    progress: Option<u8>,
    detail: Option<String>,
}

fn own_task(state: &AppState, who: &Authed, id: u32) -> Result<feroxd_core::tasks::Task, ApiError> {
    state
        .tasks
        .get(feroxd_core::tasks::TaskId(id))
        .filter(|t| t.owner.as_deref() == Some(who.user.as_str()))
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such task of yours"))
}

/// What is going on for every account (who may manage accounts).
async fn operations_list(
    State(state): State<Shared>,
    who: Authed,
) -> Result<Json<Vec<crate::operations::Operation>>, ApiError> {
    who.require(&state, "users.manage")?;
    blocking(move || Ok(Json(crate::operations::list(&state)))).await
}

#[derive(Serialize)]
struct Stopped {
    ok: bool,
    cancelled: Vec<String>,
    /// What cannot be stopped without harm, and goes on.
    kept: Vec<String>,
}

/// Stops what the body says (an account, one operation, or everything) and can be stopped.
async fn operations_cancel(
    State(state): State<Shared>,
    who: Authed,
    Json(filter): Json<crate::operations::Filter>,
) -> Result<Json<Stopped>, ApiError> {
    who.require(&state, "users.manage")?;
    if !filter.is_given() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "say what to stop: a user, an id, or all",
        ));
    }
    blocking(move || {
        let out = crate::operations::cancel(&state, &filter, &who.user);
        Ok(Json(Stopped {
            ok: true,
            cancelled: out.cancelled,
            kept: out.kept,
        }))
    })
    .await
}

#[derive(Serialize)]
struct Running {
    task: u32,
    title: String,
}

/// What the person started and is still going on (a page that was closed shows it again).
async fn my_tasks(State(state): State<Shared>, who: Authed) -> Json<Vec<Running>> {
    Json(
        state
            .tasks
            .list()
            .into_iter()
            .filter(|t| !t.state.is_finished() && t.owner.as_deref() == Some(who.user.as_str()))
            .map(|t| Running {
                task: t.id.0,
                title: t.title,
            })
            .collect(),
    )
}

/// A task the person started (an archive being made…): where it stands.
async fn my_task(
    State(state): State<Shared>,
    who: Authed,
    Path(id): Path<u32>,
) -> Result<Json<MyTask>, ApiError> {
    let t = own_task(&state, &who, id)?;
    let (name, detail) = match t.state {
        TaskState::Running => ("running", None),
        TaskState::Succeeded => ("succeeded", None),
        TaskState::Failed(m) => ("failed", Some(m)),
        TaskState::Stopped(m) => ("stopped", Some(m)),
    };
    Ok(Json(MyTask {
        state: name,
        progress: t.progress,
        detail,
    }))
}

/// Asks a task the person started to stop.
async fn my_task_cancel(
    State(state): State<Shared>,
    who: Authed,
    Path(id): Path<u32>,
) -> Result<Json<Changed>, ApiError> {
    let t = own_task(&state, &who, id)?;
    if !t.cancellable {
        // work on disks or packages stopped half way would leave them in a state nobody planned
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "this cannot be stopped without harm: wait for it to end",
        ));
    }
    state.tasks.cancel(t.id);
    Ok(Json(Changed {
        ok: true,
        warning: None,
    }))
}

async fn tasks(State(state): State<Shared>, who: Authed) -> Result<Json<Vec<TaskRow>>, ApiError> {
    who.require(&state, "logs.view")?;
    Ok(Json(
        state
            .tasks
            .list()
            .into_iter()
            .map(|t| {
                let (state_name, detail) = match t.state {
                    TaskState::Running => ("running", None),
                    TaskState::Succeeded => ("succeeded", None),
                    TaskState::Failed(m) => ("failed", Some(m)),
                    TaskState::Stopped(m) => ("stopped", Some(m)),
                };
                TaskRow {
                    id: t.id.0,
                    title: t.title,
                    started: t.started,
                    finished: t.finished,
                    state: state_name,
                    detail,
                    lines: t.lines,
                }
            })
            .collect(),
    ))
}

// -------------------------------------------------------------------------------------------- settings

#[derive(Serialize)]
struct SettingsView<'a> {
    version: &'static str,
    settings: &'a Settings,
}

async fn settings(
    State(state): State<Shared>,
    who: Authed,
) -> Result<Json<serde_json::Value>, ApiError> {
    who.require(&state, "settings.view")?;
    // what the file says now: it may differ from what runs until the next start
    let in_file = crate::config::Config::load(&state.config_path)
        .ok()
        .map(|c| c.settings(&state.config_path));
    let shown = in_file.as_ref().unwrap_or(&state.settings);
    let running = serde_json::to_value(&state.settings).unwrap_or_default();
    let now = serde_json::to_value(shown).unwrap_or_default();
    let restart: Vec<&str> = crate::config::EDITABLE
        .iter()
        .filter(|(_, at_once)| !at_once)
        .map(|(k, _)| *k)
        .filter(|k| {
            let pick = |v: &serde_json::Value| match k.split_once('.') {
                Some((a, b)) => v.get(a).and_then(|x| x.get(b)).cloned(),
                None => v.get(*k).cloned(),
            };
            pick(&running) != pick(&now)
        })
        .collect();
    let view = SettingsView {
        version: env!("CARGO_PKG_VERSION"),
        settings: shown,
    };
    let mut out = serde_json::to_value(view).unwrap_or_default();
    out["restart_needed"] = serde_json::json!(restart);
    out["editable"] = serde_json::json!(
        crate::config::EDITABLE
            .iter()
            .map(|(k, _)| *k)
            .filter(|k| !crate::config::FILE_ONLY.contains(k))
            .collect::<Vec<_>>()
    );
    Ok(Json(out))
}

/// Changes settings of the configuration file; what applies at once is applied (a reload), the rest at the next start.
async fn settings_change(
    State(state): State<Shared>,
    who: Authed,
    Json(body): Json<serde_json::Map<String, serde_json::Value>>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "settings.manage")?;
    if let Some(key) = body
        .keys()
        .find(|k| crate::config::FILE_ONLY.contains(&k.as_str()))
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            format!("{key} is changed in the configuration file, not from the interface"),
        ));
    }
    blocking(move || {
        // whoever chooses the server receives the password: once one is in the file, the server is changed there too
        if body.contains_key("notify_mail_server")
            && crate::config::Config::load(&state.config_path)
                .is_ok_and(|c| c.notify_mail_password.is_some())
        {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "notify_mail_server is changed in the configuration file while notify_mail_password is set",
            ));
        }
        crate::config::store_settings(&state.config_path, &body)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
        let keys: Vec<&str> = body.keys().map(String::as_str).collect();
        state.journal.info(
            "settings",
            &format!("{} changed by {}", keys.join(", "), who.user),
        );
        let said = state.reload();
        let restart = keys.iter().any(|k| {
            crate::config::EDITABLE
                .iter()
                .any(|(name, at_once)| name == k && !at_once)
        });
        let mut warnings = said;
        if restart {
            warnings.push("some changes take effect when Feroxd restarts".to_owned());
        }
        Ok(Json(Changed {
            ok: true,
            warning: (!warnings.is_empty()).then(|| warnings.join(" ")),
        }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnPasswordBody {
    /// The password in use now, asked again so that somebody at an unlocked screen cannot change it.
    current: String,
    password: String,
}

/// Changes the password of the person logged in. For the administrator it is written in the configuration file and
/// applies at once; for any other user it is the password for the shares and for the interface. The other sessions of
/// that person have to log in again.
async fn change_own_password(
    State(state): State<Shared>,
    who: Authed,
    Client(ip): Client,
    Json(body): Json<OwnPasswordBody>,
) -> Result<Json<Changed>, ApiError> {
    if state.credentials() == Credentials::Open {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "login is disabled (auth = \"none\"): there is no password to change",
        ));
    }
    if let Err(wait) = state.limiter.check(ip) {
        let mut err = ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too many attempts, try again later",
        );
        err.retry_after = Some(wait.as_secs() + 1);
        return Err(err);
    }
    blocking(move || {
        state
            .policy_for(&who.user)
            .check(&body.password)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
        let current_hash = if who.user == ADMIN {
            match state.credentials() {
                Credentials::Password(h) => h,
                Credentials::Open => String::new(),
            }
        } else {
            state
                .webusers
                .get(&who.user)
                .ok()
                .flatten()
                .map(|r| r.hashed_password)
                .unwrap_or_default()
        };
        if !verify_password(&current_hash, &body.current) {
            log_failed_login(&state, ip, &who.user);
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "the current password is not right",
            ));
        }
        state.limiter.refund(ip);
        if who.user == ADMIN {
            let hash = auth::hash_password(&body.password).map_err(|e| {
                state.journal.error("settings", &e.to_string());
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
            })?;
            config::store_hashed_password(&state.config_path, &hash).map_err(|e| {
                state
                    .journal
                    .error("settings", &format!("password not changed: {e}"));
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
            })?;
            *state
                .credentials
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Credentials::Password(hash);
            if let Err(e) =
                crate::accounts::sync_admin_account(state.runner.as_ref(), &body.password, false)
            {
                state.journal.warn(
                    "settings",
                    &format!("the password of the administrator for the shares: {e}"),
                );
            }
        } else {
            let samba = samba_of(&state);
            let accounts = Accounts::new(
                state.runner.as_ref(),
                &samba,
                &state.webusers,
                state.account_files.0.clone(),
                state.account_files.1.clone(),
            )
            .with_policy(state.policy())
            .with_require_totp(state.totp_global())
            .with_shares(&state.shares);
            accounts
                .change_own_password(&who.user, &body.password, false)
                .map_err(|e| {
                    state.journal.warn(
                        "settings",
                        &format!("{}: password not changed: {e}", who.user),
                    );
                    samba_error(e)
                })?;
        }
        state.sessions.revoke_user_except(&who.user, &who.token);
        crate::webdav::remembered().forget_all();
        state
            .journal
            .info("settings", &format!("password of {} changed", who.user));
        Ok(Json(Changed {
            ok: true,
            warning: None,
        }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PermissionsBody {
    permissions: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequirementsBody {
    /// What the account asks of its password: `null` nothing more, or `medium`, `high`, `exempt`.
    password_level: Option<auth::LevelRule>,
    /// What the account is asked about the one-time code: `null` what everybody is, `required` or `exempt`.
    #[serde(default)]
    totp: Option<crate::webusers::TotpRule>,
    /// The account may use the web interface (the default).
    #[serde(default = "yes")]
    web: bool,
}

/// What an account is asked beside its permissions (the level of its password).
async fn user_requirements(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(body): Json<RequirementsBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "users.manage")?;
    who.outranks(&state, &name)?;
    let actor = who.user.clone();
    let done = format!("what is asked of {name} changed");
    let after = state.clone();
    let user = name.clone();
    let web = body.web;
    let result = account_change(state, done, move |a| {
        a.set_requirements(&actor, &name, body.password_level, body.totp, body.web)
    })
    .await;
    if result.is_ok() && !web {
        // whoever is in the interface with this account is put out
        after.sessions.revoke_user(&user);
        crate::terminal::close_all_of(&user);
    }
    result
}

async fn user_permissions(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(body): Json<PermissionsBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "users.manage")?;
    who.outranks(&state, &name)?;
    let actor = who.user.clone();
    let actor_permissions = who.permissions(&state);
    let done = format!("permissions of {name} changed");
    let after = state.clone();
    let user = name.clone();
    let result = account_change(state, done, move |a| {
        a.set_permissions(&actor, &actor_permissions, &name, &body.permissions)
    })
    .await;
    // an open terminal does not outlive the permission
    if result.is_ok()
        && !permissions::allows(&after.permissions_of(&user), "terminal.use")
    {
        crate::terminal::close_all_of(&user);
    } else if result.is_ok()
        && !permissions::allows(&after.permissions_of(&user), "devices.ssh")
    {
        crate::terminal::close_ssh_of(&user);
    }
    result
}

// ------------------------------------------------------------------------------------------------ storage

fn storage_error(e: crate::storage::StorageError) -> ApiError {
    samba_error(SambaError::new(e.kind, e.message))
}

/// The machine as it is right now, to decide what is free.
fn fresh_summary(state: &AppState) -> Summary {
    collect_summary(state.source.as_ref(), Duration::ZERO, &state.anchors)
}

fn confirmed(given: &str, expected: &str) -> Result<(), ApiError> {
    if given == expected {
        Ok(())
    } else {
        Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("to confirm, type the name {expected:?}"),
        ))
    }
}

#[derive(Serialize)]
struct Started {
    ok: bool,
    /// The task that does it: its progress is in the tasks.
    task: u32,
}

/// Starts an operation on the disks in the background, as a task, and answers at once.
fn start_storage_task(
    state: &Shared,
    who: &Authed,
    title: String,
    work: impl FnOnce(
        &crate::storage::Storage<'_>,
        &feroxd_core::tasks::TaskHandle,
    ) -> Result<(), crate::storage::StorageError>
    + Send
    + 'static,
) -> Json<Started> {
    let task = state.tasks.start_for(&title, &who.user);
    let id = task.id().0;
    state
        .journal
        .info("storage", &format!("{title} (started by {})", who.user));
    let shared = state.clone();
    std::thread::spawn(move || {
        let storage = crate::storage::Storage::new(
            shared.runner.as_ref(),
            shared.fstab.clone(),
            shared.volumes_dir.clone(),
            shared.storage_settle,
        )
        .with_backups(shared.state_dir.join("partition-backups"));
        // the arrays made here are written where mdadm reads them at start (the real machine only)
        let storage = if shared.runner.is_real() {
            storage.with_mdadm_conf(std::path::PathBuf::from(crate::storage::MDADM_CONF))
        } else {
            storage
        };
        match work(&storage, &task) {
            Ok(()) => task.succeed(),
            Err(e) => {
                shared.journal.warn("storage", &format!("{title}: {e}"));
                task.fail(&e.message);
            }
        }
    });
    Json(Started { ok: true, task: id })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PartitionBody {
    /// Sizes in MiB, in order; a missing size takes the rest of the disk.
    partitions: Vec<PartitionItem>,
    confirm: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PartitionItem {
    size_mib: Option<u64>,
}

/// The health of a disk (SMART).
async fn disk_smart(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
) -> Result<Json<crate::smart::Report>, ApiError> {
    who.require(&state, "disks.view")?;
    blocking(move || {
        crate::smart::read(state.runner.as_ref(), &name)
            .map(Json)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SmartTestBody {
    /// `short` or `long`.
    kind: String,
}

/// Starts a self-test of a disk.
async fn disk_smart_test(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(body): Json<SmartTestBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "disks.manage")?;
    let (user, kind, disk) = (who.user.clone(), body.kind.clone(), name.clone());
    blocking(move || {
        crate::smart::start_test(state.runner.as_ref(), &name, &body.kind)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        state.journal.info(
            "disks",
            &format!("{user} started a {kind} self-test of {disk}"),
        );
        Ok(Json(Changed {
            ok: true,
            warning: None,
        }))
    })
    .await
}

async fn disk_partition(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(body): Json<PartitionBody>,
) -> Result<Json<Started>, ApiError> {
    who.require(&state, "disks.manage")?;
    blocking(move || {
        confirmed(&body.confirm, &name)?;
        let disk =
            crate::storage::free_device(&fresh_summary(&state), &name).map_err(storage_error)?;
        let specs: Vec<_> = body
            .partitions
            .iter()
            .map(|p| crate::storage::PartitionSpec {
                size_mib: p.size_mib,
            })
            .collect();
        Ok(start_storage_task(
            &state,
            &who,
            format!("Partition {name}"),
            move |s, t| s.partition(&disk, &specs, t),
        ))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FormatBody {
    #[serde(default)]
    label: String,
    confirm: String,
}

async fn device_format(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(body): Json<FormatBody>,
) -> Result<Json<Started>, ApiError> {
    who.require(&state, "disks.manage")?;
    blocking(move || {
        confirmed(&body.confirm, &name)?;
        crate::storage::check_label(&body.label).map_err(storage_error)?;
        let device =
            crate::storage::free_device(&fresh_summary(&state), &name).map_err(storage_error)?;
        Ok(start_storage_task(
            &state,
            &who,
            format!("Format {name}"),
            move |s, t| s.format(&device, &body.label, t),
        ))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RaidBody {
    name: String,
    level: String,
    devices: Vec<String>,
    confirm: String,
}

async fn raid_create(
    State(state): State<Shared>,
    who: Authed,
    Json(body): Json<RaidBody>,
) -> Result<Json<Started>, ApiError> {
    who.require(&state, "raid.manage")?;
    blocking(move || {
        confirmed(&body.confirm, &body.name)?;
        crate::storage::check_raid_request(&body.name, &body.level, body.devices.len())
            .map_err(storage_error)?;
        let summary = fresh_summary(&state);
        if summary.disks.iter().any(|d| d.name == body.name) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                format!("{} already exists", body.name),
            ));
        }
        let members = body
            .devices
            .iter()
            .map(|d| crate::storage::free_device(&summary, d))
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage_error)?;
        let (name, level) = (body.name, body.level);
        Ok(start_storage_task(
            &state,
            &who,
            format!("Create RAID {name}"),
            move |s, t| s.raid_create(&name, &level, &members, t),
        ))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RaidAddBody {
    device: String,
    confirm: String,
}

async fn raid_add(
    State(state): State<Shared>,
    who: Authed,
    Path(array): Path<String>,
    Json(body): Json<RaidAddBody>,
) -> Result<Json<Started>, ApiError> {
    who.require(&state, "raid.manage")?;
    blocking(move || {
        confirmed(&body.confirm, &body.device)?;
        let summary = fresh_summary(&state);
        if !summary.raids.iter().any(|r| r.name == array) {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                format!("there is no array named {array:?}"),
            ));
        }
        let device = crate::storage::free_device(&summary, &body.device).map_err(storage_error)?;
        let title = format!("Add {} to {array}", body.device);
        Ok(start_storage_task(&state, &who, title, move |s, t| {
            s.raid_add(&array, &device, t)
        }))
    })
    .await
}

async fn raid_stop(
    State(state): State<Shared>,
    who: Authed,
    Path(array): Path<String>,
) -> Result<Json<Started>, ApiError> {
    who.require(&state, "raid.manage")?;
    blocking(move || {
        let summary = fresh_summary(&state);
        if !summary.raids.iter().any(|r| r.name == array) {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                format!("there is no array named {array:?}"),
            ));
        }
        let device = crate::storage::free_device(&summary, &array).map_err(storage_error)?;
        Ok(start_storage_task(
            &state,
            &who,
            format!("Stop RAID {array}"),
            move |s, t| s.raid_stop(&device, t),
        ))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddPartitionBody {
    /// The first sector of the unallocated space, as the summary gave it.
    start_sector: u64,
    /// The size in MiB; missing takes all of the room.
    size_mib: Option<u64>,
}

/// Adds a partition in unallocated space of a disk that may carry the system: nothing that exists is touched.
async fn partition_add(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(body): Json<AddPartitionBody>,
) -> Result<Json<Started>, ApiError> {
    who.require(&state, "disks.manage")?;
    blocking(move || {
        let room = crate::storage::free_room(&fresh_summary(&state), &name, body.start_sector)
            .map_err(storage_error)?;
        let size = body.size_mib;
        Ok(start_storage_task(
            &state,
            &who,
            format!("Add a partition to {name}"),
            move |s, t| s.add_partition(&room, size, t),
        ))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfirmBody {
    confirm: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResizeBody {
    size_mib: u64,
}

/// Makes a partition or an array bigger (online, even the system's), or a partition not in use smaller.
async fn storage_resize(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(body): Json<ResizeBody>,
) -> Result<Json<Started>, ApiError> {
    who.require(&state, "disks.manage")?;
    blocking(move || {
        let plan = crate::storage::plan_resize(&fresh_summary(&state), &name, body.size_mib)
            .map_err(storage_error)?;
        Ok(start_storage_task(
            &state,
            &who,
            format!("Resize {name} to {} MiB", body.size_mib),
            move |s, t| s.resize(&plan, t),
        ))
    })
    .await
}

/// Deletes one partition (nothing else on the disk is touched).
async fn partition_delete(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(body): Json<ConfirmBody>,
) -> Result<Json<Started>, ApiError> {
    who.require(&state, "disks.manage")?;
    blocking(move || {
        confirmed(&body.confirm, &name)?;
        let partition =
            crate::storage::free_partition(&fresh_summary(&state), &name).map_err(storage_error)?;
        Ok(start_storage_task(
            &state,
            &who,
            format!("Delete {name}"),
            move |s, t| s.delete_partition(&partition, t),
        ))
    })
    .await
}

/// Takes an array apart: it is stopped and its members lose their RAID signature, so they are free again.
async fn raid_dissolve(
    State(state): State<Shared>,
    who: Authed,
    Path(array): Path<String>,
    Json(body): Json<ConfirmBody>,
) -> Result<Json<Started>, ApiError> {
    who.require(&state, "raid.manage")?;
    blocking(move || {
        confirmed(&body.confirm, &array)?;
        let summary = fresh_summary(&state);
        let Some(found) = summary.raids.iter().find(|r| r.name == array) else {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                format!("there is no array named {array:?}"),
            ));
        };
        let members: Vec<String> = found.members.iter().map(|m| m.device.clone()).collect();
        let device = crate::storage::free_device(&summary, &array).map_err(storage_error)?;
        Ok(start_storage_task(
            &state,
            &who,
            format!("Take {array} apart"),
            move |s, t| s.raid_dissolve(&device, &members, t),
        ))
    })
    .await
}

#[derive(Serialize)]
struct VolumeRow {
    name: String,
    device: String,
    /// The kernel name of the partition or array it is on (`md1p1`), when it can be told, mounted or not.
    device_name: Option<String>,
    mount_point: String,
    mounted: bool,
}

async fn volumes_list(
    State(state): State<Shared>,
    who: Authed,
) -> Result<Json<Vec<VolumeRow>>, ApiError> {
    who.require(&state, "disks.view")?;
    blocking(move || {
        let storage = crate::storage::Storage::new(
            state.runner.as_ref(),
            state.fstab.clone(),
            state.volumes_dir.clone(),
            Duration::ZERO,
        );
        let mounted: Vec<String> = state
            .source
            .read("/proc/self/mountinfo")
            .ok()
            .and_then(|t| feroxd_sys::mounts::parse_mountinfo(&t).ok())
            .map(|m| m.into_iter().map(|e| e.mount_point).collect())
            .unwrap_or_default();
        let rows = storage
            .volumes()
            .unwrap_or_default()
            .into_iter()
            .map(|(name, device, mount_point)| VolumeRow {
                mounted: mounted.contains(&mount_point),
                device_name: device
                    .strip_prefix("UUID=")
                    .and_then(|uuid| std::fs::read_link(format!("/dev/disk/by-uuid/{uuid}")).ok())
                    .and_then(|l| l.file_name().map(|n| n.to_string_lossy().into_owned())),
                name,
                device,
                mount_point,
            })
            .collect();
        Ok(Json(rows))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VolumeBody {
    name: String,
    device: String,
    /// Mount the file system it holds instead of making a new one.
    #[serde(default)]
    keep: bool,
    confirm: String,
}

async fn volume_create(
    State(state): State<Shared>,
    who: Authed,
    Json(body): Json<VolumeBody>,
) -> Result<Json<Started>, ApiError> {
    who.require(&state, "volumes.manage")?;
    blocking(move || {
        confirmed(&body.confirm, &body.device)?;
        crate::storage::check_volume_name(&body.name).map_err(storage_error)?;
        let device = crate::storage::free_device(&fresh_summary(&state), &body.device)
            .map_err(storage_error)?;
        let (name, keep) = (body.name, body.keep);
        Ok(start_storage_task(
            &state,
            &who,
            format!("Create volume {name}"),
            move |s, t| s.volume_create(&name, &device, keep, t).map(|_| ()),
        ))
    })
    .await
}

async fn volume_remove(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
) -> Result<Json<Started>, ApiError> {
    who.require(&state, "volumes.manage")?;
    blocking(move || {
        let storage = crate::storage::Storage::new(
            state.runner.as_ref(),
            state.fstab.clone(),
            state.volumes_dir.clone(),
            Duration::ZERO,
        );
        if !storage
            .volumes()
            .map_err(storage_error)?
            .iter()
            .any(|(n, _, _)| *n == name)
        {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                format!("there is no volume of Feroxd named {name:?}"),
            ));
        }
        Ok(start_storage_task(
            &state,
            &who,
            format!("Remove volume {name}"),
            move |s, t| s.volume_remove(&name, t),
        ))
    })
    .await
}

/// What a mounted device is used for, to say why it can or cannot be unmounted.
#[derive(Serialize)]
struct DeviceUsage {
    name: String,
    mounts: Vec<String>,
    /// The volume of Feroxd that is mounted there.
    volume: Option<String>,
    /// The shares whose folder is in it (a disabled one does not keep it busy).
    shares: Vec<UsingShare>,
    /// The other programs that hold something of it open.
    holders: Vec<crate::usage::Holder>,
    /// Why Feroxd refuses to change it (the system lives on it...).
    protected: Vec<String>,
}

#[derive(Serialize)]
struct UsingShare {
    name: String,
    path: String,
    enabled: bool,
}

/// What the device holds: its mount points and the reasons it is protected, from a fresh look at the machine.
fn device_facts(summary: &Summary, name: &str) -> Option<(Vec<String>, Vec<String>)> {
    for disk in &summary.disks {
        if disk.name == name {
            let mut mounts = disk.mounted_at.clone();
            mounts.extend(disk.partitions.iter().flat_map(|p| p.mounted_at.clone()));
            return Some((mounts, disk.protected_reasons.clone()));
        }
        if let Some(p) = disk.partitions.iter().find(|p| p.name == name) {
            return Some((p.mounted_at.clone(), p.protected_reasons.clone()));
        }
    }
    None
}

fn shares_in(state: &AppState, mounts: &[String]) -> Vec<UsingShare> {
    state
        .shares
        .all()
        .unwrap_or_default()
        .into_iter()
        .filter(|s| {
            mounts
                .iter()
                .any(|m| std::path::Path::new(&s.path).starts_with(m))
        })
        .map(|s| UsingShare {
            name: s.name,
            path: s.path,
            enabled: s.enabled,
        })
        .collect()
}

async fn device_usage(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
) -> Result<Json<DeviceUsage>, ApiError> {
    who.require(&state, "disks.view")?;
    blocking(move || {
        let summary = fresh_summary(&state);
        let Some((mounts, protected)) = device_facts(&summary, &name) else {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                format!("there is no disk or partition named {name:?}"),
            ));
        };
        let passwd = std::fs::read_to_string(crate::accounts::DEFAULT_PASSWD).unwrap_or_default();
        let mut holders = Vec::new();
        if state.runner.is_real() {
            for m in &mounts {
                holders.extend(crate::usage::holders(
                    std::path::Path::new("/proc"),
                    std::path::Path::new(m),
                    std::process::id(),
                    &passwd,
                ));
            }
        }
        holders.dedup_by_key(|h| h.pid);
        let storage = crate::storage::Storage::new(
            state.runner.as_ref(),
            state.fstab.clone(),
            state.volumes_dir.clone(),
            Duration::ZERO,
        );
        let volume = storage
            .volumes()
            .unwrap_or_default()
            .into_iter()
            .find(|(_, _, mount)| mounts.contains(mount))
            .map(|(n, _, _)| n);
        Ok(Json(DeviceUsage {
            shares: shares_in(&state, &mounts),
            name,
            mounts,
            volume,
            holders,
            protected,
        }))
    })
    .await
}

/// Unmounts a device, when no share that is served keeps it busy (the file system is not changed: it can then be
/// resized, or mounted again).
async fn device_unmount(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
) -> Result<Json<Started>, ApiError> {
    who.require(&state, "volumes.manage")?;
    blocking(move || {
        let device =
            crate::storage::free_device(&fresh_summary(&state), &name).map_err(storage_error)?;
        let busy: Vec<String> = shares_in(&state, device.mounted_at())
            .into_iter()
            .filter(|s| s.enabled)
            .map(|s| s.name)
            .collect();
        if !busy.is_empty() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                format!(
                    "the share {} uses {name}: disable it first",
                    busy.join(", ")
                ),
            ));
        }
        Ok(start_storage_task(
            &state,
            &who,
            format!("Unmount {name}"),
            move |s, t| s.unmount(&device, t),
        ))
    })
    .await
}

async fn volume_mount(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
) -> Result<Json<Started>, ApiError> {
    who.require(&state, "volumes.manage")?;
    blocking(move || {
        Ok(start_storage_task(
            &state,
            &who,
            format!("Mount volume {name}"),
            move |s, t| s.volume_mount(&name, t),
        ))
    })
    .await
}

// ----------------------------------------------------------------------------------------------- Samba

fn samba_error(e: SambaError) -> ApiError {
    let status = match e.kind {
        SambaErrorKind::Invalid => StatusCode::BAD_REQUEST,
        SambaErrorKind::Conflict => StatusCode::CONFLICT,
        SambaErrorKind::NotFound => StatusCode::NOT_FOUND,
        SambaErrorKind::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        SambaErrorKind::Failed => StatusCode::INTERNAL_SERVER_ERROR,
        SambaErrorKind::Forbidden => StatusCode::FORBIDDEN,
    };
    ApiError::new(status, e.message)
}

fn place_error(e: PlaceError) -> ApiError {
    let status = match &e {
        PlaceError::Unreadable(_) => StatusCode::INTERNAL_SERVER_ERROR,
        PlaceError::NotADirectory(_) => StatusCode::BAD_REQUEST,
        PlaceError::Refused { .. } => StatusCode::FORBIDDEN,
    };
    ApiError::new(status, e.to_string())
}

/// Runs blocking work (programs, files) off the server's thread.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(work).await.unwrap_or_else(|_| {
        Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the operation was interrupted",
        ))
    })
}

fn samba_of(state: &AppState) -> Samba<'_> {
    Samba::new(
        state.runner.as_ref(),
        state.samba_files.0.clone(),
        state.samba_files.1.clone(),
    )
    .memoized()
}

#[derive(Serialize)]
struct SambaOverview {
    /// How Samba as a whole works (`[smb]` of shares.toml).
    smb: crate::shares::SmbSettings,
    status: SambaStatus,
    /// The shares of `shares.toml`.
    shares: Vec<crate::shares::ShareDef>,
    /// The shares written in `smb.conf` by someone else (`null` when Samba cannot be read: `error` says why).
    foreign: Option<Vec<Share>>,
    error: Option<String>,
    /// Where the shares are written, for who prefers a text editor.
    file: String,
    /// The shares whose folder is prepared (see `shares::prepare_folder`).
    prepared: Vec<String>,
    /// What the folders that have a size use now, in bytes (by share name).
    quota_used: std::collections::BTreeMap<String, u64>,
    /// The ports of WebDAV shares speak HTTPS (a certificate is served), whatever way the interface was opened.
    webdav_tls: bool,
    /// Where FTP is served, and why it is not when something is missing.
    ftp: FtpView,
    /// The port of the S3 service, when it is on (HTTP, and HTTPS too with a certificate).
    s3_port: Option<u16>,
}

#[derive(Serialize)]
struct FtpView {
    port: u16,
    problem: Option<&'static str>,
}

fn ftp_view(state: &AppState) -> FtpView {
    let config = crate::config::Config::load(&state.config_path).unwrap_or_default();
    FtpView {
        port: config.ftp_addr().map_or(21, |a| a.port()),
        problem: crate::ftp::problem(&config, crate::tls::slot().is_set()),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SambaSettingsBody {
    signing: bool,
    #[serde(default)]
    confirm: bool,
}

/// Changes how Samba as a whole works (`[smb]` of shares.toml), and serves the shares again with it.
async fn samba_settings(
    State(state): State<Shared>,
    who: Authed,
    Json(b): Json<SambaSettingsBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "shares.manage")?;
    blocking(move || {
        let mut settings = state
            .shares
            .smb()
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        settings.signing = b.signing;
        state
            .shares
            .set_smb(settings)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        state.journal.info(
            "samba",
            &format!(
                "{} made signing {}",
                who.user,
                if b.signing { "mandatory" } else { "optional" }
            ),
        );
        let samba = samba_of(&state);
        let check = folder_check(&state);
        let outcome =
            crate::shares::Manager::new(&state.shares, &samba, &check).apply_file(b.confirm);
        let warnings = match outcome {
            Ok(o) => o.warnings,
            Err(e) => vec![e],
        };
        Ok(Json(Changed {
            ok: true,
            warning: (!warnings.is_empty()).then(|| warnings.join(" ")),
        }))
    })
    .await
}

async fn samba_overview(
    State(state): State<Shared>,
    who: Authed,
) -> Result<Json<SambaOverview>, ApiError> {
    who.require(&state, "shares.view")?;
    blocking(move || {
        let samba = samba_of(&state);
        let shares = state
            .shares
            .all()
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let status = samba.status();
        let (foreign, error) = if status.installed {
            match samba.foreign_shares() {
                Ok(list) => (Some(list), None),
                Err(e) => (None, Some(e.message)),
            }
        } else {
            (Some(Vec::new()), None)
        };
        let prepared = shares
            .iter()
            .filter(|s| crate::shares::folder_prepared(&s.path))
            .map(|s| s.name.clone())
            .collect();
        let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        let quota_used = shares
            .iter()
            .filter(|s| s.quota.is_some())
            .filter_map(|s| {
                crate::quota::used(
                    state.runner.as_ref(),
                    &mountinfo,
                    std::path::Path::new(&s.path),
                )
                .map(|used| (s.name.clone(), used))
            })
            .collect();
        let smb = state.shares.smb().unwrap_or_default();
        Ok(Json(SambaOverview {
            quota_used,
            smb,
            status,
            shares,
            foreign,
            error,
            file: state.shares.path().display().to_string(),
            prepared,
            webdav_tls: crate::tls::slot().is_set(),
            ftp: ftp_view(&state),
            s3_port: state.settings.s3_port(),
        }))
    })
    .await
}

/// A share as the interface sends it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShareBody {
    name: String,
    /// The folder to share; empty when `volume` is given (the folder is then `VOLUMES/volume/name/`).
    #[serde(default)]
    path: String,
    /// The volume that holds the folder of the share, made if it is not there yet.
    #[serde(default)]
    volume: Option<String>,
    /// The name of the folder: in `volume` for a new share (its own name without it); for a share that exists, its
    /// folder is renamed to it.
    #[serde(default)]
    folder: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default = "smb_only")]
    services: Vec<String>,
    #[serde(default)]
    guest: bool,
    #[serde(default)]
    access: std::collections::BTreeMap<String, crate::shares::Right>,
    /// What is deleted goes to the recycle bin.
    #[serde(default = "yes")]
    recycle: bool,
    /// Samba: the traffic is encrypted.
    #[serde(default = "yes")]
    smb_encrypt: bool,
    /// Samba: Time Machine may back up into it.
    #[serde(default)]
    time_machine: bool,
    /// NFS: the computers that may mount it, each with its right.
    #[serde(default)]
    nfs_clients: std::collections::BTreeMap<String, crate::shares::Right>,
    /// NFS: what becomes of the accounts of those computers.
    #[serde(default)]
    nfs_squash: crate::nfs::Squash,
    /// WebDAV: a port of its own for this share.
    #[serde(default)]
    webdav_port: Option<u16>,
    /// Served (the default), or kept but closed.
    #[serde(default = "yes")]
    enabled: bool,
    /// The most the folder may hold, in bytes.
    #[serde(default)]
    quota: Option<u64>,
    /// Accept to change a Samba newer than the tested versions.
    #[serde(default)]
    confirm: bool,
}

fn smb_only() -> Vec<String> {
    vec!["smb".to_owned()]
}

const fn yes() -> bool {
    true
}

impl ShareBody {
    fn into_def(self) -> (crate::shares::ShareDef, bool) {
        (
            crate::shares::ShareDef {
                name: self.name.trim().to_owned(),
                path: self.path.trim().to_owned(),
                description: self.description.trim().to_owned(),
                services: self.services,
                guest: self.guest,
                access: self.access,
                recycle: self.recycle,
                smb_encrypt: self.smb_encrypt,
                time_machine: self.time_machine,
                nfs_clients: self.nfs_clients,
                nfs_squash: self.nfs_squash,
                webdav_port: self.webdav_port,
                enabled: self.enabled,
                quota: self.quota,
            },
            self.confirm,
        )
    }
}

#[derive(Serialize)]
struct Changed {
    ok: bool,
    warning: Option<String>,
}

/// The guard's word on a folder to share: the system and Feroxd are never shared, and it must be a folder.
fn folder_check(state: &AppState) -> impl Fn(&str) -> Result<String, String> + Sync + '_ {
    move |path: &str| {
        authorize_share_directory(state.source.as_ref(), &state.anchors, path)
            .map(|a| a.path().to_owned())
            .map_err(|e| e.to_string())
    }
}

/// Runs a change of the shares and says how it went, in the journal and to the interface.
fn change_shares(
    state: &AppState,
    what: &str,
    confirmed: bool,
    change: impl FnOnce(&mut Vec<crate::shares::ShareDef>) -> Result<(), SambaError>,
) -> Result<Json<Changed>, ApiError> {
    let samba = samba_of(state);
    let check = folder_check(state);
    let manager = crate::shares::Manager::new(&state.shares, &samba, &check);
    let mut outcome = manager.change(confirmed, change).map_err(|e| {
        state
            .journal
            .warn("shares", &format!("{what}: not done: {e}"));
        samba_error(e)
    })?;
    state.journal.info("shares", what);
    let by_ftp = |list: Vec<crate::shares::ShareDef>| list.iter().any(|s| s.served_by("ftp"));
    if state.shares.all().is_ok_and(by_ftp) {
        outcome
            .warnings
            .extend(ftp_view(state).problem.map(str::to_owned));
    }
    for w in &outcome.warnings {
        state.journal.warn("shares", w);
    }
    Ok(Json(Changed {
        ok: true,
        warning: (!outcome.warnings.is_empty()).then(|| outcome.warnings.join(" ")),
    }))
}

/// Checks the folder of a new or moved share at once, so that the answer says why it is refused.
fn checked_folder(state: &AppState, def: &mut crate::shares::ShareDef) -> Result<(), ApiError> {
    let place = authorize_share_directory(state.source.as_ref(), &state.anchors, &def.path)
        .map_err(|e| {
            state
                .journal
                .warn("shares", &format!("share {:?} refused: {e}", def.name));
            place_error(e)
        })?;
    def.path = place.path().to_owned();
    Ok(())
}

async fn share_add(
    State(state): State<Shared>,
    who: Authed,
    Json(body): Json<ShareBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "shares.manage")?;
    blocking(move || {
        let volume = body.volume.clone().filter(|v| !v.is_empty());
        let folder = body.folder.clone().filter(|v| !v.is_empty());
        let (mut def, confirmed) = body.into_def();
        if let Some(volume) = volume {
            let folder = folder.as_deref().unwrap_or(&def.name);
            def.path = crate::shares::volume_folder(&state.volumes_dir, &volume, folder)
                .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        }
        checked_folder(&state, &mut def)?;
        let what = format!(
            "share {:?} created on {} by {}",
            def.name, def.path, who.user
        );
        change_shares(&state, &what, confirmed, move |list| {
            if list.iter().any(|s| s.name.eq_ignore_ascii_case(&def.name)) {
                return Err(SambaError::new(
                    SambaErrorKind::Conflict,
                    format!("a share named {:?} already exists", def.name),
                ));
            }
            list.push(def);
            Ok(())
        })
    })
    .await
}

async fn samba_enable(
    State(state): State<Shared>,
    who: Authed,
    Query(q): Query<ConfirmQuery>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "shares.manage")?;
    blocking(move || {
        let applied = samba_of(&state).enable(q.confirm).map_err(|e| {
            state
                .journal
                .warn("samba", &format!("preparation failed: {e}"));
            samba_error(e)
        })?;
        state.journal.info(
            "samba",
            "smb.conf now includes the shares managed by Feroxd",
        );
        // what shares.toml says can be served now
        let samba = samba_of(&state);
        let check = folder_check(&state);
        let outcome =
            crate::shares::Manager::new(&state.shares, &samba, &check).apply_file(q.confirm);
        let mut warnings: Vec<String> = applied.warning.into_iter().collect();
        match outcome {
            Ok(o) => warnings.extend(o.warnings),
            Err(e) => warnings.push(e),
        }
        Ok(Json(Changed {
            ok: true,
            warning: (!warnings.is_empty()).then(|| warnings.join(" ")),
        }))
    })
    .await
}

#[derive(Deserialize)]
struct ConfirmQuery {
    #[serde(default)]
    confirm: bool,
}

async fn share_remove(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Query(q): Query<ConfirmQuery>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "shares.manage")?;
    blocking(move || {
        let what = format!(
            "share {name:?} removed by {} (the folder is not touched)",
            who.user
        );
        change_shares(&state, &what, q.confirm, move |list| {
            let before = list.len();
            list.retain(|s| !s.name.eq_ignore_ascii_case(&name));
            if list.len() == before {
                return Err(SambaError::new(
                    SambaErrorKind::NotFound,
                    format!("there is no share named {name:?} in the shares of Feroxd"),
                ));
            }
            Ok(())
        })
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AdminRemoval {
    /// How many times the removal was confirmed: three are needed.
    confirmations: u8,
}

/// Turns the account `admin` of the configuration file off. Only the file turns it back on.
async fn admin_remove(
    State(state): State<Shared>,
    who: Authed,
    Json(body): Json<AdminRemoval>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "*")?;
    if state.credentials() == Credentials::Open {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "login is disabled (auth = \"none\"): there is no administrator to remove",
        ));
    }
    if body.confirmations < 3 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "removing the administrator needs three confirmations",
        ));
    }
    blocking(move || {
        crate::config::store_admin_disabled(&state.config_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        state.set_admin_enabled(false);
        state.sessions.revoke_user(ADMIN);
        state.journal.warn(
            "accounts",
            &format!(
                "the administrator was turned off by {} (admin_enabled = false in {})",
                who.user,
                state.config_path.display()
            ),
        );
        Ok(Json(Changed {
            ok: true,
            warning: None,
        }))
    })
    .await
}

/// Prepares the folder of a share (see `shares::prepare_folder`), as a task, then serves it again with the group.
async fn share_prepare(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
) -> Result<Json<Started>, ApiError> {
    who.require(&state, "shares.manage")?;
    blocking(move || {
        let share = state
            .shares
            .all()
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?
            .into_iter()
            .find(|s| s.name.eq_ignore_ascii_case(&name))
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::NOT_FOUND,
                    format!("there is no share named {name:?}"),
                )
            })?;
        let place = authorize_share_directory(state.source.as_ref(), &state.anchors, &share.path)
            .map_err(place_error)?;
        let path = place.path().to_owned();
        let task = state
            .tasks
            .start_for(&format!("Prepare the folder of {}", share.name), &who.user);
        let id = task.id().0;
        state.journal.info(
            "shares",
            &format!("folder of {:?} prepared by {}", share.name, who.user),
        );
        let shared = state.clone();
        std::thread::spawn(move || {
            match crate::shares::prepare_folder(shared.runner.as_ref(), &path, &|line| {
                task.log(line)
            }) {
                Ok(()) => {
                    let samba = samba_of(&shared);
                    let check = folder_check(&shared);
                    match crate::shares::Manager::new(&shared.shares, &samba, &check)
                        .apply_file(false)
                    {
                        Ok(o) => o.warnings.iter().for_each(|w| task.log(w)),
                        Err(e) => task.log(&e),
                    }
                    task.succeed();
                }
                Err(e) => {
                    shared.journal.warn("shares", &e);
                    task.fail(&e);
                }
            }
        });
        Ok(Json(Started { ok: true, task: id }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnabledBody {
    enabled: bool,
    #[serde(default)]
    confirm: bool,
}

/// Serves a share again, or closes it without forgetting it.
async fn share_enabled(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(body): Json<EnabledBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "shares.manage")?;
    blocking(move || {
        let what = format!(
            "share {name:?} {} by {}",
            if body.enabled { "enabled" } else { "disabled" },
            who.user
        );
        change_shares(&state, &what, body.confirm, move |list| {
            let Some(share) = list.iter_mut().find(|s| s.name.eq_ignore_ascii_case(&name)) else {
                return Err(SambaError::new(
                    SambaErrorKind::NotFound,
                    format!("there is no share named {name:?} in the shares of Feroxd"),
                ));
            };
            share.enabled = body.enabled;
            Ok(())
        })
    })
    .await
}

/// Replaces a share with what the interface sends (it may be renamed, and its folder too).
async fn share_update(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(body): Json<ShareBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "shares.manage")?;
    blocking(move || {
        let folder = body.folder.clone().filter(|v| !v.is_empty());
        let (mut def, confirmed) = body.into_def();
        let all = state
            .shares
            .all()
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let current = all.iter().find(|s| s.name.eq_ignore_ascii_case(&name));
        let mut renamed = None;
        if let (Some(folder), Some(current)) = (&folder, current) {
            renamed = crate::shares::rename_folder(&state.volumes_dir, &all, &name, folder)
                .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
            def.path = renamed.as_ref().map_or_else(
                || current.path.clone(),
                |(_, new)| new.display().to_string(),
            );
        }
        let moved = current.is_none_or(|s| s.path != def.path);
        let what = format!("share {name:?} changed by {}", who.user);
        let outcome = (|| {
            if moved {
                checked_folder(&state, &mut def)?;
            }
            change_shares(&state, &what, confirmed, |list| {
                let Some(at) = list.iter().position(|s| s.name.eq_ignore_ascii_case(&name)) else {
                    return Err(SambaError::new(
                        SambaErrorKind::NotFound,
                        format!("there is no share named {name:?} in the shares of Feroxd"),
                    ));
                };
                if list
                    .iter()
                    .enumerate()
                    .any(|(i, s)| i != at && s.name.eq_ignore_ascii_case(&def.name))
                {
                    return Err(SambaError::new(
                        SambaErrorKind::Conflict,
                        format!("a share named {:?} already exists", def.name),
                    ));
                }
                list[at] = def.clone();
                Ok(())
            })
        })();
        // the folder keeps its name when the change is refused
        if let (Err(_), Some((old, new))) = (&outcome, &renamed) {
            let _ = std::fs::rename(new, old);
        }
        outcome
    })
    .await
}

// ------------------------------------------------------------------------------------------- accounts

/// Runs one change of the accounts off the server's thread, and records it in the journal.
async fn account_change(
    state: Shared,
    done: String,
    change: impl FnOnce(&Accounts<'_>) -> Result<(), SambaError> + Send + 'static,
) -> Result<Json<Changed>, ApiError> {
    blocking(move || {
        let samba = samba_of(&state);
        let accounts = Accounts::new(
            state.runner.as_ref(),
            &samba,
            &state.webusers,
            state.account_files.0.clone(),
            state.account_files.1.clone(),
        )
        .with_policy(state.policy())
        .with_require_totp(state.totp_global())
        .with_shares(&state.shares);
        change(&accounts).map_err(|e| {
            state
                .journal
                .warn("accounts", &format!("not done ({done}): {e}"));
            samba_error(e)
        })?;
        state.journal.info("accounts", &done);
        crate::webdav::remembered().forget_all();
        // what an account sees over SFTP follows its groups (and a new account gets its folder)
        let check = folder_check(&state);
        match crate::shares::Manager::new(&state.shares, &samba, &check).apply_file(false) {
            Ok(o) => {
                for w in &o.warnings {
                    state.journal.warn("shares", w);
                }
            }
            Err(e) => state.journal.warn("shares", &e),
        }
        Ok(Json(Changed {
            ok: true,
            warning: None,
        }))
    })
    .await
}

// --------------------------------------------------------------------------------------------------------- SFTP

async fn sftp_overview(
    State(state): State<Shared>,
    who: Authed,
) -> Result<Json<crate::sftp::Overview>, ApiError> {
    who.require(&state, "shares.view")?;
    blocking(move || {
        let settings = state.shares.sftp().unwrap_or_default();
        Ok(Json(crate::sftp::overview(settings)))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SftpSettingsBody {
    passwords: bool,
}

/// Changes how the accounts log in over SFTP, and applies it.
async fn sftp_settings(
    State(state): State<Shared>,
    who: Authed,
    Json(b): Json<SftpSettingsBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "shares.manage")?;
    blocking(move || {
        state
            .shares
            .set_sftp(crate::sftp::SftpSettings {
                passwords: b.passwords,
            })
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        state.journal.info(
            "sftp",
            &format!(
                "{} made SFTP accept {}",
                who.user,
                if b.passwords {
                    "passwords and keys"
                } else {
                    "keys only"
                }
            ),
        );
        let samba = samba_of(&state);
        let check = folder_check(&state);
        let warnings =
            match crate::shares::Manager::new(&state.shares, &samba, &check).apply_file(false) {
                Ok(o) => o.warnings,
                Err(e) => vec![e],
            };
        Ok(Json(Changed {
            ok: true,
            warning: (!warnings.is_empty()).then(|| warnings.join(" ")),
        }))
    })
    .await
}

// -------------------------------------------------------------------------------------------------------- rsync

async fn rsync_overview(
    State(state): State<Shared>,
    who: Authed,
) -> Result<Json<crate::rsync::Overview>, ApiError> {
    who.require(&state, "shares.view")?;
    blocking(move || {
        let settings = state.shares.rsync().unwrap_or_default();
        Ok(Json(crate::rsync::overview(&settings)))
    })
    .await
}

/// Changes which networks may use the rsync daemon (none: those by default), and applies it.
async fn rsync_settings(
    State(state): State<Shared>,
    who: Authed,
    Json(b): Json<crate::rsync::RsyncSettings>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "shares.manage")?;
    blocking(move || {
        b.check()
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        state
            .shares
            .set_rsync(&b)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        state.journal.info(
            "rsync",
            &format!("{} let these networks use rsync: {}", who.user, b.allowed().join(" ")),
        );
        let samba = samba_of(&state);
        let check = folder_check(&state);
        let warnings =
            match crate::shares::Manager::new(&state.shares, &samba, &check).apply_file(false) {
                Ok(o) => o.warnings,
                Err(e) => vec![e],
            };
        Ok(Json(Changed {
            ok: true,
            warning: (!warnings.is_empty()).then(|| warnings.join(" ")),
        }))
    })
    .await
}

#[derive(Serialize)]
struct KeysView {
    keys: String,
    parsed: Vec<crate::sftp::PublicKey>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeysBody {
    keys: String,
}

/// Whether `name` is an account Feroxd created (the only ones SFTP serves).
fn sftp_account(state: &AppState, name: &str) -> Result<(), ApiError> {
    let read = |p: &PathBuf| std::fs::read_to_string(p).unwrap_or_default();
    let accounts = crate::accounts::feroxd_accounts(
        &read(&state.account_files.0),
        &read(&state.account_files.1),
    )
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.message))?;
    if accounts.iter().any(|(n, _)| n == name) {
        Ok(())
    } else {
        Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!(
                "{name} is not a user of the shares created by Feroxd: SFTP keys are for those only"
            ),
        ))
    }
}

fn keys_view(name: &str) -> KeysView {
    let keys = crate::sftp::keys_of(name);
    let parsed = keys
        .lines()
        .filter_map(|l| crate::sftp::read_key(l).ok())
        .collect();
    KeysView { keys, parsed }
}

fn store_keys(
    state: &AppState,
    by: &str,
    name: &str,
    keys: &str,
) -> Result<Json<Changed>, ApiError> {
    sftp_account(state, name)?;
    let n =
        crate::sftp::set_keys(name, keys).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    state
        .journal
        .info("sftp", &format!("{by} set {n} SSH key(s) of {name}"));
    Ok(Json(Changed {
        ok: true,
        warning: None,
    }))
}

async fn own_keys(State(state): State<Shared>, who: Authed) -> Result<Json<KeysView>, ApiError> {
    blocking(move || {
        sftp_account(&state, &who.user)?;
        Ok(Json(keys_view(&who.user)))
    })
    .await
}

async fn set_own_keys(
    State(state): State<Shared>,
    who: Authed,
    Json(b): Json<KeysBody>,
) -> Result<Json<Changed>, ApiError> {
    blocking(move || store_keys(&state, &who.user, &who.user, &b.keys)).await
}

async fn user_keys(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
) -> Result<Json<KeysView>, ApiError> {
    who.require(&state, "users.view")?;
    blocking(move || {
        sftp_account(&state, &name)?;
        Ok(Json(keys_view(&name)))
    })
    .await
}

async fn set_user_keys(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(b): Json<KeysBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "users.manage")?;
    who.outranks(&state, &name)?;
    blocking(move || store_keys(&state, &who.user, &name, &b.keys)).await
}

async fn accounts_overview(
    State(state): State<Shared>,
    who: Authed,
) -> Result<Json<Overview>, ApiError> {
    who.require_any(&state, &["users.view", "shares.manage"])?;
    let seen_by = who.permissions(&state);
    blocking(move || {
        let samba = samba_of(&state);
        Accounts::new(
            state.runner.as_ref(),
            &samba,
            &state.webusers,
            state.account_files.0.clone(),
            state.account_files.1.clone(),
        )
        .with_policy(state.policy())
        .with_require_totp(state.totp_global())
        .overview()
        .map(|mut overview| {
            // only who may see the users sees what they are allowed to do
            if !permissions::allows(&seen_by, "users.view") {
                overview
                    .users
                    .iter_mut()
                    .for_each(|u| u.permissions.clear());
                overview
                    .others
                    .iter_mut()
                    .for_each(|u| u.permissions.clear());
            }
            Json(overview)
        })
        .map_err(samba_error)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewUserBody {
    name: String,
    password: String,
    #[serde(default)]
    groups: Vec<String>,
    #[serde(default)]
    confirm: bool,
}

async fn user_add(
    State(state): State<Shared>,
    who: Authed,
    Json(b): Json<NewUserBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "users.manage")?;
    let done = format!("user {} created", b.name);
    account_change(state, done, move |a| {
        a.add_user(&b.name, &b.password, &b.groups, b.confirm)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordOfBody {
    password: String,
    #[serde(default)]
    confirm: bool,
}

async fn user_password(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(b): Json<PasswordOfBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "users.manage")?;
    who.outranks(&state, &name)?;
    let done = format!("password of user {name} changed");
    let (sessions, gone, actor) = (state.clone(), name.clone(), who.user.clone());
    let result = account_change(state, done, move |a| {
        a.set_password(&name, &b.password, b.confirm)
    })
    .await;
    if result.is_ok() && gone != actor {
        // somebody who had the old password, or a stolen session, must not keep the account
        sessions.sessions.revoke_user(&gone);
        crate::terminal::close_all_of(&gone);
        crate::webdav::remembered().forget_all();
    }
    result
}

async fn other_grant(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Json(b): Json<PasswordOfBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "users.manage")?;
    let done = format!("account {name} can now open shares");
    account_change(state, done, move |a| {
        a.grant_access(&name, &b.password, b.confirm)
    })
    .await
}

async fn other_revoke(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Query(q): Query<ConfirmQuery>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "users.manage")?;
    let done = format!("account {name} can no longer open shares");
    let who_gone = name.clone();
    let sessions = state.clone();
    let result = account_change(state, done, move |a| a.revoke_access(&name, q.confirm)).await;
    if result.is_ok() {
        sessions.sessions.revoke_user(&who_gone);
        crate::terminal::close_all_of(&who_gone);
        let _ = crate::appkeys::AppKeys::in_dir(&sessions.state_dir).revoke_all(&who_gone);
        let _ = crate::rsync::Keys::beside(sessions.shares.path()).revoke(&who_gone);
        let _ = crate::s3::keys::S3Keys::in_dir(&sessions.state_dir).revoke_all(&who_gone);
        crate::webdav::remembered().forget_all();
    }
    result
}

async fn user_remove(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Query(q): Query<ConfirmQuery>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "users.manage")?;
    who.outranks(&state, &name)?;
    let done = format!("user {name} removed");
    let who_gone = name.clone();
    let sessions = state.clone();
    let result = account_change(state, done, move |a| a.remove_user(&name, q.confirm)).await;
    if result.is_ok() {
        sessions.sessions.revoke_user(&who_gone);
        crate::terminal::close_all_of(&who_gone);
        let _ = crate::appkeys::AppKeys::in_dir(&sessions.state_dir).revoke_all(&who_gone);
        let _ = crate::rsync::Keys::beside(sessions.shares.path()).revoke(&who_gone);
        let _ = crate::s3::keys::S3Keys::in_dir(&sessions.state_dir).revoke_all(&who_gone);
        crate::sharelinks::Store::in_dir(&sessions.state_dir).remove_of(&who_gone);
        crate::webdav::remembered().forget_all();
    }
    result
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewGroupBody {
    name: String,
    #[serde(default)]
    confirm: bool,
}

async fn group_add(
    State(state): State<Shared>,
    who: Authed,
    Json(b): Json<NewGroupBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "users.manage")?;
    let done = format!("group {} created", b.name);
    account_change(state, done, move |a| a.add_group(&b.name, b.confirm)).await
}

async fn group_remove(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
    Query(q): Query<ConfirmQuery>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "users.manage")?;
    let done = format!("group {name} removed");
    account_change(state, done, move |a| a.remove_group(&name, q.confirm)).await
}

async fn member_add(
    State(state): State<Shared>,
    who: Authed,
    Path((group, user)): Path<(String, String)>,
    Query(q): Query<ConfirmQuery>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "users.manage")?;
    who.outranks(&state, &user)?;
    let done = format!("user {user} added to group {group}");
    account_change(state, done, move |a| {
        a.set_member(&group, &user, true, q.confirm)
    })
    .await
}

async fn member_remove(
    State(state): State<Shared>,
    who: Authed,
    Path((group, user)): Path<(String, String)>,
    Query(q): Query<ConfirmQuery>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "users.manage")?;
    who.outranks(&state, &user)?;
    let done = format!("user {user} removed from group {group}");
    account_change(state, done, move |a| {
        a.set_member(&group, &user, false, q.confirm)
    })
    .await
}

pub(crate) mod files;
mod keys;
mod linkshare;
mod backups;
mod schedule;
mod devices;
mod firewall;
mod snmp;
mod time;
mod wol;
mod ups;
pub(crate) mod iscsi;
mod recovery;
pub use recovery::{check_base as check_link_base, url_of as link_url};
mod signin;
mod terminal;
mod versions;
mod wireguard;

#[cfg(test)]
pub(crate) mod tests;

// -------------------------------------------------------------------------------------------------- certificates

fn cert_store(state: &AppState) -> crate::certs::Store {
    crate::certs::Store::new(crate::certs::dir_beside(&state.config_path))
}

#[derive(Serialize)]
struct CertsView {
    certs: Vec<crate::certs::Info>,
    /// The certificate HTTPS is served with (a name of the list), if one is chosen there.
    in_use: Option<String>,
    /// HTTPS is served now (it starts with the service).
    https_running: bool,
    https_bind: String,
    http: crate::config::HttpMode,
}

async fn certs_list(State(state): State<Shared>, who: Authed) -> Result<Json<CertsView>, ApiError> {
    who.require(&state, "settings.view")?;
    blocking(move || {
        let config = crate::config::Config::load(&state.config_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        Ok(Json(CertsView {
            certs: cert_store(&state).list(),
            in_use: config.certificate.clone(),
            https_running: crate::tls::slot().is_set(),
            https_bind: config.https_bind,
            http: config.http,
        }))
    })
    .await
}

fn cert_done(
    state: &AppState,
    who: &str,
    what: &str,
    r: Result<crate::certs::Info, String>,
) -> Result<Json<crate::certs::Info>, ApiError> {
    match r {
        Ok(info) => {
            state
                .journal
                .info("certificates", &format!("{who}: {what} {}", info.name));
            Ok(Json(info))
        }
        Err(e) => Err(ApiError::new(StatusCode::BAD_REQUEST, e)),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthorityBody {
    name: String,
    common_name: String,
    #[serde(default = "ten")]
    years: u32,
}

const fn ten() -> u32 {
    10
}

async fn cert_authority(
    State(state): State<Shared>,
    who: Authed,
    Json(b): Json<AuthorityBody>,
) -> Result<Json<crate::certs::Info>, ApiError> {
    who.require(&state, "settings.manage")?;
    blocking(move || {
        let r = cert_store(&state).create_authority(
            &b.name,
            b.common_name.trim(),
            b.years,
            feroxd_core::time::now(),
        );
        cert_done(&state, &who.user, "made the certificate authority", r)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CertificateBody {
    name: String,
    authority: String,
    names: Vec<String>,
    #[serde(default = "most_days")]
    days: u32,
}

const fn most_days() -> u32 {
    crate::certs::MAX_DAYS
}

async fn cert_create(
    State(state): State<Shared>,
    who: Authed,
    Json(b): Json<CertificateBody>,
) -> Result<Json<crate::certs::Info>, ApiError> {
    who.require(&state, "settings.manage")?;
    blocking(move || {
        let names: Vec<String> = b
            .names
            .iter()
            .map(|n| n.trim().to_owned())
            .filter(|n| !n.is_empty())
            .collect();
        let r = cert_store(&state).create_certificate(
            &b.name,
            &b.authority,
            &names,
            b.days,
            feroxd_core::time::now(),
        );
        cert_done(&state, &who.user, "made the certificate", r)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportBody {
    name: String,
    cert: String,
    #[serde(default)]
    key: Option<String>,
}

async fn cert_import(
    State(state): State<Shared>,
    who: Authed,
    Json(b): Json<ImportBody>,
) -> Result<Json<crate::certs::Info>, ApiError> {
    who.require(&state, "settings.manage")?;
    blocking(move || {
        let key = b.key.as_deref().filter(|k| !k.trim().is_empty());
        let r = cert_store(&state).import(&b.name, &b.cert, key);
        cert_done(&state, &who.user, "imported the certificate", r)
    })
    .await
}

async fn cert_renew(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
) -> Result<Json<crate::certs::Info>, ApiError> {
    who.require(&state, "settings.manage")?;
    blocking(move || {
        let r = cert_store(&state).renew(&name, feroxd_core::time::now());
        let out = cert_done(&state, &who.user, "renewed the certificate", r);
        let _ = state.reload();
        out
    })
    .await
}

async fn cert_remove(
    State(state): State<Shared>,
    who: Authed,
    Path(name): Path<String>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "settings.manage")?;
    blocking(move || {
        let in_use = crate::config::Config::load(&state.config_path)
            .ok()
            .and_then(|c| c.certificate)
            .is_some_and(|n| n == name);
        if in_use {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                format!("{name} is the certificate of HTTPS: choose another one first"),
            ));
        }
        cert_store(&state)
            .remove(&name)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        state.journal.info(
            "certificates",
            &format!("{}: removed the certificate {name}", who.user),
        );
        Ok(Json(Changed {
            ok: true,
            warning: None,
        }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UseBody {
    name: Option<String>,
}

/// Chooses the certificate of HTTPS (none: plain HTTP only, after a restart).
async fn cert_use(
    State(state): State<Shared>,
    who: Authed,
    Json(b): Json<UseBody>,
) -> Result<Json<Changed>, ApiError> {
    who.require(&state, "settings.manage")?;
    blocking(move || {
        if let Some(n) = &b.name {
            let info = cert_store(&state)
                .info(n)
                .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
            if info.authority || !info.has_key {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("{n} cannot be shown by a service: choose a certificate with its key"),
                ));
            }
        }
        let was_running = crate::tls::slot().is_set();
        let mut change = serde_json::Map::new();
        change.insert(
            "certificate".to_owned(),
            b.name
                .clone()
                .map_or(serde_json::Value::Null, serde_json::Value::String),
        );
        crate::config::store_settings(&state.config_path, &change)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
        state.journal.info(
            "certificates",
            &format!(
                "{}: HTTPS uses {}",
                who.user,
                b.name.as_deref().unwrap_or("no certificate")
            ),
        );
        let mut warnings = state.reload();
        if b.name.is_some() != was_running {
            warnings.push("restart Feroxd to start or stop HTTPS".to_owned());
        }
        Ok(Json(Changed {
            ok: true,
            warning: (!warnings.is_empty()).then(|| warnings.join(" ")),
        }))
    })
    .await
}

/// The certificate itself (public), to install on a computer: `NAME.crt`, in PEM.
async fn cert_download(
    State(state): State<Shared>,
    _who: Authed,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    blocking(move || {
        crate::certs::check_name(&name).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        let (cert, _) = cert_store(&state).paths(&name);
        let pem = std::fs::read_to_string(&cert)
            .map_err(|_| ApiError::new(StatusCode::NOT_FOUND, "no such certificate"))?;
        // only the first one: a certificate made here carries the one of its authority after it
        let first = pem
            .split_inclusive("-----END CERTIFICATE-----\n")
            .next()
            .unwrap_or(&pem)
            .to_owned();
        let mut r = first.into_response();
        let h = r.headers_mut();
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-x509-ca-cert"),
        );
        if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{name}.crt\"")) {
            h.insert(header::CONTENT_DISPOSITION, v);
        }
        Ok(r)
    })
    .await
}
