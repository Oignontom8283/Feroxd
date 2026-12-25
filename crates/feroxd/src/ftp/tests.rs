#![allow(clippy::unwrap_used)]

use super::session::Settings;
use super::*;
use crate::shares::{Right, ShareDef};
use std::path::Path;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

const PASSWORD: &str = "anna password 1";

fn share(name: &str, folder: &Path, services: &[&str], access: &[(&str, Right)]) -> ShareDef {
    ShareDef {
        name: name.to_owned(),
        path: folder.display().to_string(),
        description: String::new(),
        services: services.iter().map(|s| (*s).to_owned()).collect(),
        guest: false,
        access: access.iter().map(|(w, r)| ((*w).to_owned(), *r)).collect(),
        recycle: true,
        smb_encrypt: true,
        time_machine: false,
        nfs_clients: std::collections::BTreeMap::new(),
        nfs_squash: crate::nfs::Squash::Root,
        webdav_port: None,
        enabled: true,
        quota: None,
    }
}

/// A server on a free port of 127.0.0.1, with three shares: `Docs` (anna writes, bob reads), `Private` (anna only)
/// and `Other`, which FTP does not serve.
struct Server {
    state: Shared,
    dir: tempfile::TempDir,
    at: SocketAddr,
    tls: TlsConnector,
    task: JoinHandle<()>,
}

impl Server {
    async fn start(plain: bool) -> Self {
        let (_, state, dir) = crate::api::tests::accounts_app();
        for name in ["docs", "private", "other", "outside"] {
            std::fs::create_dir_all(dir.path().join(name)).unwrap();
        }
        std::fs::write(dir.path().join("outside/secret.txt"), "secret").unwrap();
        let hash = crate::auth::hash_password(PASSWORD).unwrap();
        for name in ["anna", "bob"] {
            state.webusers.set_password_hash(name, &hash).unwrap();
        }
        let write = [("anna", Right::Write), ("bob", Right::Read)];
        state
            .shares
            .save(&[
                share("Docs", &dir.path().join("docs"), &["ftp"], &write),
                share(
                    "Private",
                    &dir.path().join("private"),
                    &["ftp"],
                    &write[..1],
                ),
                share("Other", &dir.path().join("other"), &["smb"], &write),
            ])
            .unwrap();
        let store = crate::certs::Store::new(dir.path().join("certs"));
        let now = feroxd_core::time::now();
        store.create_authority("ca", "Test", 1, now).unwrap();
        store
            .create_certificate("nas", "ca", &["localhost".to_owned()], 30, now)
            .unwrap();
        let read = |p: std::path::PathBuf| std::fs::read_to_string(p).unwrap();
        let (cert, key) = store.paths("nas");
        let slot = Arc::new(crate::tls::Slot::default());
        slot.set(Some(
            crate::tls::certified_key(&read(cert), &read(key)).unwrap(),
        ));
        let mut roots = rustls::RootCertStore::empty();
        {
            use rustls::pki_types::pem::PemObject;
            let ca = read(store.paths("ca").0);
            for c in rustls::pki_types::CertificateDer::pem_slice_iter(ca.as_bytes()) {
                roots.add(c.unwrap()).unwrap();
            }
        }
        let client = rustls::ClientConfig::builder_with_provider(Arc::new(crate::tls::provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let settings = Settings {
            ports: (30000, 32000),
            plain,
            tls: Some(acceptor(slot).unwrap()),
        };
        let task = tokio::spawn(listen(state.clone(), settings, listener));
        Self {
            state,
            dir,
            at,
            tls: TlsConnector::from(Arc::new(client)),
            task,
        }
    }

    async fn plain(&self) -> Client {
        let mut c = Client {
            io: BufReader::new(Box::new(TcpStream::connect(self.at).await.unwrap())),
            tls: self.tls.clone(),
            private: false,
        };
        assert!(c.answer().await.starts_with("220"));
        c
    }

    async fn encrypted(&self) -> Client {
        let mut s = TcpStream::connect(self.at).await.unwrap();
        let mut got = vec![0; 200];
        let n = s.read(&mut got).await.unwrap();
        assert!(got[..n].starts_with(b"220"));
        s.write_all(b"AUTH TLS\r\n").await.unwrap();
        let n = s.read(&mut got).await.unwrap();
        assert!(got[..n].starts_with(b"234"));
        let s = self
            .tls
            .connect("localhost".try_into().unwrap(), s)
            .await
            .unwrap();
        Client {
            io: BufReader::new(Box::new(s)),
            tls: self.tls.clone(),
            private: false,
        }
    }

    async fn logged_in(&self, name: &str) -> Client {
        let mut c = self.encrypted().await;
        c.expect("PBSZ 0", "200").await;
        c.expect("PROT P", "200").await;
        c.private = true;
        c.expect(&format!("USER {name}"), "331").await;
        c.expect(&format!("PASS {PASSWORD}"), "230").await;
        c
    }

    fn journal_has(&self, text: &str) -> bool {
        self.state
            .journal
            .recent(200)
            .iter()
            .any(|e| e.message.contains(text))
    }
}

trait Io: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Io for T {}

struct Client {
    io: BufReader<Box<dyn Io>>,
    tls: TlsConnector,
    private: bool,
}

impl Client {
    /// The last line of an answer; empty when the server closed the connection.
    async fn answer(&mut self) -> String {
        loop {
            let mut line = String::new();
            if self.io.read_line(&mut line).await.unwrap_or(0) == 0 {
                return String::new();
            }
            let b = line.as_bytes();
            if b.len() > 3 && b[..3].iter().all(u8::is_ascii_digit) && b[3] == b' ' {
                return line;
            }
        }
    }

    async fn say(&mut self, command: &str) -> String {
        self.io
            .get_mut()
            .write_all(format!("{command}\r\n").as_bytes())
            .await
            .unwrap();
        self.answer().await
    }

    async fn expect(&mut self, command: &str, code: &str) -> String {
        let a = self.say(command).await;
        assert!(a.starts_with(code), "{command}: {a:?}, not {code}");
        a
    }

    async fn channel(&mut self) -> TcpStream {
        let a = self.expect("EPSV", "229").await;
        let port: u16 = a.split('|').nth(3).unwrap().parse().unwrap();
        assert!((30000..=32000).contains(&port));
        TcpStream::connect(("127.0.0.1", port)).await.unwrap()
    }

    async fn open(&mut self, command: &str) -> Result<Box<dyn Io>, String> {
        let s = self.channel().await;
        let a = self.say(command).await;
        if !a.starts_with("150") {
            return Err(a);
        }
        Ok(if self.private {
            Box::new(
                self.tls
                    .connect("localhost".try_into().unwrap(), s)
                    .await
                    .unwrap(),
            )
        } else {
            Box::new(s)
        })
    }

    async fn get(&mut self, command: &str) -> Result<String, String> {
        let mut s = self.open(command).await?;
        let mut got = String::new();
        s.read_to_string(&mut got).await.unwrap();
        let a = self.answer().await;
        assert!(a.starts_with("226"), "{command}: {a}");
        Ok(got)
    }

    async fn put(&mut self, command: &str, content: &[u8]) -> Result<(), String> {
        let mut s = self.open(command).await?;
        s.write_all(content).await.unwrap();
        s.shutdown().await.unwrap();
        let a = self.answer().await;
        if a.starts_with("226") { Ok(()) } else { Err(a) }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn files_are_sent_received_listed_renamed_and_deleted() {
    let server = Server::start(false).await;
    let docs = server.dir.path().join("docs");
    let mut c = server.logged_in("anna").await;
    // only the shares served by FTP
    let root = c.get("NLST").await.unwrap();
    assert_eq!(root, "Docs\r\nPrivate\r\n");
    c.expect("CWD Docs", "250").await;
    assert!(c.expect("PWD", "257").await.contains("\"/Docs\""));
    // more than one block of the disk
    let big: Vec<u8> = (0..700_000_u32).map(|i| b'a' + (i % 26) as u8).collect();
    c.put("STOR big file.txt", &big).await.unwrap();
    assert_eq!(std::fs::read(docs.join("big file.txt")).unwrap(), big);
    assert!(
        c.expect("SIZE big file.txt", "213")
            .await
            .contains("700000")
    );
    assert_eq!(
        c.get("RETR /Docs/big file.txt").await.unwrap().as_bytes(),
        big
    );
    // going on where it stopped, both ways
    c.expect("REST 699998", "350").await;
    assert_eq!(
        c.get("RETR big file.txt").await.unwrap().as_bytes(),
        &big[699_998..]
    );
    c.put("STOR a.txt", b"hello").await.unwrap();
    c.expect("REST 4", "350").await;
    c.put("STOR a.txt", b"p!").await.unwrap();
    c.put("APPE a.txt", b"!").await.unwrap();
    assert_eq!(std::fs::read(docs.join("a.txt")).unwrap(), b"hellp!!");
    c.expect("REST 100", "350").await;
    assert!(
        c.put("STOR a.txt", b"x")
            .await
            .unwrap_err()
            .starts_with("554")
    );
    c.put("STOR a.txt", b"hello").await.unwrap();
    assert_eq!(std::fs::read(docs.join("a.txt")).unwrap(), b"hello");

    c.expect("MFMT 20010909014640 a.txt", "213").await;
    assert!(
        c.expect("MDTM a.txt", "213")
            .await
            .contains("20010909014640")
    );
    let list = c.get("MLSD").await.unwrap();
    assert!(
        list.contains("type=file;size=5;modify=20010909014640;perm=radfw; a.txt\r\n"),
        "{list}"
    );
    let list = c.get("LIST -la").await.unwrap();
    assert!(list.contains("Sep  9  2001 a.txt\r\n"), "{list}");
    c.expect("MLST a.txt", "250").await;

    c.expect("MKD sub", "257").await;
    c.expect("MKD sub", "550").await;
    c.expect("RNFR a.txt", "350").await;
    c.expect("RNTO sub/b.txt", "250").await;
    c.expect("RNTO sub/c.txt", "503").await;
    c.expect("RMD sub", "550").await;
    // to another share: refused, and nothing moved
    c.expect("RNFR sub/b.txt", "350").await;
    c.expect("RNTO /Private/b.txt", "553").await;
    assert!(docs.join("sub/b.txt").exists());
    c.expect("DELE sub", "550").await;
    c.expect("DELE sub/b.txt", "250").await;
    assert!(docs.join(".recycle/anna/sub/b.txt").exists());
    c.expect("RMD sub", "250").await;
    assert!(!docs.join("sub").exists());
    // the bins are not shown
    assert!(!c.get("NLST").await.unwrap().contains(".recycle"));
    // the shares themselves stay
    for command in ["RMD /Docs", "DELE /Docs", "RNFR /Docs", "MKD /New"] {
        c.expect(command, "550").await;
    }
    assert!(c.put("STOR /top.txt", b"x").await.is_err());
    c.expect("QUIT", "221").await;
    assert!(server.journal_has("anna logged in from 127.0.0.1"));
}

#[tokio::test(flavor = "current_thread")]
async fn nothing_outside_a_share_is_reached() {
    let server = Server::start(false).await;
    let docs = server.dir.path().join("docs");
    let outside = server.dir.path().join("outside");
    std::os::unix::fs::symlink(&outside, docs.join("way")).unwrap();
    std::os::unix::fs::symlink(outside.join("secret.txt"), docs.join("link.txt")).unwrap();
    std::fs::create_dir_all(docs.join(".recycle/bob")).unwrap();
    std::fs::write(docs.join(".recycle/bob/his.txt"), "his").unwrap();
    let mut c = server.logged_in("anna").await;
    c.expect("CWD /Docs", "250").await;
    for path in [
        "../outside/secret.txt",
        "../../../../../../etc/passwd",
        "/etc/passwd",
        "/Docs/../../outside/secret.txt",
        "way/secret.txt",
        "link.txt",
        "/Other/a.txt",
        ".recycle/bob/his.txt",
        "a\0b",
    ] {
        let read = c.get(&format!("RETR {path}")).await;
        assert!(read.is_err(), "RETR {path}: {read:?}");
        for command in ["SIZE", "MDTM", "MLST", "RNFR", "DELE"] {
            let a = c.say(&format!("{command} {path}")).await;
            assert!(a.starts_with("55"), "{command} {path}: {a}");
        }
        let written = c.put(&format!("STOR {path}"), b"evil").await;
        assert!(written.is_err(), "STOR {path}");
    }
    c.expect("CWD way", "550").await;
    c.expect("MKD way/new", "550").await;
    c.expect("MFMT 20010909014640 link.txt", "550").await;
    // up from the top is the top
    c.expect("CWD ../../../..", "250").await;
    assert!(c.expect("PWD", "257").await.contains("\"/\""));
    // a move cannot leave either
    std::fs::write(docs.join("mine.txt"), "mine").unwrap();
    c.expect("RNFR /Docs/mine.txt", "350").await;
    c.expect("RNTO /Docs/way/mine.txt", "550").await;
    let list = c.get("MLSD /Docs").await.unwrap();
    assert!(!list.contains("way") && !list.contains("link"), "{list}");
    assert_eq!(
        std::fs::read_to_string(outside.join("secret.txt")).unwrap(),
        "secret"
    );
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
    assert!(docs.join("mine.txt").exists() && docs.join(".recycle/bob/his.txt").exists());
}

#[tokio::test(flavor = "current_thread")]
async fn a_share_to_read_is_not_written_and_the_others_are_not_seen() {
    let server = Server::start(false).await;
    let docs = server.dir.path().join("docs");
    std::fs::write(docs.join("a.txt"), "hello").unwrap();
    std::fs::create_dir(docs.join("sub")).unwrap();
    let mut c = server.logged_in("bob").await;
    assert_eq!(c.get("NLST").await.unwrap(), "Docs\r\n");
    c.expect("CWD Private", "550").await;
    c.expect("CWD Docs", "250").await;
    assert_eq!(c.get("RETR a.txt").await.unwrap(), "hello");
    for command in ["STOR a.txt", "APPE a.txt", "STOR new.txt"] {
        assert!(c.put(command, b"x").await.unwrap_err().starts_with("550"));
    }
    for command in [
        "DELE a.txt",
        "RMD sub",
        "MKD new",
        "RNFR a.txt",
        "MFMT 20010909014640 a.txt",
    ] {
        c.expect(command, "550").await;
    }
    assert!(c.get("MLSD").await.unwrap().contains("perm=r; a.txt"));
    assert_eq!(std::fs::read(docs.join("a.txt")).unwrap(), b"hello");
    assert_eq!(std::fs::read_dir(&docs).unwrap().count(), 2);
    // the right is taken away while the session is open
    server.state.shares.save(&[]).unwrap();
    c.expect("SIZE a.txt", "550").await;
    assert!(c.get("RETR a.txt").await.is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn encryption_is_needed_unless_plain_ftp_is_let_in() {
    let server = Server::start(false).await;
    let mut c = server.plain().await;
    c.expect("USER anna", "530").await;
    c.expect(&format!("PASS {PASSWORD}"), "503").await;
    c.expect("LIST", "530").await;
    c.expect("PROT P", "503").await;
    // the commands are encrypted, the transfers must be too
    let mut c = server.encrypted().await;
    c.expect("USER anna", "331").await;
    c.expect(&format!("PASS {PASSWORD}"), "230").await;
    c.expect("PROT C", "534").await;
    c.expect("CCC", "534").await;
    c.channel().await;
    c.expect("LIST", "521").await;
    // what is slipped in clear behind AUTH is not taken as said on the encrypted connection
    let mut s = TcpStream::connect(server.at).await.unwrap();
    s.write_all(b"AUTH TLS\r\nUSER anna\r\n").await.unwrap();
    let mut all = String::new();
    let _ = s.read_to_string(&mut all).await;
    assert!(all.contains("234") && !all.contains("331"), "{all}");

    let server = Server::start(true).await;
    std::fs::write(server.dir.path().join("docs/a.txt"), "hello").unwrap();
    let mut c = server.plain().await;
    c.expect("USER anna", "331").await;
    c.expect(&format!("PASS {PASSWORD}"), "230").await;
    assert_eq!(c.get("RETR /Docs/a.txt").await.unwrap(), "hello");
    c.expect("PORT 127,0,0,1,117,48", "502").await;
    let a = c.expect("PASV", "227").await;
    assert!(a.contains("(127,0,0,1,"), "{a}");
}

#[tokio::test(flavor = "current_thread")]
async fn wrong_passwords_are_counted_and_written_for_fail2ban() {
    let server = Server::start(false).await;
    let mut c = server.encrypted().await;
    for code in ["530", "530", "421"] {
        c.expect("USER anna", "331").await;
        c.expect("PASS nope", code).await;
    }
    assert_eq!(c.answer().await, "", "closed after three");
    assert!(server.journal_has("login failed from 127.0.0.1 user \"anna\""));
    let mut c = server.encrypted().await;
    for _ in 0..2 {
        c.expect("USER nobody", "331").await;
        c.expect("PASS nope", "530").await;
    }
    // five in a minute: the right password is not even looked at
    let other = crate::auth::hash_password("bob password 2").unwrap();
    server
        .state
        .webusers
        .set_password_hash("bob", &other)
        .unwrap();
    c.expect("USER bob", "331").await;
    c.expect("PASS bob password 2", "421").await;
    assert!(server.journal_has("login blocked from 127.0.0.1"));
}

#[tokio::test(flavor = "current_thread")]
async fn a_one_time_code_asks_for_a_key_and_a_changed_account_ends_its_session() {
    let server = Server::start(false).await;
    let mut open = server.logged_in("anna").await;
    let mut bob = server.logged_in("bob").await;
    server
        .state
        .webusers
        .set_second_step("anna", |s| {
            s.secret = crate::totp::new_secret().unwrap();
        })
        .unwrap();
    // logged in with the password, which does not open FTP any more
    open.expect("PWD", "421").await;
    bob.expect("PWD", "257").await;
    let mut c = server.encrypted().await;
    c.expect("USER anna", "331").await;
    c.expect(&format!("PASS {PASSWORD}"), "530").await;
    let keys = crate::appkeys::AppKeys::in_dir(&server.state.state_dir);
    let (key, secret) = keys.create("anna", "scanner", 1).unwrap();
    c.expect("USER anna", "331").await;
    c.expect(&format!("PASS {secret}"), "230").await;
    c.expect("PWD", "257").await;
    keys.revoke("anna", &key.id).unwrap();
    c.expect("PWD", "421").await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_transfer_can_be_stopped_and_a_cut_one_is_not_taken_for_a_whole_one() {
    let server = Server::start(false).await;
    let docs = server.dir.path().join("docs");
    // larger than what the system keeps on the way
    std::fs::File::create(docs.join("big"))
        .unwrap()
        .set_len(200 << 20)
        .unwrap();
    let mut c = server.logged_in("anna").await;
    let s = c.open("RETR /Docs/big").await.unwrap();
    assert!(c.say("ABOR").await.starts_with("426"));
    assert!(c.answer().await.starts_with("226"));
    drop(s);
    c.expect("NOOP", "200").await;
    // the connection falls without the end that TLS writes: what came is kept, and it is said
    let mut s = c.open("STOR /Docs/cut.txt").await.unwrap();
    s.write_all(b"half").await.unwrap();
    s.flush().await.unwrap();
    drop(s);
    assert!(c.answer().await.starts_with("426"));
    assert_eq!(std::fs::read(docs.join("cut.txt")).unwrap(), b"half");
    // a transfer without a place to come in, and a command too long
    c.expect("RETR /Docs/cut.txt", "425").await;
    let long = "x".repeat(9000);
    assert!(c.say(&format!("CWD {long}")).await.starts_with("500"));
}

#[tokio::test(flavor = "current_thread")]
async fn one_address_holds_a_few_connections_and_the_sessions_end_with_the_listener() {
    let server = Server::start(false).await;
    let mut held = Vec::new();
    for _ in 0..MAX_PER_ADDRESS {
        held.push(server.plain().await);
    }
    let mut more = TcpStream::connect(server.at).await.unwrap();
    let mut got = Vec::new();
    let _ = more.read_to_end(&mut got).await;
    assert!(got.is_empty(), "closed without a word");
    server.task.abort();
    assert_eq!(held[0].answer().await, "");
}

#[tokio::test(flavor = "current_thread")]
async fn it_says_what_is_missing() {
    let config = Config::default();
    assert!(problem(&config, false).unwrap().contains("certificate"));
    assert!(problem(&config, true).is_none());
    let plain = Config {
        ftp_plain: true,
        ..Config::default()
    };
    assert!(problem(&plain, false).is_none());
}
