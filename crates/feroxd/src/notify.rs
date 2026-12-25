//! Messages about what happens on the machine (a backup that failed, a disk that reports a problem), sent with `curl`
//! to an ntfy topic, a web hook, or by e-mail. The settings say which events are told.

use feroxd_core::time::UtcTime;
use feroxd_sys::exec::Runner;
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

/// Something that can be told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    BackupFailed,
    BackupOk,
    /// A disk reports a problem.
    SmartWarning,
    /// A scheduled task failed.
    TaskFailed,
    UpdateFailed,
    /// An account logged in to the interface from an address it never used.
    LoginNewAddress,
    /// A device never seen before is on the local network.
    NewDevice,
    /// The power failed or came back, or the UPS needs attention.
    Power,
}

impl Event {
    /// All of them, in the order they are shown.
    pub const ALL: [Self; 8] = [
        Self::BackupFailed,
        Self::BackupOk,
        Self::SmartWarning,
        Self::TaskFailed,
        Self::UpdateFailed,
        Self::LoginNewAddress,
        Self::NewDevice,
        Self::Power,
    ];

    /// The word of the configuration file.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::BackupFailed => "backup-failed",
            Self::BackupOk => "backup-ok",
            Self::SmartWarning => "smart-warning",
            Self::TaskFailed => "task-failed",
            Self::UpdateFailed => "update-failed",
            Self::LoginNewAddress => "login-new-address",
            Self::NewDevice => "new-device",
            Self::Power => "power",
        }
    }
}

/// What is told when the configuration does not say: what goes wrong.
#[must_use]
pub fn default_events() -> Vec<String> {
    [Event::BackupFailed, Event::SmartWarning, Event::TaskFailed, Event::UpdateFailed, Event::NewDevice, Event::Power]
        .iter()
        .map(|e| e.word().to_owned())
        .collect()
}

/// Where the e-mails go through, and who they are from and to.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Mail {
    /// `smtp://host[:port]` or `smtps://host[:port]`. Empty: no e-mail.
    pub server: String,
    pub from: String,
    pub to: Vec<String>,
    /// Empty: the server asks for no login.
    pub username: String,
    pub password: String,
}

/// Where messages are sent, and which.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Settings {
    /// An ntfy topic or a web hook. Empty: none.
    pub url: String,
    /// `ntfy` or `json`.
    pub format: String,
    pub mail: Mail,
    /// The words of the events that are sent.
    pub events: Vec<String>,
}

impl Settings {
    /// Is there somewhere to send to?
    #[must_use]
    pub fn is_set(&self) -> bool {
        !self.url.is_empty() || !self.mail.server.is_empty()
    }

    /// Is this event sent somewhere?
    #[must_use]
    pub fn wants(&self, event: Event) -> bool {
        self.is_set() && self.events.iter().any(|e| e == event.word())
    }
}

/// Checks the address and the format of the web messages.
///
/// # Errors
/// What is wrong with them, in words.
pub fn check(url: &str, format: &str) -> Result<(), String> {
    if !matches!(format, "ntfy" | "json") {
        return Err("notify_format must be \"ntfy\" or \"json\"".to_owned());
    }
    let web = url.starts_with("http://") || url.starts_with("https://");
    if !url.is_empty() && (!web || url.chars().any(|c| c.is_control() || c.is_whitespace())) {
        return Err("notify_url must be an http:// or https:// address".to_owned());
    }
    Ok(())
}

/// Checks the list of the events.
///
/// # Errors
/// If a word is not an event.
pub fn check_events(events: &[String]) -> Result<(), String> {
    match events.iter().find(|w| !Event::ALL.iter().any(|e| e.word() == w.as_str())) {
        Some(bad) => {
            let known: Vec<&str> = Event::ALL.iter().map(|e| e.word()).collect();
            Err(format!("notify_events: {bad:?} is not one of {}", known.join(", ")))
        }
        None => Ok(()),
    }
}

fn is_mail_address(text: &str) -> bool {
    let plain = text.len() <= 254
        && !text.starts_with('-')
        && text.chars().all(|c| c.is_ascii_graphic() && !"<>()[],;:\\\"".contains(c));
    plain && text.split_once('@').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@'))
}

/// Checks the settings of the e-mails.
///
/// # Errors
/// What is wrong with them, in words.
pub fn check_mail(mail: &Mail) -> Result<(), String> {
    if mail.username.contains(':') || [&mail.username, &mail.password].iter().any(|t| t.chars().any(char::is_control)) {
        return Err("notify_mail_username cannot have a colon, nor it or the password a control character".to_owned());
    }
    if !mail.from.is_empty() && !is_mail_address(&mail.from) {
        return Err("notify_mail_from is not an e-mail address".to_owned());
    }
    if let Some(bad) = mail.to.iter().find(|a| !is_mail_address(a)) {
        return Err(format!("notify_mail_to: {bad:?} is not an e-mail address"));
    }
    if mail.server.is_empty() {
        return Ok(());
    }
    let host = mail.server.strip_prefix("smtp://").or_else(|| mail.server.strip_prefix("smtps://"));
    let host_ok = host.is_some_and(|h| {
        !h.is_empty() && h.chars().all(|c| c.is_ascii_alphanumeric() || ".-_:[]".contains(c))
    });
    if !host_ok {
        return Err("notify_mail_server must be smtp://HOST[:PORT] or smtps://HOST[:PORT]".to_owned());
    }
    Ok(())
}

fn json_text(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Sends a message to the web address. Nothing is done when none is set.
///
/// # Errors
/// If `curl` is missing or the address does not answer well.
pub fn send(runner: &dyn Runner, url: &str, format: &str, title: &str, text: &str) -> Result<(), String> {
    if url.is_empty() {
        return Ok(());
    }
    check(url, format)?;
    let title: String = title.chars().filter(|c| !c.is_control()).collect();
    let (header, body) = if format == "json" {
        (
            "Content-Type: application/json".to_owned(),
            format!(
                "{{\"title\":{},\"text\":{},\"message\":{}}}",
                json_text(&title),
                json_text(text),
                json_text(&format!("{title}: {text}"))
            ),
        )
    } else {
        (format!("Title: {title}"), text.to_owned())
    };
    let out = runner
        .run(
            "curl",
            &[
                "-sS", "-f", "--max-time", "15", "--proto", "=http,https", "--proto-redir", "=http,https", "-H", &header,
                "--data-raw", &body, "--", url,
            ],
            Duration::from_secs(20),
        )
        .map_err(|e| format!("curl: {e}"))?;
    if out.code == Some(0) {
        Ok(())
    } else {
        Err(format!("the notification was not sent: {}", out.stderr.trim()))
    }
}

/// A value between quotes, as the configuration of `curl` reads it.
fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The subject of an e-mail: as it is in plain ASCII, else in encoded words of at most 75 characters.
fn subject(title: &str) -> String {
    let title: String = title.chars().filter(|c| !c.is_control()).take(200).collect();
    if title.is_ascii() {
        return title;
    }
    let mut words: Vec<String> = vec![String::new()];
    for c in title.chars() {
        if words.last().is_some_and(|w| w.len() + c.len_utf8() > 45) {
            words.push(String::new());
        }
        if let Some(w) = words.last_mut() {
            w.push(c);
        }
    }
    words
        .iter()
        .map(|w| format!("=?UTF-8?B?{}?=", crate::sftp::base64_encode(w.as_bytes())))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The date of an e-mail (`Fri, 25 Dec 2026 03:30:00 +0000`).
fn mail_date(now: i64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let t = UtcTime::from_unix(u64::try_from(now).unwrap_or(0));
    let weekday = usize::try_from(t.day_number().rem_euclid(7)).unwrap_or(0);
    let month = usize::from(t.month).saturating_sub(1);
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} +0000",
        DAYS[weekday % 7],
        t.day,
        MONTHS[month % 12],
        t.year,
        t.hour,
        t.minute,
        t.second
    )
}

/// What `curl` reads on its standard input to send an e-mail. Everything goes there: the password must not be in the
/// arguments, which every account of the machine can read.
fn mail_config(mail: &Mail, title: &str, text: &str, now: i64) -> String {
    let mut out = format!("url = {}\nmail-from = {}\n", quoted(&mail.server), quoted(&mail.from));
    for to in &mail.to {
        out.push_str(&format!("mail-rcpt = {}\n", quoted(to)));
    }
    if mail.username.is_empty() {
        out.push_str("ssl\n");
    } else {
        // a password never travels in clear: without TLS nothing is sent
        out.push_str(&format!("ssl-reqd\nuser = {}\n", quoted(&format!("{}:{}", mail.username, mail.password))));
    }
    for header in [
        format!("From: Feroxd <{}>", mail.from),
        format!("To: {}", mail.to.join(", ")),
        format!("Subject: {}", subject(title)),
        format!("Date: {}", mail_date(now)),
    ] {
        out.push_str(&format!("header = {}\n", quoted(&header)));
    }
    let lines: Vec<&str> = text.lines().collect();
    let part = format!("={};encoder=quoted-printable;type=text/plain; charset=utf-8", {
        // between quotes twice: once for the form, once for the file
        let body: String = lines.join("\r\n").chars().filter(|c| !c.is_control() || "\r\n\t".contains(*c)).collect();
        format!("\"{}\"", body.replace('\\', "\\\\").replace('"', "\\\""))
    });
    out.push_str(&format!("form = {}\n", quoted(&part)));
    out
}

/// Sends an e-mail. Nothing is done when no server is set.
///
/// # Errors
/// If `curl` is missing, the settings are not complete, or the server refuses.
pub fn send_mail(runner: &dyn Runner, mail: &Mail, title: &str, text: &str) -> Result<(), String> {
    if mail.server.is_empty() {
        return Ok(());
    }
    check_mail(mail)?;
    if mail.from.is_empty() || mail.to.is_empty() {
        return Err("the e-mail was not sent: notify_mail_from and notify_mail_to are needed".to_owned());
    }
    let config = mail_config(mail, title, text, feroxd_core::time::now());
    let out = runner
        .run_with_input(
            "curl",
            &["-q", "-sS", "--max-time", "40", "--proto", "=smtp,smtps", "--config", "-"],
            Some(&config),
            Duration::from_secs(45),
        )
        .map_err(|e| format!("curl: {e}"))?;
    if out.code == Some(0) {
        Ok(())
    } else {
        Err(format!("the e-mail was not sent: {}", out.explanation()))
    }
}

/// Sends a message everywhere the settings say. Gives what could not be sent.
#[must_use]
pub fn send_all(runner: &dyn Runner, settings: &Settings, title: &str, text: &str) -> Vec<String> {
    [
        send(runner, &settings.url, &settings.format, title, text),
        send_mail(runner, &settings.mail, title, text),
    ]
    .into_iter()
    .filter_map(Result::err)
    .collect()
}

/// Sends a message about an event if the settings want it. Gives what could not be sent.
#[must_use]
pub fn tell(runner: &dyn Runner, settings: &Settings, event: Event, title: &str, text: &str) -> Vec<String> {
    if settings.wants(event) { send_all(runner, settings, title, text) } else { Vec::new() }
}

/// Tells an event of the running service, if the settings want it. What could not be sent goes to the journal. It can
/// take a minute: not for the thread that answers the interface.
pub fn event(state: &crate::api::AppState, kind: Event, title: &str, text: &str) {
    for problem in tell(state.runner.as_ref(), &state.notify(), kind, title, text) {
        state.journal.warn("notify", &problem);
    }
}

/// Sends a message to check the settings, whatever the events they ask for.
///
/// # Errors
/// If nothing is set, or a message could not be sent.
pub fn test(runner: &dyn Runner, settings: &Settings) -> Result<(), String> {
    if !settings.is_set() {
        return Err("no address is set: notify_url or notify_mail_server".to_owned());
    }
    let problems = send_all(runner, settings, "Feroxd test", "This is a test message.");
    if problems.is_empty() { Ok(()) } else { Err(problems.join("; ")) }
}

/// Accounts and the addresses they logged in from, one account per line.
const LOGINS_FILE: &str = "login-addresses";
/// Addresses remembered for one account.
const MAX_LOGIN_ADDRESSES: usize = 50;
static LOGINS: Mutex<()> = Mutex::new(());

/// An address as it is remembered: an IPv6 machine changes address inside its /64.
fn network_of(address: IpAddr) -> String {
    match address {
        IpAddr::V4(a) => a.to_string(),
        IpAddr::V6(a) => match a.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let s = a.segments();
                format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
            }
        },
    }
}

/// Remembers that `user` logged in from `address`. True when the account is known and the address is not: the first
/// address of an account is not a surprise.
pub fn is_new_login_address(state_dir: &Path, user: &str, address: IpAddr) -> bool {
    let _lock = LOGINS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let file = state_dir.join(LOGINS_FILE);
    let mut known: BTreeMap<String, Vec<String>> = std::fs::read_to_string(&file)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(u, a)| (u.to_owned(), a.split(' ').map(str::to_owned).collect()))
        .collect();
    let network = network_of(address);
    let list = known.entry(user.to_owned()).or_default();
    if list.contains(&network) {
        return false;
    }
    let first = list.is_empty();
    list.push(network);
    if list.len() > MAX_LOGIN_ADDRESSES {
        list.remove(0);
    }
    let text: String = known.iter().map(|(u, a)| format!("{u}\t{}\n", a.join(" "))).collect();
    let _ = crate::fsutil::write_private(&file, &text);
    !first
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use feroxd_sys::exec::fake::FakeRunner;

    fn mail() -> Mail {
        Mail {
            server: "smtps://mail.example.org:465".into(),
            from: "nas@example.org".into(),
            to: vec!["anna@example.org".into(), "bob@example.org".into()],
            username: "nas".into(),
            password: "pa\"ss\\word".into(),
        }
    }

    #[test]
    fn only_web_addresses_are_accepted() {
        assert!(check("", "ntfy").is_ok());
        assert!(check("https://ntfy.sh/topic", "json").is_ok());
        assert!(check("file:///etc/passwd", "ntfy").is_err());
        assert!(check("https://a b", "ntfy").is_err());
        assert!(check("https://a", "xml").is_err());
    }

    #[test]
    fn a_message_is_sent_with_curl() {
        let runner = FakeRunner::new().on("curl", 0, "", "");
        send(&runner, "https://ntfy.sh/t", "json", "Backup \"docs\"", "failed\nbadly").unwrap();
        let call = runner.calls().join(" ");
        assert!(call.contains("application/json") && call.contains("\\\"docs\\\"") && call.contains("failed\\nbadly"), "{call}");
        assert!(send(&runner, "", "ntfy", "t", "x").is_ok());
        let failing = FakeRunner::new().on("curl", 22, "", "HTTP 404");
        assert!(send(&failing, "https://x/y", "ntfy", "t", "x").is_err());
    }

    #[test]
    fn the_password_of_the_mail_goes_to_the_input_of_curl_only() {
        let runner = FakeRunner::new().on("curl", 0, "", "");
        send_mail(&runner, &mail(), "Backup d\u{e9}j\u{e0}\nBcc: x@y", "say \"hi\"\nC:\\dir").unwrap();
        let call = runner.calls().join(" ");
        assert!(!call.contains("word") && !call.contains("example.org"), "{call}");
        let (_, input) = runner.inputs().remove(0);
        assert!(input.contains(r#"user = "nas:pa\"ss\\word""#), "{input}");
        assert!(input.contains("ssl-reqd\n"), "{input}");
        assert_eq!(input.matches("mail-rcpt = ").count(), 2);
        assert!(input.contains("Subject: =?UTF-8?B?") && !input.contains("Bcc"), "{input}");
        assert!(input.contains(r#"say \\\"hi\\\"\r\nC:\\\\dir"#), "{input}");
        // no login asked: TLS when the server has it
        send_mail(&runner, &Mail { username: String::new(), ..mail() }, "t", "x").unwrap();
        let (_, input) = runner.inputs().remove(1);
        assert!(input.contains("\nssl\n") && !input.contains("user ="), "{input}");
    }

    #[test]
    fn the_settings_of_the_mail_are_checked() {
        assert!(check_mail(&mail()).is_ok());
        assert!(check_mail(&Mail::default()).is_ok());
        for bad in [
            Mail { server: "http://x".into(), ..mail() },
            Mail { server: "smtp://user@x".into(), ..mail() },
            Mail { server: "smtp://".into(), ..mail() },
            Mail { from: "nobody".into(), ..mail() },
            Mail { to: vec!["a@b\nc".into()], ..mail() },
            Mail { username: "a:b".into(), ..mail() },
            Mail { password: "a\nb".into(), ..mail() },
        ] {
            assert!(check_mail(&bad).is_err(), "{}", bad.server);
        }
        let runner = FakeRunner::new().on("curl", 0, "", "");
        assert!(send_mail(&runner, &Mail { to: Vec::new(), ..mail() }, "t", "x").is_err());
    }

    #[test]
    fn only_the_events_asked_for_are_sent() {
        let settings = Settings { url: "https://ntfy.sh/t".into(), format: "ntfy".into(), mail: Mail::default(), events: default_events() };
        let runner = FakeRunner::new().on("curl", 0, "", "");
        assert!(tell(&runner, &settings, Event::BackupOk, "t", "x").is_empty());
        assert!(runner.calls().is_empty());
        assert!(tell(&runner, &settings, Event::BackupFailed, "t", "x").is_empty());
        assert_eq!(runner.calls().len(), 1);
        assert!(check_events(&default_events()).is_ok());
        assert!(check_events(&["everything".to_owned()]).is_err());
        assert!(test(&runner, &Settings::default()).is_err());
        assert!(test(&runner, &Settings { events: Vec::new(), ..settings }).is_ok());
    }

    #[test]
    fn the_date_of_a_mail_is_the_one_of_the_standard() {
        assert_eq!(mail_date(0), "Thu, 01 Jan 1970 00:00:00 +0000");
        assert_eq!(mail_date(1_800_000_000), "Fri, 15 Jan 2027 08:00:00 +0000");
    }

    #[test]
    fn a_login_from_another_address_is_new_once() {
        let dir = tempfile::tempdir().unwrap();
        let new = |user: &str, ip: &str| is_new_login_address(dir.path(), user, ip.parse().unwrap());
        assert!(!new("anna", "192.0.2.1"), "the first one");
        assert!(!new("anna", "192.0.2.1"));
        assert!(new("anna", "192.0.2.2"));
        assert!(!new("anna", "192.0.2.2"));
        assert!(!new("anna", "::ffff:192.0.2.1"));
        assert!(new("anna", "2001:db8:1:2::1"));
        assert!(!new("anna", "2001:db8:1:2::ffff"));
        assert!(!new("bob", "192.0.2.2"));
    }
}
