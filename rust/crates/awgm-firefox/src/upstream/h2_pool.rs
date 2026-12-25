//! Мультиплексированный пул HTTP/2 CONNECT поверх нативного Rust TLS (`rustls` + `h2`).

use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;

use anyhow::{Context, Result};
use bytes::Bytes;
use h2::client::SendRequest;
use h2::{RecvStream, SendStream};
use http::{HeaderValue, Method, Request, Uri};
use portable_atomic::AtomicU64;
#[cfg(test)]
use rustls::pki_types::CertificateDer;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::Mutex;
use zeroize::Zeroizing;

use crate::cancel::CancelToken;
use crate::tls::{MaybeFragmentedStream, build_tls_connector, server_name};
use crate::upstream::{
    BoxedStream, TcpDialer, UpstreamError, dial_tcp_transport, validate_bearer_token,
    validate_connect_authority,
};

const DIAL_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(25);
const KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(8);
const INITIAL_WINDOW_SIZE: u32 = 256 * 1024;
const INITIAL_CONN_WINDOW_SIZE: u32 = 1024 * 1024;

struct H2ConnSlot {
    conn_id: u64,
    send: SendRequest<Bytes>,
    alive: Arc<AtomicBool>,
    ping_cancel: CancelToken,
}

impl Drop for H2ConnSlot {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
        self.ping_cancel.cancel();
    }
}

pub struct H2ProxyPool {
    proxy_host: String,
    proxy_port: u16,
    tls_fragment: bool,
    #[cfg(test)]
    extra_roots: Option<Arc<Vec<CertificateDer<'static>>>>,
    dialer: Option<Arc<dyn TcpDialer>>,
    bearer_token: Arc<RwLock<Zeroizing<String>>>,
    slots: Vec<Mutex<Option<H2ConnSlot>>>,
    rr: AtomicUsize,
    next_conn_id: AtomicU64,
}

impl H2ProxyPool {
    #[cfg(not(test))]
    pub fn new(
        proxy_host: String,
        proxy_port: u16,
        pool_size: usize,
        tls_fragment: bool,
        initial_token: String,
    ) -> Self {
        let count = pool_size.clamp(1, 8);
        let mut slots = Vec::with_capacity(count);
        for _ in 0..count {
            slots.push(Mutex::new(None));
        }
        Self {
            proxy_host,
            proxy_port,
            tls_fragment,
            dialer: None,
            bearer_token: Arc::new(RwLock::new(Zeroizing::new(initial_token))),
            slots,
            rr: AtomicUsize::new(0),
            next_conn_id: AtomicU64::new(1),
        }
    }

    #[cfg(test)]
    pub fn new(
        proxy_host: String,
        proxy_port: u16,
        pool_size: usize,
        tls_fragment: bool,
        initial_token: String,
        extra_roots: Option<Arc<Vec<CertificateDer<'static>>>>,
    ) -> Self {
        let count = pool_size.clamp(1, 8);
        let mut slots = Vec::with_capacity(count);
        for _ in 0..count {
            slots.push(Mutex::new(None));
        }
        Self {
            proxy_host,
            proxy_port,
            tls_fragment,
            extra_roots,
            dialer: None,
            bearer_token: Arc::new(RwLock::new(Zeroizing::new(initial_token))),
            slots,
            rr: AtomicUsize::new(0),
            next_conn_id: AtomicU64::new(1),
        }
    }

    pub fn with_dialer(mut self, dialer: Option<Arc<dyn TcpDialer>>) -> Self {
        self.dialer = dialer;
        self
    }

    pub fn update_token(&self, new_token: String) {
        if let Ok(mut g) = self.bearer_token.write() {
            *g = Zeroizing::new(new_token);
        }
    }

    fn current_token(&self) -> Zeroizing<String> {
        self.bearer_token
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| Zeroizing::new(String::new()))
    }

    pub async fn open_tunnel(
        &self,
        authority: &str,
    ) -> std::result::Result<BoxedStream, UpstreamError> {
        let canonical = validate_connect_authority(authority)
            .map_err(|e| UpstreamError::InvalidAuthority(e.to_string()))?;
        let uri: Uri = canonical
            .parse()
            .map_err(|e| UpstreamError::InvalidAuthority(format!("invalid authority URI: {e}")))?;

        let token = self.current_token();
        validate_bearer_token(token.as_str()).map_err(|e| {
            UpstreamError::Transport(anyhow::anyhow!("invalid ProxyPass token: {e}"))
        })?;
        let auth_str = Zeroizing::new(format!("Bearer {}", token.as_str()));
        let auth_hdr = HeaderValue::from_str(auth_str.as_str()).map_err(|e| {
            UpstreamError::Transport(anyhow::anyhow!("invalid Proxy-Authorization: {e}"))
        })?;

        let idx = self.rr.fetch_add(1, Ordering::Relaxed) % self.slots.len();
        let mut last_err: Option<UpstreamError> = None;

        for _attempt in 0..2 {
            let (conn_id, send) = match self.acquire_sender(idx).await {
                Ok(pair) => pair,
                Err(e) => {
                    last_err = Some(UpstreamError::Transport(e));
                    continue;
                }
            };

            match self
                .open_connect_stream(send, uri.clone(), &canonical, auth_hdr.clone())
                .await
            {
                Ok(stream) => return Ok(Box::new(stream)),
                Err(UpstreamError::TokenRejected) => return Err(UpstreamError::TokenRejected),
                Err(e @ UpstreamError::TargetRefused { .. }) => return Err(e),
                Err(e @ UpstreamError::InvalidAuthority(_)) => return Err(e),
                Err(e) => {
                    self.invalidate_slot_if_matches(idx, conn_id).await;
                    last_err = Some(e);
                }
            }
        }

        Err(last_err.unwrap_or_else(|| {
            UpstreamError::Transport(anyhow::anyhow!("failed to open H2 CONNECT stream"))
        }))
    }

    async fn invalidate_slot_if_matches(&self, idx: usize, failed_conn_id: u64) {
        let mut slot = self.slots[idx].lock().await;
        if slot.as_ref().is_some_and(|s| s.conn_id == failed_conn_id) {
            *slot = None;
        }
    }

    async fn acquire_sender(&self, idx: usize) -> Result<(u64, SendRequest<Bytes>)> {
        let mut slot = self.slots[idx].lock().await;
        if let Some(existing) = slot.as_ref()
            && existing.alive.load(Ordering::Relaxed)
        {
            return Ok((existing.conn_id, existing.send.clone()));
        }

        *slot = None;
        let conn = self.dial_h2().await?;
        let pair = (conn.conn_id, conn.send.clone());
        *slot = Some(conn);
        Ok(pair)
    }

    async fn dial_h2(&self) -> Result<H2ConnSlot> {
        let host = self.proxy_host.clone();
        let port = self.proxy_port;
        let tcp = tokio::time::timeout(
            DIAL_TIMEOUT,
            dial_tcp_transport(self.dialer.as_ref(), host.as_str(), port),
        )
        .await
        .with_context(|| format!("TCP connect to {host}:{port} timed out"))?
        .with_context(|| format!("TCP connect to {host}:{port}"))?;

        #[cfg(not(test))]
        let connector = build_tls_connector(&[b"h2"])?;
        #[cfg(test)]
        let connector =
            build_tls_connector(&[b"h2"], self.extra_roots.as_deref().map(Vec::as_slice))?;
        let sni = server_name(&host)?;
        let wrapped = MaybeFragmentedStream::new(tcp, self.tls_fragment);
        let tls = tokio::time::timeout(DIAL_TIMEOUT, connector.connect(sni, wrapped))
            .await
            .with_context(|| format!("TLS handshake to {host} timed out"))?
            .with_context(|| format!("TLS handshake to {host}"))?;

        let mut builder = h2::client::Builder::new();
        builder
            .initial_window_size(INITIAL_WINDOW_SIZE)
            .initial_connection_window_size(INITIAL_CONN_WINDOW_SIZE)
            .enable_push(false);

        let (send, mut conn) = tokio::time::timeout(DIAL_TIMEOUT, builder.handshake(tls))
            .await
            .with_context(|| format!("H2 handshake to {host} timed out"))?
            .with_context(|| format!("H2 handshake to {host}"))?;

        let conn_id = self.next_conn_id.fetch_add(1, Ordering::Relaxed);
        let alive = Arc::new(AtomicBool::new(true));
        let alive_drv = Arc::clone(&alive);
        let ping_cancel = CancelToken::new();
        let ping_cancel_drv = ping_cancel.clone();
        let dead_cancel = CancelToken::new();
        let dead_cancel_drv = dead_cancel.clone();
        let ping_pong = conn.ping_pong();

        tokio::spawn(async move {
            let mut ping_fut = ping_pong.map(|mut pp| {
                let alive_p = Arc::clone(&alive_drv);
                let cancel_p = ping_cancel_drv.clone();
                let dead_p = dead_cancel.clone();
                tokio::spawn(async move {
                    let mut interval = tokio::time::interval(KEEPALIVE_INTERVAL);
                    interval.tick().await;
                    loop {
                        tokio::select! {
                            _ = cancel_p.cancelled() => break,
                            _ = interval.tick() => {
                                if !alive_p.load(Ordering::Relaxed) {
                                    break;
                                }
                                let res = tokio::select! {
                                    _ = cancel_p.cancelled() => break,
                                    r = tokio::time::timeout(
                                        KEEPALIVE_TIMEOUT,
                                        pp.ping(h2::Ping::opaque()),
                                    ) => r,
                                };
                                match res {
                                    Ok(Ok(_)) => {}
                                    _ => {
                                        alive_p.store(false, Ordering::Relaxed);
                                        dead_p.cancel();
                                        break;
                                    }
                                }
                            }
                        }
                    }
                })
            });

            tokio::select! {
                _ = dead_cancel_drv.cancelled() => {}
                _ = conn => {}
            }
            alive_drv.store(false, Ordering::Relaxed);
            ping_cancel_drv.cancel();
            if let Some(pt) = ping_fut.take() {
                let _ = pt.await;
            }
        });

        Ok(H2ConnSlot {
            conn_id,
            send,
            alive,
            ping_cancel,
        })
    }

    async fn open_connect_stream(
        &self,
        send: SendRequest<Bytes>,
        uri: Uri,
        canonical_authority: &str,
        auth_hdr: HeaderValue,
    ) -> std::result::Result<H2TunnelStream, UpstreamError> {
        let mut ready = tokio::time::timeout(CONNECT_TIMEOUT, send.ready())
            .await
            .map_err(|_| UpstreamError::Transport(anyhow::anyhow!("H2 ready timed out")))?
            .map_err(|e| UpstreamError::Transport(anyhow::anyhow!("H2 ready failed: {e}")))?;

        let req = Request::builder()
            .method(Method::CONNECT)
            .uri(uri)
            .header("proxy-authorization", auth_hdr)
            .body(())
            .map_err(|e| UpstreamError::InvalidAuthority(format!("build CONNECT request: {e}")))?;

        let (resp_fut, send_stream) = ready
            .send_request(req, false)
            .map_err(|e| UpstreamError::Transport(anyhow::anyhow!("send CONNECT request: {e}")))?;

        let resp = tokio::time::timeout(CONNECT_TIMEOUT, resp_fut)
            .await
            .map_err(|_| UpstreamError::Transport(anyhow::anyhow!("CONNECT response timed out")))?
            .map_err(|e| {
                UpstreamError::Transport(anyhow::anyhow!("CONNECT response error: {e}"))
            })?;

        let status = resp.status().as_u16();
        match status {
            200..=299 => {
                let recv_stream = resp.into_body();
                Ok(H2TunnelStream {
                    recv: recv_stream,
                    send: send_stream,
                    read_buf: Bytes::new(),
                    send_eof: false,
                })
            }
            401 | 407 => Err(UpstreamError::TokenRejected),
            code => Err(UpstreamError::TargetRefused {
                status: code,
                authority: canonical_authority.to_string(),
            }),
        }
    }
}

pub struct H2TunnelStream {
    recv: RecvStream,
    send: SendStream<Bytes>,
    read_buf: Bytes,
    send_eof: bool,
}

impl AsyncRead for H2TunnelStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if !this.read_buf.is_empty() {
            let n = this.read_buf.len().min(buf.remaining());
            buf.put_slice(&this.read_buf[..n]);
            let _ = this.read_buf.split_to(n);
            return Poll::Ready(Ok(()));
        }

        loop {
            match Pin::new(&mut this.recv).poll_data(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => return Poll::Ready(Ok(())),
                Poll::Ready(Some(Err(e))) => {
                    return Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, e)));
                }
                Poll::Ready(Some(Ok(chunk))) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    let _ = this.recv.flow_control().release_capacity(chunk.len());
                    let n = chunk.len().min(buf.remaining());
                    buf.put_slice(&chunk[..n]);
                    if n < chunk.len() {
                        this.read_buf = chunk.slice(n..);
                    }
                    return Poll::Ready(Ok(()));
                }
            }
        }
    }
}

impl AsyncWrite for H2TunnelStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if this.send_eof {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "H2 stream already shut down",
            )));
        }
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }

        let want = buf.len().min(16 * 1024);
        this.send.reserve_capacity(want);
        match this.send.poll_capacity(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(None) => Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "H2 send stream closed",
            ))),
            Poll::Ready(Some(Err(e))) => {
                Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, e)))
            }
            Poll::Ready(Some(Ok(cap))) => {
                let n = cap.min(want);
                let data = Bytes::copy_from_slice(&buf[..n]);
                this.send
                    .send_data(data, false)
                    .map_err(|e| io::Error::new(io::ErrorKind::BrokenPipe, e))?;
                Poll::Ready(Ok(n))
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if !this.send_eof {
            this.send_eof = true;
            let _ = this.send.send_data(Bytes::new(), true);
        }
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::ServerConfig;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    #[tokio::test]
    async fn h2_pool_connect_hot_token_update_and_rejects_untrusted_cert() {
        let (cert_der, key_der) = crate::tls::generate_test_localhost_cert();

        let mut srv_cfg = ServerConfig::builder_with_provider(crate::tls::crypto_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert_der.clone()], key_der)
            .unwrap();
        srv_cfg.alpn_protocols = vec![b"h2".to_vec()];
        let acceptor = TlsAcceptor::from(Arc::new(srv_cfg));

        let ln = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = ln.local_addr().unwrap().port();

        let observed_tokens = Arc::new(Mutex::new(Vec::<String>::new()));
        let obs_clone = Arc::clone(&observed_tokens);

        let srv_task = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = ln.accept().await else {
                    break;
                };
                let acc = acceptor.clone();
                let obs = Arc::clone(&obs_clone);
                tokio::spawn(async move {
                    let Ok(tls) = acc.accept(tcp).await else {
                        return;
                    };
                    let Ok(mut h2_conn) = h2::server::handshake(tls).await else {
                        return;
                    };
                    while let Some(Ok((req, mut respond))) = h2_conn.accept().await {
                        let tok = req
                            .headers()
                            .get("proxy-authorization")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        obs.lock().await.push(tok);

                        let resp = http::Response::builder().status(200).body(()).unwrap();
                        let mut send = respond.send_response(resp, false).unwrap();
                        let mut recv = req.into_body();
                        tokio::spawn(async move {
                            while let Some(Ok(chunk)) = recv.data().await {
                                let _ = recv.flow_control().release_capacity(chunk.len());
                                let _ = send.send_data(chunk, false);
                            }
                            let _ = send.send_data(Bytes::new(), true);
                        });
                    }
                });
            }
        });

        // Без доверенного корня самоподписанный сертификат обязан быть отклонён (no weakening TLS).
        let untrusted_pool = H2ProxyPool::new(
            "localhost".to_string(),
            port,
            1,
            false,
            "tok-untrusted".to_string(),
            None,
        );
        let untrusted_err = untrusted_pool.open_tunnel("example.com:443").await;
        assert!(
            matches!(untrusted_err, Err(UpstreamError::Transport(_))),
            "self-signed cert must be rejected without test root"
        );

        let pool = H2ProxyPool::new(
            "localhost".to_string(),
            port,
            1,
            false,
            "tok-1".to_string(),
            Some(Arc::new(vec![cert_der])),
        );

        let mut s1 = pool.open_tunnel("example.com:443").await.unwrap();
        s1.write_all(b"ping1").await.unwrap();
        let mut buf = [0u8; 5];
        s1.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping1");

        let bad = pool.open_tunnel("evil.com:443\r\nX-Injected: 1").await;
        assert!(matches!(bad, Err(UpstreamError::InvalidAuthority(_))));

        pool.update_token("tok-2".to_string());
        let mut s2 = pool.open_tunnel("example.org:443").await.unwrap();
        s2.write_all(b"ping2").await.unwrap();
        s2.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping2");

        s1.write_all(b"still").await.unwrap();
        s1.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"still");

        s1.shutdown().await.unwrap();
        s2.shutdown().await.unwrap();

        let tokens = observed_tokens.lock().await.clone();
        assert_eq!(tokens, vec!["Bearer tok-1", "Bearer tok-2"]);
        srv_task.abort();
    }
}
