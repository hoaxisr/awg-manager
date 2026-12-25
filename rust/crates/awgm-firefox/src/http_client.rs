//! Минимальный HTTPS-клиент для обращений к Guardian, FxA OAuth и Remote Settings.
//!
//! В production допускается строго `https://` на порт `443` и только к фиксированному
//! списку доверенных хостов Mozilla с полной проверкой сертификатов через `webpki-roots`.
//! Loopback `http://` компилируется исключительно под `#[cfg(test)]` для локальных тестов.

use std::collections::HashMap;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use flate2::read::GzDecoder;
#[cfg(test)]
use rustls::pki_types::CertificateDer;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::tls::{MaybeFragmentedStream, build_tls_connector, server_name};
use crate::upstream::{TcpDialer, dial_tcp_transport};

pub const FIREFOX_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:136.0) Gecko/20100101 Firefox/136.0";

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_RESPONSE_BODY: usize = 8 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: HashMap<String, Vec<String>>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        let key = name.to_ascii_lowercase();
        self.headers
            .get(&key)
            .and_then(|vals| vals.first())
            .map(String::as_str)
    }

    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }
}

#[derive(Debug, Clone)]
pub struct ParsedUrl {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path_and_query: String,
}

pub const TRUSTED_MOZILLA_API_HOSTS: &[&str] = &[
    "api.accounts.firefox.com",
    "oauth.accounts.firefox.com",
    "vpn.mozilla.org",
    "firefox.settings.services.mozilla.com",
];

pub fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "::1") || host.eq_ignore_ascii_case("localhost")
}

pub fn is_trusted_mozilla_api_host(host: &str) -> bool {
    TRUSTED_MOZILLA_API_HOSTS
        .iter()
        .any(|allowed| host.eq_ignore_ascii_case(allowed))
}

impl ParsedUrl {
    pub fn parse(raw: &str) -> Result<Self> {
        if raw.bytes().any(|b| b.is_ascii_control()) {
            bail!("URL contains forbidden control characters");
        }
        let no_frag = raw.split('#').next().unwrap_or(raw);
        let (scheme, rest) = no_frag
            .split_once("://")
            .ok_or_else(|| anyhow::anyhow!("URL missing scheme"))?;
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "https" && scheme != "http" {
            bail!("unsupported URL scheme '{scheme}'");
        }
        let default_port = if scheme == "https" { 443 } else { 80 };
        let (authority, path_and_query) = match rest.find(['/', '?']) {
            Some(idx) if rest.as_bytes()[idx] == b'/' => (&rest[..idx], rest[idx..].to_string()),
            Some(idx) => (&rest[..idx], format!("/{}", &rest[idx..])),
            None => (rest, "/".to_string()),
        };
        if authority.bytes().any(|b| matches!(b, b'@' | b'\\')) {
            bail!("URL authority contains forbidden characters");
        }
        if path_and_query.bytes().any(|b| b.is_ascii_whitespace()) {
            bail!("URL path or query contains whitespace");
        }
        let (host, port) = split_host_port(authority, default_port)?;
        if host.is_empty()
            || host
                .bytes()
                .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        {
            bail!("invalid host in URL");
        }
        Ok(Self {
            scheme,
            host,
            port,
            path_and_query,
        })
    }

    pub fn is_production_trusted_api_endpoint(&self) -> bool {
        self.scheme == "https" && self.port == 443 && is_trusted_mozilla_api_host(&self.host)
    }

    pub fn is_allowed_api_endpoint(&self) -> bool {
        #[cfg(not(test))]
        {
            self.is_production_trusted_api_endpoint()
        }
        #[cfg(test)]
        {
            self.is_production_trusted_api_endpoint() || is_loopback_host(&self.host)
        }
    }

    pub fn host_header(&self) -> String {
        let default_port = if self.scheme == "https" { 443 } else { 80 };
        if self.port == default_port {
            format_host(&self.host)
        } else {
            format!("{}:{}", format_host(&self.host), self.port)
        }
    }
}

fn format_host(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

pub fn split_host_port(authority: &str, default_port: u16) -> Result<(String, u16)> {
    if authority.is_empty() {
        bail!("empty authority");
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest
            .split_once(']')
            .ok_or_else(|| anyhow::anyhow!("invalid IPv6 authority"))?;
        if host.parse::<std::net::Ipv6Addr>().is_err() {
            bail!("invalid IPv6 literal in authority");
        }
        if after.is_empty() {
            return Ok((host.to_string(), default_port));
        }
        let port_str = after
            .strip_prefix(':')
            .ok_or_else(|| anyhow::anyhow!("invalid port separator"))?;
        let port = port_str
            .parse::<u16>()
            .with_context(|| format!("invalid port '{port_str}'"))?;
        if port == 0 {
            bail!("port must be 1..=65535");
        }
        return Ok((host.to_string(), port));
    }
    if authority.contains('[') || authority.contains(']') {
        bail!("unexpected bracket in authority");
    }
    if let Some((host, port_str)) = authority.rsplit_once(':') {
        if host.contains(':') {
            bail!("unbracketed IPv6 or extra colon in authority");
        }
        let port = port_str
            .parse::<u16>()
            .with_context(|| format!("invalid port '{port_str}'"))?;
        if port == 0 {
            bail!("port must be 1..=65535");
        }
        return Ok((host.to_string(), port));
    }
    Ok((authority.to_string(), default_port))
}

#[derive(Clone)]
pub struct HttpClient {
    timeout: Duration,
    tls_fragment: bool,
    #[cfg(test)]
    extra_roots: Option<Arc<Vec<CertificateDer<'static>>>>,
    dialer: Option<Arc<dyn TcpDialer>>,
}

impl HttpClient {
    pub fn new(tls_fragment: bool) -> Self {
        Self {
            timeout: DEFAULT_TIMEOUT,
            tls_fragment,
            #[cfg(test)]
            extra_roots: None,
            dialer: None,
        }
    }

    pub fn with_dialer(mut self, dialer: Option<Arc<dyn TcpDialer>>) -> Self {
        self.dialer = dialer;
        self
    }

    pub async fn request(
        &self,
        method: &str,
        raw_url: &str,
        extra_headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<HttpResponse> {
        let url = ParsedUrl::parse(raw_url)?;
        tokio::time::timeout(
            self.timeout,
            self.request_inner(method, &url, extra_headers, body),
        )
        .await
        .with_context(|| format!("{method} {} timed out", url.host))?
    }

    async fn request_inner(
        &self,
        method: &str,
        url: &ParsedUrl,
        extra_headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<HttpResponse> {
        if !url.is_allowed_api_endpoint() {
            bail!("refusing untrusted API endpoint '{}'", url.host);
        }

        let tcp = dial_tcp_transport(self.dialer.as_ref(), url.host.as_str(), url.port)
            .await
            .with_context(|| format!("connect {}:{}", url.host, url.port))?;

        if url.scheme == "https" {
            #[cfg(not(test))]
            let connector = build_tls_connector(&[b"http/1.1"])?;
            #[cfg(test)]
            let connector = build_tls_connector(
                &[b"http/1.1"],
                self.extra_roots.as_deref().map(Vec::as_slice),
            )?;
            let sni = server_name(&url.host)?;
            let wrapped = MaybeFragmentedStream::new(tcp, self.tls_fragment);
            let mut tls = connector
                .connect(sni, wrapped)
                .await
                .with_context(|| format!("TLS handshake with {}", url.host))?;
            self.send_and_read(&mut tls, method, url, extra_headers, body)
                .await
        } else {
            #[cfg(test)]
            {
                let mut stream = tcp;
                self.send_and_read(&mut stream, method, url, extra_headers, body)
                    .await
            }
            #[cfg(not(test))]
            {
                let _ = tcp;
                bail!("plaintext HTTP is disabled in production");
            }
        }
    }

    async fn send_and_read<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: &mut S,
        method: &str,
        url: &ParsedUrl,
        extra_headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<HttpResponse> {
        let mut req_buf = Vec::with_capacity(512 + body.map_or(0, |b| b.len()));
        req_buf
            .extend_from_slice(format!("{method} {} HTTP/1.1\r\n", url.path_and_query).as_bytes());
        req_buf.extend_from_slice(format!("Host: {}\r\n", url.host_header()).as_bytes());
        req_buf.extend_from_slice(b"Connection: close\r\n");

        let mut has_ua = false;
        let mut has_accept = false;
        let mut has_accept_encoding = false;
        for (k, v) in extra_headers {
            if k.bytes().any(|b| b == b'\r' || b == b'\n' || b == b':')
                || v.bytes().any(|b| b == b'\r' || b == b'\n')
            {
                bail!("HTTP header contains forbidden control characters");
            }
            if k.eq_ignore_ascii_case("user-agent") {
                has_ua = true;
            } else if k.eq_ignore_ascii_case("accept") {
                has_accept = true;
            } else if k.eq_ignore_ascii_case("accept-encoding") {
                has_accept_encoding = true;
            }
            req_buf.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
        }
        if !has_ua {
            req_buf.extend_from_slice(format!("User-Agent: {FIREFOX_USER_AGENT}\r\n").as_bytes());
        }
        if !has_accept {
            req_buf.extend_from_slice(b"Accept: application/json\r\n");
        }
        if !has_accept_encoding {
            req_buf.extend_from_slice(b"Accept-Encoding: gzip\r\n");
        }
        if let Some(payload) = body {
            req_buf.extend_from_slice(format!("Content-Length: {}\r\n", payload.len()).as_bytes());
        }
        req_buf.extend_from_slice(b"\r\n");
        if let Some(payload) = body {
            req_buf.extend_from_slice(payload);
        }

        let write_res = async {
            stream.write_all(&req_buf).await?;
            stream.flush().await
        }
        .await;
        req_buf.fill(0);
        write_res?;

        read_http_response(stream, method.eq_ignore_ascii_case("HEAD")).await
    }
}

async fn read_http_response<S: AsyncRead + Unpin>(
    stream: &mut S,
    is_head: bool,
) -> Result<HttpResponse> {
    let mut raw = Vec::with_capacity(4096);
    let mut buf = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            bail!("unexpected EOF before HTTP response headers completed");
        }
        raw.extend_from_slice(&buf[..n]);
        if let Some(pos) = find_subsequence(&raw, b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if raw.len() > MAX_HEADER_BYTES {
            bail!("HTTP response headers exceeded {} bytes", MAX_HEADER_BYTES);
        }
    }

    let head_str = std::str::from_utf8(&raw[..header_end - 4])
        .context("HTTP response headers are not valid UTF-8")?;
    let mut lines = head_str.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing HTTP status line"))?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("malformed HTTP status line"))?
        .parse::<u16>()
        .context("invalid HTTP status code")?;

    let mut headers: HashMap<String, Vec<String>> = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers
                .entry(k.trim().to_ascii_lowercase())
                .or_default()
                .push(v.trim().to_string());
        }
    }

    if is_head || status == 204 || status == 304 || (100..200).contains(&status) {
        return Ok(HttpResponse {
            status,
            headers,
            body: Vec::new(),
        });
    }

    let leftover = raw[header_end..].to_vec();
    let is_chunked = headers
        .get("transfer-encoding")
        .map(|vals| {
            vals.iter()
                .any(|v| v.to_ascii_lowercase().contains("chunked"))
        })
        .unwrap_or(false);

    let body_raw = if is_chunked {
        read_chunked_body(stream, leftover).await?
    } else if let Some(cl_str) = headers.get("content-length").and_then(|v| v.first()) {
        let cl = cl_str
            .parse::<usize>()
            .with_context(|| format!("invalid Content-Length '{cl_str}'"))?;
        if cl > MAX_RESPONSE_BODY {
            bail!("HTTP response Content-Length {cl} exceeds limit");
        }
        let mut out = leftover;
        if out.len() > cl {
            out.truncate(cl);
        } else {
            out.reserve(cl - out.len());
            while out.len() < cl {
                let to_read = (cl - out.len()).min(buf.len());
                let n = stream.read(&mut buf[..to_read]).await?;
                if n == 0 {
                    bail!("unexpected EOF reading HTTP body ({}/{})", out.len(), cl);
                }
                out.extend_from_slice(&buf[..n]);
            }
        }
        out
    } else {
        let mut out = leftover;
        loop {
            let n = stream.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            if out.len() + n > MAX_RESPONSE_BODY {
                bail!("HTTP response body exceeds limit");
            }
            out.extend_from_slice(&buf[..n]);
        }
        out
    };

    let is_gzip = headers
        .get("content-encoding")
        .and_then(|v| v.first())
        .map(|v| v.eq_ignore_ascii_case("gzip"))
        .unwrap_or(false);

    let body = if is_gzip && !body_raw.is_empty() {
        let mut decoder = GzDecoder::new(body_raw.as_slice());
        let mut decoded = Vec::new();
        let mut tmp = [0u8; 8192];
        loop {
            let n = decoder.read(&mut tmp).context("gzip decode response")?;
            if n == 0 {
                break;
            }
            if decoded.len() + n > MAX_RESPONSE_BODY {
                bail!("decompressed HTTP response exceeds limit");
            }
            decoded.extend_from_slice(&tmp[..n]);
        }
        decoded
    } else {
        body_raw
    };

    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

async fn read_chunked_body<S: AsyncRead + Unpin>(
    stream: &mut S,
    mut buf: Vec<u8>,
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut tmp = [0u8; 4096];

    loop {
        let line_end = loop {
            if let Some(rel) = find_subsequence(&buf[pos..], b"\r\n") {
                break pos + rel;
            }
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                bail!("unexpected EOF in chunked header");
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.len() - pos > 4096 {
                bail!("chunk size line too long");
            }
        };

        let size_line =
            std::str::from_utf8(&buf[pos..line_end]).context("invalid UTF-8 in chunk size line")?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let chunk_size = usize::from_str_radix(size_hex, 16)
            .with_context(|| format!("invalid chunk size '{size_hex}'"))?;
        pos = line_end + 2;

        if chunk_size == 0 {
            break;
        }
        if chunk_size > MAX_RESPONSE_BODY.saturating_sub(out.len()) {
            bail!("chunked HTTP body exceeds limit");
        }

        let needed = chunk_size
            .checked_add(2)
            .ok_or_else(|| anyhow::anyhow!("chunk size overflow"))?;
        while buf.len() - pos < needed {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                bail!("unexpected EOF inside HTTP chunk");
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        out.extend_from_slice(&buf[pos..pos + chunk_size]);
        if &buf[pos + chunk_size..pos + needed] != b"\r\n" {
            bail!("missing CRLF after HTTP chunk");
        }
        pos += needed;

        if pos > 16384 {
            buf.drain(..pos);
            pos = 0;
        }
    }

    Ok(out)
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn parses_urls_and_ipv6() {
        let u = ParsedUrl::parse("https://api.accounts.firefox.com/v1/account/login?keys=false")
            .unwrap();
        assert_eq!(u.scheme, "https");
        assert_eq!(u.host, "api.accounts.firefox.com");
        assert_eq!(u.port, 443);
        assert_eq!(u.path_and_query, "/v1/account/login?keys=false");
        assert_eq!(u.host_header(), "api.accounts.firefox.com");

        let u2 = ParsedUrl::parse("http://[::1]:8443/test").unwrap();
        assert_eq!(u2.host, "::1");
        assert_eq!(u2.port, 8443);
        assert_eq!(u2.host_header(), "[::1]:8443");
    }

    #[tokio::test]
    async fn reads_chunked_response_from_loopback() {
        let ln = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = ln.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = ln.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = s.read(&mut req).await;
            let resp = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Transfer-Encoding: chunked\r\n",
                "\r\n",
                "5\r\nhello\r\n",
                "6\r\n world\r\n",
                "0\r\n\r\n"
            );
            s.write_all(resp.as_bytes()).await.unwrap();
        });

        let client = HttpClient::new(false);
        let url = format!("http://{addr}/ping");
        let resp = client.request("GET", &url, &[], None).await.unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body_text(), "hello world");
    }

    #[tokio::test]
    async fn blocks_untrusted_and_plaintext_hosts() {
        let client = HttpClient::new(false);
        for raw in [
            "http://example.com/secret",
            "https://evil.example/v1/token",
            "https://vpn.mozilla.org:8443/api/v1/fpn/token",
        ] {
            let err = client.request("GET", raw, &[], None).await.unwrap_err();
            assert!(err.to_string().contains("untrusted"), "raw={raw} err={err}");
        }
        assert!(
            ParsedUrl::parse("https://vpn.mozilla.org/api/v1/fpn/token")
                .unwrap()
                .is_production_trusted_api_endpoint()
        );
        assert!(
            !ParsedUrl::parse("http://127.0.0.1:8080/api/v1/fpn/token")
                .unwrap()
                .is_production_trusted_api_endpoint()
        );
        assert!(
            !ParsedUrl::parse("https://evil.example/api/v1/fpn/token")
                .unwrap()
                .is_production_trusted_api_endpoint()
        );
    }
}
