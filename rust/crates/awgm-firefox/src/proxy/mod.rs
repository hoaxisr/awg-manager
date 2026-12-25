//! Локальный loopback SOCKS5 + HTTP CONNECT прокси с опциональной аутентификацией.

pub mod http_proxy;
pub mod socks5;

use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use zeroize::Zeroize;

use crate::cancel::CancelToken;
use crate::upstream::UpstreamController;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub struct ProxyAuth {
    pub username: String,
    pub password: String,
}

impl fmt::Debug for ProxyAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyAuth")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

impl Drop for ProxyAuth {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

impl ProxyAuth {
    pub fn verify(&self, user: &str, pass: &str) -> bool {
        ct_eq(self.username.as_bytes(), user.as_bytes())
            & ct_eq(self.password.as_bytes(), pass.as_bytes())
    }
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff = (a.len() ^ b.len()) as u64;
    for i in 0..max_len {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= std::hint::black_box((x ^ y) as u64);
    }
    std::hint::black_box(diff) == 0
}

pub struct ConnGuard {
    ctrl: Arc<UpstreamController>,
}

impl ConnGuard {
    pub fn new(ctrl: Arc<UpstreamController>) -> Self {
        ctrl.on_conn_open();
        Self { ctrl }
    }
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.ctrl.on_conn_close();
    }
}

pub struct ProxyServer {
    listener: TcpListener,
    ctrl: Arc<UpstreamController>,
    auth: Option<Arc<ProxyAuth>>,
}

impl ProxyServer {
    pub async fn bind(
        listen_addr: &str,
        ctrl: Arc<UpstreamController>,
        auth: Option<ProxyAuth>,
    ) -> Result<Self> {
        let addr: SocketAddr = listen_addr
            .parse()
            .with_context(|| format!("invalid listen address {listen_addr}"))?;
        if !addr.ip().is_loopback() {
            bail!("proxy listener must bind strictly to loopback");
        }
        let listener = TcpListener::bind(addr)
            .await
            .with_context(|| format!("bind local proxy on {listen_addr}"))?;
        Ok(Self {
            listener,
            ctrl,
            auth: auth.map(Arc::new),
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub async fn serve(self, shutdown: CancelToken) {
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => return,
                res = self.listener.accept() => {
                    match res {
                        Ok((stream, _peer)) => {
                            let _ = stream.set_nodelay(true);
                            let ctrl = Arc::clone(&self.ctrl);
                            let auth = self.auth.clone();
                            tokio::spawn(async move {
                                let _ = dispatch_client(stream, ctrl, auth).await;
                            });
                        }
                        Err(_) => {
                            tokio::select! {
                                _ = shutdown.cancelled() => return,
                                _ = tokio::time::sleep(Duration::from_millis(25)) => {}
                            }
                        }
                    }
                }
            }
        }
    }
}

async fn dispatch_client(
    stream: TcpStream,
    ctrl: Arc<UpstreamController>,
    auth: Option<Arc<ProxyAuth>>,
) -> Result<()> {
    let mut first = [0u8; 1];
    let n = tokio::time::timeout(HANDSHAKE_TIMEOUT, stream.peek(&mut first))
        .await
        .context("client peek timed out")??;
    if n == 0 {
        return Ok(());
    }
    if first[0] == 0x05 {
        socks5::handle(stream, ctrl, auth).await
    } else {
        http_proxy::handle(stream, ctrl, auth).await
    }
}

struct CountingClient<'a, S> {
    inner: &'a mut S,
    ctrl: &'a UpstreamController,
}

impl<S: AsyncRead + Unpin> AsyncRead for CountingClient<'_, S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let res = Pin::new(&mut *self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = &res {
            let n = buf.filled().len().saturating_sub(before);
            if n > 0 {
                self.ctrl.add_tx_bytes(n as u64);
            }
        }
        res
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for CountingClient<'_, S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let res = Pin::new(&mut *self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = &res
            && *n > 0
        {
            self.ctrl.add_rx_bytes(*n as u64);
        }
        res
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.inner).poll_shutdown(cx)
    }
}

pub async fn relay_bidirectional<C, U>(
    client: &mut C,
    upstream: &mut U,
    ctrl: &UpstreamController,
) -> Result<()>
where
    C: AsyncRead + AsyncWrite + Unpin,
    U: AsyncRead + AsyncWrite + Unpin,
{
    let mut counted = CountingClient {
        inner: client,
        ctrl,
    };
    let _ = tokio::io::copy_bidirectional(&mut counted, upstream).await?;
    Ok(())
}
