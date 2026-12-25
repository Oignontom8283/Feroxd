//! A terminal in the browser: a shell on a pseudo-terminal, run as the Linux account of the person (the administrator
//! of Feroxd, who has no account, gets the service's own identity, `root`).
//!
//! The browser talks to it over plain HTTP: it sends what is typed, and asks for what the terminal wrote since the
//! last byte it has (a request that waits when there is nothing yet). The last 256 KiB of output are kept, so a page
//! that reloads or loses the network for a moment picks up where it was. A terminal nobody asks about for a few
//! minutes is closed.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Most terminals one account has open, and the most on the machine.
pub const MAX_PER_USER: usize = 4;
pub const MAX_TOTAL: usize = 16;
/// Output kept for a page that comes back.
const KEEP: usize = 256 * 1024;
/// A terminal nobody asks about for this long is closed.
const IDLE: Duration = Duration::from_secs(180);
/// What the browser may send at once.
pub const MAX_INPUT: usize = 64 * 1024;

struct Output {
    data: VecDeque<u8>,
    /// The number of bytes that came before `data`.
    start: u64,
    closed: bool,
}

/// One open terminal.
pub struct Term {
    owner: String,
    /// It runs `ssh`, not a shell of this machine.
    ssh: bool,
    pid: u32,
    master: Mutex<std::fs::File>,
    out: Mutex<Output>,
    wake: tokio::sync::Notify,
    seen: Mutex<Instant>,
}

/// What a request for output gets.
pub struct Chunk {
    pub from: u64,
    pub data: Vec<u8>,
    pub closed: bool,
}

static TERMS: Mutex<Option<HashMap<String, Arc<Term>>>> = Mutex::new(None);

fn terms<T>(work: impl FnOnce(&mut HashMap<String, Arc<Term>>) -> T) -> T {
    let mut g = TERMS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    work(g.get_or_insert_with(HashMap::new))
}

/// Who the shell runs as, and what it needs to start.
pub struct Account {
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub name: String,
    pub home: String,
    pub shell: String,
}

/// What runs in a terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Program {
    /// The login shell of the account.
    Shell,
    /// `ssh` with these arguments (see `devices::ssh`, which checks them).
    Ssh(Vec<String>),
}

/// The account `user` in a `passwd` file.
#[must_use]
pub fn account_in(passwd: &str, user: &str) -> Option<Account> {
    passwd.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        (f.len() >= 7 && f[0] == user).then(|| Account {
            uid: f[2].parse().ok(),
            gid: f[3].parse().ok(),
            name: f[0].to_owned(),
            home: f[5].to_owned(),
            shell: f[6].to_owned(),
        })
    })
}

/// The shell to start: the one of the account when it is a real one, else bash, else sh.
fn shell_for(account: &Account) -> String {
    let listed = std::fs::read_to_string("/etc/shells").unwrap_or_default();
    let ok = |s: &str| {
        s.starts_with('/')
            && std::path::Path::new(s).is_file()
            && listed.lines().any(|l| l.trim() == s)
    };
    [account.shell.as_str(), "/bin/bash", "/bin/sh"]
        .into_iter()
        .find(|s| ok(s) || (*s == "/bin/sh" && std::path::Path::new(s).is_file()))
        .unwrap_or("/bin/sh")
        .to_owned()
}

fn size(cols: u16, rows: u16) -> rustix::termios::Winsize {
    rustix::termios::Winsize {
        ws_row: rows.clamp(2, 500),
        ws_col: cols.clamp(10, 1000),
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

/// Opens a terminal for `owner`, whose program runs as `account`. Gives its identifier.
///
/// # Errors
/// If the person or the machine has too many terminals, or the shell cannot be started.
pub fn open(owner: &str, account: &Account, program: &Program, cols: u16, rows: u16) -> Result<String, OpenError> {
    sweep();
    let (mine, all) = terms(|t| (t.values().filter(|x| x.owner == owner).count(), t.len()));
    if mine >= MAX_PER_USER {
        return Err(OpenError::Limit(format!(
            "{MAX_PER_USER} terminals are open already: close one"
        )));
    }
    if all >= MAX_TOTAL {
        return Err(OpenError::Limit(
            "too many terminals are open on this machine".to_owned(),
        ));
    }
    start(owner, account, program, cols, rows).map_err(OpenError::Failed)
}

/// Why a terminal was not opened.
pub enum OpenError {
    /// Too many are open.
    Limit(String),
    /// The shell could not be started.
    Failed(String),
}

fn start(owner: &str, account: &Account, program: &Program, cols: u16, rows: u16) -> Result<String, String> {
    let (master, slave) = crate::archives::terminal(account.uid).map_err(|e| e.to_string())?;
    rustix::termios::tcsetwinsize(&master, size(cols, rows)).map_err(|e| e.to_string())?;
    let shell = shell_for(account);
    let mut c = Command::new("setsid");
    c.arg("--ctty").arg("--");
    if let (Some(uid), Some(gid)) = (account.uid, account.gid) {
        c.arg("setpriv")
            .arg(format!("--reuid={uid}"))
            .arg(format!("--regid={gid}"))
            .arg("--init-groups")
            .arg("--");
    }
    match program {
        // a login shell, so that the profile of the account is read
        Program::Shell => c.arg(&shell).arg("-l"),
        Program::Ssh(args) => c.arg("ssh").args(args),
    };
    // a folder the account cannot enter would make the start fail
    let home = if std::fs::read_dir(&account.home).is_ok() {
        account.home.clone()
    } else {
        "/".to_owned()
    };
    c.env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin:/usr/local/sbin:/usr/sbin:/sbin")
        .env("TERM", "xterm-256color")
        .env("LANG", "C.UTF-8")
        .env("HOME", &home)
        .env("USER", &account.name)
        .env("LOGNAME", &account.name)
        .env("SHELL", &shell)
        .current_dir(&home);
    c.stdin(Stdio::from(slave.try_clone().map_err(|e| e.to_string())?))
        .stdout(Stdio::from(slave.try_clone().map_err(|e| e.to_string())?))
        .stderr(Stdio::from(slave));
    let mut child = c.spawn().map_err(|e| format!("cannot start the shell: {e}"))?;
    // the slave side stays only in the child
    drop(c);
    let mut raw = [0_u8; 16];
    crate::random::fill(&mut raw)?;
    let id: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    let term = Arc::new(Term {
        owner: owner.to_owned(),
        ssh: matches!(program, Program::Ssh(_)),
        pid: child.id(),
        master: Mutex::new(master.try_clone().map_err(|e| e.to_string())?),
        out: Mutex::new(Output {
            data: VecDeque::new(),
            start: 0,
            closed: false,
        }),
        wake: tokio::sync::Notify::new(),
        seen: Mutex::new(Instant::now()),
    });
    let reader = term.clone();
    let mut master = master;
    std::thread::Builder::new()
        .name("terminal".to_owned())
        .spawn(move || {
            let mut buf = [0_u8; 4096];
            loop {
                match master.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut o = reader
                            .out
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        o.data.extend(&buf[..n]);
                        if o.data.len() > KEEP {
                            let drop = o.data.len() - KEEP;
                            o.data.drain(..drop);
                            o.start += drop as u64;
                        }
                        drop(o);
                        reader.wake.notify_waiters();
                    }
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            reader
                .out
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .closed = true;
            reader.wake.notify_waiters();
        })
        .map_err(|e| e.to_string())?;
    terms(|t| t.insert(id.clone(), term));
    Ok(id)
}

fn find(id: &str, owner: &str) -> Option<Arc<Term>> {
    terms(|t| t.get(id).filter(|x| x.owner == owner).cloned())
}

fn touch(term: &Term) {
    *term
        .seen
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Instant::now();
}

/// What the terminal wrote from byte `from` on, waiting up to `wait` when there is nothing yet. `None` when there is
/// no such terminal (it is closed and forgotten).
pub async fn read(id: &str, owner: &str, from: u64, wait: Duration) -> Option<Chunk> {
    let term = find(id, owner)?;
    touch(&term);
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let notified = term.wake.notified();
        tokio::pin!(notified);
        // registered before the state is looked at, so that nothing written in between is missed
        notified.as_mut().enable();
        {
            let o = term
                .out
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let end = o.start + o.data.len() as u64;
            if from < end || o.closed {
                let at = from.max(o.start);
                let skip = usize::try_from(at - o.start).unwrap_or(0);
                return Some(Chunk {
                    from: at,
                    data: o.data.iter().skip(skip).copied().collect(),
                    closed: o.closed,
                });
            }
        }
        if tokio::time::timeout_at(deadline, notified).await.is_err() {
            let o = term
                .out
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            return Some(Chunk {
                from: from.max(o.start),
                data: Vec::new(),
                closed: o.closed,
            });
        }
    }
}

/// Types `bytes` into the terminal.
///
/// # Errors
/// If there is no such terminal, or it is closed.
pub fn write(id: &str, owner: &str, bytes: &[u8]) -> Result<(), String> {
    let term = find(id, owner).ok_or("no such terminal")?;
    touch(&term);
    term.master
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .write_all(bytes)
        .map_err(|e| e.to_string())
}

/// Tells the terminal the size of the page.
///
/// # Errors
/// If there is no such terminal.
pub fn resize(id: &str, owner: &str, cols: u16, rows: u16) -> Result<(), String> {
    let term = find(id, owner).ok_or("no such terminal")?;
    touch(&term);
    let m = term
        .master
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    rustix::termios::tcsetwinsize(&*m, size(cols, rows)).map_err(|e| e.to_string())
}

fn stop(term: &Term) {
    if let Some(pid) = i32::try_from(term.pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    {
        // the whole group first (what the shell started in the foreground), then the shell itself
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
}

/// Closes a terminal. Whether there was one.
pub fn close(id: &str, owner: &str) -> bool {
    let Some(term) = find(id, owner) else {
        return false;
    };
    terms(|t| t.remove(id));
    stop(&term);
    true
}

/// Closes every terminal of an account (it was removed, or lost its permission).
pub fn close_all_of(owner: &str) {
    close_those(|x| x.owner == owner);
}

/// Closes the SSH connections of an account (it lost that permission).
pub fn close_ssh_of(owner: &str) {
    close_those(|x| x.ssh && x.owner == owner);
}

fn close_those(which: impl Fn(&Term) -> bool) {
    let gone: Vec<Arc<Term>> = terms(|t| {
        let ids: Vec<String> = t
            .iter()
            .filter(|(_, x)| which(x))
            .map(|(i, _)| i.clone())
            .collect();
        ids.iter().filter_map(|i| t.remove(i)).collect()
    });
    gone.iter().for_each(|t| stop(t));
}

/// Closes the terminals nobody asks about, and forgets the ones that ended.
pub fn sweep() {
    let now = Instant::now();
    close_those(|x| {
        let seen = *x.seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        now.duration_since(seen) > IDLE
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn an_account_is_read_from_passwd() {
        let passwd = "root:x:0:0:root:/root:/bin/bash\nanna:x:1001:1002:Anna:/home/anna:/bin/zsh\nshort:x:1\n";
        let a = account_in(passwd, "anna").unwrap();
        assert_eq!((a.uid, a.gid), (Some(1001), Some(1002)));
        assert_eq!((a.home.as_str(), a.shell.as_str()), ("/home/anna", "/bin/zsh"));
        assert!(account_in(passwd, "nobody").is_none());
        assert!(account_in(passwd, "short").is_none());
    }

    #[test]
    fn a_shell_that_is_not_listed_is_replaced() {
        let a = Account {
            uid: None,
            gid: None,
            name: "x".to_owned(),
            home: "/".to_owned(),
            shell: "/usr/sbin/nologin-that-does-not-exist".to_owned(),
        };
        let s = shell_for(&a);
        assert!(s == "/bin/bash" || s == "/bin/sh");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_terminal_runs_a_command_and_ends() {
        let me = Account {
            uid: None,
            gid: None,
            name: "tester".to_owned(),
            home: "/".to_owned(),
            shell: "/bin/sh".to_owned(),
        };
        let id = match open("tester", &me, &Program::Shell, 80, 24) {
            Ok(id) => id,
            // a sandbox with no setsid or no pseudo-terminals
            Err(_) => return,
        };
        assert!(find(&id, "someone else").is_none(), "a terminal is its owner's");
        write(&id, "tester", b"echo feroxd-$((20+22))\nexit\n").unwrap();
        let mut seen = Vec::new();
        let mut at = 0;
        for _ in 0..40 {
            let Some(c) = read(&id, "tester", at, Duration::from_millis(250)).await else {
                break;
            };
            at = c.from + c.data.len() as u64;
            seen.extend(c.data);
            if c.closed {
                break;
            }
        }
        assert!(String::from_utf8_lossy(&seen).contains("feroxd-42"));
        assert!(close(&id, "tester"));
        assert!(!close(&id, "tester"));
    }
}
