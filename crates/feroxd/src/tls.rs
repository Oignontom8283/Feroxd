//! HTTPS: rustls (the protocol, in Rust) with the cryptography of ring, which has code written for each processor.
//! Building it needs a C compiler, nothing else: no library of the target.
//!
//! On a processor without instructions for AES (the ARMv5 of old NAS), ChaCha20-Poly1305 is about four times as fast
//! as AES-GCM: the server then chooses it first when the client has it (a client without it gets AES).
//!
//! The certificate can change while the service runs (renewed, another one chosen): the next connections get the new
//! one. The handshakes run on their own, so that a slow or silent client does not hold the others.

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::extract::connect_info::Connected;
use axum::serve::{IncomingStream, Listener};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::limits::{Guarded, Limited};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;

/// The longest a handshake may take.
const HANDSHAKE: Duration = Duration::from_secs(15);

/// Whether the processor has instructions for AES.
#[must_use]
pub fn has_aes() -> bool {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        std::arch::is_x86_feature_detected!("aes")
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        // ARM and others: the kernel lists "aes" among the features of the processor
        std::fs::read_to_string("/proc/cpuinfo").is_ok_and(|t| {
            t.lines()
                .filter(|l| l.starts_with("Features") || l.starts_with("flags"))
                .any(|l| l.split_whitespace().any(|w| w == "aes"))
        })
    }
}

/// The cryptography of the service: ring, ChaCha20 first when the processor has no AES instructions.
#[must_use]
pub fn provider() -> CryptoProvider {
    let mut p = rustls::crypto::ring::default_provider();
    if !has_aes() {
        p.cipher_suites
            .sort_by_key(|s| !format!("{:?}", s.suite()).contains("CHACHA20"));
    }
    p
}

/// A certificate (PEM, the chain after it) and its private key (PEM), ready to be served.
///
/// # Errors
/// If either cannot be read, the key is of a kind not handled, or they do not go together.
pub fn certified_key(cert_pem: &str, key_pem: &str) -> Result<Arc<CertifiedKey>, String> {
    let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(cert_pem.as_bytes())
        .collect::<Result<_, _>>()
        .map_err(|_| "the certificate cannot be read (PEM expected)".to_owned())?;
    if chain.is_empty() {
        return Err("no certificate in this text".to_owned());
    }
    let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
        .map_err(|_| "the private key cannot be read (PEM expected)".to_owned())?;
    let p = provider();
    let signing = p
        .key_provider
        .load_private_key(key)
        .map_err(|e| format!("this kind of private key is not handled: {e}"))?;
    // the key signs a message, the public key of the certificate must find the signature right (this provider cannot
    // give the public key of a private key, which `keys_match` of rustls would compare)
    let schemes: Vec<rustls::SignatureScheme> = p
        .signature_verification_algorithms
        .mapping
        .iter()
        .map(|(s, _)| *s)
        .collect();
    let signer = signing
        .choose_scheme(&schemes)
        .ok_or("this private key signs with nothing a client understands")?;
    let message = b"feroxd: does this key go with this certificate?";
    let signature = signer.sign(message).map_err(|e| e.to_string())?;
    let public = {
        use x509_parser::prelude::*;
        let (_, cert) = X509Certificate::from_der(&chain[0])
            .map_err(|_| "the certificate cannot be read".to_owned())?;
        cert.public_key().subject_public_key.data.to_vec()
    };
    let matches = p
        .signature_verification_algorithms
        .mapping
        .iter()
        .filter(|(s, _)| *s == signer.scheme())
        .flat_map(|(_, algs)| algs.iter())
        .any(|alg| alg.verify_signature(&public, message, &signature).is_ok());
    if !matches {
        return Err("the private key does not go with the certificate".to_owned());
    }
    Ok(Arc::new(CertifiedKey::new(chain, signing)))
}

/// The certificate served now; it can be replaced while the service runs.
#[derive(Debug, Default)]
pub struct Slot(RwLock<Option<Arc<CertifiedKey>>>);

impl Slot {
    pub fn set(&self, key: Option<Arc<CertifiedKey>>) {
        *self
            .0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = key;
    }

    #[must_use]
    pub fn is_set(&self) -> bool {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }
}

impl ResolvesServerCert for Slot {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// The certificate of the service, shared by the listener and what renews or changes it.
#[must_use]
pub fn slot() -> Arc<Slot> {
    static S: std::sync::OnceLock<Arc<Slot>> = std::sync::OnceLock::new();
    S.get_or_init(|| Arc::new(Slot::default())).clone()
}

/// Reads the certificate and the key of these files into the slot of the service.
///
/// # Errors
/// What is wrong with the files.
pub fn load_into_slot(cert: &std::path::Path, key: &std::path::Path) -> Result<(), String> {
    let read = |p: &std::path::Path| {
        std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))
    };
    let ck = certified_key(&read(cert)?, &read(key)?)?;
    slot().set(Some(ck));
    Ok(())
}

/// The configuration of rustls for the service.
///
/// # Errors
/// If the provider refuses the protocol versions (never with the defaults).
pub fn server_config(slot: Arc<Slot>) -> Result<rustls::ServerConfig, String> {
    let mut c = rustls::ServerConfig::builder_with_provider(Arc::new(provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_cert_resolver(slot);
    // the order of the server: ChaCha20 first where it is faster
    c.ignore_client_order = true;
    c.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(c)
}

/// Connections of a listener, encrypted: the handshakes run apart and the finished ones are handed out.
pub struct TlsListener<L: Listener<Addr = SocketAddr>> {
    rx: tokio::sync::mpsc::Receiver<(tokio_rustls::server::TlsStream<L::Io>, SocketAddr)>,
    addr: SocketAddr,
    /// The loop that accepts: it ends, and the port is freed, when the listener is dropped.
    accepting: tokio::task::JoinHandle<()>,
    _inner: std::marker::PhantomData<L>,
}

impl<L: Listener<Addr = SocketAddr>> Drop for TlsListener<L> {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

impl<L> TlsListener<L>
where
    L: Listener<Addr = SocketAddr> + Send + 'static,
    L::Io: Send + 'static,
{
    /// Encrypts the connections of `inner` with `config`.
    ///
    /// # Errors
    /// If the address of the listener cannot be read.
    pub fn new(mut inner: L, config: Arc<rustls::ServerConfig>) -> io::Result<Self> {
        let addr = inner.local_addr()?;
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        let acceptor = tokio_rustls::TlsAcceptor::from(config);
        let accepting = tokio::spawn(async move {
            loop {
                let (io, peer) = inner.accept().await;
                let acceptor = acceptor.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    // a client that does not finish its handshake in time is dropped
                    if let Ok(Ok(stream)) =
                        tokio::time::timeout(HANDSHAKE, acceptor.accept(io)).await
                    {
                        let _ = tx.send((stream, peer)).await;
                    }
                });
            }
        });
        Ok(Self {
            rx,
            addr,
            accepting,
            _inner: std::marker::PhantomData,
        })
    }
}

impl<L> Listener for TlsListener<L>
where
    L: Listener<Addr = SocketAddr> + Send + 'static,
    L::Io: Send + 'static,
{
    type Io = tokio_rustls::server::TlsStream<L::Io>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            if let Some(next) = self.rx.recv().await {
                return next;
            }
            // the loop that accepts has ended: nothing more will come
            std::future::pending::<()>().await;
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.addr)
    }
}

impl Connected<IncomingStream<'_, TlsListener<crate::limits::Limited>>> for crate::limits::Peer {
    fn connect_info(stream: IncomingStream<'_, TlsListener<crate::limits::Limited>>) -> Self {
        Self(stream.remote_addr().ip(), std::time::Instant::now())
    }
}

/// A connection in clear or encrypted.
pub enum Either {
    Plain(Guarded),
    Tls(Box<tokio_rustls::server::TlsStream<Guarded>>),
}

impl AsyncRead for Either {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tls(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Either {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tls(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

/// HTTP and HTTPS on one port: the first byte of a connection tells them apart (a handshake begins with 22, which no
/// HTTP request does). HTTPS is answered only while there is a certificate.
pub struct EitherListener {
    rx: tokio::sync::mpsc::Receiver<(Either, SocketAddr)>,
    addr: SocketAddr,
    accepting: tokio::task::JoinHandle<()>,
}

impl Drop for EitherListener {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

impl EitherListener {
    /// Serves both on the connections of `inner`, HTTPS with the certificate of `slot`.
    ///
    /// # Errors
    /// If the address of the listener cannot be read, or the configuration of HTTPS is refused.
    pub fn new(mut inner: Limited, slot: Arc<Slot>) -> io::Result<Self> {
        let addr = inner.local_addr()?;
        let config = server_config(slot.clone()).map_err(io::Error::other)?;
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let accepting = tokio::spawn(async move {
            loop {
                let (io, peer) = inner.accept().await;
                let (acceptor, slot, tx) = (acceptor.clone(), slot.clone(), tx.clone());
                tokio::spawn(async move {
                    let open = async {
                        Ok::<_, io::Error>(match io.first_byte().await? {
                            22 if slot.is_set() => Either::Tls(Box::new(acceptor.accept(io).await?)),
                            22 => return Err(io::ErrorKind::Unsupported.into()),
                            _ => Either::Plain(io),
                        })
                    };
                    if let Ok(Ok(stream)) = tokio::time::timeout(HANDSHAKE, open).await {
                        let _ = tx.send((stream, peer)).await;
                    }
                });
            }
        });
        Ok(Self {
            rx,
            addr,
            accepting,
        })
    }
}

impl Listener for EitherListener {
    type Io = Either;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            if let Some(next) = self.rx.recv().await {
                return next;
            }
            std::future::pending::<()>().await;
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.addr)
    }
}

impl Connected<IncomingStream<'_, EitherListener>> for crate::limits::Peer {
    fn connect_info(stream: IncomingStream<'_, EitherListener>) -> Self {
        Self(stream.remote_addr().ip(), std::time::Instant::now())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// A handshake in memory between a server showing `key` and a client that trusts only `ca_pem`, for `name`.
    pub fn handshake(key: &Arc<CertifiedKey>, ca_pem: &str, name: &str) {
        let slot = Arc::new(Slot::default());
        slot.set(Some(key.clone()));
        let server = Arc::new(server_config(slot).unwrap());
        let mut roots = rustls::RootCertStore::empty();
        for c in CertificateDer::pem_slice_iter(ca_pem.as_bytes()) {
            roots.add(c.unwrap()).unwrap();
        }
        let client = Arc::new(
            rustls::ClientConfig::builder_with_provider(Arc::new(provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        );
        let mut c =
            rustls::ClientConnection::new(client, name.to_owned().try_into().unwrap()).unwrap();
        let mut s = rustls::ServerConnection::new(server).unwrap();
        let mut buf = Vec::new();
        for _ in 0..10 {
            buf.clear();
            c.write_tls(&mut buf).unwrap();
            s.read_tls(&mut &buf[..]).unwrap();
            s.process_new_packets().unwrap();
            buf.clear();
            s.write_tls(&mut buf).unwrap();
            c.read_tls(&mut &buf[..]).unwrap();
            c.process_new_packets().unwrap();
        }
        assert!(!c.is_handshaking(), "the handshake ended");
        s.writer().write_all(b"hello").unwrap();
        buf.clear();
        s.write_tls(&mut buf).unwrap();
        c.read_tls(&mut &buf[..]).unwrap();
        c.process_new_packets().unwrap();
        let mut got = [0u8; 5];
        c.reader().read_exact(&mut got).unwrap();
        assert_eq!(&got, b"hello");
    }

    #[test]
    fn chacha20_comes_first_without_aes_instructions() {
        let p = provider();
        let first = format!("{:?}", p.cipher_suites[0].suite());
        assert_eq!(first.contains("CHACHA20"), !has_aes(), "{first}");
        assert!(certified_key("not a certificate", "nor a key").is_err());
    }
}
