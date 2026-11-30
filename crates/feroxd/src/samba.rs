//! Samba: which shares exist, and creating or removing the ones Feroxd manages.
//!
//! Feroxd keeps no list of shares of its own. What Samba serves is read with `testparm`, which prints the
//! configuration the way Samba itself understands it (includes expanded, defaults named). The shares Feroxd
//! creates are written in one file that `smb.conf` includes (`/etc/samba/feroxd.conf`); the rest of `smb.conf`
//! is never modified, except for the single `include` line added by [`Samba::enable`], after a backup.
//!
//! Every change is checked before it counts: the new file is written, `testparm` must accept the whole
//! configuration and show the change, and only then Samba is told to reload it. If anything is wrong the previous
//! file is put back.
//!
//! Which Samba versions are accepted is decided by [`policy`]: a version outside the tested range makes the
//! functions read-only, or disables them.

use feroxd_core::tools::{Support, TestedRange, ToolPolicy, Version};
use feroxd_sys::exec::Runner;
use feroxd_sys::guard::PathAuthorization;
use serde::Serialize;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// The usual place of the main Samba configuration.
pub const DEFAULT_MAIN_CONFIG: &str = "/etc/samba/smb.conf";
/// The file that holds the shares created by Feroxd.
pub const DEFAULT_INCLUDE: &str = "/etc/samba/feroxd.conf";

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_NAME_LEN: usize = 80;
const MAX_COMMENT_LEN: usize = 200;
const RESERVED_NAMES: [&str; 5] = ["global", "homes", "printers", "print$", "ipc$"];
const FILE_HEADER: &str = "\
# Shares managed by Feroxd. This file is rewritten by Feroxd (`feroxd share ...`): to keep a change\n\
# made by hand, move the share to smb.conf.\n";

/// Only one change of the Samba configuration at a time in this program.
static CHANGE_LOCK: Mutex<()> = Mutex::new(());

/// The tested versions of Samba: 4.17 (Debian 12) to 4.22 (Debian 13). The functions used (the `smb.conf`
/// syntax, `testparm -s`, `smbcontrol reload-config`) are stable across the whole 4.x series; a newer 4.x is
/// read but not changed without confirmation, any other major is refused.
#[must_use]
pub fn policy() -> ToolPolicy {
    ToolPolicy::new(
        "Samba",
        vec![TestedRange::new(
            Version::new(4, 17, 0),
            Version::new(4, 22, 99),
        )],
    )
}

// ------------------------------------------------------------------------------------------------ errors

/// What kind of problem it is, for the interface to answer properly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// What was asked is not acceptable.
    Invalid,
    /// It clashes with what exists.
    Conflict,
    /// What was asked for does not exist.
    NotFound,
    /// Samba is missing, too old or too new, or not prepared: nothing was changed.
    Unavailable,
    /// Something went wrong while doing it.
    Failed,
    /// The person is not allowed to do it.
    Forbidden,
}

/// Why an operation did not happen.
#[derive(Debug)]
pub struct SambaError {
    /// The kind of problem.
    pub kind: ErrorKind,
    /// A message for the user.
    pub message: String,
}

impl SambaError {
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Invalid, message)
    }

    pub(crate) fn failed(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Failed, message)
    }
}

impl fmt::Display for SambaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SambaError {}

// ------------------------------------------------------------------------------------------------- model

/// A share, as Samba serves it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Share {
    /// The name clients see.
    pub name: String,
    /// The shared directory.
    pub path: String,
    /// A description.
    pub comment: Option<String>,
    /// Clients cannot write.
    pub read_only: bool,
    /// Clients need no password.
    pub guest_ok: bool,
    /// The users and groups (`@group`) that may use it.
    pub valid_users: Vec<String>,
    /// Every user of Samba may use it (nobody is named, and the share is served).
    pub everyone: bool,
    /// Samba serves it. A share nobody may use is not served at all.
    pub available: bool,
    /// True when Feroxd created it and can change it; false when it comes from the rest of `smb.conf`.
    pub managed: bool,
}

/// What is needed to create a share (the directory comes from the guard's authorization).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewShare {
    /// The name clients see.
    pub name: String,
    /// A description.
    pub comment: Option<String>,
    /// Clients cannot write.
    pub read_only: bool,
    /// Clients need no password.
    pub guest_ok: bool,
    /// The users and groups (`@group`) that may use it.
    pub valid_users: Vec<String>,
    /// Every user of Samba may use it. Without this and without users, nobody may.
    pub everyone: bool,
}

/// What to change in a share Feroxd created. What is `None` stays as it is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShareChanges {
    /// The description (an empty text removes it).
    pub comment: Option<String>,
    /// Clients cannot write.
    pub read_only: Option<bool>,
    /// Clients need no password.
    pub guest_ok: Option<bool>,
    /// The users and groups that may use it (an empty list means nobody, unless `everyone` says otherwise).
    pub valid_users: Option<Vec<String>>,
    /// Every user of Samba may use it.
    pub everyone: Option<bool>,
}

/// What is known about Samba on this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SambaStatus {
    /// Is the `smbd` program there?
    pub installed: bool,
    /// Its version.
    pub version: Option<String>,
    /// What Feroxd allows with that version: `full`, `cautious`, `refused` or `unknown`.
    pub support: &'static str,
    /// The decision in a sentence.
    pub explanation: String,
    /// The main configuration file.
    pub config_file: String,
    /// The file of the shares managed by Feroxd.
    pub include_file: String,
    /// Does the main configuration include that file? Without it Feroxd cannot create shares.
    pub include_enabled: bool,
}

/// The result of a change.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Applied {
    /// Something the user should know (Samba was not running...).
    pub warning: Option<String>,
}

/// A raw section of a configuration file: its name and its `key = value` lines, keys in lowercase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// Name between the brackets.
    pub name: String,
    /// Parameters in file order.
    pub params: Vec<(String, String)>,
}

impl Section {
    /// The last value of a parameter (keys in lowercase).
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.params
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn first_of(&self, keys: &[&str]) -> Option<&str> {
        keys.iter().find_map(|k| self.get(k))
    }
}

fn normalize_key(key: &str) -> String {
    key.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Reads the text of a Samba configuration (`smb.conf`, the output of `testparm -s`, the managed file).
///
/// # Errors
/// If a parameter appears before any section, or a line is neither a section, a parameter nor a comment.
pub fn parse_conf(text: &str) -> Result<Vec<Section>, SambaError> {
    let mut sections: Vec<Section> = Vec::new();
    let mut pending = String::new();
    for (index, raw) in text.lines().enumerate() {
        let mut line = raw.trim().to_owned();
        if !pending.is_empty() {
            line = format!("{pending}{line}");
            pending.clear();
        }
        if let Some(stripped) = line.strip_suffix('\\') {
            pending = format!("{} ", stripped.trim_end());
            continue;
        }
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let name = rest.strip_suffix(']').ok_or_else(|| {
                SambaError::failed(format!("line {}: a section is not closed", index + 1))
            })?;
            sections.push(Section {
                name: name.trim().to_owned(),
                params: Vec::new(),
            });
        } else if let Some((key, value)) = line.split_once('=') {
            let section = sections.last_mut().ok_or_else(|| {
                SambaError::failed(format!(
                    "line {}: a parameter comes before any section",
                    index + 1
                ))
            })?;
            section
                .params
                .push((normalize_key(key), value.trim().to_owned()));
        } else {
            return Err(SambaError::failed(format!(
                "line {}: not understood: {line}",
                index + 1
            )));
        }
    }
    Ok(sections)
}

fn truth(value: Option<&str>, default: bool) -> bool {
    match value.map(str::to_lowercase).as_deref() {
        Some("yes" | "true" | "1" | "on") => true,
        Some("no" | "false" | "0" | "off") => false,
        _ => default,
    }
}

/// Splits a list such as `alice bob, "Carol Smith"` into its names.
fn split_names(value: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for c in value.chars() {
        match c {
            '"' => quoted = !quoted,
            c if (c.is_whitespace() || c == ',') && !quoted => {
                if !current.is_empty() {
                    names.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        names.push(current);
    }
    names
}

fn share_of(section: &Section, managed: bool) -> Option<Share> {
    let lower = section.name.to_lowercase();
    if lower == "global" || lower == "printers" || lower == "print$" {
        return None;
    }
    let path = section.get("path")?.to_owned();
    let writable = section.first_of(&["writable", "writeable", "write ok"]);
    let read_only = match (section.get("read only"), writable) {
        (Some(v), _) => truth(Some(v), true),
        (None, Some(w)) => !truth(Some(w), false),
        (None, None) => true,
    };
    let available = truth(section.get("available"), true);
    let valid_users = section
        .get("valid users")
        .map(split_names)
        .unwrap_or_default();
    Some(Share {
        name: section.name.clone(),
        path,
        comment: section
            .get("comment")
            .map(str::to_owned)
            .filter(|c| !c.is_empty()),
        read_only,
        guest_ok: truth(section.first_of(&["guest ok", "public"]), false),
        valid_users: valid_users.clone(),
        everyone: available && valid_users.is_empty(),
        available,
        managed,
    })
}

// -------------------------------------------------------------------------------------------- validation

/// Checks the name of a share.
///
/// # Errors
/// If it is empty, too long, uses characters Windows clients or Samba would misread, or is reserved.
pub fn validate_share_name(name: &str) -> Result<(), SambaError> {
    let bad = |why: &str| Err(SambaError::invalid(format!("share name {name:?}: {why}")));
    if name.is_empty() || name.chars().count() > MAX_NAME_LEN {
        return bad("it must have between 1 and 80 characters");
    }
    if name != name.trim() || name.contains("  ") {
        return bad("no space at the ends and no double space");
    }
    if !name
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'))
    {
        return bad("only letters, digits, space, - _ and . are allowed");
    }
    if RESERVED_NAMES.contains(&name.to_lowercase().as_str()) {
        return bad("this name is reserved by Samba");
    }
    Ok(())
}

fn validate_text(what: &str, value: &str, max: usize) -> Result<(), SambaError> {
    if value.chars().count() > max {
        return Err(SambaError::invalid(format!(
            "{what} is longer than {max} characters"
        )));
    }
    if value.chars().any(char::is_control) || value.contains('%') || value.contains('\\') {
        return Err(SambaError::invalid(format!(
            "{what} must not contain control characters, % or \\"
        )));
    }
    if value != value.trim() {
        return Err(SambaError::invalid(format!(
            "{what} must not start or end with a space"
        )));
    }
    Ok(())
}

fn validate_user(user: &str) -> Result<(), SambaError> {
    let body = user.strip_prefix('@').unwrap_or(user);
    let ok = !body.is_empty()
        && user.len() <= 64
        && body
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '$'));
    if ok {
        Ok(())
    } else {
        Err(SambaError::invalid(format!(
            "user or group {user:?}: letters, digits and . _ - $ only, with @ in front of a group"
        )))
    }
}

fn validate_path(path: &str) -> Result<(), SambaError> {
    validate_text("the path", path, 4096)?;
    let absolute = path.starts_with('/');
    let clean = path
        .split('/')
        .skip(1)
        .all(|part| part != "." && part != "..");
    if absolute && clean && !path.is_empty() {
        Ok(())
    } else {
        Err(SambaError::invalid(format!(
            "the path {path:?} must be absolute, without . or .. parts"
        )))
    }
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

fn section_of(share: &NewShare, path: &str) -> Section {
    let mut params = vec![("path".to_owned(), path.to_owned())];
    if let Some(comment) = share.comment.as_deref().filter(|c| !c.is_empty()) {
        params.push(("comment".to_owned(), comment.to_owned()));
    }
    params.push(("read only".to_owned(), yes_no(share.read_only).to_owned()));
    params.push(("guest ok".to_owned(), yes_no(share.guest_ok).to_owned()));
    let mut section = Section {
        name: share.name.clone(),
        params,
    };
    set_access(&mut section, &share.valid_users, share.everyone);
    section
}

/// Says who may use a share. Samba reads an empty `valid users` as "everybody", so "nobody" is written as a share
/// that is not available.
fn set_access(section: &mut Section, users: &[String], everyone: bool) {
    if everyone {
        set_param(section, "valid users", None);
        set_param(section, "available", None);
    } else if users.is_empty() {
        set_param(section, "valid users", None);
        set_param(section, "available", Some("no"));
    } else {
        set_param(section, "valid users", Some(users.join(" ").as_str()));
        set_param(section, "available", None);
    }
}

/// Sets a parameter of a section, keeping its place if it is there already; `None` removes it.
fn set_param(section: &mut Section, key: &str, value: Option<&str>) {
    let at = section.params.iter().position(|(k, _)| k == key);
    match (at, value) {
        (Some(i), Some(v)) => section.params[i].1 = v.to_owned(),
        (Some(i), None) => {
            section.params.remove(i);
        }
        (None, Some(v)) => section.params.push((key.to_owned(), v.to_owned())),
        (None, None) => {}
    }
}

/// The text of the managed file.
#[must_use]
pub fn render(sections: &[Section]) -> String {
    let mut out = String::from(FILE_HEADER);
    for s in sections {
        out.push_str(&format!("\n[{}]\n", s.name));
        for (key, value) in &s.params {
            out.push_str(&format!("\t{key} = {value}\n"));
        }
    }
    out
}

// -------------------------------------------------------------------------------------------- the service

/// Samba as Feroxd uses it.
pub struct Samba<'a> {
    runner: &'a dyn Runner,
    main_config: PathBuf,
    include: PathBuf,
}

impl<'a> Samba<'a> {
    /// Samba with the given configuration files.
    #[must_use]
    pub fn new(runner: &'a dyn Runner, main_config: PathBuf, include: PathBuf) -> Self {
        Self {
            runner,
            main_config,
            include,
        }
    }

    /// Samba at its usual places.
    #[must_use]
    pub fn standard(runner: &'a dyn Runner) -> Self {
        Self::new(
            runner,
            PathBuf::from(DEFAULT_MAIN_CONFIG),
            PathBuf::from(DEFAULT_INCLUDE),
        )
    }

    fn run(&self, program: &str, args: &[&str]) -> io::Result<feroxd_sys::exec::Output> {
        self.runner.run(program, args, TIMEOUT)
    }

    fn detected_version(&self) -> (bool, Option<Version>) {
        match self.run("smbd", &["--version"]) {
            Ok(out) if out.success() => (true, Version::find_in(&out.stdout)),
            Ok(_) => (true, None),
            Err(_) => (false, None),
        }
    }

    /// What is installed and what Feroxd allows with it.
    #[must_use]
    pub fn status(&self) -> SambaStatus {
        let (installed, version) = self.detected_version();
        let policy = policy();
        let support = policy.check(version);
        let explanation = if installed {
            policy.explain(version)
        } else {
            "Samba is not installed (the smbd program was not found).".to_owned()
        };
        SambaStatus {
            installed,
            version: version.map(|v| v.to_string()),
            support: support_name(support),
            explanation,
            config_file: self.main_config.display().to_string(),
            include_file: self.include.display().to_string(),
            include_enabled: self.include_enabled().unwrap_or(false),
        }
    }

    fn support(&self) -> Result<Support, SambaError> {
        let (installed, version) = self.detected_version();
        if !installed {
            return Err(SambaError::new(
                ErrorKind::Unavailable,
                "Samba is not installed (the smbd program was not found)",
            ));
        }
        let policy = policy();
        let support = policy.check(version);
        if support.allows_reading() {
            Ok(support)
        } else {
            Err(SambaError::new(
                ErrorKind::Unavailable,
                policy.explain(version),
            ))
        }
    }

    pub(crate) fn require_changes(&self, confirmed: bool) -> Result<(), SambaError> {
        match self.support()? {
            Support::Full => Ok(()),
            Support::Cautious if confirmed => Ok(()),
            _ => Err(SambaError::new(
                ErrorKind::Unavailable,
                format!(
                    "{} Use --confirm to change it anyway.",
                    policy().explain(self.detected_version().1)
                ),
            )),
        }
    }

    fn main_config_text(&self) -> Result<String, SambaError> {
        std::fs::read_to_string(&self.main_config).map_err(|e| {
            SambaError::new(
                ErrorKind::Unavailable,
                format!("cannot read {}: {e}", self.main_config.display()),
            )
        })
    }

    /// Does the main configuration include the managed file?
    ///
    /// # Errors
    /// If the main configuration cannot be read.
    pub fn include_enabled(&self) -> Result<bool, SambaError> {
        Ok(has_include(&self.main_config_text()?, &self.include))
    }

    /// Every share Samba serves, with the ones created by Feroxd marked.
    ///
    /// # Errors
    /// If Samba is missing or not supported, or its configuration is refused by `testparm`.
    pub fn shares(&self) -> Result<Vec<Share>, SambaError> {
        self.support()?;
        let managed: Vec<String> = self
            .read_managed()?
            .into_iter()
            .map(|s| s.name.to_lowercase())
            .collect();
        let sections = self.effective()?;
        Ok(sections
            .iter()
            .filter_map(|s| share_of(s, managed.contains(&s.name.to_lowercase())))
            .collect())
    }

    /// The configuration as Samba understands it.
    fn effective(&self) -> Result<Vec<Section>, SambaError> {
        let config = self.main_config.to_string_lossy().into_owned();
        let out = self.run("testparm", &["-s", &config]).map_err(|e| {
            SambaError::new(ErrorKind::Unavailable, format!("cannot run testparm: {e}"))
        })?;
        if !out.success() {
            return Err(SambaError::failed(format!(
                "Samba rejects its configuration: {}",
                out.explanation()
            )));
        }
        parse_conf(&out.stdout)
    }

    fn read_managed(&self) -> Result<Vec<Section>, SambaError> {
        match std::fs::read_to_string(&self.include) {
            Ok(text) => parse_conf(&text).map_err(|e| {
                SambaError::failed(format!("{} cannot be read: {e}", self.include.display()))
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(SambaError::failed(format!(
                "cannot read {}: {e}",
                self.include.display()
            ))),
        }
    }

    /// Makes the main configuration include the managed file. A copy of the original is kept beside it
    /// (`smb.conf.feroxd-backup`, never overwritten). Does nothing if it is already done.
    ///
    /// # Errors
    /// If Samba is not usable, `smb.conf` has no `[global]` section, or the result is refused by Samba (the
    /// original is then put back).
    pub fn enable(&self, confirmed: bool) -> Result<Applied, SambaError> {
        let _lock = CHANGE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.require_changes(confirmed)?;
        let original = self.main_config_text()?;
        if has_include(&original, &self.include) {
            return Ok(Applied::default());
        }
        let edited = add_include(&original, &self.include).ok_or_else(|| {
            SambaError::new(
                ErrorKind::Unavailable,
                format!(
                    "{} has no [global] section: add the line `include = {}` to it by hand",
                    self.main_config.display(),
                    self.include.display()
                ),
            )
        })?;
        let mut backup_name = self
            .main_config
            .file_name()
            .unwrap_or_default()
            .to_os_string();
        backup_name.push(".feroxd-backup");
        let backup = self.main_config.with_file_name(backup_name);
        if !backup.exists() {
            std::fs::write(&backup, &original).map_err(|e| {
                SambaError::failed(format!("cannot save {}: {e}", backup.display()))
            })?;
        }
        // The managed file must exist before Samba reads the line that includes it.
        if !self.include.exists() {
            crate::fsutil::write_atomic(&self.include, &render(&[]), 0o644).map_err(|e| {
                SambaError::failed(format!("cannot write {}: {e}", self.include.display()))
            })?;
        }
        crate::fsutil::write_atomic(&self.main_config, &edited, file_mode(&self.main_config))
            .map_err(|e| {
                SambaError::failed(format!("cannot write {}: {e}", self.main_config.display()))
            })?;
        if let Err(e) = self.effective() {
            let _ = crate::fsutil::write_atomic(
                &self.main_config,
                &original,
                file_mode(&self.main_config),
            );
            return Err(SambaError::failed(format!(
                "the change was undone, Samba refused it: {e}"
            )));
        }
        Ok(self.reload())
    }

    /// Creates a share on a directory the guard accepted.
    ///
    /// # Errors
    /// If the request is not acceptable, the name is taken, Samba is not usable or not prepared (see
    /// [`Samba::enable`]), or Samba refuses the result (nothing is then changed).
    pub fn add_share(
        &self,
        place: &PathAuthorization,
        share: &NewShare,
        confirmed: bool,
    ) -> Result<Applied, SambaError> {
        validate_share_name(&share.name)?;
        validate_path(place.path())?;
        if let Some(comment) = &share.comment {
            validate_text("the comment", comment, MAX_COMMENT_LEN)?;
        }
        for user in &share.valid_users {
            validate_user(user)?;
        }
        if share.everyone && !share.valid_users.is_empty() {
            return Err(SambaError::invalid(
                "a share cannot be open to everybody and to some users at the same time",
            ));
        }
        let _lock = CHANGE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.require_changes(confirmed)?;
        self.require_enabled()?;
        let taken = self
            .effective()?
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case(&share.name));
        if taken {
            return Err(SambaError::new(
                ErrorKind::Conflict,
                format!("a share named {:?} already exists", share.name),
            ));
        }
        let mut managed = self.read_managed()?;
        managed.push(section_of(share, place.path()));
        self.write_checked(&managed, &share.name, true)
    }

    /// Removes a share that Feroxd created. The directory and its files are not touched.
    ///
    /// # Errors
    /// If there is no such share, it was not created by Feroxd, Samba is not usable, or Samba refuses the
    /// result (nothing is then changed).
    pub fn remove_share(&self, name: &str, confirmed: bool) -> Result<Applied, SambaError> {
        let _lock = CHANGE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.require_changes(confirmed)?;
        self.require_enabled()?;
        let mut managed = self.read_managed()?;
        let before = managed.len();
        managed.retain(|s| !s.name.eq_ignore_ascii_case(name));
        if managed.len() == before {
            let elsewhere = self
                .effective()?
                .iter()
                .any(|s| s.name.eq_ignore_ascii_case(name));
            return Err(if elsewhere {
                SambaError::new(
                    ErrorKind::Conflict,
                    format!(
                        "the share {name:?} is defined in {}, not by Feroxd: Feroxd leaves it alone",
                        self.main_config.display()
                    ),
                )
            } else {
                SambaError::new(
                    ErrorKind::NotFound,
                    format!("there is no share named {name:?}"),
                )
            });
        }
        self.write_checked(&managed, name, false)
    }

    /// Changes a share that Feroxd created.
    ///
    /// # Errors
    /// If a value is not acceptable, there is no such share, it was not created by Feroxd, Samba is not usable, or
    /// Samba refuses the result (nothing is then changed).
    pub fn update_share(
        &self,
        name: &str,
        changes: &ShareChanges,
        confirmed: bool,
    ) -> Result<Applied, SambaError> {
        if let Some(comment) = &changes.comment {
            validate_text("the comment", comment, MAX_COMMENT_LEN)?;
        }
        for user in changes.valid_users.iter().flatten() {
            validate_user(user)?;
        }
        if changes.everyone == Some(true)
            && changes.valid_users.as_ref().is_some_and(|u| !u.is_empty())
        {
            return Err(SambaError::invalid(
                "a share cannot be open to everybody and to some users at the same time",
            ));
        }
        let _lock = CHANGE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.require_changes(confirmed)?;
        self.require_enabled()?;
        let mut managed = self.read_managed()?;
        let Some(section) = managed
            .iter_mut()
            .find(|s| s.name.eq_ignore_ascii_case(name))
        else {
            let elsewhere = self
                .effective()?
                .iter()
                .any(|s| s.name.eq_ignore_ascii_case(name));
            return Err(if elsewhere {
                SambaError::new(
                    ErrorKind::Conflict,
                    format!(
                        "the share {name:?} is defined in {}, not by Feroxd: Feroxd leaves it alone",
                        self.main_config.display()
                    ),
                )
            } else {
                SambaError::new(
                    ErrorKind::NotFound,
                    format!("there is no share named {name:?}"),
                )
            });
        };
        let share_name = section.name.clone();
        if let Some(comment) = &changes.comment {
            set_param(
                section,
                "comment",
                Some(comment.as_str()).filter(|c| !c.is_empty()),
            );
        }
        if let Some(read_only) = changes.read_only {
            set_param(section, "read only", Some(yes_no(read_only)));
        }
        if let Some(guest) = changes.guest_ok {
            set_param(section, "guest ok", Some(yes_no(guest)));
        }
        if changes.valid_users.is_some() || changes.everyone.is_some() {
            let now_users = section
                .get("valid users")
                .map(split_names)
                .unwrap_or_default();
            let now_everyone = truth(section.get("available"), true) && now_users.is_empty();
            let users = changes.valid_users.clone().unwrap_or(now_users);
            let everyone = changes.everyone.unwrap_or(now_everyone);
            set_access(section, &users, everyone);
        }
        self.write_checked(&managed, &share_name, true)
    }

    /// Writes the whole file of the shares Feroxd manages from `sections` (made from `shares.toml`), checks that
    /// Samba accepts it and serves every one of them, then tells Samba to reload. Nothing is written when the file
    /// would not change. On any problem the previous file is put back.
    ///
    /// # Errors
    /// If Samba is not usable or not prepared, a share has the name of one written elsewhere in `smb.conf`, or Samba
    /// refuses the result.
    pub fn apply_generated(
        &self,
        sections: &[Section],
        confirmed: bool,
    ) -> Result<Applied, SambaError> {
        let _lock = CHANGE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.require_changes(confirmed)?;
        self.require_enabled()?;
        let text = render(sections);
        if std::fs::read_to_string(&self.include).is_ok_and(|now| now == text) {
            return Ok(Applied::default());
        }
        let managed: Vec<String> = self
            .read_managed()?
            .into_iter()
            .map(|s| s.name.to_lowercase())
            .collect();
        let foreign: Vec<String> = self
            .effective()?
            .into_iter()
            .map(|s| s.name)
            .filter(|n| !managed.contains(&n.to_lowercase()))
            .collect();
        if let Some(clash) = sections
            .iter()
            .find(|s| foreign.iter().any(|f| f.eq_ignore_ascii_case(&s.name)))
        {
            return Err(SambaError::new(
                ErrorKind::Conflict,
                format!(
                    "a share named {:?} is already defined in {}: choose another name",
                    clash.name,
                    self.main_config.display()
                ),
            ));
        }
        let previous = std::fs::read_to_string(&self.include).ok();
        crate::fsutil::write_atomic(&self.include, &text, 0o644).map_err(|e| {
            SambaError::failed(format!("cannot write {}: {e}", self.include.display()))
        })?;
        let verdict = self.effective().and_then(|seen| {
            match sections
                .iter()
                .find(|s| !seen.iter().any(|x| x.name.eq_ignore_ascii_case(&s.name)))
            {
                None => Ok(()),
                Some(missing) => Err(SambaError::failed(format!(
                    "Samba does not show the share {:?}: is the include line of smb.conf still there?",
                    missing.name
                ))),
            }
        });
        if let Err(e) = verdict {
            match &previous {
                Some(old) => {
                    let _ = crate::fsutil::write_atomic(&self.include, old, 0o644);
                }
                None => {
                    let _ = std::fs::remove_file(&self.include);
                }
            }
            return Err(SambaError::failed(format!(
                "nothing was changed, Samba refused it: {e}"
            )));
        }
        Ok(self.reload())
    }

    /// The sections of the file Feroxd manages, as they are now (to import the shares made before `shares.toml`).
    ///
    /// # Errors
    /// If the file exists and cannot be read.
    pub fn managed_sections(&self) -> Result<Vec<Section>, SambaError> {
        self.read_managed()
    }

    /// The shares written in `smb.conf` by someone else: Feroxd shows them and leaves them alone.
    ///
    /// # Errors
    /// If Samba is not usable or refuses its configuration.
    pub fn foreign_shares(&self) -> Result<Vec<Share>, SambaError> {
        Ok(self.shares()?.into_iter().filter(|s| !s.managed).collect())
    }

    fn require_enabled(&self) -> Result<(), SambaError> {
        if self.include_enabled()? {
            Ok(())
        } else {
            Err(SambaError::new(
                ErrorKind::Unavailable,
                format!(
                    "{} does not include {} yet: run `feroxd samba enable` once",
                    self.main_config.display(),
                    self.include.display()
                ),
            ))
        }
    }

    /// Writes the managed file, checks that Samba accepts it and shows the change, then reloads Samba.
    /// On any problem the previous file is restored.
    fn write_checked(
        &self,
        managed: &[Section],
        name: &str,
        must_exist: bool,
    ) -> Result<Applied, SambaError> {
        let previous = std::fs::read_to_string(&self.include).ok();
        crate::fsutil::write_atomic(&self.include, &render(managed), 0o644).map_err(|e| {
            SambaError::failed(format!("cannot write {}: {e}", self.include.display()))
        })?;
        let verdict = self.effective().and_then(|sections| {
            let present = sections.iter().any(|s| s.name.eq_ignore_ascii_case(name));
            if present == must_exist {
                Ok(())
            } else {
                Err(SambaError::failed(
                    "Samba does not show the change: is the include line of smb.conf still there?",
                ))
            }
        });
        if let Err(e) = verdict {
            match &previous {
                Some(text) => {
                    let _ = crate::fsutil::write_atomic(&self.include, text, 0o644);
                }
                None => {
                    let _ = std::fs::remove_file(&self.include);
                }
            }
            return Err(SambaError::failed(format!(
                "nothing was changed, Samba refused it: {e}"
            )));
        }
        Ok(self.reload())
    }

    fn reload(&self) -> Applied {
        match self.run("smbcontrol", &["all", "reload-config"]) {
            Ok(out) if out.success() => Applied::default(),
            Ok(out) => Applied {
                warning: Some(format!(
                    "the configuration is saved, but Samba could not be told to reload it ({}): restart Samba",
                    out.explanation()
                )),
            },
            Err(e) => Applied {
                warning: Some(format!(
                    "the configuration is saved, but Samba could not be told to reload it ({e}): restart Samba"
                )),
            },
        }
    }
}

fn support_name(support: Support) -> &'static str {
    match support {
        Support::Full => "full",
        Support::Cautious => "cautious",
        Support::Refused => "refused",
        Support::Unknown => "unknown",
    }
}

fn file_mode(path: &Path) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).map_or(0o644, |m| m.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        0o644
    }
}

fn is_comment(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with('#') || t.starts_with(';')
}

fn include_target(line: &str) -> Option<&str> {
    if is_comment(line) {
        return None;
    }
    let (key, value) = line.split_once('=')?;
    (normalize_key(key) == "include").then(|| value.trim())
}

/// Does this `smb.conf` text include `file`?
fn has_include(text: &str, file: &Path) -> bool {
    let wanted = file.to_string_lossy();
    text.lines()
        .any(|l| include_target(l) == Some(wanted.as_ref()))
}

/// Adds the `include` line at the end of the `[global]` section. Included shares start new sections, so the line
/// must come after the last parameter of `[global]` and before the next section. Returns `None` without a
/// `[global]` section.
fn add_include(text: &str, file: &Path) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let header = |l: &str| l.trim().starts_with('[');
    let global = lines
        .iter()
        .position(|l| l.trim().eq_ignore_ascii_case("[global]"))?;
    let mut end = lines
        .iter()
        .skip(global + 1)
        .position(|l| header(l))
        .map_or(lines.len(), |p| p + global + 1);
    // blank lines and comments just above the next section belong to that section
    while end > global + 1 && {
        let t = lines[end - 1].trim();
        t.is_empty() || is_comment(t)
    } {
        end -= 1;
    }
    let mut out: Vec<String> = lines.iter().map(|l| (*l).to_owned()).collect();
    out.insert(end, format!("\tinclude = {}", file.display()));
    out.insert(end, "\t# Shares created by Feroxd".to_owned());
    Some(out.join("\n") + "\n")
}

#[cfg(test)]
pub mod testing;
#[cfg(test)]
mod tests;
