//! `awgm-fetch request`: HTTPS-запрос с произвольным методом, заголовками и телом (MODULES.md §8).
//!
//! - stdin: одна строка JSON `{"method","url","headers"?,"body"?,"max"?,"timeoutSec"?,"redirects"?,"interface"?,"dns"?}`.
//! - stdout: первой строкой `{"status":n,"headers":{…}}`, затем сырое тело ответа как есть.
//! - stderr: одна строка причины отказа без адреса, заголовков и тела.
//! - коды выхода: 0 — получен HTTP-ответ (любой статус), 2 — неверный запрос, 10 — сеть,
//!   14 — сертификат, 1 — прочее (stdout закрыт).

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use awgm_net::NetError;
use awgm_proto::fetch::{
    DEFAULT_MAX_RESPONSE, DEFAULT_TIMEOUT_SEC, HttpRequest, HttpResponseHead, MAX_REDIRECTS,
    MAX_REQUEST_BODY, MAX_RESPONSE_LIMIT, MAX_TIMEOUT_SEC, exit,
};
use http_body_util::{BodyExt, Full};
use hyper::Method;
use hyper::body::Bytes;
use hyper::header::{HeaderMap, HeaderName, HeaderValue, HOST, LOCATION, RANGE, SET_COOKIE, USER_AGENT};
use hyper_util::rt::TokioIo;
use tokio::time::{Instant, timeout_at};

use crate::fetch::{self, FetchError, port_ok};

/// Запас на JSON-экранирование тела 1 МиБ и заголовков в одной строке stdin.
pub(crate) const MAX_STDIN: u64 = 8 << 20;
const MAX_HEADERS: usize = 128;
const MAX_HEADER_BYTES: usize = 64 << 10;
const MAX_METHOD_LEN: usize = 16;
const MAX_DNS_SERVERS: usize = 16;

#[derive(Debug, thiserror::Error)]
pub(crate) enum RequestError {
    #[error("{0}")]
    Usage(String),
    #[error("{0}")]
    Network(String),
    #[error("{0}")]
    Cert(String),
    #[error("{0}")]
    Io(String),
}

impl RequestError {
    pub(crate) fn code(&self) -> u8 {
        match self {
            RequestError::Usage(_) => exit::USAGE,
            RequestError::Network(_) => exit::DOWNLOAD,
            RequestError::Cert(_) => exit::TLS,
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

/// Разбирает одну строку JSON с stdin и проверяет все поля и пределы контракта §8.
pub(crate) fn parse_request_line(input: &[u8]) -> Result<ValidatedRequest, RequestError> {
    let line = extract_single_line(input)?;
    let raw: HttpRequest = serde_json::from_slice(line).map_err(|e| json_error(&e))?;
    validate_request(raw)
}

/// Текст ошибки serde может содержать значения полей; печатаем только место разбора.
pub(crate) fn json_error(e: &serde_json::Error) -> RequestError {
    RequestError::Usage(format!("запрос не разобран: строка {}, столбец {}", e.line(), e.column()))
}

pub(crate) fn extract_single_line(input: &[u8]) -> Result<&[u8], RequestError> {
    let line = match input.iter().position(|&b| b == b'\n') {
        Some(pos) => {
            if pos + 1 != input.len() {
                return Err(RequestError::Usage("ожидается одна строка JSON".into()));
            }
            &input[..pos]
        }
        None => input,
    };
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.is_empty() || line.contains(&b'\r') || line.contains(&b'\n') {
        return Err(RequestError::Usage("ожидается одна строка JSON".into()));
    }
    Ok(line)
}

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
        )
}

fn is_reserved_header(lower: &str) -> bool {
    matches!(
        lower,
        "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "upgrade"
            | "trailer"
            | "te"
            | "keep-alive"
            | "expect"
    ) || lower.starts_with("proxy-")
}

fn bare_host(host: &str) -> &str {
    host.trim_start_matches('[').trim_end_matches(']')
}

fn parse_https_uri(url: &str) -> Result<hyper::Uri, FetchError> {
    if url.is_empty() || url.bytes().any(|b| b <= b' ' || b == 0x7f || b == b'#') {
        return Err(FetchError::InvalidUrl);
    }
    let uri: hyper::Uri = url.parse().map_err(|_| FetchError::InvalidUrl)?;
    match uri.scheme_str() {
        Some("https") => {}
        Some(_) => return Err(FetchError::Scheme),
        None => return Err(FetchError::InvalidUrl),
    }
    if valid_authority(&uri) { Ok(uri) } else { Err(FetchError::InvalidUrl) }
}

/// Узел без учётных данных, порт годен (`port_ok`), имя годно для сертификата.
fn valid_authority(uri: &hyper::Uri) -> bool {
    uri.authority().is_some_and(|a| port_ok(a) && rustls::pki_types::ServerName::try_from(bare_host(a.host())).is_ok())
}

pub(crate) fn validate_request(raw: HttpRequest) -> Result<ValidatedRequest, RequestError> {
    if raw.method.is_empty()
        || raw.method.len() > MAX_METHOD_LEN
        || !raw.method.bytes().all(is_token_byte)
        || raw.method.eq_ignore_ascii_case("CONNECT")
    {
        return Err(RequestError::Usage("неверный метод".into()));
    }
    let method = Method::from_bytes(raw.method.as_bytes())
        .map_err(|_| RequestError::Usage("неверный метод".into()))?;

    let uri = parse_https_uri(&raw.url).map_err(|e| match e {
        FetchError::Scheme => RequestError::Usage("разрешён только https://".into()),
        _ => RequestError::Usage("неверный url".into()),
    })?;

    if raw.body.len() as u64 > MAX_REQUEST_BODY {
        return Err(RequestError::Usage("тело запроса больше предела".into()));
    }

    let max = match raw.max {
        None => DEFAULT_MAX_RESPONSE,
        Some(n) if (1..=MAX_RESPONSE_LIMIT).contains(&n) => n,
        Some(_) => return Err(RequestError::Usage("неверный предел ответа max".into())),
    };

    let timeout_sec = match raw.timeout_sec {
        None => DEFAULT_TIMEOUT_SEC,
        Some(n) if (1..=MAX_TIMEOUT_SEC).contains(&n) => n,
        Some(_) => return Err(RequestError::Usage("неверный timeoutSec".into())),
    };

    let redirects = match raw.redirects {
        None => 0,
        Some(0) => 0,
        Some(n) if n <= MAX_REDIRECTS => {
            if method != Method::GET && method != Method::HEAD {
                return Err(RequestError::Usage("перенаправления разрешены только для GET и HEAD".into()));
            }
            n
        }
        Some(_) => return Err(RequestError::Usage("неверное число перенаправлений".into())),
    };

    let bound = match (raw.interface, raw.dns) {
        (None, None) => None,
        (Some(_), None) | (None, Some(_)) => {
            return Err(RequestError::Usage("interface и dns задаются вместе".into()));
        }
        (Some(interface), Some(dns_raw)) => {
            awgm_net::validate_interface(&interface)
                .map_err(|_| RequestError::Usage("неверное имя интерфейса".into()))?;
            if dns_raw.is_empty() || dns_raw.len() > MAX_DNS_SERVERS {
                return Err(RequestError::Usage("неверный список dns".into()));
            }
            let mut servers = Vec::with_capacity(dns_raw.len());
            for entry in dns_raw {
                let ip: IpAddr = entry
                    .parse()
                    .map_err(|_| RequestError::Usage("неверный адрес dns".into()))?;
                if ip.is_unspecified() || ip.is_multicast() {
                    return Err(RequestError::Usage("неверный адрес dns".into()));
                }
                servers.push(SocketAddr::new(ip, 53));
            }
            Some(BoundNet { interface, dns: servers })
        }
    };

    if raw.headers.len() > MAX_HEADERS {
        return Err(RequestError::Usage("слишком много заголовков".into()));
    }
    let mut seen = HashSet::with_capacity(raw.headers.len());
    let mut total_bytes = 0usize;
    let mut headers = Vec::with_capacity(raw.headers.len());
    for (name, value) in raw.headers {
        if name.is_empty() || !name.bytes().all(is_token_byte) {
            return Err(RequestError::Usage("неверное имя заголовка".into()));
        }
        let lower = name.to_ascii_lowercase();
        if is_reserved_header(&lower) {
            return Err(RequestError::Usage("заголовок не разрешён".into()));
        }
        if !seen.insert(lower) {
            return Err(RequestError::Usage("повторяющийся заголовок".into()));
        }
        if value.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f) {
            return Err(RequestError::Usage("неверное значение заголовка".into()));
        }
        let hname = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| RequestError::Usage("неверное имя заголовка".into()))?;
        let hval = HeaderValue::from_str(&value)
            .map_err(|_| RequestError::Usage("неверное значение заголовка".into()))?;
        total_bytes = total_bytes.saturating_add(name.len() + value.len() + 4);
        if total_bytes > MAX_HEADER_BYTES {
            return Err(RequestError::Usage("заголовки больше предела".into()));
        }
        headers.push((hname, hval));
    }

    Ok(ValidatedRequest {
        method,
        uri,
        headers,
        body: raw.body.into_bytes(),
        max,
        timeout: Duration::from_secs(timeout_sec),
        redirects,
        bound,
    })
}

fn origin_key(uri: &hyper::Uri) -> (String, u16) {
    let host = bare_host(uri.host().unwrap_or_default()).to_ascii_lowercase();
    let port = uri.port_u16().unwrap_or(443);
    (host, port)
}

fn resolve_redirect(base: &hyper::Uri, loc: &str) -> Result<hyper::Uri, RequestError> {
    if loc.is_empty() || loc.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return Err(RequestError::Network("неверный адрес перенаправления".into()));
    }
    let next = fetch::resolve(base, loc).map_err(|e| match e {
        FetchError::Scheme => RequestError::Network("перенаправление не на https".into()),
        _ => RequestError::Network("неверный адрес перенаправления".into()),
    })?;
    if !valid_authority(&next) {
        return Err(RequestError::Network("неверный адрес перенаправления".into()));
    }
    Ok(next)
}

pub(crate) fn classify_tls_error(err: std::io::Error) -> RequestError {
    if let Some(rustls_err) = err.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()) {
        match rustls_err {
            rustls::Error::InvalidCertificate(cert_err) => {
                return RequestError::Cert(safe_cert_reason(cert_err).into());
            }
            rustls::Error::NoCertificatesPresented => {
                return RequestError::Cert("сертификат не предъявлен".into());
            }
            _ => {}
        }
    }
    RequestError::Network("сбой tls-соединения".into())
}

fn safe_cert_reason(err: &rustls::CertificateError) -> &'static str {
    use rustls::CertificateError;
    match err {
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => "сертификат истёк",
        CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => "сертификат ещё не действует",
        CertificateError::UnknownIssuer => "неизвестный издатель сертификата",
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
            "сертификат не подходит к узлу"
        }
        CertificateError::Revoked => "сертификат отозван",
        _ => "сертификат не прошёл проверку",
    }
}

fn map_net_err(e: NetError) -> RequestError {
    RequestError::Network(e.to_string())
}

async fn connect_tls(
    host_bare: &str,
    port: u16,
    cfg: &RunConfig,
    bound: Option<&BoundNet>,
    deadline: Instant,
) -> Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>, RequestError> {
    let tls_cfg = fetch::build_tls_config(&cfg.roots)
        .map_err(|_| RequestError::Network("ошибка конфигурации tls".into()))?;
    let server_name = rustls::pki_types::ServerName::try_from(host_bare.to_owned())
        .map_err(|_| RequestError::Network("неверное имя узла".into()))?;

    #[cfg(test)]
    let test_override = cfg.test_dns_override.as_ref();
    #[cfg(not(test))]
    let test_override: Option<&(Option<String>, Vec<SocketAddr>)> = None;

    let tcp = if let Some((iface_opt, servers)) = test_override {
        let addrs = awgm_net::resolve_via_dns(host_bare, port, iface_opt.as_deref(), servers, deadline)
            .await
            .map_err(map_net_err)?;
        awgm_net::connect_tcp_addrs(&addrs, iface_opt.as_deref(), deadline)
            .await
            .map_err(map_net_err)?
    } else if let Some(b) = bound {
        let addrs = awgm_net::resolve_via_dns(host_bare, port, Some(&b.interface), &b.dns, deadline)
            .await
            .map_err(map_net_err)?;
        awgm_net::connect_tcp_addrs(&addrs, Some(&b.interface), deadline)
            .await
            .map_err(map_net_err)?
    } else {
        timeout_at(deadline, tokio::net::TcpStream::connect((host_bare, port)))
            .await
            .map_err(|_| RequestError::Network("таймаут".into()))?
            .map_err(|e| RequestError::Network(format!("сеть: {}", e.kind())))?
    };

    timeout_at(deadline, tokio_rustls::TlsConnector::from(Arc::new(tls_cfg)).connect(server_name, tcp))
        .await
        .map_err(|_| RequestError::Network("таймаут".into()))?
        .map_err(classify_tls_error)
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

/// Запрос с перенаправлениями до заголовков ответа. `range` — с какого байта продолжать: наш, а не
/// вызвавшего, поэтому идёт и на другой узел. `deadline` — срок узла, спрашивается на каждом. В
/// `host` — узел, с которым говорили последним.
pub(crate) async fn open(
    req: &ValidatedRequest,
    range: Option<u64>,
    cfg: &RunConfig,
    deadline: impl Fn() -> Instant,
    host: &mut String,
) -> Result<hyper::Response<hyper::body::Incoming>, RequestError> {
    let orig_origin = origin_key(&req.uri);
    let mut uri = req.uri.clone();
    let mut hops = 0u8;
    let mut strip_headers = false;

    loop {
        let deadline = deadline();
        let host_raw = uri.host().ok_or_else(|| RequestError::Network("неверный адрес".into()))?;
        host.clear();
        host.push_str(host_raw);
        let host_bare = bare_host(host_raw);
        let port = uri.port_u16().unwrap_or(443);
        let path = uri.path_and_query().map_or("/", |p| p.as_str());
        let host_hdr = if port == 443 { host_raw.to_owned() } else { format!("{host_raw}:{port}") };

        let tls = connect_tls(host_bare, port, cfg, req.bound.as_ref(), deadline).await?;
        let (mut sender, conn) = timeout_at(deadline, hyper::client::conn::http1::handshake(TokioIo::new(tls)))
            .await
            .map_err(|_| RequestError::Network("таймаут".into()))?
            .map_err(|_| RequestError::Network("сбой http-соединения".into()))?;
        tokio::spawn(conn);

        let mut builder = hyper::Request::builder()
            .method(req.method.clone())
            .uri(path)
            .header(HOST, host_hdr);
        let mut has_user_agent = false;
        if !strip_headers {
            for (name, value) in &req.headers {
                if name == USER_AGENT {
                    has_user_agent = true;
                }
                builder = builder.header(name.clone(), value.clone());
            }
        }
        if !has_user_agent {
            builder = builder.header(USER_AGENT, "awgm-fetch");
        }
        if let Some(from) = range {
            builder = builder.header(RANGE, format!("bytes={from}-"));
        }
        let body_bytes = if hops == 0 { req.body.clone() } else { Vec::new() };
        let http_req = builder
            .body(Full::new(Bytes::from(body_bytes)))
            .map_err(|_| RequestError::Usage("неверный http-запрос".into()))?;

        let resp = timeout_at(deadline, sender.send_request(http_req))
            .await
            .map_err(|_| RequestError::Network("таймаут".into()))?
            .map_err(|_| RequestError::Network("сбой http-запроса".into()))?;

        let code = resp.status().as_u16();
        let is_redir = matches!(code, 301 | 302 | 303 | 307 | 308);
        if req.redirects > 0 && is_redir && let Some(loc_val) = resp.headers().get(LOCATION) {
            if hops == req.redirects {
                return Err(RequestError::Network("слишком много перенаправлений".into()));
            }
            let loc = loc_val
                .to_str()
                .map_err(|_| RequestError::Network("неверный адрес перенаправления".into()))?;
            let next_uri = resolve_redirect(&uri, loc)?;
            if origin_key(&next_uri) != orig_origin {
                strip_headers = true;
            }
            uri = next_uri;
            hops += 1;
            continue;
        }
        return Ok(resp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::tests::{Act, Validity, ok, pki, serve_once, serve_seq};
    use awgm_net::build_dns_reply;
    use rcgen::{CertificateParams, KeyPair};
    use std::net::Ipv4Addr;
    use tokio::net::UdpSocket;

    fn split_stdout(raw: &[u8]) -> (HttpResponseHead, &[u8]) {
        let nl = raw.iter().position(|&b| b == b'\n').expect("newline after head");
        let head: HttpResponseHead = serde_json::from_slice(&raw[..nl]).expect("valid head JSON");
        (head, &raw[nl + 1..])
    }

    fn pki_for(host: &str) -> crate::fetch::tests::Pki {
        let ca_key = KeyPair::generate().unwrap();
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca = ca_params.self_signed(&ca_key).unwrap();
        let leaf_key = KeyPair::generate().unwrap();
        let leaf_params = CertificateParams::new(vec![host.into()]).unwrap();
        let leaf = leaf_params.signed_by(&leaf_key, &ca, &ca_key).unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(ca.der().clone()).unwrap();
        let server = rustls::ServerConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf.der().clone()],
                rustls::pki_types::PrivateKeyDer::Pkcs8(leaf_key.serialize_der().into()),
            )
            .unwrap();
        crate::fetch::tests::Pki { roots, server }
    }

    #[test]
    fn parse_request_line_enforces_single_line_and_bounds() {
        // Одна строка с и без завершающего \n / \r\n.
        for s in [
            r#"{"method":"GET","url":"https://example.test/"}"#,
            "{\"method\":\"GET\",\"url\":\"https://example.test/\"}\n",
            "{\"method\":\"GET\",\"url\":\"https://example.test/\"}\r\n",
        ] {
            let r = parse_request_line(s.as_bytes()).unwrap();
            assert_eq!(r.max, DEFAULT_MAX_RESPONSE);
            assert_eq!(r.timeout, Duration::from_secs(DEFAULT_TIMEOUT_SEC));
            assert_eq!(r.redirects, 0);
            assert!(r.bound.is_none());
        }

        // Неверные формы, пределы и неизвестные поля (в т.ч. rejectPrivateIps).
        let big_body = format!(r#"{{"method":"POST","url":"https://example.test/","body":"{}"}}"#, "a".repeat((1 << 20) + 1));
        let bad_cases: &[&[u8]] = &[
            b"",
            b"\n",
            b"not json",
            b"{\n\"method\":\"GET\",\"url\":\"https://example.test/\"\n}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\"}\n\n",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\"}\n{\"method\":\"GET\",\"url\":\"https://example.test/\"}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"rejectPrivateIps\":true}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"extra\":1}",
            b"{\"method\":\"CONNECT\",\"url\":\"https://example.test/\"}",
            b"{\"method\":\"GET\\r\\nX: 1\",\"url\":\"https://example.test/\"}",
            b"{\"method\":\"GET\",\"url\":\"http://example.test/\"}",
            b"{\"method\":\"GET\",\"url\":\"https://user@example.test/\"}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/#frag\"}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test:99999/\"}",
            b"{\"method\":\"GET\",\"url\":\"https://[::1]:99999/\"}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"max\":0}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"max\":16777217}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"timeoutSec\":0}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"timeoutSec\":301}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"redirects\":6}",
            b"{\"method\":\"POST\",\"url\":\"https://example.test/\",\"redirects\":1}",
            b"{\"method\":\"PUT\",\"url\":\"https://example.test/\",\"redirects\":1}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"interface\":\"eth0\"}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"dns\":[\"10.2.0.1\"]}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"interface\":\"eth0\",\"dns\":[]}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"interface\":\"bad/if\",\"dns\":[\"10.2.0.1\"]}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"interface\":\"eth0\",\"dns\":[\"not-an-ip\"]}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"interface\":\"eth0\",\"dns\":[\"10.2.0.1:53\"]}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"interface\":\"eth0\",\"dns\":[\"0.0.0.0\"]}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"headers\":{\"Host\":\"evil\"}}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"headers\":{\"Content-Length\":\"5\"}}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"headers\":{\"Transfer-Encoding\":\"chunked\"}}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"headers\":{\"Proxy-Authorization\":\"x\"}}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"headers\":{\"X-A\":\"1\",\"x-a\":\"2\"}}",
            b"{\"method\":\"GET\",\"url\":\"https://example.test/\",\"headers\":{\"X-A\":\"a\\r\\nb\"}}",
            big_body.as_bytes(),
        ];
        for case in bad_cases {
            let err = parse_request_line(case).unwrap_err();
            assert_eq!(err.code(), exit::USAGE, "{}: {err}", String::from_utf8_lossy(case));
        }

        // Граничные допустимые значения.
        let edge = r#"{"method":"HEAD","url":"https://example.test/","max":16777216,"timeoutSec":300,"redirects":5,"interface":"opkgtun0","dns":["10.2.0.1","2606:4700::1"]}"#;
        let r = parse_request_line(edge.as_bytes()).unwrap();
        assert_eq!(r.max, MAX_RESPONSE_LIMIT);
        assert_eq!(r.timeout, Duration::from_secs(MAX_TIMEOUT_SEC));
        assert_eq!(r.redirects, MAX_REDIRECTS);
        assert_eq!(r.bound.as_ref().unwrap().interface, "opkgtun0");
        assert_eq!(r.bound.as_ref().unwrap().dns.len(), 2);
    }

    #[test]
    fn parse_error_does_not_leak_secrets() {
        let bad = br#"{"method":"GET","url":"https://example.test/p?k=TOP_SECRET_URL","headers":{"Authorization":"Bearer TOP_SECRET_HDR"},"body":"TOP_SECRET_BODY","badField":1}"#;
        let err = parse_request_line(bad).unwrap_err();
        assert_eq!(err.code(), exit::USAGE);
        let text = err.to_string();
        for secret in ["TOP_SECRET_URL", "TOP_SECRET_HDR", "TOP_SECRET_BODY", "Authorization", "badField"] {
            assert!(!text.contains(secret), "{text}");
        }
    }

    #[tokio::test]
    async fn post_roundtrip_writes_head_line_then_raw_binary_body() {
        let p = pki(Validity::Ok);
        let raw_body = vec![0x00, 0xff, 0xfe, b'\n', b'A', b'B'];
        let head = format!(
            "HTTP/1.1 201 Created\r\nContent-Length: {}\r\nX-Custom: Yes\r\nX-Custom: No\r\nSet-Cookie: a=1; Expires=Wed, 01 Jan 2031 00:00:00 GMT\r\nSet-Cookie: b=2\r\n\r\n",
            raw_body.len()
        );
        let (port, rx) = serve_once(p.server, Act::Respond(head, raw_body.clone())).await;
        let line = format!(
            r#"{{"method":"POST","url":"https://localhost:{port}/v1/x?y=1","headers":{{"Authorization":"Bearer SECRET_TOK","X-Custom":"v"}},"body":"payload"}}"#
        );
        let req = parse_request_line(line.as_bytes()).unwrap();
        let mut out = Vec::new();
        run(req, &RunConfig::new(p.roots), &mut out).await.unwrap();

        let (resp_head, body) = split_stdout(&out);
        assert_eq!(resp_head.status, 201);
        assert_eq!(resp_head.headers.get("x-custom").map(String::as_str), Some("Yes, No"));
        assert_eq!(resp_head.headers.get("set-cookie").map(String::as_str), Some("a=1; Expires=Wed, 01 Jan 2031 00:00:00 GMT\nb=2"));
        assert_eq!(body, raw_body.as_slice());

        let got = rx.await.unwrap();
        let lower = got.to_ascii_lowercase();
        assert!(lower.starts_with("post /v1/x?y=1 http/1.1\r\n"), "{got}");
        assert!(lower.contains("authorization: bearer secret_tok\r\n"), "{got}");
        assert!(lower.contains("user-agent: awgm-fetch\r\n"), "{got}");
        assert!(got.ends_with("payload"), "{got}");
    }

    #[tokio::test]
    async fn http_error_and_3xx_without_redirects_succeed_with_code_0() {
        let p = pki(Validity::Ok);
        for (status, head, body) in [
            (404u16, "HTTP/1.1 404 Not Found\r\nContent-Length: 4\r\n\r\n", b"nope".to_vec()),
            (
                302u16,
                "HTTP/1.1 302 Found\r\nLocation: https://localhost:1/never\r\nContent-Length: 0\r\n\r\n",
                vec![],
            ),
        ] {
            let (port, _) = serve_once(p.server.clone(), Act::Respond(head.into(), body.clone())).await;
            let line = format!(r#"{{"method":"GET","url":"https://localhost:{port}/x"}}"#);
            let req = parse_request_line(line.as_bytes()).unwrap();
            let mut out = Vec::new();
            run(req, &RunConfig::new(p.roots.clone()), &mut out).await.unwrap();
            let (resp_head, got_body) = split_stdout(&out);
            assert_eq!(resp_head.status, status);
            assert_eq!(got_body, body.as_slice());
        }
    }

    #[tokio::test]
    async fn head_ignores_large_declared_content_length() {
        let p = pki(Validity::Ok);
        let head = "HTTP/1.1 200 OK\r\nContent-Length: 99999999\r\n\r\n".to_string();
        let (port, _) = serve_once(p.server, Act::Respond(head, vec![])).await;
        let line = format!(r#"{{"method":"HEAD","url":"https://localhost:{port}/big","max":10}}"#);
        let req = parse_request_line(line.as_bytes()).unwrap();
        let mut out = Vec::new();
        run(req, &RunConfig::new(p.roots), &mut out).await.unwrap();
        let (resp_head, body) = split_stdout(&out);
        assert_eq!(resp_head.status, 200);
        assert!(body.is_empty());
    }

    #[tokio::test]
    async fn status_304_not_modified_ignores_large_content_length_and_has_empty_body() {
        assert!(response_has_no_body(&Method::GET, hyper::StatusCode::NOT_MODIFIED));
        assert!(response_has_no_body(&Method::GET, hyper::StatusCode::NO_CONTENT));
        assert!(response_has_no_body(&Method::HEAD, hyper::StatusCode::OK));
        assert!(response_has_no_body(&Method::GET, hyper::StatusCode::CONTINUE));
        assert!(!response_has_no_body(&Method::GET, hyper::StatusCode::OK));
        assert!(!response_has_no_body(&Method::GET, hyper::StatusCode::FOUND));
        assert!(!response_has_no_body(&Method::GET, hyper::StatusCode::NOT_FOUND));

        let p = pki(Validity::Ok);
        // 304 с Content-Length выбранного представления > max и при включённых redirects:
        // по RFC 9110 §8.6/§15.4.5 тела нет, статус 304 отдаётся с кодом выхода 0.
        for (head, trailing) in [
            (
                "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nContent-Length: 99999999\r\n\r\n",
                Vec::new(),
            ),
            (
                "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nContent-Length: 99999999\r\n\r\n",
                b"unexpected-trailing-bytes-over-max".to_vec(),
            ),
            ("HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\n\r\n", Vec::new()),
        ] {
            let (port, _) = serve_once(p.server.clone(), Act::Respond(head.into(), trailing)).await;
            let line = format!(
                r#"{{"method":"GET","url":"https://localhost:{port}/item","headers":{{"If-None-Match":"\"v1\""}},"max":10,"redirects":2}}"#
            );
            let req = parse_request_line(line.as_bytes()).unwrap();
            let mut out = Vec::new();
            run(req, &RunConfig::new(p.roots.clone()), &mut out).await.unwrap();
            let (resp_head, body) = split_stdout(&out);
            assert_eq!(resp_head.status, 304);
            assert_eq!(resp_head.headers.get("etag").map(String::as_str), Some("\"v1\""));
            assert!(body.is_empty(), "304 не должен выдавать тело в stdout");
        }
    }

    #[tokio::test]
    async fn status_204_no_content_ignores_content_length_and_has_empty_body() {
        let p = pki(Validity::Ok);
        // 204 без Content-Length, с нестандартным Content-Length > max и с лишними байтами после заголовков.
        for (method, head, trailing) in [
            ("DELETE", "HTTP/1.1 204 No Content\r\nX-Req: ok\r\n\r\n", Vec::new()),
            ("GET", "HTTP/1.1 204 No Content\r\nContent-Length: 99999999\r\n\r\n", Vec::new()),
            (
                "POST",
                "HTTP/1.1 204 No Content\r\nContent-Length: 99999999\r\n\r\n",
                b"unexpected-trailing-bytes-over-max".to_vec(),
            ),
        ] {
            let (port, _) = serve_once(p.server.clone(), Act::Respond(head.into(), trailing)).await;
            let line = format!(r#"{{"method":"{method}","url":"https://localhost:{port}/res","max":10}}"#);
            let req = parse_request_line(line.as_bytes()).unwrap();
            let mut out = Vec::new();
            run(req, &RunConfig::new(p.roots.clone()), &mut out).await.unwrap();
            let (resp_head, body) = split_stdout(&out);
            assert_eq!(resp_head.status, 204);
            assert!(body.is_empty(), "204 не должен выдавать тело в stdout");
        }
    }

    #[tokio::test]
    async fn redirects_keep_headers_on_same_origin_and_strip_on_other_host() {
        let p = pki(Validity::Ok);
        let (b, rx_b) = serve_once(p.server.clone(), ok("final")).await;
        let redir_same = Act::Respond(
            "HTTP/1.1 302 Found\r\nLocation: /step2\r\nContent-Length: 0\r\n\r\n".into(),
            vec![],
        );
        let redir_other = Act::Respond(
            format!("HTTP/1.1 302 Found\r\nLocation: https://localhost:{b}/end\r\nContent-Length: 0\r\n\r\n"),
            vec![],
        );
        let (a, mut rxs_a) = serve_seq(p.server, vec![redir_same, redir_other]).await;
        let line = format!(
            r#"{{"method":"GET","url":"https://localhost:{a}/start","headers":{{"Authorization":"Bearer SECRET","X-Custom":"1","User-Agent":"CustomUA"}},"redirects":2}}"#
        );
        let req = parse_request_line(line.as_bytes()).unwrap();
        let mut out = Vec::new();
        run(req, &RunConfig::new(p.roots), &mut out).await.unwrap();
        let (resp_head, body) = split_stdout(&out);
        assert_eq!(resp_head.status, 200);
        assert_eq!(body, b"final");

        // Шаг 1 (тот же узел и порт): заголовки сохранены.
        let _first = rxs_a.remove(0).await.unwrap();
        let second = rxs_a.remove(0).await.unwrap().to_ascii_lowercase();
        assert!(second.contains("authorization: bearer secret\r\n"), "{second}");
        assert!(second.contains("x-custom: 1\r\n"), "{second}");
        assert!(second.contains("user-agent: customua\r\n"), "{second}");

        // Шаг 2 (другой порт/origin): заголовки запроса сняты, User-Agent сброшен на awgm-fetch.
        let third = rx_b.await.unwrap().to_ascii_lowercase();
        assert!(!third.contains("authorization"), "{third}");
        assert!(!third.contains("secret"), "{third}");
        assert!(!third.contains("x-custom"), "{third}");
        assert!(!third.contains("customua"), "{third}");
        assert!(third.contains("user-agent: awgm-fetch\r\n"), "{third}");
    }

    #[test]
    fn redirect_to_port_out_of_range_is_rejected() {
        let base: hyper::Uri = "https://example.test:8443/a".parse().unwrap();
        for loc in ["https://example.test:99999/x", "//example.test:99999/x"] {
            assert_eq!(resolve_redirect(&base, loc).unwrap_err().code(), exit::DOWNLOAD, "{loc}");
        }
        assert_eq!(resolve_redirect(&base, "/x").unwrap().port_u16(), Some(8443));
        assert_eq!(resolve_redirect(&base, "https://[::1]:444/x").unwrap().port_u16(), Some(444));
    }

    #[tokio::test]
    async fn redirect_limit_and_http_downgrade_return_code_10() {
        let p = pki(Validity::Ok);
        let redir_http = Act::Respond(
            "HTTP/1.1 302 Found\r\nLocation: http://localhost:1/x\r\nContent-Length: 0\r\n\r\n".into(),
            vec![],
        );
        let (port, _) = serve_once(p.server.clone(), redir_http).await;
        let line = format!(r#"{{"method":"GET","url":"https://localhost:{port}/x","redirects":1}}"#);
        let err = run(parse_request_line(line.as_bytes()).unwrap(), &RunConfig::new(p.roots.clone()), &mut Vec::new())
            .await
            .unwrap_err();
        assert_eq!(err.code(), exit::DOWNLOAD, "{err:?}");

        let redir_self = || {
            Act::Respond(
                "HTTP/1.1 302 Found\r\nLocation: /loop\r\nContent-Length: 0\r\n\r\n".into(),
                vec![],
            )
        };
        let (port, _) = serve_seq(p.server.clone(), vec![redir_self(), redir_self()]).await;
        let line = format!(r#"{{"method":"GET","url":"https://localhost:{port}/x","redirects":1}}"#);
        let err = run(parse_request_line(line.as_bytes()).unwrap(), &RunConfig::new(p.roots.clone()), &mut Vec::new())
            .await
            .unwrap_err();
        assert_eq!(err.code(), exit::DOWNLOAD, "{err:?}");

        // HEAD с redirects=1 следует по перенаправлению и сохраняет метод HEAD.
        let head_ok = Act::Respond("HTTP/1.1 200 OK\r\nContent-Length: 42\r\n\r\n".into(), vec![]);
        let (port, mut rxs) = serve_seq(p.server, vec![redir_self(), head_ok]).await;
        let line = format!(r#"{{"method":"HEAD","url":"https://localhost:{port}/x","redirects":1}}"#);
        let mut out = Vec::new();
        run(parse_request_line(line.as_bytes()).unwrap(), &RunConfig::new(p.roots), &mut out).await.unwrap();
        let (resp_head, body) = split_stdout(&out);
        assert_eq!(resp_head.status, 200);
        assert!(body.is_empty());
        let _ = rxs.remove(0).await.unwrap();
        let second = rxs.remove(0).await.unwrap();
        assert!(second.starts_with("HEAD /loop HTTP/1.1\r\n"), "{second}");
    }

    #[tokio::test]
    async fn cert_errors_return_code_14_without_leaking_url_or_headers() {
        for (name, p, use_empty_roots) in [
            ("self-signed", pki(Validity::Ok), true),
            ("expired", pki(Validity::Expired), false),
            ("not-yet-valid", pki(Validity::NotYet), false),
            ("wrong-host", pki_for("other.example"), false),
        ] {
            let (port, _) = serve_once(p.server, ok("hi")).await;
            let roots = if use_empty_roots { rustls::RootCertStore::empty() } else { p.roots };
            let line = format!(
                r#"{{"method":"POST","url":"https://localhost:{port}/p?k=SECRET_URL","headers":{{"Authorization":"Bearer SECRET_HDR"}},"body":"SECRET_BODY"}}"#
            );
            let err = run(parse_request_line(line.as_bytes()).unwrap(), &RunConfig::new(roots), &mut Vec::new())
                .await
                .unwrap_err();
            assert_eq!(err.code(), exit::TLS, "{name}: {err:?}");
            let msg = err.to_string();
            for secret in ["localhost", "SECRET_URL", "SECRET_HDR", "SECRET_BODY", "other.example"] {
                assert!(!msg.contains(secret), "{name}: {msg}");
            }
            assert!(!msg.contains('\n'), "{name}: {msg}");
        }
    }

    #[tokio::test]
    async fn network_timeout_and_max_limit_return_code_10() {
        let p = pki(Validity::Ok);
        // 1. Заявленный Content-Length > max — отказ до записи в stdout.
        let (port, _) = serve_once(p.server.clone(), ok("abcdef")).await;
        let line = format!(r#"{{"method":"GET","url":"https://localhost:{port}/big","max":3}}"#);
        let mut out = Vec::new();
        let err = run(parse_request_line(line.as_bytes()).unwrap(), &RunConfig::new(p.roots.clone()), &mut out)
            .await
            .unwrap_err();
        assert_eq!(err.code(), exit::DOWNLOAD, "{err:?}");
        assert!(out.is_empty(), "до записи заголовков stdout должен быть пуст");

        // 2. Поток без Content-Length > max.
        let act = Act::Respond("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".into(), b"abcdef".to_vec());
        let (port, _) = serve_once(p.server.clone(), act).await;
        let line = format!(r#"{{"method":"GET","url":"https://localhost:{port}/stream","max":3}}"#);
        let err = run(parse_request_line(line.as_bytes()).unwrap(), &RunConfig::new(p.roots.clone()), &mut Vec::new())
            .await
            .unwrap_err();
        assert_eq!(err.code(), exit::DOWNLOAD, "{err:?}");

        // 3. Таймаут при молчании сервера.
        let (port, _) = serve_once(p.server, Act::Silent).await;
        let line = format!(r#"{{"method":"GET","url":"https://localhost:{port}/silent"}}"#);
        let mut cfg = RunConfig::new(p.roots);
        cfg.test_timeout_override = Some(Duration::from_millis(200));
        let err = run(parse_request_line(line.as_bytes()).unwrap(), &cfg, &mut Vec::new()).await.unwrap_err();
        assert_eq!(err.code(), exit::DOWNLOAD, "{err:?}");
    }

    #[tokio::test]
    async fn dedicated_dns_resolves_custom_host_and_fails_closed_on_dns_error() {
        let p = pki_for("custom.vpn.test");
        let (port, _) = serve_once(p.server, ok("via-custom-dns")).await;
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let dns_addr = udp.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            for _ in 0..2 {
                let (n, peer) = udp.recv_from(&mut buf).await.unwrap();
                let r = build_dns_reply(&buf[..n], 0, false, &[IpAddr::V4(Ipv4Addr::LOCALHOST)]);
                let _ = udp.send_to(&r, peer).await;
            }
        });
        let line = format!(
            r#"{{"method":"GET","url":"https://custom.vpn.test:{port}/ok","interface":"wg0","dns":["10.2.0.1"]}}"#
        );
        let mut cfg = RunConfig::new(p.roots.clone());
        cfg.test_dns_override = Some((None, vec![dns_addr]));
        let mut out = Vec::new();
        run(parse_request_line(line.as_bytes()).unwrap(), &cfg, &mut out).await.unwrap();
        let (head, body) = split_stdout(&out);
        assert_eq!(head.status, 200);
        assert_eq!(body, b"via-custom-dns");

        // Если выделенный DNS ответил отказом — даже для localhost нет отката на системный DNS.
        let dead_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let dead_dns = dead_udp.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            for _ in 0..2 {
                let (n, peer) = dead_udp.recv_from(&mut buf).await.unwrap();
                let r = build_dns_reply(&buf[..n], 2, false, &[]);
                let _ = dead_udp.send_to(&r, peer).await;
            }
        });
        let p2 = pki(Validity::Ok);
        let (port2, _) = serve_once(p2.server, ok("never")).await;
        let line2 = format!(
            r#"{{"method":"GET","url":"https://localhost:{port2}/x","interface":"wg0","dns":["10.2.0.1"]}}"#
        );
        let mut cfg2 = RunConfig::new(p2.roots);
        cfg2.test_dns_override = Some((None, vec![dead_dns]));
        let err = run(parse_request_line(line2.as_bytes()).unwrap(), &cfg2, &mut Vec::new()).await.unwrap_err();
        assert_eq!(err.code(), exit::DOWNLOAD, "{err:?}");
    }

    /// Приёмник, оставляющий в рантайме занятый поток, как зависший getaddrinfo.
    struct Hang(Option<std::sync::mpsc::Receiver<()>>, Arc<std::sync::atomic::AtomicBool>);

    impl Write for Hang {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if let Some(rx) = self.0.take() {
                let ended = self.1.clone();
                tokio::task::spawn_blocking(move || {
                    let _ = rx.recv_timeout(Duration::from_secs(10));
                    ended.store(true, std::sync::atomic::Ordering::SeqCst);
                });
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn run_cmd_does_not_wait_for_blocking_threads() {
        let p = pki(Validity::Ok);
        let (port, _) = serve_once(p.server, ok("hi")).await;
        let (done_tx, done) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let (_release, rx) = std::sync::mpsc::channel();
            let ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mut out = Hang(Some(rx), ended.clone());
            let line = format!(r#"{{"method":"GET","url":"https://localhost:{port}/x"}}"#);
            let code = run_cmd(&[], line.as_bytes(), &RunConfig::new(p.roots), &mut out, &mut Vec::new());
            let _ = done_tx.send((code, out.0.is_none(), ended.load(std::sync::atomic::Ordering::SeqCst)));
        });
        assert_eq!(done.await.unwrap(), (exit::OK, true, false), "(код, поток занят, поток дождались)");
    }

    #[test]
    fn run_cmd_enforces_argv_stdin_limit_and_stderr_contract() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_cmd(
            &["https://example.test/SECRET".into()],
            b"",
            &RunConfig::new(rustls::RootCertStore::empty()),
            &mut out,
            &mut err,
        );
        assert_eq!(code, exit::USAGE);
        assert!(out.is_empty());
        let e = String::from_utf8(err).unwrap();
        assert!(!e.contains("SECRET") && e.lines().count() == 1, "{e:?}");

        // Неверные поля (в т.ч. rejectPrivateIps) -> код 2, одна строка stderr без секретов.
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_cmd(
            &[],
            br#"{"method":"GET","url":"https://example.test/p?k=SECRET_URL","headers":{"Authorization":"Bearer SECRET_HDR"},"rejectPrivateIps":true}"#,
            &RunConfig::new(rustls::RootCertStore::empty()),
            &mut out,
            &mut err,
        );
        assert_eq!(code, exit::USAGE);
        assert!(out.is_empty());
        let e = String::from_utf8(err).unwrap();
        assert!(!e.contains("SECRET_URL") && !e.contains("SECRET_HDR") && e.lines().count() == 1, "{e:?}");

        // IPv6-литерал в URL принимается при разборе.
        let req = parse_request_line(br#"{"method":"GET","url":"https://[::1]:8443/v1"}"#).unwrap();
        assert_eq!(req.uri.host(), Some("[::1]"));
        assert_eq!(bare_host("[::1]"), "::1");
    }

    #[tokio::test]
    async fn nonexistent_interface_fails_closed_without_fallback() {
        let p = pki(Validity::Ok);
        let (port, mut rx) = serve_once(p.server, ok("direct")).await;
        let line = format!(
            r#"{{"method":"GET","url":"https://127.0.0.1:{port}/x","interface":"awgm_missing0","dns":["10.2.0.1"]}}"#
        );
        let err = run(parse_request_line(line.as_bytes()).unwrap(), &RunConfig::new(p.roots), &mut Vec::new())
            .await
            .unwrap_err();
        assert_eq!(err.code(), exit::DOWNLOAD, "{err:?}");
        assert!(rx.try_recv().is_err(), "запрос не должен уйти по прямому маршруту");
    }
}
