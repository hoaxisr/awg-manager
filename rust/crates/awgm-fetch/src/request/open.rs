//! Соединение с узлом (свой DNS и интерфейс), TLS и перенаправления — до заголовков ответа.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use awgm_net::NetError;
use awgm_proto::fetch::{CERT_NOT_YET_VALID, CERT_WRONG_HOST, TLS_BROKEN};
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::{HOST, LOCATION, RANGE, USER_AGENT};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout_at};
use tokio_rustls::client::TlsStream;

use super::parse::{bare_host, valid_authority};
use super::via::{self, Via};
use super::{BoundNet, RequestError, RunConfig, ValidatedRequest};
use crate::fetch::{self, FetchError};

fn origin_key(uri: &hyper::Uri) -> (String, u16) {
    let host = bare_host(uri.host().unwrap_or_default()).to_ascii_lowercase();
    let port = uri.port_u16().unwrap_or(443);
    (host, port)
}

pub(super) fn resolve_redirect(base: &hyper::Uri, loc: &str) -> Result<hyper::Uri, RequestError> {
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

fn classify_tls_error(err: std::io::Error) -> RequestError {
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
    RequestError::Network(TLS_BROKEN.into())
}

fn safe_cert_reason(err: &rustls::CertificateError) -> &'static str {
    use rustls::CertificateError;
    match err {
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => "сертификат истёк",
        CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => CERT_NOT_YET_VALID,
        CertificateError::UnknownIssuer => "неизвестный издатель сертификата",
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => CERT_WRONG_HOST,
        CertificateError::Revoked => "сертификат отозван",
        _ => "сертификат не прошёл проверку",
    }
}

/// Отказ `getaddrinfo`. Его `ErrorKind` — всегда «uncategorized», поэтому причины в тексте нет.
pub(crate) const NAME_UNKNOWN: &str = "домен сервера не определился";

pub(crate) fn map_net_err(e: NetError) -> RequestError {
    RequestError::Network(e.to_string())
}

async fn connect_tls(
    host_bare: &str,
    port: u16,
    cfg: &RunConfig,
    bound: Option<&BoundNet>,
    via: Via,
    deadline: Instant,
) -> Result<TlsStream<TcpStream>, RequestError> {
    let tls_cfg = fetch::build_tls_config(&cfg.roots)
        .map_err(|_| RequestError::Network("ошибка конфигурации tls".into()))?;
    let tcp = match via.socks {
        Some(socks) => via::connect(socks, host_bare, via.address, port, deadline).await?,
        None => {
            #[cfg(test)]
            let test_override = cfg.test_dns_override.as_ref();
            #[cfg(not(test))]
            let test_override: Option<&(Option<String>, Vec<SocketAddr>)> = None;

            let (iface, servers) = match (test_override, bound) {
                (Some((iface, servers)), _) => (iface.as_deref(), &servers[..]),
                (None, Some(b)) => (Some(b.interface.as_str()), &b.dns[..]),
                (None, None) => (None, &[][..]),
            };
            connect_tcp(host_bare, port, iface, servers, via.address, deadline).await?
        }
    };

    handshake(tls_cfg, host_bare, tcp, deadline).await
}

/// TCP напрямую: на `address`, а без него — куда разрешается домен.
async fn connect_tcp(
    host_bare: &str,
    port: u16,
    iface: Option<&str>,
    servers: &[SocketAddr],
    address: Option<IpAddr>,
    deadline: Instant,
) -> Result<TcpStream, RequestError> {
    let addrs = if let Some(ip) = address {
        vec![SocketAddr::new(ip, port)]
    } else if servers.is_empty() {
        timeout_at(deadline, tokio::net::lookup_host((host_bare, port)))
            .await
            .map_err(|_| RequestError::Network("таймаут".into()))?
            .map_err(|_| RequestError::Network(NAME_UNKNOWN.into()))?
            .collect()
    } else {
        awgm_net::resolve_via_dns(host_bare, port, iface, servers, deadline).await.map_err(map_net_err)?
    };
    awgm_net::connect_tcp_addrs(&addrs, iface, deadline).await.map_err(map_net_err)
}

/// TLS поверх готового соединения.
pub(crate) async fn handshake(cfg: rustls::ClientConfig, host: &str, tcp: TcpStream, deadline: Instant) -> Result<TlsStream<TcpStream>, RequestError> {
    let name = rustls::pki_types::ServerName::try_from(host.to_owned()).map_err(|_| RequestError::Network("неверный домен".into()))?;
    timeout_at(deadline, tokio_rustls::TlsConnector::from(Arc::new(cfg)).connect(name, tcp))
        .await
        .map_err(|_| RequestError::Network("таймаут".into()))?
        .map_err(classify_tls_error)
}

/// Один запрос HTTP/1.1 по готовому TLS — до заголовков ответа.
pub(crate) async fn send(tls: TlsStream<TcpStream>, req: hyper::Request<Full<Bytes>>, deadline: Instant) -> Result<hyper::Response<hyper::body::Incoming>, RequestError> {
    let (mut sender, conn) = timeout_at(deadline, hyper::client::conn::http1::handshake(TokioIo::new(tls)))
        .await
        .map_err(|_| RequestError::Network("таймаут".into()))?
        .map_err(|_| RequestError::Network("сбой http-соединения".into()))?;
    tokio::spawn(conn);
    timeout_at(deadline, sender.send_request(req))
        .await
        .map_err(|_| RequestError::Network("таймаут".into()))?
        .map_err(|_| RequestError::Network("сбой http-запроса".into()))
}

/// RFC 9110 §7.2: порт в `Host`, если он не порт схемы по умолчанию.
pub(crate) fn host_header(host: &str, port: u16) -> String {
    if port == 443 { host.to_owned() } else { format!("{host}:{port}") }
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
        let host_hdr = host_header(host_raw, port);

        // `address` — узла из `url`: другой узел перенаправления разрешается обычным путём.
        let via = Via { address: req.via.address.filter(|_| origin_key(&uri) == orig_origin), ..req.via };
        let tls = connect_tls(host_bare, port, cfg, req.bound.as_ref(), via, deadline).await?;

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

        let resp = send(tls, http_req, deadline).await?;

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
