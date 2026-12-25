//! The connections of FTP: clear or encrypted, and the one that carries the commands, read line by line.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

/// Longest command: a path (4096 bytes at most on Linux) and its verb.
const MAX_LINE: usize = 5000;
/// The longest a handshake may take.
pub const HANDSHAKE: Duration = Duration::from_secs(15);
/// The longest an answer may take to leave.
const ANSWER: Duration = Duration::from_secs(30);

/// A connection, clear or encrypted.
pub enum Wire<S> {
    Plain(S),
    Tls(Box<TlsStream<S>>),
}

impl<S: AsyncRead + AsyncWrite + Unpin> Wire<S> {
    /// Encrypts a connection just accepted.
    ///
    /// # Errors
    /// If the handshake fails or takes too long.
    pub async fn encrypt(stream: S, acceptor: &TlsAcceptor) -> io::Result<Self> {
        let tls = tokio::time::timeout(HANDSHAKE, acceptor.accept(stream))
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
        Ok(Self::Tls(Box::new(tls)))
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for Wire<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for Wire<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

/// The connection of the commands.
pub struct Control<S> {
    /// None only once an encryption failed: the connection is over.
    wire: Option<Wire<S>>,
    /// What arrived and was not read as a line yet.
    ahead: Vec<u8>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Control<S> {
    #[must_use]
    pub fn new(stream: S) -> Self {
        Self {
            wire: Some(Wire::Plain(stream)),
            ahead: Vec::new(),
        }
    }

    fn wire(&mut self) -> io::Result<&mut Wire<S>> {
        self.wire
            .as_mut()
            .ok_or_else(|| io::ErrorKind::NotConnected.into())
    }

    /// The next command, without its end of line; None when the client left. Dropping this before it ends loses
    /// nothing: what arrived is kept for the next call.
    ///
    /// # Errors
    /// If the connection fails, or `InvalidData` when the line is too long.
    pub async fn line(&mut self) -> io::Result<Option<Vec<u8>>> {
        loop {
            if let Some(end) = self.ahead.iter().position(|b| *b == b'\n') {
                let mut line: Vec<u8> = self.ahead.drain(..=end).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(Some(line));
            }
            if self.ahead.len() > MAX_LINE {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut piece = [0_u8; 512];
            let n = self.wire()?.read(&mut piece).await?;
            if n == 0 {
                return Ok(None);
            }
            self.ahead.extend_from_slice(&piece[..n]);
        }
    }

    /// Sends text as it is.
    ///
    /// # Errors
    /// If it cannot be sent.
    pub async fn send(&mut self, text: &str) -> io::Result<()> {
        let wire = self.wire()?;
        tokio::time::timeout(ANSWER, async {
            wire.write_all(text.as_bytes()).await?;
            wire.flush().await
        })
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
    }

    /// Encrypts the connection from here. What the client sent before the handshake, after the command that asked for
    /// it, came in clear and anybody could have written it: the connection is refused then.
    ///
    /// # Errors
    /// If something came ahead, or the handshake fails.
    pub async fn encrypt(&mut self, acceptor: &TlsAcceptor) -> io::Result<()> {
        if !self.ahead.is_empty() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        match self.wire.take() {
            Some(Wire::Plain(s)) => {
                self.wire = Some(Wire::encrypt(s, acceptor).await?);
                Ok(())
            }
            _ => Err(io::ErrorKind::NotConnected.into()),
        }
    }

    /// Ends the connection.
    pub async fn close(&mut self) {
        if let Some(wire) = self.wire.as_mut() {
            let _ = tokio::time::timeout(Duration::from_secs(5), wire.shutdown()).await;
        }
    }
}
