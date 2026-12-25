//! The command line of `ssh`, made from fields that are checked one by one: a request never carries a command. What
//! `ssh` asks (a password, the passphrase of a key) is typed in the terminal and is not seen, or kept, by Feroxd.

use serde::Deserialize;
use std::net::IpAddr;

/// What to connect to, and how.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub host: String,
    #[serde(default = "ssh_port")]
    pub port: u16,
    pub user: String,
    /// `default` (what `ssh` would do), `password`, or the name of a private key of `~/.ssh`.
    #[serde(default = "default_identity")]
    pub identity: String,
    /// A machine to go through: `host`, `user@host` or `user@host:port`.
    #[serde(default)]
    pub jump: Option<String>,
    #[serde(default)]
    pub options: Options,
}

/// The settings of `ssh` that can be chosen.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Options {
    /// Seconds to wait for the connection.
    pub connect_timeout: u16,
    /// Seconds between two signs of life (0: none).
    pub keep_alive: u16,
    /// What to do with the key of a machine: `accept-new` (kept the first time, refused if it changes), `ask`, `yes`
    /// (only the machines already known).
    pub host_key: String,
    pub forward_agent: bool,
    pub compression: bool,
    pub forward: Option<Forward>,
}

/// A port of this machine (reached from itself only) that leads to one seen by the other machine.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Forward {
    pub local: u16,
    pub host: String,
    pub port: u16,
}

fn ssh_port() -> u16 {
    22
}

fn default_identity() -> String {
    "default".to_owned()
}

impl Default for Options {
    fn default() -> Self {
        Self {
            connect_timeout: 10,
            keep_alive: 30,
            host_key: "accept-new".to_owned(),
            forward_agent: false,
            compression: false,
            forward: None,
        }
    }
}

/// An IP address, or a name made of letters, digits, `-`, `_` and `.` that does not begin like an option.
fn check_host(host: &str) -> Result<(), String> {
    let name = host.len() <= 253
        && host.starts_with(|c: char| c.is_ascii_alphanumeric())
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if name || host.parse::<IpAddr>().is_ok() {
        Ok(())
    } else {
        Err(format!("{host:?} is not the name or the address of a machine"))
    }
}

fn check_user(user: &str) -> Result<(), String> {
    let ok = user.len() <= 64
        && user.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && user.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if ok {
        Ok(())
    } else {
        Err(format!("{user:?} is not a user name"))
    }
}

/// Is it a name that a key file may have here?
fn check_key(name: &str) -> Result<(), String> {
    let ok = (1..=64).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'@'));
    if ok { Ok(()) } else { Err(format!("{name:?} is not the name of a key")) }
}

fn check_port(port: u16) -> Result<(), String> {
    if port == 0 { Err("a port is 1 to 65535".to_owned()) } else { Ok(()) }
}

fn check_jump(jump: &str) -> Result<(), String> {
    let (user, rest) = match jump.split_once('@') {
        Some((u, r)) => (Some(u), r),
        None => (None, jump),
    };
    if let Some(u) = user {
        check_user(u)?;
    }
    // an IPv6 address is written between brackets
    let (host, port) = match rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
        Some((h, p)) => {
            if !h.parse::<IpAddr>().is_ok_and(|a| a.is_ipv6()) {
                return Err(format!("{h:?} is not an IPv6 address"));
            }
            (h, if p.is_empty() { None } else { Some(p.strip_prefix(':').unwrap_or("")) })
        }
        None => match rest.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (rest, None),
        },
    };
    check_host(host)?;
    match port {
        Some(p) => p
            .parse::<u16>()
            .map_err(|_| format!("{p:?} is not a port"))
            .and_then(check_port),
        None => Ok(()),
    }
}

impl Request {
    /// Who and where, for a title and the journal.
    #[must_use]
    pub fn target(&self) -> String {
        if self.port == 22 {
            format!("{}@{}", self.user, self.host)
        } else {
            format!("{}@{}:{}", self.user, self.host, self.port)
        }
    }

    /// The arguments of `ssh`. `keys` are the private keys that the person has in `home/.ssh`.
    ///
    /// # Errors
    /// The field that is not acceptable, in words.
    pub fn arguments(&self, home: &str, keys: &[String]) -> Result<Vec<String>, String> {
        check_host(&self.host)?;
        check_port(self.port)?;
        check_user(&self.user)?;
        let o = &self.options;
        if !(1..=300).contains(&o.connect_timeout) || o.keep_alive > 3600 {
            return Err("the wait is 1 to 300 seconds, the sign of life 0 to 3600".to_owned());
        }
        if !["accept-new", "ask", "yes"].contains(&o.host_key.as_str()) {
            return Err("the key of the machine: accept-new, ask or yes".to_owned());
        }
        let yes = |on: bool| if on { "yes" } else { "no" };
        let mut args = vec!["-p".to_owned(), self.port.to_string(), "-l".to_owned(), self.user.clone()];
        let mut set = |name: &str, value: &str| args.extend(["-o".to_owned(), format!("{name}={value}")]);
        set("ConnectTimeout", &o.connect_timeout.to_string());
        set("ServerAliveInterval", &o.keep_alive.to_string());
        set("StrictHostKeyChecking", &o.host_key);
        set("ForwardAgent", yes(o.forward_agent));
        set("Compression", yes(o.compression));
        match self.identity.as_str() {
            "default" => {}
            "password" => {
                set("PubkeyAuthentication", "no");
                set("PreferredAuthentications", "keyboard-interactive,password");
            }
            key => {
                check_key(key)?;
                if !keys.iter().any(|k| k == key) {
                    return Err(format!("there is no private key {key} in ~/.ssh"));
                }
                set("IdentitiesOnly", "yes");
                args.extend(["-i".to_owned(), format!("{}/.ssh/{key}", home.trim_end_matches('/'))]);
            }
        }
        if let Some(f) = &o.forward {
            check_host(&f.host)?;
            check_port(f.port)?;
            if f.local < 1024 {
                return Err("the local port of a forward is 1024 to 65535".to_owned());
            }
            let host = if f.host.contains(':') { format!("[{}]", f.host) } else { f.host.clone() };
            args.extend(["-L".to_owned(), format!("127.0.0.1:{}:{host}:{}", f.local, f.port)]);
        }
        if let Some(jump) = self.jump.as_deref().filter(|j| !j.is_empty()) {
            check_jump(jump)?;
            args.extend(["-J".to_owned(), jump.to_owned()]);
        }
        args.extend(["--".to_owned(), self.host.clone()]);
        Ok(args)
    }
}

/// The private keys in the folder `.ssh` of an account: plain files whose first line is that of a private key.
#[must_use]
pub fn private_keys(home: &str) -> Vec<String> {
    use std::io::Read;
    let dir = std::path::Path::new(home).join(".ssh");
    // a link could show the names of the files of somebody else
    if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let mut keys: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .take(200)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| check_key(name).is_ok())
        .filter(|name| {
            let mut head = [0_u8; 64];
            let n = std::fs::File::open(dir.join(name))
                .and_then(|mut f| f.read(&mut head))
                .unwrap_or(0);
            let head = String::from_utf8_lossy(&head[..n]).into_owned();
            head.starts_with("-----BEGIN ") && head.contains("PRIVATE KEY-----")
        })
        .collect();
    keys.sort();
    keys
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn request(change: impl FnOnce(&mut Request)) -> Request {
        let mut r: Request = serde_json::from_str(r#"{"host":"192.168.1.5","user":"anna"}"#).unwrap();
        change(&mut r);
        r
    }

    fn args(r: &Request) -> Result<String, String> {
        r.arguments("/home/anna", &["id_ed25519".to_owned()]).map(|a| a.join(" "))
    }

    #[test]
    fn the_usual_connection() {
        assert_eq!(
            args(&request(|_| {})).unwrap(),
            "-p 22 -l anna -o ConnectTimeout=10 -o ServerAliveInterval=30 -o StrictHostKeyChecking=accept-new \
             -o ForwardAgent=no -o Compression=no -- 192.168.1.5"
        );
        assert_eq!(request(|r| r.port = 2222).target(), "anna@192.168.1.5:2222");
    }

    #[test]
    fn every_field_is_checked() {
        let bad: Vec<Request> = vec![
            request(|r| r.host = "-oProxyCommand=reboot".into()),
            request(|r| r.host = "a b".into()),
            request(|r| r.host = "a;reboot".into()),
            request(|r| r.host = "%h".into()),
            request(|r| r.host = String::new()),
            request(|r| r.host = "a\nb".into()),
            request(|r| r.port = 0),
            request(|r| r.user = "-l".into()),
            request(|r| r.user = "a b".into()),
            request(|r| r.user = "$(id)".into()),
            request(|r| r.user = String::new()),
            request(|r| r.identity = "../../root/.ssh/id_rsa".into()),
            request(|r| r.identity = "id_other".into()),
            request(|r| r.identity = "-x".into()),
            request(|r| r.jump = Some("-oProxyCommand=x".into())),
            request(|r| r.jump = Some("a@b:x".into())),
            request(|r| r.jump = Some("a@b,c".into())),
            request(|r| r.jump = Some("[::1]x".into())),
            request(|r| r.options.host_key = "no".into()),
            request(|r| r.options.connect_timeout = 0),
            request(|r| r.options.forward = Some(Forward { local: 80, host: "a".into(), port: 80 })),
            request(|r| r.options.forward = Some(Forward { local: 8080, host: "-a".into(), port: 80 })),
        ];
        for r in bad {
            assert!(args(&r).is_err(), "{r:?}");
        }
        for json in [
            r#"{"host":"a","user":"b","command":"reboot"}"#,
            r#"{"host":"a","user":"b","options":{"ProxyCommand":"x"}}"#,
        ] {
            assert!(serde_json::from_str::<Request>(json).is_err(), "{json}");
        }
    }

    #[test]
    fn the_options_become_arguments() {
        let r = request(|r| {
            r.identity = "id_ed25519".into();
            r.jump = Some("bob@gate.example.org:2200".into());
            r.options.forward = Some(Forward { local: 8080, host: "fd00::1".into(), port: 80 });
        });
        let a = args(&r).unwrap();
        assert!(a.contains("-o IdentitiesOnly=yes -i /home/anna/.ssh/id_ed25519"), "{a}");
        assert!(a.contains("-L 127.0.0.1:8080:[fd00::1]:80 -J bob@gate.example.org:2200 -- 192.168.1.5"), "{a}");
        let a = args(&request(|r| r.identity = "password".into())).unwrap();
        assert!(a.contains("PubkeyAuthentication=no"), "{a}");
    }

    #[test]
    fn only_private_keys_are_listed() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_str().unwrap();
        assert!(private_keys(home).is_empty());
        let ssh = dir.path().join(".ssh");
        std::fs::create_dir(&ssh).unwrap();
        std::fs::write(ssh.join("id_ed25519"), "-----BEGIN OPENSSH PRIVATE KEY-----\nx\n").unwrap();
        std::fs::write(ssh.join("id_ed25519.pub"), "ssh-ed25519 AAAA\n").unwrap();
        std::fs::write(ssh.join("known_hosts"), "x\n").unwrap();
        assert_eq!(private_keys(home), ["id_ed25519"]);
    }
}
