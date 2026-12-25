//! One client: its commands (RFC 959, 2228, 2389, 2428, 3659, 4217) and its transfers, one at a time.

use std::fs::File;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Instant, timeout};
use tokio_rustls::TlsAcceptor;

use super::disk::{Names, Person, Refusal, Shown, WriteAt, resolve};
use super::listing;
use super::wire::{Control, Wire};
use crate::api::{ServiceLogin, Shared};
use crate::limits::Guarded;

/// Time to log in.
const LOGIN_TIME: Duration = Duration::from_secs(60);
/// Longest time without a command, once logged in.
const IDLE: Duration = Duration::from_secs(300);
/// Longest time a transfer may wait for the client.
const STALLED: Duration = Duration::from_secs(60);
/// Longest time to wait for the connection of a transfer.
const CONNECT: Duration = Duration::from_secs(30);
/// Wrong passwords on one connection before it is closed.
const MAX_WRONG: u8 = 3;
/// What is read from or written to the disk at once.
const BLOCK: usize = 256 * 1024;

const DISK: Refusal = Refusal(451, "The disk refused");

/// What a listener serves.
pub struct Settings {
    /// The ports of the transfers, the first and the last.
    pub ports: (u16, u16),
    /// Clients that do not encrypt are let in too.
    pub plain: bool,
    /// The certificate, when there is one.
    pub tls: Option<TlsAcceptor>,
}

/// Why a transfer did not end well.
enum Stop {
    /// The client did not open its connection (or its handshake failed).
    NoConnection,
    /// The connection broke or stalled.
    Broken,
    /// The disk refused.
    Disk(std::io::Error),
}

/// Whether the session goes on.
#[derive(PartialEq, Eq)]
enum Next {
    Go,
    End,
}

/// A listing to send.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    Long,
    Names,
    Facts,
}

pub struct Session {
    state: Shared,
    settings: Arc<Settings>,
    control: Control<Guarded>,
    peer: IpAddr,
    local: SocketAddr,
    /// The commands are encrypted.
    secure: bool,
    /// The transfers are encrypted (`PROT P`).
    private: bool,
    /// The name given, before the password.
    user: Option<String>,
    who: Option<Person>,
    /// What the login rested on (see `api::login_stamp`): when it changes, the session ends.
    stamp: [u8; 32],
    wrong: u8,
    cwd: Names,
    /// Where the next transfer is waited for.
    passive: Option<TcpListener>,
    /// `EPSV ALL` was said: no other way of opening a transfer.
    only_epsv: bool,
    restart: u64,
    rename: Option<Names>,
    /// A command that came during a transfer.
    pending: Option<Vec<u8>>,
}

/// An address without the IPv6 form of IPv4 ones.
fn plain_address(a: SocketAddr) -> SocketAddr {
    match a.ip().to_canonical() {
        IpAddr::V4(v4) => SocketAddr::new(v4.into(), a.port()),
        // kept whole: a link-local address needs its interface
        IpAddr::V6(_) => a,
    }
}

impl Session {
    #[must_use]
    pub fn new(
        state: Shared,
        settings: Arc<Settings>,
        stream: Guarded,
        peer: SocketAddr,
    ) -> Option<Self> {
        let local = plain_address(stream.tcp().local_addr().ok()?);
        // the answers are short and follow each other: they are not held back
        let _ = stream.tcp().set_nodelay(true);
        Some(Self {
            state,
            settings,
            control: Control::new(stream),
            peer: plain_address(peer).ip(),
            local,
            secure: false,
            private: false,
            user: None,
            who: None,
            stamp: [0; 32],
            wrong: 0,
            cwd: Vec::new(),
            passive: None,
            only_epsv: false,
            restart: 0,
            rename: None,
            pending: None,
        })
    }

    /// Serves the client until it leaves.
    pub async fn run(mut self) {
        // what fails here is the connection itself: there is nobody left to tell
        let _ = self.serve().await;
        self.control.close().await;
    }

    async fn say(&mut self, code: u16, text: &str) -> std::io::Result<Next> {
        self.control
            .send(&format!("{code} {}\r\n", listing::one_line(text)))
            .await?;
        Ok(Next::Go)
    }

    async fn end(&mut self, code: u16, text: &str) -> std::io::Result<Next> {
        self.say(code, text).await?;
        Ok(Next::End)
    }

    async fn refuse(&mut self, r: Refusal) -> std::io::Result<Next> {
        self.say(r.0, r.1).await
    }

    async fn serve(&mut self) -> std::io::Result<()> {
        self.say(220, "Feroxd").await?;
        let login_by = Instant::now() + LOGIN_TIME;
        loop {
            let line = match self.pending.take() {
                Some(l) => l,
                None => {
                    let until = if self.who.is_some() {
                        Instant::now() + IDLE
                    } else {
                        login_by
                    };
                    match tokio::time::timeout_at(until, self.control.line()).await {
                        Err(_) => {
                            self.say(421, "Too long without a command").await?;
                            return Ok(());
                        }
                        Ok(Err(e)) if e.kind() == std::io::ErrorKind::InvalidData => {
                            self.say(500, "This command is too long").await?;
                            return Ok(());
                        }
                        Ok(line) => match line? {
                            Some(l) => l,
                            None => return Ok(()),
                        },
                    }
                }
            };
            if self.command(&line).await? == Next::End {
                return Ok(());
            }
        }
    }

    async fn command(&mut self, line: &[u8]) -> std::io::Result<Next> {
        let Some((verb, arg)) = read_command(line) else {
            return self.say(501, "Names are written in UTF-8").await;
        };
        // before the login
        match verb.as_str() {
            "QUIT" => return self.end(221, "Goodbye").await,
            "NOOP" => return self.say(200, "OK").await,
            "SYST" => return self.say(215, "UNIX Type: L8").await,
            "CLNT" => return self.say(200, "OK").await,
            "FEAT" => return self.features().await,
            "OPTS" => return self.options(&arg).await,
            "AUTH" => return self.encrypt(&arg).await,
            "PBSZ" if self.secure => return self.say(200, "PBSZ=0").await,
            "PROT" if self.secure => return self.protection(&arg).await,
            "PBSZ" | "PROT" => return self.say(503, "AUTH TLS first").await,
            "CCC" => return self.say(534, "The commands stay encrypted").await,
            "USER" => return self.name(arg).await,
            "PASS" => return self.password(&arg).await,
            _ => {}
        }
        let Some(who) = self.who.clone() else {
            return self.say(530, "Log in first").await;
        };
        // the password changed, the account was removed, a key was taken back: what was opened with it ends
        if crate::api::login_stamp(&self.state, &who.name) != self.stamp {
            return self.end(421, "This account changed: log in again").await;
        }
        let path = resolve(&self.cwd, &arg);
        let needs_path = matches!(
            verb.as_str(),
            "RETR"
                | "STOR"
                | "APPE"
                | "DELE"
                | "MKD"
                | "XMKD"
                | "RMD"
                | "XRMD"
                | "RNFR"
                | "RNTO"
                | "SIZE"
                | "MDTM"
                | "CWD"
                | "XCWD"
        );
        if needs_path && arg.is_empty() {
            return self.say(501, "A name is missing").await;
        }
        match verb.as_str() {
            "PWD" | "XPWD" => {
                let cwd = quoted(&self.cwd);
                self.say(257, &format!("{cwd} is the current folder")).await
            }
            "CWD" | "XCWD" => self.enter(who, path).await,
            "CDUP" | "XCUP" => {
                let up = resolve(&self.cwd, "..");
                self.enter(who, up).await
            }
            "TYPE" => match arg.to_ascii_uppercase().as_str() {
                "I" | "L 8" | "A" | "A N" => self.say(200, "OK").await,
                _ => self.say(504, "Only TYPE I and TYPE A").await,
            },
            "MODE" if arg.eq_ignore_ascii_case("S") => self.say(200, "OK").await,
            "STRU" if arg.eq_ignore_ascii_case("F") => self.say(200, "OK").await,
            "MODE" | "STRU" => self.say(504, "Not available").await,
            "ALLO" => self.say(202, "Not needed").await,
            "PASV" => self.wait_v4().await,
            "EPSV" => self.wait_any(&arg).await,
            "PORT" | "EPRT" => {
                self.say(502, "Only passive transfers: use EPSV or PASV")
                    .await
            }
            "REST" => match arg.parse() {
                Ok(n) => {
                    self.restart = n;
                    self.say(350, "The next transfer starts there").await
                }
                Err(_) => self.say(501, "A number is expected").await,
            },
            "ABOR" => {
                self.passive = None;
                self.say(226, "Nothing under way").await
            }
            "RETR" => self.download(who, path).await,
            "STOR" => {
                let at = WriteAt::Offset(std::mem::take(&mut self.restart));
                self.upload(who, path, at).await
            }
            "APPE" => self.upload(who, path, WriteAt::End).await,
            "LIST" => self.listing(who, &arg, Style::Long).await,
            "NLST" => self.listing(who, &arg, Style::Names).await,
            "MLSD" => self.listing(who, &arg, Style::Facts).await,
            "MLST" => self.facts(who, path).await,
            "SIZE" => match on_disk(move || who.look(&path)).await {
                Ok(s) if s.entry.kind == "file" => self.say(213, &s.entry.size.to_string()).await,
                Ok(_) => self.say(550, "Not a file").await,
                Err(r) => self.refuse(r).await,
            },
            "MDTM" => match on_disk(move || who.look(&path)).await {
                Ok(s) => self.say(213, &listing::stamp(s.entry.modified)).await,
                Err(r) => self.refuse(r).await,
            },
            "MFMT" => self.set_modified(who, &arg).await,
            "DELE" => {
                let done = on_disk(move || who.delete_file(&path)).await;
                self.answer(done, 250, "Deleted").await
            }
            "RMD" | "XRMD" => {
                let done = on_disk(move || who.delete_dir(&path)).await;
                self.answer(done, 250, "Deleted").await
            }
            "MKD" | "XMKD" => {
                let made = format!("{} created", quoted(&path));
                let done = on_disk(move || who.make_dir(&path)).await;
                self.answer(done, 257, &made).await
            }
            "RNFR" => {
                self.rename = Some(path.clone());
                let done = on_disk(move || who.can_rename(&path)).await;
                if done.is_err() {
                    self.rename = None;
                }
                self.answer(done, 350, "And its new name").await
            }
            "RNTO" => match self.rename.take() {
                Some(from) => {
                    let done = on_disk(move || who.rename(&from, &path)).await;
                    self.answer(done, 250, "Renamed").await
                }
                None => self.say(503, "RNFR first").await,
            },
            "STAT" if arg.is_empty() => self.say(211, "Feroxd").await,
            _ => self.say(502, "This command is not known").await,
        }
    }

    async fn answer(
        &mut self,
        done: Result<(), Refusal>,
        code: u16,
        text: &str,
    ) -> std::io::Result<Next> {
        match done {
            Ok(()) => self.say(code, text).await,
            Err(r) => self.refuse(r).await,
        }
    }

    // ----------------------------------------------------------------------------- before the login

    async fn features(&mut self) -> std::io::Result<Next> {
        let tls = if self.settings.tls.is_some() {
            " AUTH TLS\r\n PBSZ\r\n PROT\r\n"
        } else {
            ""
        };
        self.control
            .send(&format!(
                "211-Features\r\n{tls} EPSV\r\n PASV\r\n UTF8\r\n SIZE\r\n MDTM\r\n MFMT\r\n REST STREAM\r\n TVFS\r\n MLST type*;size*;modify*;perm*;\r\n211 End\r\n"
            ))
            .await?;
        Ok(Next::Go)
    }

    async fn options(&mut self, arg: &str) -> std::io::Result<Next> {
        let arg = arg.to_ascii_uppercase();
        if arg == "UTF8" || arg == "UTF8 ON" {
            self.say(200, "Names are in UTF-8").await
        } else if arg.starts_with("MLST") {
            // every fact is always given
            self.say(200, "MLST OPTS type;size;modify;perm;").await
        } else {
            self.say(501, "This option is not known").await
        }
    }

    async fn encrypt(&mut self, arg: &str) -> std::io::Result<Next> {
        let arg = arg.to_ascii_uppercase();
        if !matches!(arg.as_str(), "TLS" | "TLS-C" | "SSL" | "TLS-P") {
            return self.say(504, "Only AUTH TLS").await;
        }
        if self.secure {
            return self.say(503, "Already encrypted").await;
        }
        let Some(acceptor) = self.settings.tls.clone() else {
            return self.say(534, "No certificate on this server").await;
        };
        self.say(234, "Go on with the handshake").await?;
        self.control.encrypt(&acceptor).await?;
        self.secure = true;
        // what was said in clear does not count
        self.user = None;
        self.who = None;
        self.passive = None;
        self.cwd.clear();
        self.private = matches!(arg.as_str(), "SSL" | "TLS-P");
        Ok(Next::Go)
    }

    async fn protection(&mut self, arg: &str) -> std::io::Result<Next> {
        match arg.to_ascii_uppercase().as_str() {
            "P" => {
                self.private = true;
                self.say(200, "The transfers are encrypted").await
            }
            "C" if self.settings.plain => {
                self.private = false;
                self.say(200, "The transfers are in clear").await
            }
            "C" => self.say(534, "The transfers are encrypted: PROT P").await,
            _ => self.say(504, "Only PROT P").await,
        }
    }

    async fn name(&mut self, arg: String) -> std::io::Result<Next> {
        if !self.secure && !self.settings.plain {
            return self
                .say(530, "Encryption is needed: AUTH TLS (explicit FTPS)")
                .await;
        }
        if self.who.is_some() {
            return self.say(530, "Already logged in").await;
        }
        if arg.is_empty() {
            return self.say(501, "A name is missing").await;
        }
        self.user = Some(arg);
        self.say(331, "And the password").await
    }

    async fn password(&mut self, password: &str) -> std::io::Result<Next> {
        // the name was only taken on a connection that may log in
        let Some(name) = self.user.take() else {
            return self.say(503, "USER first").await;
        };
        let stamp = crate::api::login_stamp(&self.state, &name);
        match crate::api::service_login(&self.state, self.peer, &name, password).await {
            ServiceLogin::Right { fresh } => {
                if fresh {
                    self.state.journal.info(
                        "ftp",
                        &format!("{} logged in from {}", listing::one_line(&name), self.peer),
                    );
                }
                self.stamp = stamp;
                self.who = Some(Person {
                    state: self.state.clone(),
                    name,
                });
                self.say(230, "Logged in").await
            }
            ServiceLogin::Wrong => {
                self.wrong += 1;
                if self.wrong >= MAX_WRONG {
                    return self.end(421, "Too many wrong passwords").await;
                }
                self.say(530, "Wrong name or password").await
            }
            ServiceLogin::Paused => {
                self.state.journal.warn(
                    "login",
                    &format!("login blocked from {}: too many wrong passwords", self.peer),
                );
                self.end(421, "Too many wrong passwords: wait a minute")
                    .await
            }
            ServiceLogin::Busy => self.end(421, "Busy: try again in a moment").await,
        }
    }

    // --------------------------------------------------------------------------------- the folders

    async fn enter(&mut self, who: Person, path: Names) -> std::io::Result<Next> {
        let wanted = path.clone();
        let done = on_disk(move || who.is_folder(&wanted)).await;
        if done.is_ok() {
            self.cwd = path;
        }
        self.answer(done, 250, "OK").await
    }

    async fn facts(&mut self, who: Person, path: Names) -> std::io::Result<Next> {
        let shown = format!("/{}", path.join("/"));
        match on_disk(move || who.look(&path)).await {
            Ok(s) => {
                self.control
                    .send(&format!(
                        "250-Facts\r\n {} {}\r\n250 End\r\n",
                        listing::facts(&s),
                        listing::one_line(&shown)
                    ))
                    .await?;
                Ok(Next::Go)
            }
            Err(r) => self.refuse(r).await,
        }
    }

    async fn set_modified(&mut self, who: Person, arg: &str) -> std::io::Result<Next> {
        let Some((when, name)) = arg.split_once(' ') else {
            return self.say(501, "MFMT YYYYMMDDHHMMSS NAME").await;
        };
        let Some(seconds) = listing::read_stamp(when) else {
            return self.say(501, "MFMT YYYYMMDDHHMMSS NAME").await;
        };
        let path = resolve(&self.cwd, name);
        let said = format!(
            "Modify={}; {}",
            listing::stamp(seconds),
            format_args!("/{}", path.join("/"))
        );
        let done = on_disk(move || who.set_modified(&path, seconds)).await;
        self.answer(done, 213, &said).await
    }

    // ------------------------------------------------------------------------------- the transfers

    /// Listens for the next transfer on a free port of the range, taken at random; its number.
    async fn wait(&mut self) -> Option<u16> {
        self.passive = None;
        let (first, last) = self.settings.ports;
        let count = u32::from(last - first) + 1;
        let mut raw = [0_u8; 4];
        let _ = getrandom::fill(&mut raw);
        let start = u32::from_le_bytes(raw) % count;
        for i in 0..count {
            let port = u16::try_from(u32::from(first) + (start + i) % count).ok()?;
            let mut at = self.local;
            at.set_port(port);
            if let Ok(l) = TcpListener::bind(at).await {
                self.passive = Some(l);
                return Some(port);
            }
        }
        self.state
            .journal
            .warn("ftp", "no free port for a transfer (ftp_passive_ports)");
        None
    }

    async fn wait_v4(&mut self) -> std::io::Result<Next> {
        if self.only_epsv {
            return self.say(503, "EPSV ALL was asked").await;
        }
        let IpAddr::V4(ip) = self.local.ip() else {
            return self.say(425, "PASV is for IPv4: use EPSV").await;
        };
        match self.wait().await {
            Some(port) => {
                let text = passive_answer(ip, port);
                self.say(227, &text).await
            }
            None => self.say(425, "No free port").await,
        }
    }

    async fn wait_any(&mut self, arg: &str) -> std::io::Result<Next> {
        if arg.eq_ignore_ascii_case("ALL") {
            self.only_epsv = true;
            return self.say(200, "OK").await;
        }
        let own = if self.local.is_ipv4() { "1" } else { "2" };
        if !arg.is_empty() && arg != own {
            return self
                .say(522, &format!("Another protocol: use ({own})"))
                .await;
        }
        match self.wait().await {
            Some(port) => {
                self.say(229, &format!("Waiting for the transfer (|||{port}|)"))
                    .await
            }
            None => self.say(425, "No free port").await,
        }
    }

    /// What a transfer needs, or why there is none.
    fn ready(&mut self) -> Result<Channel, Refusal> {
        if !self.private && !self.settings.plain {
            return Err(Refusal(521, "The transfers are encrypted: PROT P first"));
        }
        let tls = match (self.private, &self.settings.tls) {
            (false, _) => None,
            (true, Some(t)) => Some(t.clone()),
            (true, None) => return Err(Refusal(425, "No certificate on this server")),
        };
        Ok(Channel {
            listener: self
                .passive
                .take()
                .ok_or(Refusal(425, "EPSV or PASV first"))?,
            peer: self.peer,
            tls,
        })
    }

    async fn download(&mut self, who: Person, path: Names) -> std::io::Result<Next> {
        let offset = std::mem::take(&mut self.restart);
        let channel = match self.ready() {
            Ok(c) => c,
            Err(r) => return self.refuse(r).await,
        };
        match on_disk(move || who.read(&path, offset)).await {
            Ok(file) => self.transfer(send_file(channel, file)).await,
            Err(r) => self.refuse(r).await,
        }
    }

    async fn upload(&mut self, who: Person, path: Names, at: WriteAt) -> std::io::Result<Next> {
        self.restart = 0;
        // the file is only touched once the transfer can happen
        let channel = match self.ready() {
            Ok(c) => c,
            Err(r) => return self.refuse(r).await,
        };
        match on_disk(move || who.write(&path, at)).await {
            Ok(file) => self.transfer(receive_file(channel, file)).await,
            Err(r) => self.refuse(r).await,
        }
    }

    async fn listing(&mut self, who: Person, arg: &str, style: Style) -> std::io::Result<Next> {
        let channel = match self.ready() {
            Ok(c) => c,
            Err(r) => return self.refuse(r).await,
        };
        // `LIST -la folder`: the options of `ls` that clients send are left out
        let mut name = arg;
        if style != Style::Facts {
            while name.starts_with('-') {
                name = name
                    .split_once(' ')
                    .map_or("", |(_, rest)| rest.trim_start());
            }
        }
        let path = resolve(&self.cwd, name);
        let found = on_disk(move || {
            let at = who.look(&path)?;
            if at.entry.kind == "dir" {
                who.list(&path)
            } else if style == Style::Facts {
                Err(Refusal(501, "Not a folder"))
            } else {
                Ok(vec![at])
            }
        })
        .await;
        match found {
            Ok(list) => self.transfer(send_list(channel, list, style)).await,
            Err(r) => self.refuse(r).await,
        }
    }

    /// Runs a transfer while listening to the client: `ABOR` stops it, another command waits for its end.
    async fn transfer(
        &mut self,
        work: impl Future<Output = Result<(), Stop>>,
    ) -> std::io::Result<Next> {
        self.say(150, "Here it comes").await?;
        let mut work = pin!(work);
        let ended = loop {
            if self.pending.is_some() {
                break Some(work.as_mut().await);
            }
            tokio::select! {
                r = work.as_mut() => break Some(r),
                line = self.control.line() => {
                    let Some(line) = line? else {
                        // the client is gone
                        return Ok(Next::End);
                    };
                    if read_command(&line).is_some_and(|(v, _)| v == "ABOR") {
                        break None;
                    }
                    self.pending = Some(line);
                }
            }
        };
        match ended {
            Some(Ok(())) => self.say(226, "Done").await,
            Some(Err(Stop::NoConnection)) => {
                self.say(425, "The connection of the transfer did not come")
                    .await
            }
            Some(Err(Stop::Broken)) => self.say(426, "The transfer was cut").await,
            Some(Err(Stop::Disk(e))) => {
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded
                ) {
                    self.say(452, "The disk is full").await
                } else {
                    self.refuse(DISK).await
                }
            }
            None => {
                self.say(426, "The transfer was stopped").await?;
                self.say(226, "Stopped").await
            }
        }
    }
}

/// Runs work of the disk outside the loop that serves everybody.
async fn on_disk<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Refusal> + Send + 'static,
) -> Result<T, Refusal> {
    tokio::task::spawn_blocking(work).await.unwrap_or(Err(DISK))
}

/// The verb (in capitals) and what follows it. None when it is not UTF-8.
fn read_command(line: &[u8]) -> Option<(String, String)> {
    // `ABOR` comes after the "interrupt" signals of Telnet: FF F4 FF F2, of which some may be missing
    let mut line = line;
    while let [0xff | 0xf4 | 0xf2, rest @ ..] = line {
        line = rest;
    }
    let text = std::str::from_utf8(line).ok()?;
    let (verb, arg) = text.split_once(' ').unwrap_or((text, ""));
    Some((verb.trim().to_ascii_uppercase(), arg.to_owned()))
}

/// A path between quotes, as `PWD` and `MKD` answer it.
fn quoted(path: &[String]) -> String {
    format!("\"/{}\"", path.join("/").replace('"', "\"\""))
}

/// The answer of `PASV`: the four numbers of the address and the two of the port.
fn passive_answer(ip: Ipv4Addr, port: u16) -> String {
    let [a, b, c, d] = ip.octets();
    let [high, low] = port.to_be_bytes();
    format!("Waiting for the transfer ({a},{b},{c},{d},{high},{low})")
}

/// Where a transfer comes in.
struct Channel {
    listener: TcpListener,
    peer: IpAddr,
    tls: Option<TlsAcceptor>,
}

impl Channel {
    /// The connection of the client. One that comes from another address is not its own: it is closed.
    async fn open(self) -> Result<Wire<TcpStream>, Stop> {
        let stream = timeout(CONNECT, async {
            loop {
                match self.listener.accept().await {
                    Ok((s, from)) if plain_address(from).ip() == self.peer => return s,
                    Ok(_) => {}
                    // out of descriptors: do not spin
                    Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                }
            }
        })
        .await
        .map_err(|_| Stop::NoConnection)?;
        match &self.tls {
            None => Ok(Wire::Plain(stream)),
            Some(acceptor) => Wire::encrypt(stream, acceptor)
                .await
                .map_err(|_| Stop::NoConnection),
        }
    }
}

async fn send(wire: &mut Wire<TcpStream>, bytes: &[u8]) -> Result<(), Stop> {
    let mut left = bytes;
    while !left.is_empty() {
        match timeout(STALLED, wire.write(left)).await {
            Ok(Ok(n)) if n > 0 => left = &left[n..],
            _ => return Err(Stop::Broken),
        }
    }
    Ok(())
}

/// Ends a connection whose bytes were all given: they are out when this returns.
async fn finish(mut wire: Wire<TcpStream>) -> Result<(), Stop> {
    match timeout(STALLED, async {
        wire.flush().await?;
        wire.shutdown().await
    })
    .await
    {
        Ok(Ok(())) => Ok(()),
        _ => Err(Stop::Broken),
    }
}

async fn send_file(channel: Channel, mut file: File) -> Result<(), Stop> {
    let mut wire = channel.open().await?;
    let mut buf = vec![0_u8; BLOCK];
    loop {
        let (f, b, read) = tokio::task::spawn_blocking(move || {
            let r = file.read(&mut buf);
            (file, buf, r)
        })
        .await
        .map_err(|e| Stop::Disk(std::io::Error::other(e)))?;
        (file, buf) = (f, b);
        match read {
            Ok(0) => return finish(wire).await,
            Ok(n) => send(&mut wire, &buf[..n]).await?,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(Stop::Disk(e)),
        }
    }
}

async fn receive_file(channel: Channel, mut file: File) -> Result<(), Stop> {
    let mut wire = channel.open().await?;
    let mut buf = vec![0_u8; BLOCK];
    loop {
        let mut got = 0;
        // None: more is to come. An encrypted connection cut without its proper end is an error, not the end
        let mut end: Option<Result<(), Stop>> = None;
        while got < buf.len() {
            match timeout(STALLED, wire.read(&mut buf[got..])).await {
                Ok(Ok(0)) => {
                    end = Some(Ok(()));
                    break;
                }
                Ok(Ok(n)) => got += n,
                _ => {
                    end = Some(Err(Stop::Broken));
                    break;
                }
            }
        }
        // what came before a cut is written: the client can go on from there
        if got > 0 {
            let (f, b, written) = tokio::task::spawn_blocking(move || {
                let r = file.write_all(&buf[..got]);
                (file, buf, r)
            })
            .await
            .map_err(|e| Stop::Disk(std::io::Error::other(e)))?;
            (file, buf) = (f, b);
            written.map_err(Stop::Disk)?;
        }
        match end {
            None => {}
            Some(Ok(())) => {
                // everything is here, whatever becomes of the goodbye
                let _ = finish(wire).await;
                return Ok(());
            }
            Some(Err(e)) => return Err(e),
        }
    }
}

async fn send_list(channel: Channel, list: Vec<Shown>, style: Style) -> Result<(), Stop> {
    let mut wire = channel.open().await?;
    let now = feroxd_core::time::now();
    for part in list.chunks(200) {
        let text: String = part
            .iter()
            .map(|s| match style {
                Style::Long => listing::long(s, now),
                Style::Names => format!("{}\r\n", listing::one_line(&s.entry.name)),
                Style::Facts => {
                    format!(
                        "{} {}\r\n",
                        listing::facts(s),
                        listing::one_line(&s.entry.name)
                    )
                }
            })
            .collect();
        send(&mut wire, text.as_bytes()).await?;
    }
    finish(wire).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_read_with_the_signals_of_telnet_before_them() {
        let read = |l: &[u8]| read_command(l);
        let pair = |a: &str, b: &str| Some((a.to_owned(), b.to_owned()));
        assert_eq!(read(b"retr a file "), pair("RETR", "a file "));
        assert_eq!(read(b"\xff\xf4\xff\xf2ABOR"), pair("ABOR", ""));
        assert_eq!(read(b"\xf2ABOR"), pair("ABOR", ""));
        assert_eq!(read(b""), pair("", ""));
        assert_eq!(read(b"STOR caf\xe9"), None);
    }

    #[test]
    fn answers_are_written_as_clients_read_them() {
        assert_eq!(
            passive_answer(Ipv4Addr::new(192, 168, 1, 20), 30_005),
            "Waiting for the transfer (192,168,1,20,117,53)"
        );
        assert_eq!(quoted(&["a\"b".to_owned()]), "\"/a\"\"b\"");
        assert_eq!(quoted(&[]), "\"/\"");
    }
}
