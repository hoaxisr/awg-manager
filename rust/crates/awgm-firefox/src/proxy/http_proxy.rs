use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use zeroize::Zeroizing;

use crate::http_client::{ParsedUrl, split_host_port};
use crate::proxy::{ConnGuard, ProxyAuth, relay_bidirectional};
use crate::upstream::{UpstreamController, UpstreamError, validate_connect_authority};

const HDR_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REQ_HEADER: usize = 32 * 1024;

pub async fn handle(
    mut stream: TcpStream,
    ctrl: Arc<UpstreamController>,
    auth: Option<Arc<ProxyAuth>>,
) -> Result<()> {
    let _guard = ConnGuard::new(Arc::clone(&ctrl));

    let mut raw = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    let header_end = tokio::time::timeout(HDR_TIMEOUT, async {
        loop {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                anyhow::bail!("EOF before HTTP proxy request completed");
            }
            raw.extend_from_slice(&tmp[..n]);
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                return Ok::<usize, anyhow::Error>(pos + 4);
            }
            if raw.len() > MAX_REQ_HEADER {
                anyhow::bail!("HTTP proxy request headers too large");
            }
        }
    })
    .await
    .context("HTTP proxy header timeout")??;

    let head_str = match std::str::from_utf8(&raw[..header_end - 4]) {
        Ok(s) => s,
        Err(_) => {
            send_bad_request(&mut stream).await;
            bail!("HTTP proxy headers not UTF-8");
        }
    };
    let mut lines = head_str.split("\r\n");
    let Some(req_line) = lines.next() else {
        send_bad_request(&mut stream).await;
        bail!("empty HTTP proxy request");
    };
    if req_line.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
        send_bad_request(&mut stream).await;
        bail!("control characters in HTTP request line");
    }
    let mut parts = req_line.split_whitespace();
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        send_bad_request(&mut stream).await;
        bail!("malformed HTTP proxy request line");
    };
    if !is_valid_http_token(method) || !matches!(version, "HTTP/1.1" | "HTTP/1.0") {
        send_bad_request(&mut stream).await;
        bail!("invalid HTTP method or version");
    }

    let mut proxy_auth_header: Option<&str> = None;
    let mut forwarded_headers: Vec<(&str, &str)> = Vec::new();
    for line in lines {
        if line.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
            send_bad_request(&mut stream).await;
            bail!("bare CR/LF/NUL in HTTP proxy header");
        }
        let Some((k, v)) = line.split_once(':') else {
            send_bad_request(&mut stream).await;
            bail!("malformed HTTP proxy header line");
        };
        if !is_valid_http_token(k) || v.bytes().any(|b| b < 0x20 && b != b'\t' || b == 0x7f) {
            send_bad_request(&mut stream).await;
            bail!("invalid HTTP proxy header name or value");
        }
        let v_trim = v.trim();
        if k.eq_ignore_ascii_case("proxy-authorization") {
            proxy_auth_header = Some(v_trim);
            continue;
        }
        if k.eq_ignore_ascii_case("proxy-connection") {
            continue;
        }
        forwarded_headers.push((k, v_trim));
    }

    if let Some(expected) = auth.as_deref()
        && !check_basic_auth(proxy_auth_header, expected)
    {
        let _ = stream
            .write_all(
                b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"awgm-firefox\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
        return Ok(());
    }

    if method.eq_ignore_ascii_case("CONNECT") {
        let (host, port) = match split_host_port(target, 443) {
            Ok(hp) => hp,
            Err(err) => {
                send_bad_request(&mut stream).await;
                bail!("malformed HTTP CONNECT target: {err}");
            }
        };
        let authority = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        let canonical = match validate_connect_authority(&authority) {
            Ok(c) => c,
            Err(err) => {
                send_bad_request(&mut stream).await;
                bail!("rejected malformed HTTP CONNECT authority: {err}");
            }
        };
        match ctrl.open_tunnel(&canonical).await {
            Ok(mut upstream) => {
                stream
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await?;
                if header_end < raw.len() {
                    upstream.write_all(&raw[header_end..]).await?;
                    upstream.flush().await?;
                    ctrl.add_tx_bytes((raw.len() - header_end) as u64);
                }
                relay_bidirectional(&mut stream, &mut upstream, &ctrl).await
            }
            Err(UpstreamError::InvalidAuthority(_)) => {
                let _ = stream
                    .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
                Ok(())
            }
            Err(UpstreamError::TargetRefused { status, .. }) => {
                let code = if status == 403 {
                    "403 Forbidden"
                } else {
                    "502 Bad Gateway"
                };
                let resp =
                    format!("HTTP/1.1 {code}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = stream.write_all(resp.as_bytes()).await;
                Ok(())
            }
            Err(err) => {
                let _ = stream
                    .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
                Err(err.into())
            }
        }
    } else if target.starts_with("http://") {
        let parsed = match ParsedUrl::parse(target) {
            Ok(u) => u,
            Err(err) => {
                send_bad_request(&mut stream).await;
                bail!("malformed HTTP proxy URL: {err}");
            }
        };
        let mut hop_headers: Vec<String> = Vec::new();
        for &(k, v) in &forwarded_headers {
            if k.eq_ignore_ascii_case("connection") {
                for tok in v.split(',') {
                    let t = tok.trim();
                    if !t.is_empty() {
                        hop_headers.push(t.to_ascii_lowercase());
                    }
                }
            }
        }
        let authority = if parsed.host.contains(':') {
            format!("[{}]:{}", parsed.host, parsed.port)
        } else {
            format!("{}:{}", parsed.host, parsed.port)
        };
        let canonical = match validate_connect_authority(&authority) {
            Ok(c) => c,
            Err(err) => {
                send_bad_request(&mut stream).await;
                bail!("rejected malformed HTTP target authority: {err}");
            }
        };
        match ctrl.open_tunnel(&canonical).await {
            Ok(mut upstream) => {
                let mut rebuilt = Vec::with_capacity(raw.len() + 32);
                rebuilt.extend_from_slice(
                    format!("{method} {} {version}\r\n", parsed.path_and_query).as_bytes(),
                );
                let mut has_host = false;
                for (k, v) in forwarded_headers {
                    let k_low = k.to_ascii_lowercase();
                    if k_low == "connection"
                        || k_low == "keep-alive"
                        || hop_headers.iter().any(|h| h == &k_low)
                    {
                        continue;
                    }
                    if k_low == "host" {
                        has_host = true;
                    }
                    rebuilt.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
                }
                if !has_host {
                    rebuilt.extend_from_slice(
                        format!("Host: {}\r\n", parsed.host_header()).as_bytes(),
                    );
                }
                rebuilt.extend_from_slice(b"Connection: close\r\n\r\n");
                if header_end < raw.len() {
                    rebuilt.extend_from_slice(&raw[header_end..]);
                }
                upstream.write_all(&rebuilt).await?;
                upstream.flush().await?;
                ctrl.add_tx_bytes(rebuilt.len() as u64);
                relay_bidirectional(&mut stream, &mut upstream, &ctrl).await
            }
            Err(err) => {
                let _ = stream
                    .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
                Err(err.into())
            }
        }
    } else {
        let _ = stream
            .write_all(
                b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
        bail!("unsupported HTTP proxy method/target");
    }
}

async fn send_bad_request(stream: &mut TcpStream) {
    let _ = stream
        .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .await;
}

fn is_valid_http_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn check_basic_auth(header: Option<&str>, expected: &ProxyAuth) -> bool {
    let Some(hdr) = header else {
        return false;
    };
    let Some((scheme, rest)) = hdr.trim().split_once(' ') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("basic") {
        return false;
    }
    let Ok(decoded) = B64_STD.decode(rest.trim()) else {
        return false;
    };
    let decoded = Zeroizing::new(decoded);
    let Ok(text) = std::str::from_utf8(decoded.as_ref()) else {
        return false;
    };
    let Some((user, pass)) = text.split_once(':') else {
        return false;
    };
    expected.verify(user, pass)
}
