//! Limits on connections, so that a service meant to run for months on a small machine cannot be starved of
//! memory or file descriptors by connections that never do anything.
//!
//! The listener hands out at most [`MAX_CONNECTIONS`] connections at a time (the next one waits for a free place), and
//! at most [`MAX_PER_ADDRESS`] to the same address (the others are closed at once, so that one machine cannot take all
//! the places). A connection that neither sends nor receives anything for [`IDLE_TIMEOUT`] is closed.

use axum::extract::connect_info::Connected;
use axum::serve::{IncomingStream, Listener};
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, Sleep};

/// How many connections are served at once.
pub const MAX_CONNECTIONS: usize = 256;

/// How many connections one address may hold.
pub const MAX_PER_ADDRESS: usize = 64;

/// A connection that does nothing for this long is closed.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// The reverse proxies trusted to tell the address of the client (`trusted_proxies` of the configuration).
static PROXIES: std::sync::RwLock<Vec<IpAddr>> = std::sync::RwLock::new(Vec::new());

/// Sets the reverse proxies trusted to tell the address of the client.
pub fn set_proxies(list: Vec<IpAddr>) {
    *PROXIES
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = list;
}

/// Whether an address is a trusted reverse proxy.
#[must_use]
pub fn is_proxy(ip: IpAddr) -> bool {
    PROXIES
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(&ip)
}

/// The address of the client: the connection's, or behind a trusted proxy the last address of `X-Forwarded-For`
/// that is not a trusted proxy (what a client writes before it is not believed).
#[must_use]
pub fn client_of(peer: IpAddr, forwarded_for: Option<&str>) -> IpAddr {
    if !is_proxy(peer) {
        return peer;
    }
    forwarded_for
        .and_then(|list| {
            list.rsplit(',')
                .filter_map(|a| a.trim().parse::<IpAddr>().ok())
                .find(|a| !is_proxy(*a))
        })
        .unwrap_or(peer)
}

/// The address a request comes from (the one of the connection itself, never a header that a client could write), and
/// since when its connection is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Peer(pub IpAddr, pub std::time::Instant);

impl Connected<IncomingStream<'_, Limited>> for Peer {
    fn connect_info(stream: IncomingStream<'_, Limited>) -> Self {
        Self(stream.remote_addr().ip(), std::time::Instant::now())
    }
}

/// A listener with a limit on the number of connections.
pub struct Limited {
    inner: TcpListener,
    places: Arc<Semaphore>,
    per_address: usize,
    counts: Arc<Mutex<HashMap<IpAddr, usize>>>,
    idle: Duration,
}

/// One connection of an address, counted until it ends.
struct Counted {
    ip: IpAddr,
    counts: Arc<Mutex<HashMap<IpAddr, usize>>>,
}

impl Counted {
    /// Counts a connection of `ip`, unless it already holds `max`.
    fn take(counts: &Arc<Mutex<HashMap<IpAddr, usize>>>, ip: IpAddr, max: usize) -> Option<Self> {
        let mut map = counts.lock().ok()?;
        let n = map.entry(ip).or_insert(0);
        if *n >= max {
            return None;
        }
        *n += 1;
        Some(Self {
            ip,
            counts: counts.clone(),
        })
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        if let Ok(mut map) = self.counts.lock() {
            if let Some(n) = map.get_mut(&self.ip) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    map.remove(&self.ip);
                }
            }
        }
    }
}

impl Limited {
    /// Limits the connections of `inner`.
    #[must_use]
    pub fn new(inner: TcpListener, max: usize, per_address: usize, idle: Duration) -> Self {
        Self {
            inner,
            places: Arc::new(Semaphore::new(max)),
            per_address,
            counts: Arc::new(Mutex::new(HashMap::new())),
            idle,
        }
    }
}

impl Listener for Limited {
    type Io = Guarded;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            // a place first: when all are taken, new connections wait in the queue of the system
            let Ok(permit) = self.places.clone().acquire_owned().await else {
                continue;
            };
            match self.inner.accept().await {
                Ok((stream, addr)) => {
                    // a proxy carries the connections of many clients: it is not held to the limit of one address
                    let max = if is_proxy(addr.ip()) {
                        usize::MAX
                    } else {
                        self.per_address
                    };
                    let Some(counted) = Counted::take(&self.counts, addr.ip(), max) else {
                        continue; // this address holds enough: the connection is closed (dropped), the place is free
                    };
                    return (Guarded::new(stream, permit, counted, self.idle), addr);
                }
                Err(_) => {
                    // out of descriptors or a connection that vanished: do not spin
                    drop(permit);
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

/// A connection that gives its place back when it ends, and ends when it is idle for too long.
pub struct Guarded {
    stream: TcpStream,
    idle_for: Duration,
    timer: Pin<Box<Sleep>>,
    _place: OwnedSemaphorePermit,
    _counted: Counted,
}

impl Guarded {
    /// The connection itself, to ask or set what the system knows of it.
    #[must_use]
    pub fn tcp(&self) -> &TcpStream {
        &self.stream
    }

    fn new(
        stream: TcpStream,
        place: OwnedSemaphorePermit,
        counted: Counted,
        idle_for: Duration,
    ) -> Self {
        Self {
            stream,
            idle_for,
            timer: Box::pin(tokio::time::sleep(idle_for)),
            _place: place,
            _counted: counted,
        }
    }

    /// The first byte the client sends, left to be read.
    ///
    /// # Errors
    /// If the connection ends before.
    pub async fn first_byte(&self) -> io::Result<u8> {
        let mut byte = [0_u8; 1];
        match self.stream.peek(&mut byte).await? {
            0 => Err(io::ErrorKind::UnexpectedEof.into()),
            _ => Ok(byte[0]),
        }
    }

    fn active(&mut self) {
        self.timer.as_mut().reset(Instant::now() + self.idle_for);
    }

    /// Pending, unless the connection has been idle for too long.
    fn wait<T>(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<T>> {
        if self.timer.as_mut().poll(cx).is_ready() {
            Poll::Ready(Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "idle connection",
            )))
        } else {
            Poll::Pending
        }
    }
}

impl AsyncRead for Guarded {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match Pin::new(&mut self.stream).poll_read(cx, buf) {
            Poll::Ready(result) => {
                self.active();
                Poll::Ready(result)
            }
            Poll::Pending => self.wait(cx),
        }
    }
}

impl AsyncWrite for Guarded {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match Pin::new(&mut self.stream).poll_write(cx, buf) {
            Poll::Ready(result) => {
                self.active();
                Poll::Ready(result)
            }
            Poll::Pending => self.wait(cx),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn pair(max: usize, idle: Duration) -> (Limited, SocketAddr) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        (Limited::new(listener, max, max, idle), addr)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_idle_connection_is_closed() {
        let (mut listener, addr) = pair(4, Duration::from_millis(100)).await;
        let _client = TcpStream::connect(addr).await.unwrap();
        let (mut io, _) = listener.accept().await;
        let mut byte = [0u8; 1];
        let err = io.read(&mut byte).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_busy_connection_stays_open() {
        let (mut listener, addr) = pair(4, Duration::from_millis(300)).await;
        let mut client = TcpStream::connect(addr).await.unwrap();
        let (mut io, _) = listener.accept().await;
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(150)).await;
            client.write_all(b"x").await.unwrap();
            let mut byte = [0u8; 1];
            io.read_exact(&mut byte).await.unwrap();
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn one_address_cannot_take_every_place() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut listener = Limited::new(listener, 10, 2, Duration::from_secs(30));
        let mut clients = Vec::new();
        for _ in 0..4 {
            clients.push(TcpStream::connect(addr).await.unwrap());
        }
        let (_a, _) = listener.accept().await;
        let (_b, _) = listener.accept().await;
        // the third and fourth are closed by the server: the next accept waits for another connection
        let more = tokio::time::timeout(Duration::from_millis(300), listener.accept()).await;
        assert!(more.is_err(), "no third connection from the same address");
        let mut byte = [0u8; 1];
        let closed = clients[2].read(&mut byte).await.unwrap();
        assert_eq!(closed, 0, "the surplus connection was closed");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_number_of_connections_is_limited_and_places_come_back() {
        let (mut listener, addr) = pair(1, Duration::from_secs(30)).await;
        let _a = TcpStream::connect(addr).await.unwrap();
        let (first, _) = listener.accept().await;
        let _b = TcpStream::connect(addr).await.unwrap();
        let waited = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
        assert!(waited.is_err(), "the second connection waits for a place");
        drop(first);
        let (_second, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept())
            .await
            .expect("the place is free again");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod proxy_tests {
    use super::*;

    #[test]
    fn only_a_trusted_proxy_is_believed() {
        let lan: IpAddr = "192.168.1.20".parse().unwrap();
        let proxy: IpAddr = "127.0.0.1".parse().unwrap();
        set_proxies(vec![proxy]);
        assert_eq!(
            client_of(lan, Some("6.6.6.6")),
            lan,
            "not a proxy: the header is ignored"
        );
        assert_eq!(
            client_of(proxy, Some("1.2.3.4")),
            "1.2.3.4".parse::<IpAddr>().unwrap()
        );
        // what the client wrote first is not believed: the last address before the proxy is
        assert_eq!(
            client_of(proxy, Some("6.6.6.6, 1.2.3.4")),
            "1.2.3.4".parse::<IpAddr>().unwrap()
        );
        assert_eq!(client_of(proxy, Some("garbage")), proxy);
        assert_eq!(client_of(proxy, None), proxy);
        set_proxies(Vec::new());
    }
}
