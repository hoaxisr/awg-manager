//! `awgm-fetch request`: HTTPS-запрос с произвольным методом, заголовками и телом (MODULES.md §8).
//!
//! - stdin: одна строка JSON `{"method","url","headers"?,"body"?,"max"?,"timeoutSec"?,"redirects"?,"interface"?,"dns"?,
//!   "address"?,"socksPort"?}`.
//! - stdout: первой строкой `{"status":n,"headers":{…}}`, затем сырое тело ответа как есть.
//! - stderr: одна строка причины отказа без адреса, заголовков и тела.
//! - коды выхода: 0 — получен HTTP-ответ (любой статус), 2 — неверный запрос, 10 — сеть,
//!   14 — сертификат, 18 — отказал вход SOCKS, 1 — прочее (stdout закрыт).

use std::collections::btree_map::Entry;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::process::ExitCode;
use std::time::Duration;

use awgm_proto::fetch::{HttpResponseHead, exit};
use http_body_util::BodyExt;
use hyper::Method;
use hyper::header::{HeaderMap, HeaderName, HeaderValue, SET_COOKIE};
use tokio::time::{Instant, timeout_at};

mod open;
mod parse;
mod via;

pub(crate) use open::{NAME_UNKNOWN, handshake, host_header, map_net_err, open, send};
pub(crate) use parse::{extract_single_line, json_error, parse_request_line, validate_request};


/// Запас на JSON-экранирование тела 1 МиБ и заголовков в одной строке stdin.
pub(crate) const MAX_STDIN: u64 = 8 << 20;

#[derive(Debug, thiserror::Error)]
pub(crate) enum RequestError {
    #[error("{0}")]
    Usage(String),
    #[error("{0}")]
    Network(String),
    #[error("{0}")]
    Cert(String),
    #[error("{0}")]
    Socks(String),
    #[error("{0}")]
    Io(String),
}

impl RequestError {
    pub(crate) fn code(&self) -> u8 {
        match self {
            RequestError::Usage(_) => exit::USAGE,
            RequestError::Network(_) => exit::DOWNLOAD,
            RequestError::Cert(_) => exit::TLS,
            RequestError::Socks(_) => exit::SOCKS,
            RequestError::Io(_) => 1,
        }
    }
}

#[derive(Clone)]
pub(crate) struct ValidatedRequest {
    pub method: Method,
    pub uri: hyper::Uri,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub body: Vec<u8>,
    pub max: u64,
    pub timeout: Duration,
    pub redirects: u8,
    pub bound: Option<BoundNet>,
    pub via: via::Via,
}

impl std::fmt::Debug for ValidatedRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ValidatedRequest")
            .field("method", &self.method)
            .field("url", &"..")
            .field("headers_len", &self.headers.len())
            .field("body_len", &self.body.len())
            .field("max", &self.max)
            .field("timeout", &self.timeout)
            .field("redirects", &self.redirects)
            .field("has_bound", &self.bound.is_some())
            .field("has_address", &self.via.address.is_some())
            .field("socks", &self.via.socks)
            .finish()
    }
}

#[derive(Clone)]
pub(crate) struct BoundNet {
    pub interface: String,
    pub dns: Vec<SocketAddr>,
}

pub(crate) struct RunConfig {
    pub roots: rustls::RootCertStore,
    /// Переопределение списка DNS-серверов (с портом) и привязки интерфейса для офлайн-тестов.
    #[cfg(test)]
    pub test_dns_override: Option<(Option<String>, Vec<SocketAddr>)>,
    /// Переопределение таймаута в тестах, чтобы тесты не ждали 30 с.
    #[cfg(test)]
    pub test_timeout_override: Option<Duration>,
    /// Временный файл `file` — на носителе без места.
    #[cfg(test)]
    pub test_no_space: bool,
}

impl RunConfig {
    pub(crate) fn web() -> Self {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Self::new(roots)
    }

    pub(crate) fn new(roots: rustls::RootCertStore) -> Self {
        Self {
            roots,
            #[cfg(test)]
            test_dns_override: None,
            #[cfg(test)]
            test_timeout_override: None,
            #[cfg(test)]
            test_no_space: false,
        }
    }
}

/// Точка входа подкоманды `awgm-fetch request`.
pub(crate) fn cmd(args: &[String]) -> ExitCode {
    let mut input = Vec::new();
    if args.is_empty() && let Err(e) = std::io::stdin().lock().take(MAX_STDIN + 1).read_to_end(&mut input) {
        crate::complain(sanitize_line(&format!("stdin: {}", e.kind())));
        return ExitCode::from(exit::USAGE);
    }
    let mut out = std::io::stdout().lock();
    let mut err = std::io::stderr().lock();
    ExitCode::from(run_cmd(args, &input, &RunConfig::web(), &mut out, &mut err))
}

pub(crate) fn run_cmd(
    args: &[String],
    input: &[u8],
    cfg: &RunConfig,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let fail = |e: RequestError, err: &mut dyn Write| -> u8 {
        let _ = writeln!(err, "{}", sanitize_line(&e.to_string()));
        e.code()
    };
    if !args.is_empty() {
        return fail(RequestError::Usage("usage: awgm-fetch request".into()), err);
    }
    if input.len() as u64 > MAX_STDIN {
        return fail(RequestError::Usage("запрос больше предела".into()), err);
    }
    let req = match parse_request_line(input) {
        Ok(r) => r,
        Err(e) => return fail(e, err),
    };
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => return fail(RequestError::Io(format!("runtime: {}", e.kind())), err),
    };
    let res = rt.block_on(run(req, cfg, out));
    // Drop рантайма ждал бы getaddrinfo дольше срока запроса.
    rt.shutdown_background();
    match res {
        Ok(()) => exit::OK,
        Err(e) => fail(e, err),
    }
}

pub(crate) fn sanitize_line(s: &str) -> String {
    s.chars().map(|c| if c == '\r' || c == '\n' { ' ' } else { c }).collect()
}

/// Повторные заголовки — через `", "`; `Set-Cookie` — через `"\n"`: запятая бывает внутри значения.
fn collect_headers(headers: &HeaderMap) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in headers {
        let key = name.as_str().to_ascii_lowercase();
        let val = String::from_utf8_lossy(value.as_bytes()).into_owned();
        match out.entry(key) {
            Entry::Occupied(mut e) => {
                e.get_mut().push_str(if name == SET_COOKIE { "\n" } else { ", " });
                e.get_mut().push_str(&val);
            }
            Entry::Vacant(e) => {
                e.insert(val);
            }
        }
    }
    out
}

/// RFC 9110 §6.4.1 / RFC 9112 §6.3: ответы на HEAD и статусы 1xx, 204, 304 не имеют тела.
fn response_has_no_body(method: &Method, status: hyper::StatusCode) -> bool {
    method == Method::HEAD || status.is_informational() || matches!(status.as_u16(), 204 | 304)
}

pub(crate) async fn run(
    req: ValidatedRequest,
    cfg: &RunConfig,
    out: &mut dyn Write,
) -> Result<(), RequestError> {
    #[cfg(test)]
    let total_timeout = cfg.test_timeout_override.unwrap_or(req.timeout);
    #[cfg(not(test))]
    let total_timeout = req.timeout;

    let deadline = Instant::now() + total_timeout;
    let resp = open(&req, None, cfg, || deadline, &mut String::new()).await?;

    let no_body = response_has_no_body(&req.method, resp.status());
    // Для HEAD и статусов без тела (1xx, 204, 304) Content-Length (например, размер выбранного
    // представления в 304 по RFC 9110 §8.6/§15.4.5) не является размером тела ответа.
    if !no_body
        && let Some(cl) = resp
            .headers()
            .get(hyper::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
        && cl > req.max
    {
        return Err(RequestError::Network("ответ больше предела".into()));
    }

    let head = HttpResponseHead {
        status: resp.status().as_u16(),
        headers: collect_headers(resp.headers()),
    };
    let mut head_line = serde_json::to_vec(&head)
        .map_err(|_| RequestError::Io("кодирование заголовков ответа".into()))?;
    head_line.push(b'\n');
    out.write_all(&head_line)
        .and_then(|()| out.flush())
        .map_err(|e| RequestError::Io(format!("stdout: {}", e.kind())))?;

    if !no_body {
        let mut body = resp.into_body();
        let mut written = 0u64;
        loop {
            let Some(frame) = timeout_at(deadline, body.frame())
                .await
                .map_err(|_| RequestError::Network("таймаут".into()))?
            else {
                break;
            };
            let frame = frame.map_err(|_| RequestError::Network("обрыв тела ответа".into()))?;
            if let Ok(data) = frame.into_data() {
                let next = written.saturating_add(data.len() as u64);
                if next > req.max {
                    return Err(RequestError::Network("ответ больше предела".into()));
                }
                out.write_all(&data)
                    .map_err(|e| RequestError::Io(format!("stdout: {}", e.kind())))?;
                written = next;
            }
        }
        out.flush()
            .map_err(|e| RequestError::Io(format!("stdout: {}", e.kind())))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
