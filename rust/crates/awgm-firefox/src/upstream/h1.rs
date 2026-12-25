//! HTTP/1.1 CONNECT транспорт поверх нативного Rust TLS (`rustls` + `webpki-roots`).

use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::Context;
#[cfg(test)]
use rustls::pki_types::CertificateDer;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeroize::Zeroizing;

use crate::tls::{MaybeFragmentedStream, build_tls_connector, server_name};
use crate::upstream::{
    BoxedStream, TcpDialer, UpstreamError, dial_tcp_transport, validate_bearer_token,
    validate_connect_authority,
};

const DIAL_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_CONNECT_RESP_HDR: usize = 16 * 1024;

pub struct H1ProxyTransport {
    proxy_host: String,
    proxy_port: u16,
    tls_fragment: bool,
    #[cfg(test)]
    extra_roots: Option<Arc<Vec<CertificateDer<'static>>>>,
    dialer: Option<Arc<dyn TcpDialer>>,
    bearer_token: Arc<RwLock<Zeroizing<String>>>,
}

impl H1ProxyTransport {
    #[cfg(not(test))]
    pub fn new(
        proxy_host: String,
        proxy_port: u16,
        tls_fragment: bool,
        initial_token: String,
    ) -> Self {
        Self {
            proxy_host,
            proxy_port,
            tls_fragment,
            dialer: None,
            bearer_token: Arc::new(RwLock::new(Zeroizing::new(initial_token))),
        }
    }

    #[cfg(test)]
    pub fn new(
        proxy_host: String,
        proxy_port: u16,
        tls_fragment: bool,
        initial_token: String,
        extra_roots: Option<Arc<Vec<CertificateDer<'static>>>>,
    ) -> Self {
        Self {
            proxy_host,
            proxy_port,
            tls_fragment,
            extra_roots,
            dialer: None,
            bearer_token: Arc::new(RwLock::new(Zeroizing::new(initial_token))),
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
        let token = self.current_token();
        validate_bearer_token(token.as_str()).map_err(|e| {
            UpstreamError::Transport(anyhow::anyhow!("invalid ProxyPass token: {e}"))
        })?;

        let tcp = tokio::time::timeout(
            DIAL_TIMEOUT,
            dial_tcp_transport(
                self.dialer.as_ref(),
                self.proxy_host.as_str(),
                self.proxy_port,
            ),
        )
        .await
        .map_err(|_| UpstreamError::Transport(anyhow::anyhow!("H1 TCP connect timed out")))?
        .with_context(|| format!("H1 TCP connect {}:{}", self.proxy_host, self.proxy_port))
        .map_err(UpstreamError::Transport)?;

        #[cfg(not(test))]
        let connector = build_tls_connector(&[b"http/1.1"]).map_err(UpstreamError::Transport)?;
        #[cfg(test)]
        let connector = build_tls_connector(
            &[b"http/1.1"],
            self.extra_roots.as_deref().map(Vec::as_slice),
        )
        .map_err(UpstreamError::Transport)?;
        let sni = server_name(&self.proxy_host).map_err(UpstreamError::Transport)?;
        let wrapped = MaybeFragmentedStream::new(tcp, self.tls_fragment);
        let mut tls = tokio::time::timeout(DIAL_TIMEOUT, connector.connect(sni, wrapped))
            .await
            .map_err(|_| UpstreamError::Transport(anyhow::anyhow!("H1 TLS handshake timed out")))?
            .with_context(|| format!("H1 TLS handshake {}", self.proxy_host))
            .map_err(UpstreamError::Transport)?;

        let req = Zeroizing::new(format!(
            "CONNECT {canonical} HTTP/1.1\r\nHost: {canonical}\r\nProxy-Authorization: Bearer {}\r\n\r\n",
            token.as_str()
        ));
        tokio::time::timeout(DIAL_TIMEOUT, async {
            tls.write_all(req.as_bytes()).await?;
            tls.flush().await?;
            Ok::<_, std::io::Error>(())
        })
        .await
        .map_err(|_| UpstreamError::Transport(anyhow::anyhow!("H1 CONNECT write timed out")))?
        .map_err(|e| UpstreamError::Transport(e.into()))?;

        let mut head = Vec::with_capacity(256);
        let mut b = [0u8; 1];
        tokio::time::timeout(DIAL_TIMEOUT, async {
            loop {
                let n = tls.read(&mut b).await?;
                if n == 0 {
                    anyhow::bail!("EOF during H1 CONNECT response");
                }
                head.push(b[0]);
                if head.len() >= 4 && &head[head.len() - 4..] == b"\r\n\r\n" {
                    break;
                }
                if head.len() > MAX_CONNECT_RESP_HDR {
                    anyhow::bail!("H1 CONNECT response headers too large");
                }
            }
            Ok::<_, anyhow::Error>(())
        })
        .await
        .map_err(|_| UpstreamError::Transport(anyhow::anyhow!("H1 CONNECT response timed out")))?
        .map_err(UpstreamError::Transport)?;

        let head_str = std::str::from_utf8(&head)
            .map_err(|e| UpstreamError::Transport(anyhow::anyhow!("non-UTF8 H1 response: {e}")))?;
        let status_line = head_str.lines().next().unwrap_or("");
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .ok_or_else(|| {
                UpstreamError::Transport(anyhow::anyhow!("malformed H1 CONNECT status line"))
            })?;

        match status {
            200..=299 => Ok(Box::new(tls)),
            401 | 407 => Err(UpstreamError::TokenRejected),
            code => Err(UpstreamError::TargetRefused {
                status: code,
                authority: canonical,
            }),
        }
    }
}
