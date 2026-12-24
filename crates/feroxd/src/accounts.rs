//! The users and groups of the shares.
//!
//! Samba needs, for everybody who uses a share, a Linux account (the files belong to it) and a Samba password,
//! which is separate from the Linux one and kept by Samba. So a "NAS user" is both: a Linux account that cannot log
//! in (no shell, no home) and a Samba password. Groups are plain Linux groups, which is what `valid users = @group`
//! means.
//!
//! Feroxd only ever creates, changes or deletes the accounts it created itself. They are recognised by their
//! numbers, which Feroxd takes from a range of its own ([`ID_START`] to [`ID_END`]): the accounts of the system and
//! the ones made by hand are never touched, and Feroxd keeps no list of its own. Every operation is checked by what
//! the system says afterwards.

use crate::permissions;
use crate::samba::{ErrorKind, Samba, SambaError};
use crate::webusers::{ADMIN, WebUsers};
use feroxd_sys::exec::Runner;
use serde::Serialize;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

/// The first number Feroxd gives to the users and groups it creates. It is above the highest number that `useradd`
/// and `groupadd` hand out by themselves (60000, which is "the highest in use plus one"), so an account made by hand
/// can never get one, and below the ones systemd keeps for dynamic service users (61184 and more).
pub const ID_START: u32 = 60_514;
/// The last one.
pub const ID_END: u32 = 61_183;
/// What Feroxd writes in the description of the users it creates. A user is Feroxd's only with both this and a number
/// of the range.
pub const COMMENT: &str = "Feroxd";

// Checked when the program is built: above what useradd hands out by itself (UID_MAX is 60000 by default), and below
// the numbers systemd keeps for dynamic service users.
const _: () = assert!(ID_START > 60_000 && ID_START < ID_END && ID_END < 61_184);
/// Where the Linux accounts are.
pub const DEFAULT_PASSWD: &str = "/etc/passwd";
/// Where the Linux groups are.
pub const DEFAULT_GROUP: &str = "/etc/group";

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_NAME_LEN: usize = 32;
const NO_LOGIN_SHELLS: [&str; 3] = ["/usr/sbin/nologin", "/sbin/nologin", "/bin/false"];

/// Only one change of the accounts at a time in this program.
static CHANGE_LOCK: Mutex<()> = Mutex::new(());

/// Why an operation did not happen (same kinds as for the shares).
pub type AccountError = SambaError;

// ------------------------------------------------------------------------------------------------- model

/// A user created by Feroxd.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UserInfo {
    /// The name.
    pub name: String,
    /// The number.
    pub uid: u32,
    /// The groups of Feroxd the user belongs to.
    pub groups: Vec<String>,
    /// Has a Samba password (`None` when Samba could not be asked).
    pub samba: Option<bool>,
    /// Can log in to the interface.
    pub web_login: bool,
    /// What the user may do in the interface.
    pub permissions: Vec<String>,
    /// What this account asks of its password, beside the global level.
    pub password_level: Option<crate::auth::LevelRule>,
    /// What this account is asked about the one-time code.
    pub totp: Option<crate::webusers::TotpRule>,
    /// The account has set up an authenticator.
    pub totp_enabled: bool,
    /// The account may use the web interface (it does, unless it was refused).
    pub web_allowed: bool,
}

/// A group created by Feroxd.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GroupInfo {
    /// The name.
    pub name: String,
    /// The number.
    pub gid: u32,
    /// Who belongs to it.
    pub members: Vec<String>,
}

/// An account that was not created by Feroxd, and that a person uses (not the administrator, not a service).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OtherInfo {
    /// The name.
    pub name: String,
    /// The number.
    pub uid: u32,
    /// Can log in on the machine (it has a shell).
    pub login: bool,
    /// Has a Samba password, so it can open shares (`None` when Samba could not be asked).
    pub samba: Option<bool>,
    /// Can log in to the interface.
    pub web_login: bool,
    /// What the user may do in the interface.
    pub permissions: Vec<String>,
}

/// What is asked of every account, from the configuration.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct GlobalRules {
    /// How strong a password must be.
    pub password_level: crate::auth::PasswordLevel,
    /// Every account must use a one-time code (unless exempt).
    pub totp: bool,
}

/// Users and groups.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Overview {
    /// What is asked of every account (the interface shows it beside what each account asks for itself).
    pub global: GlobalRules,
    /// The users.
    pub users: Vec<UserInfo>,
    /// The other accounts of the machine that people use.
    pub others: Vec<OtherInfo>,
    /// The groups.
    pub groups: Vec<GroupInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PasswdLine {
    name: String,
    uid: u32,
    gid: u32,
    comment: String,
    shell: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GroupLine {
    name: String,
    gid: u32,
    members: Vec<String>,
}

fn parse_passwd(text: &str) -> Result<Vec<PasswdLine>, AccountError> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim_end();
        if line.is_empty()
            || line.starts_with('#')
            || line.starts_with('+')
            || line.starts_with('-')
        {
            continue;
        }
        let f: Vec<&str> = line.split(':').collect();
        let number = |s: &str| s.parse::<u32>().ok();
        match (
            f.len() >= 4,
            f.first(),
            f.get(2).and_then(|s| number(s)),
            f.get(3).and_then(|s| number(s)),
        ) {
            (true, Some(name), Some(uid), Some(gid)) if !name.is_empty() => out.push(PasswdLine {
                name: (*name).to_owned(),
                uid,
                gid,
                comment: f.get(4).copied().unwrap_or_default().to_owned(),
                shell: f.get(6).copied().unwrap_or_default().to_owned(),
            }),
            _ => {
                return Err(AccountError::new(
                    ErrorKind::Failed,
                    format!(
                        "the list of users has a line Feroxd cannot read (line {})",
                        i + 1
                    ),
                ));
            }
        }
    }
    Ok(out)
}

fn parse_group(text: &str) -> Result<Vec<GroupLine>, AccountError> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim_end();
        if line.is_empty()
            || line.starts_with('#')
            || line.starts_with('+')
            || line.starts_with('-')
        {
            continue;
        }
        let f: Vec<&str> = line.split(':').collect();
        match (
            f.len() >= 4,
            f.first(),
            f.get(2).and_then(|s| s.parse::<u32>().ok()),
        ) {
            (true, Some(name), Some(gid)) if !name.is_empty() => out.push(GroupLine {
                name: (*name).to_owned(),
                gid,
                members: f[3]
                    .split(',')
                    .filter(|m| !m.is_empty())
                    .map(str::to_owned)
                    .collect(),
            }),
            _ => {
                return Err(AccountError::new(
                    ErrorKind::Failed,
                    format!(
                        "the list of groups has a line Feroxd cannot read (line {})",
                        i + 1
                    ),
                ));
            }
        }
    }
    Ok(out)
}

/// The accounts Feroxd created, each with the names of its groups (from the texts of `/etc/passwd` and
/// `/etc/group`): the ones SFTP locks in their folder.
///
/// # Errors
/// A line of either file that cannot be read.
pub fn feroxd_accounts(
    passwd: &str,
    group: &str,
) -> Result<Vec<(String, Vec<String>)>, AccountError> {
    let users = parse_passwd(passwd)?;
    let groups = parse_group(group)?;
    Ok(users
        .iter()
        .filter(|u| owned(u))
        .map(|u| {
            let mine = groups
                .iter()
                .filter(|g| g.gid == u.gid || g.members.iter().any(|m| m == &u.name))
                .map(|g| g.name.clone())
                .collect();
            (u.name.clone(), mine)
        })
        .collect())
}

fn in_range(id: u32) -> bool {
    (ID_START..=ID_END).contains(&id)
}

/// The numbers of the accounts that people use. Below 1000 are the administrator and the services of the system;
/// 65534 and above are placeholders such as `nobody`.
fn is_regular(u: &PasswdLine) -> bool {
    !owned(u) && ((1000..=60_000).contains(&u.uid) || in_range(u.uid))
}

/// Made by Feroxd: a number of its range and its description.
fn owned(u: &PasswdLine) -> bool {
    in_range(u.uid) && u.comment == COMMENT
}

fn can_log_in(shell: &str) -> bool {
    !(shell.ends_with("nologin") || shell.ends_with("/false"))
}

/// Checks the name of a user or a group.
///
/// # Errors
/// If it is empty, too long, or has anything but lowercase letters, digits, `_` and `-` (starting with a letter).
pub fn validate_name(name: &str) -> Result<(), AccountError> {
    let ok = !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
    if ok {
        Ok(())
    } else {
        Err(AccountError::new(
            ErrorKind::Invalid,
            format!(
                "the name {name:?} must have 1 to {MAX_NAME_LEN} characters: lowercase letters, digits, - and _, starting with a letter"
            ),
        ))
    }
}

/// Gives the administrator of the interface a place among the accounts of the shares: a Linux account that cannot log
/// in (made when the machine has none called `admin`) and a Samba password, the same as the one of the interface, so
/// that it opens the shares like anybody else. With `only_if_missing`, nothing is done when Samba already knows it.
///
/// # Errors
/// What a tool of the system refuses (Samba not installed, for one).
pub fn sync_admin_account(
    runner: &dyn Runner,
    password: &str,
    only_if_missing: bool,
) -> Result<(), String> {
    let run = |program: &str, args: &[&str], input: Option<&str>| -> Result<(), String> {
        match runner.run_with_input(program, args, input, TIMEOUT) {
            Ok(out) if out.success() => Ok(()),
            Ok(out) => Err(format!("{program} refused: {}", out.explanation())),
            Err(e) => Err(format!("{program}: {e}")),
        }
    };
    if only_if_missing
        && runner
            .run("pdbedit", &["-L", "-u", ADMIN], TIMEOUT)
            .is_ok_and(|o| o.success())
    {
        return Ok(());
    }
    let exists = fs::read_to_string(DEFAULT_PASSWD)
        .map_err(|e| format!("{DEFAULT_PASSWD}: {e}"))?
        .lines()
        .any(|l| l.split(':').next() == Some(ADMIN));
    if !exists {
        let shell = NO_LOGIN_SHELLS
            .iter()
            .find(|s| std::path::Path::new(s).exists())
            .copied()
            .unwrap_or(NO_LOGIN_SHELLS[0]);
        run(
            "useradd",
            &[
                "--system",
                "-U",
                "-M",
                "-d",
                "/nonexistent",
                "-s",
                shell,
                "-c",
                "Feroxd administrator",
                ADMIN,
            ],
            None,
        )?;
    }
    run(
        "smbpasswd",
        &["-a", "-s", ADMIN],
        Some(&format!("{password}\n{password}\n")),
    )?;
    run("smbpasswd", &["-e", ADMIN], None)?;
    // the same password for SFTP (the account has no shell)
    run("chpasswd", &[], Some(&format!("{ADMIN}:{password}\n")))
}

/// The name of the administrator is not a name for a user.
fn reject_admin(name: &str) -> Result<(), AccountError> {
    if name == ADMIN {
        Err(AccountError::new(
            ErrorKind::Invalid,
            format!(
                "{ADMIN:?} is the name of the administrator of the interface: choose another name"
            ),
        ))
    } else {
        Ok(())
    }
}

/// The hash of the password for the interface (hashing takes a moment, so it is done before anything changes).
fn hash_for_login(password: &str) -> Result<String, AccountError> {
    crate::auth::hash_password(password)
        .map_err(|e| AccountError::new(ErrorKind::Failed, e.to_string()))
}

// ----------------------------------------------------------------------------------------------- service

/// The accounts of the NAS.
pub struct Accounts<'a> {
    runner: &'a dyn Runner,
    samba: &'a Samba<'a>,
    web: &'a WebUsers,
    passwd: PathBuf,
    group: PathBuf,
    policy: crate::auth::PasswordPolicy,
    /// Every account must use a one-time code.
    require_totp: bool,
    shares: Option<&'a crate::shares::ShareFile>,
}

impl<'a> Accounts<'a> {
    /// Accounts in the given files (`/etc/passwd` and `/etc/group` in real life).
    #[must_use]
    pub fn new(
        runner: &'a dyn Runner,
        samba: &'a Samba<'a>,
        web: &'a WebUsers,
        passwd: PathBuf,
        group: PathBuf,
    ) -> Self {
        Self {
            runner,
            samba,
            web,
            passwd,
            group,
            policy: crate::auth::PasswordPolicy::default(),
            require_totp: false,
            shares: None,
        }
    }

    /// The same accounts, knowing the shares of `shares.toml` (to refuse removing someone a share still names).
    #[must_use]
    pub fn with_shares(mut self, shares: &'a crate::shares::ShareFile) -> Self {
        self.shares = Some(shares);
        self
    }

    /// The same accounts, with the rule of the configuration for the length of passwords.
    #[must_use]
    pub fn with_policy(mut self, policy: crate::auth::PasswordPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Tells whether every account must use a one-time code.
    #[must_use]
    pub fn with_require_totp(mut self, on: bool) -> Self {
        self.require_totp = on;
        self
    }

    /// Accounts at their usual places.
    #[must_use]
    pub fn standard(runner: &'a dyn Runner, samba: &'a Samba<'a>, web: &'a WebUsers) -> Self {
        Self::new(
            runner,
            samba,
            web,
            PathBuf::from(DEFAULT_PASSWD),
            PathBuf::from(DEFAULT_GROUP),
        )
    }

    fn read(&self) -> Result<(Vec<PasswdLine>, Vec<GroupLine>), AccountError> {
        let read = |path: &PathBuf| {
            fs::read_to_string(path).map_err(|e| {
                AccountError::new(
                    ErrorKind::Failed,
                    format!("cannot read {}: {e}", path.display()),
                )
            })
        };
        Ok((
            parse_passwd(&read(&self.passwd)?)?,
            parse_group(&read(&self.group)?)?,
        ))
    }

    fn run(&self, program: &str, args: &[&str], input: Option<&str>) -> Result<(), AccountError> {
        match self.runner.run_with_input(program, args, input, TIMEOUT) {
            Ok(out) if out.success() => Ok(()),
            Ok(out) => Err(AccountError::new(
                ErrorKind::Failed,
                format!("{program} refused: {}", out.explanation()),
            )),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err(AccountError::new(
                ErrorKind::Unavailable,
                format!("{program} is not installed"),
            )),
            Err(e) => Err(AccountError::new(
                ErrorKind::Failed,
                format!("{program}: {e}"),
            )),
        }
    }

    /// The users created by Feroxd and the groups it created.
    ///
    /// # Errors
    /// If the lists of the system cannot be read.
    pub fn overview(&self) -> Result<Overview, AccountError> {
        let (passwd, group) = self.read()?;
        let samba_users = self.samba_users();
        let logins = self.web.all().map_err(from_web)?;
        let login_of = |name: &str| logins.get(name);
        let private = |g: &GroupLine| passwd.iter().any(|u| u.name == g.name && u.gid == g.gid);
        let mut users: Vec<UserInfo> = passwd
            .iter()
            .filter(|u| owned(u))
            .map(|u| UserInfo {
                name: u.name.clone(),
                uid: u.uid,
                groups: group
                    .iter()
                    .filter(|g| in_range(g.gid) && !private(g) && g.members.contains(&u.name))
                    .map(|g| g.name.clone())
                    .collect(),
                samba: samba_users.as_ref().map(|l| l.contains(&u.name)),
                web_login: login_of(&u.name).is_some(),
                permissions: login_of(&u.name)
                    .map(|r| r.permissions.clone())
                    .unwrap_or_default(),
                password_level: login_of(&u.name).and_then(|r| r.password_level),
                totp: login_of(&u.name).and_then(|r| r.totp),
                totp_enabled: login_of(&u.name).is_some_and(|r| r.has_totp()),
                web_allowed: !login_of(&u.name).is_some_and(|r| r.web_disabled),
            })
            .collect();
        users.sort_by(|a, b| a.name.cmp(&b.name));
        let mut groups: Vec<GroupInfo> = group
            .iter()
            .filter(|g| in_range(g.gid) && !private(g))
            .map(|g| GroupInfo {
                name: g.name.clone(),
                gid: g.gid,
                members: g.members.clone(),
            })
            .collect();
        groups.sort_by(|a, b| a.name.cmp(&b.name));
        let mut others: Vec<OtherInfo> = passwd
            .iter()
            .filter(|u| is_regular(u))
            .map(|u| OtherInfo {
                name: u.name.clone(),
                uid: u.uid,
                login: can_log_in(&u.shell),
                samba: samba_users.as_ref().map(|l| l.contains(&u.name)),
                web_login: login_of(&u.name).is_some(),
                permissions: login_of(&u.name)
                    .map(|r| r.permissions.clone())
                    .unwrap_or_default(),
            })
            .collect();
        others.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Overview {
            global: GlobalRules {
                password_level: self.policy.level,
                totp: self.require_totp,
            },
            users,
            others,
            groups,
        })
    }

    /// The names Samba has a password for (`pdbedit -L` prints `name:number:full name`).
    fn samba_users(&self) -> Option<Vec<String>> {
        // on the real machine the answer is kept while the base of passwords of Samba does not change (pdbedit takes
        // more than a second on a small processor, and the pages ask for it often)
        /// When the base of passwords was read (its date and size), and the names it gave.
        type Kept = (Option<(i64, u64)>, std::time::Instant, String);
        static MEMO: std::sync::Mutex<Option<Kept>> = std::sync::Mutex::new(None);
        let stamp = || {
            rustix::fs::stat("/var/lib/samba/private/passdb.tdb")
                .ok()
                .map(|st| (st.st_mtime, u64::try_from(st.st_size).unwrap_or(0)))
        };
        let real = self.runner.is_real();
        if real {
            let now = stamp();
            let memo = MEMO
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((was, at, text)) = memo.as_ref()
                && now.is_some()
                && *was == now
                && at.elapsed() < std::time::Duration::from_secs(60)
            {
                return Some(text.lines().map(str::to_owned).collect());
            }
        }
        let out = self
            .runner
            .run("pdbedit", &["-L"], TIMEOUT)
            .ok()
            .filter(|o| o.success())?;
        if real {
            let names: Vec<String> = out
                .stdout
                .lines()
                .filter_map(|l| l.split(':').next())
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
                .collect();
            *MEMO
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some((stamp(), std::time::Instant::now(), names.join("\n")));
            return Some(names);
        }
        Some(
            out.stdout
                .lines()
                .filter_map(|l| l.split(':').next())
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
                .collect(),
        )
    }

    /// The shares that name this user, or this group (`@name`).
    fn shares_using(&self, who: &str, group: bool) -> Vec<String> {
        let wanted = if group {
            format!("@{who}")
        } else {
            who.to_owned()
        };
        if let Some(file) = self.shares {
            return file
                .all()
                .map(|shares| {
                    shares
                        .into_iter()
                        .filter(|s| s.access.contains_key(&wanted))
                        .map(|s| s.name)
                        .collect()
                })
                .unwrap_or_default();
        }
        self.samba
            .shares()
            .map(|shares| {
                shares
                    .into_iter()
                    .filter(|s| s.valid_users.contains(&wanted))
                    .map(|s| s.name)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn free_id(passwd: &[PasswdLine], group: &[GroupLine]) -> Result<u32, AccountError> {
        (ID_START..=ID_END)
            .find(|id| {
                !passwd.iter().any(|u| u.uid == *id || u.gid == *id)
                    && !group.iter().any(|g| g.gid == *id)
            })
            .ok_or_else(|| {
                AccountError::new(
                    ErrorKind::Failed,
                    "no free number is left for a new account",
                )
            })
    }

    fn require(&self, confirmed: bool) -> Result<(), AccountError> {
        self.samba.require_changes(confirmed)
    }

    /// A managed user, or why it cannot be used.
    fn managed_user(passwd: &[PasswdLine], name: &str) -> Result<PasswdLine, AccountError> {
        match passwd.iter().find(|u| u.name == name) {
            Some(u) if owned(u) => Ok(u.clone()),
            Some(_) => Err(AccountError::new(
                ErrorKind::Conflict,
                format!(
                    "{name} is an account of the system, not one made by Feroxd: Feroxd leaves it alone"
                ),
            )),
            None => Err(AccountError::new(
                ErrorKind::NotFound,
                format!("there is no user named {name:?}"),
            )),
        }
    }

    fn managed_group(
        passwd: &[PasswdLine],
        group: &[GroupLine],
        name: &str,
    ) -> Result<GroupLine, AccountError> {
        match group.iter().find(|g| g.name == name) {
            Some(g)
                if in_range(g.gid)
                    && !passwd.iter().any(|u| u.name == g.name && u.gid == g.gid) =>
            {
                Ok(g.clone())
            }
            Some(g) if in_range(g.gid) => Err(AccountError::new(
                ErrorKind::Conflict,
                format!("{name} is the private group of a user: it goes away with the user"),
            )),
            Some(_) => Err(AccountError::new(
                ErrorKind::Conflict,
                format!(
                    "{name} is a group of the system, not one made by Feroxd: Feroxd leaves it alone"
                ),
            )),
            None => Err(AccountError::new(
                ErrorKind::NotFound,
                format!("there is no group named {name:?}"),
            )),
        }
    }

    /// Creates a user: a Linux account that cannot log in, a Samba password, and the groups asked for.
    ///
    /// # Errors
    /// If the name or the password is not acceptable, the name is taken, a group does not exist, Samba is not
    /// usable, or a tool of the system refuses (what was done is then undone).
    pub fn add_user(
        &self,
        name: &str,
        password: &str,
        groups: &[String],
        confirmed: bool,
    ) -> Result<(), AccountError> {
        validate_name(name)?;
        reject_admin(name)?;
        self.policy
            .check(password)
            .map_err(|e| AccountError::new(ErrorKind::Invalid, e.to_string()))?;
        let hash = hash_for_login(password)?;
        let _lock = CHANGE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.require(confirmed)?;
        let (passwd, group) = self.read()?;
        if passwd.iter().any(|u| u.name == name) || group.iter().any(|g| g.name == name) {
            return Err(AccountError::new(
                ErrorKind::Conflict,
                format!("the name {name:?} is already used on this machine"),
            ));
        }
        for g in groups {
            Self::managed_group(&passwd, &group, g)?;
        }
        let id = Self::free_id(&passwd, &group)?;
        let number = id.to_string();
        let shell = NO_LOGIN_SHELLS
            .iter()
            .find(|s| std::path::Path::new(s).exists())
            .copied()
            .unwrap_or(NO_LOGIN_SHELLS[0]);

        self.run("groupadd", &["-g", &number, name], None)?;
        let created = self
            .run(
                "useradd",
                &[
                    "-u",
                    &number,
                    "-g",
                    &number,
                    "-M",
                    "-d",
                    "/nonexistent",
                    "-s",
                    shell,
                    "-c",
                    "Feroxd",
                    name,
                ],
                None,
            )
            .and_then(|()| {
                self.run(
                    "smbpasswd",
                    &["-a", "-s", name],
                    Some(&format!("{password}\n{password}\n")),
                )
            })
            // the same password for SFTP (the account still has no shell)
            .and_then(|()| self.run("chpasswd", &[], Some(&format!("{name}:{password}\n"))))
            .and_then(|()| {
                for g in groups {
                    self.run("gpasswd", &["-a", name, g], None)?;
                }
                Ok(())
            })
            .and_then(|()| self.keep_login(name, &hash));
        if let Err(e) = created {
            self.undo_user(name);
            return Err(AccountError::new(
                e.kind,
                format!("nothing was created: {e}"),
            ));
        }
        // what the system says now is what counts
        let (passwd, _) = self.read()?;
        match passwd.iter().find(|u| u.name == name) {
            Some(u) if u.uid == id => Ok(()),
            _ => {
                self.undo_user(name);
                Err(AccountError::new(
                    ErrorKind::Failed,
                    "the system did not create the account as asked",
                ))
            }
        }
    }

    /// Best effort to remove what a failed creation left.
    fn undo_user(&self, name: &str) {
        let _ = self.web.remove(name);
        let _ = self.runner.run("smbpasswd", &["-x", name], TIMEOUT);
        let _ = self.runner.run("userdel", &[name], TIMEOUT);
        let _ = self.runner.run("groupdel", &[name], TIMEOUT);
    }

    /// Records the password of the interface of a user.
    fn keep_login(&self, name: &str, hash: &str) -> Result<(), AccountError> {
        self.web.set_password_hash(name, hash).map_err(from_web)
    }

    /// The password policy of an account: the global one, as the account's own requirement changes it.
    fn policy_of(&self, name: &str) -> crate::auth::PasswordPolicy {
        let rule = self
            .web
            .get(name)
            .ok()
            .flatten()
            .and_then(|r| r.password_level);
        self.policy.for_account(rule)
    }

    /// Sets what an account is asked beside its permissions: the level of its password and the one-time code. Only
    /// the administrator changes their own.
    ///
    /// # Errors
    /// If the user has no login for the interface, an exemption is asked where there is nothing to be exempt from,
    /// or the file cannot be written.
    pub fn set_requirements(
        &self,
        actor: &str,
        target: &str,
        rule: Option<crate::auth::LevelRule>,
        totp: Option<crate::webusers::TotpRule>,
        web_allowed: bool,
    ) -> Result<(), AccountError> {
        if target == ADMIN && !web_allowed {
            return Err(AccountError::new(
                ErrorKind::Invalid,
                "the administrator of the configuration file cannot be refused the web interface",
            ));
        }
        if actor == target && !web_allowed {
            return Err(AccountError::new(
                ErrorKind::Forbidden,
                "you cannot refuse the web interface to your own account",
            ));
        }
        if totp == Some(crate::webusers::TotpRule::Exempt) && !self.require_totp {
            return Err(AccountError::new(
                ErrorKind::Invalid,
                "there is nothing to be exempt from: the one-time code is not required of everybody",
            ));
        }
        self.set_password_rule(actor, target, rule)?;
        self.web.set_totp_rule(target, totp).map_err(from_web)?;
        self.web.set_web_disabled(target, !web_allowed).map_err(from_web)
    }

    fn set_password_rule(
        &self,
        actor: &str,
        target: &str,
        rule: Option<crate::auth::LevelRule>,
    ) -> Result<(), AccountError> {
        if actor == target && actor != ADMIN {
            return Err(AccountError::new(
                ErrorKind::Forbidden,
                "you cannot change what is asked of your own password",
            ));
        }
        if rule == Some(crate::auth::LevelRule::Exempt)
            && self.policy.level == crate::auth::PasswordLevel::Weak
        {
            return Err(AccountError::new(
                ErrorKind::Invalid,
                "there is nothing to be exempt from: the global level of passwords is weak",
            ));
        }
        self.web.set_password_rule(target, rule).map_err(from_web)
    }

    /// Sets what a user may do in the interface. Nobody can give or take away a permission they do not have
    /// themselves (the ones that stay as they are do not matter), and only the administrator can change their own.
    ///
    /// # Errors
    /// If the user has no login for the interface, a word is not a permission, `actor` lacks one of the permissions
    /// that change, or the file cannot be written.
    pub fn set_permissions(
        &self,
        actor: &str,
        actor_permissions: &[String],
        target: &str,
        list: &[String],
    ) -> Result<(), AccountError> {
        let list =
            permissions::validate(list).map_err(|e| AccountError::new(ErrorKind::Invalid, e))?;
        if actor == target && actor != ADMIN {
            return Err(AccountError::new(
                ErrorKind::Forbidden,
                "you cannot change your own permissions",
            ));
        }
        let _lock = CHANGE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = self
            .web
            .get(target)
            .map_err(from_web)?
            .ok_or_else(|| {
                AccountError::new(
                    ErrorKind::NotFound,
                    format!("{target} has no login for the interface"),
                )
            })?
            .permissions;
        let changed = list
            .iter()
            .filter(|p| !current.contains(p))
            .chain(current.iter().filter(|p| !list.contains(p)));
        for permission in changed {
            if !permissions::allows(actor_permissions, permission) {
                return Err(AccountError::new(
                    ErrorKind::Forbidden,
                    format!(
                        "you cannot change the permission {permission:?}, because you do not have it yourself"
                    ),
                ));
            }
        }
        self.web.set_permissions(target, &list).map_err(from_web)
    }

    /// Changes the password of a user for the shares and for the interface, whichever kind of account it is.
    ///
    /// # Errors
    /// If the account is neither one of Feroxd's nor one that people use, or the password is refused.
    pub fn change_own_password(
        &self,
        name: &str,
        password: &str,
        confirmed: bool,
    ) -> Result<(), AccountError> {
        let (passwd, _) = self.read()?;
        match passwd.iter().find(|u| u.name == name) {
            Some(u) if owned(u) => self.set_password(name, password, confirmed),
            Some(u) if is_regular(u) => self.grant_access(name, password, confirmed),
            _ => Err(AccountError::new(
                ErrorKind::NotFound,
                format!("{name} is not an account Feroxd can change"),
            )),
        }
    }

    /// Sets the Samba password of a user created by Feroxd.
    ///
    /// # Errors
    /// If the user does not exist or is not one of Feroxd's, the password is too short, or Samba refuses.
    pub fn set_password(
        &self,
        name: &str,
        password: &str,
        confirmed: bool,
    ) -> Result<(), AccountError> {
        self.policy_of(name)
            .check(password)
            .map_err(|e| AccountError::new(ErrorKind::Invalid, e.to_string()))?;
        let _lock = CHANGE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.require(confirmed)?;
        let (passwd, _) = self.read()?;
        Self::managed_user(&passwd, name)?;
        let hash = hash_for_login(password)?;
        self.run(
            "smbpasswd",
            &["-a", "-s", name],
            Some(&format!("{password}\n{password}\n")),
        )?;
        self.run("smbpasswd", &["-e", name], None)?;
        // the same password for SFTP (the account still has no shell)
        self.run("chpasswd", &[], Some(&format!("{name}:{password}\n")))?;
        self.keep_login(name, &hash)
    }

    /// An account that people use and Feroxd did not create, or why it cannot be given access.
    fn regular_user(passwd: &[PasswdLine], name: &str) -> Result<PasswdLine, AccountError> {
        match passwd.iter().find(|u| u.name == name) {
            Some(u) if owned(u) => Err(AccountError::new(
                ErrorKind::Conflict,
                format!("{name} was created by Feroxd: use the commands of the users of Feroxd"),
            )),
            Some(u) if is_regular(u) => Ok(u.clone()),
            Some(u) if u.uid == 0 => Err(AccountError::new(
                ErrorKind::Conflict,
                "root is the administrator of the machine: it never gets a password for the shares, which would open the whole machine to the network",
            )),
            Some(_) => Err(AccountError::new(
                ErrorKind::Conflict,
                format!(
                    "{name} is an account of the system, not one that people use: it never gets a password for the shares"
                ),
            )),
            None => Err(AccountError::new(
                ErrorKind::NotFound,
                format!("there is no account named {name:?}"),
            )),
        }
    }

    /// Lets an account that already exists on the machine open shares: gives it a Samba password. The account
    /// itself, its files and its Linux password are not touched.
    ///
    /// # Errors
    /// If the account does not exist, is the administrator or a service of the system, was created by Feroxd, the
    /// password is too short, Samba is not usable, or Samba refuses.
    pub fn grant_access(
        &self,
        name: &str,
        password: &str,
        confirmed: bool,
    ) -> Result<(), AccountError> {
        self.policy_of(name)
            .check(password)
            .map_err(|e| AccountError::new(ErrorKind::Invalid, e.to_string()))?;
        let _lock = CHANGE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.require(confirmed)?;
        let (passwd, _) = self.read()?;
        Self::regular_user(&passwd, name)?;
        let hash = hash_for_login(password)?;
        self.run(
            "smbpasswd",
            &["-a", "-s", name],
            Some(&format!("{password}\n{password}\n")),
        )?;
        self.run("smbpasswd", &["-e", name], None)?;
        self.keep_login(name, &hash)
    }

    /// Takes the Samba password of an account that already exists on the machine: it can no longer open shares.
    /// The account itself is not touched.
    ///
    /// # Errors
    /// If the account does not exist or is not one that people use, it has no Samba password, a share still names it,
    /// or Samba refuses.
    pub fn revoke_access(&self, name: &str, confirmed: bool) -> Result<(), AccountError> {
        let _lock = CHANGE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.require(confirmed)?;
        let (passwd, _) = self.read()?;
        Self::regular_user(&passwd, name)?;
        if self
            .samba_users()
            .is_some_and(|l| !l.iter().any(|n| n == name))
        {
            return Err(AccountError::new(
                ErrorKind::NotFound,
                format!("{name} has no password for the shares"),
            ));
        }
        let used = self.shares_using(name, false);
        if !used.is_empty() {
            return Err(AccountError::new(
                ErrorKind::Conflict,
                format!("{name} is still named by the shares: {}", used.join(", ")),
            ));
        }
        self.run("smbpasswd", &["-x", name], None)?;
        self.web.remove(name).map_err(from_web)
    }

    /// Deletes a user created by Feroxd, its Samba password and its private group. Its files are not touched.
    ///
    /// # Errors
    /// If the user does not exist or is not one of Feroxd's, a share still names it, or a tool refuses.
    pub fn remove_user(&self, name: &str, confirmed: bool) -> Result<(), AccountError> {
        let _lock = CHANGE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.require(confirmed)?;
        let (passwd, _) = self.read()?;
        Self::managed_user(&passwd, name)?;
        let used = self.shares_using(name, false);
        if !used.is_empty() {
            return Err(AccountError::new(
                ErrorKind::Conflict,
                format!("{name} is still named by the shares: {}", used.join(", ")),
            ));
        }
        // a user Samba does not know is not a problem
        let _ = self.runner.run("smbpasswd", &["-x", name], TIMEOUT);
        self.run("userdel", &[name], None)?;
        // the private group goes with the user, unless somebody else still has it as primary group
        let (passwd, group) = self.read()?;
        let leftover = group
            .iter()
            .find(|g| g.name == name && in_range(g.gid))
            .filter(|g| !passwd.iter().any(|u| u.gid == g.gid));
        if leftover.is_some() {
            self.run("groupdel", &[name], None)?;
        }
        self.web.remove(name).map_err(from_web)
    }

    /// Creates a group.
    ///
    /// # Errors
    /// If the name is not acceptable or already used, or `groupadd` refuses.
    pub fn add_group(&self, name: &str, confirmed: bool) -> Result<(), AccountError> {
        validate_name(name)?;
        let _lock = CHANGE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.require(confirmed)?;
        let (passwd, group) = self.read()?;
        if passwd.iter().any(|u| u.name == name) || group.iter().any(|g| g.name == name) {
            return Err(AccountError::new(
                ErrorKind::Conflict,
                format!("the name {name:?} is already used on this machine"),
            ));
        }
        let id = Self::free_id(&passwd, &group)?;
        self.run("groupadd", &["-g", &id.to_string(), name], None)
    }

    /// Deletes a group created by Feroxd.
    ///
    /// # Errors
    /// If it is not one of Feroxd's, a share still names it, or `groupdel` refuses.
    pub fn remove_group(&self, name: &str, confirmed: bool) -> Result<(), AccountError> {
        let _lock = CHANGE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.require(confirmed)?;
        let (passwd, group) = self.read()?;
        Self::managed_group(&passwd, &group, name)?;
        let used = self.shares_using(name, true);
        if !used.is_empty() {
            return Err(AccountError::new(
                ErrorKind::Conflict,
                format!("@{name} is still named by the shares: {}", used.join(", ")),
            ));
        }
        self.run("groupdel", &[name], None)
    }

    /// Puts a user in a group, or takes it out. Both must be Feroxd's.
    ///
    /// # Errors
    /// If either is not one of Feroxd's, or `gpasswd` refuses.
    pub fn set_member(
        &self,
        group_name: &str,
        user: &str,
        member: bool,
        confirmed: bool,
    ) -> Result<(), AccountError> {
        let _lock = CHANGE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.require(confirmed)?;
        let (passwd, group) = self.read()?;
        Self::managed_user(&passwd, user)?;
        let g = Self::managed_group(&passwd, &group, group_name)?;
        if g.members.iter().any(|m| m == user) == member {
            return Ok(());
        }
        self.run(
            "gpasswd",
            &[if member { "-a" } else { "-d" }, user, group_name],
            None,
        )
    }
}

#[cfg(test)]
pub mod testing;
#[cfg(test)]
mod tests;

/// The error of the file of the web logins: an account that has no login is a missing thing, not a fault.
fn from_web(message: String) -> AccountError {
    let kind = if message.contains("has no login for the interface") {
        ErrorKind::NotFound
    } else {
        ErrorKind::Failed
    };
    AccountError::new(kind, message)
}
