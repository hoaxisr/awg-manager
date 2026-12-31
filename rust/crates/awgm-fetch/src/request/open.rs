//! Соединение с узлом (свой DNS и интерфейс), TLS и перенаправления — до заголовков ответа.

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

pub(crate) fn map_net_err(e: NetError) -> RequestError {
    RequestError::Network(e.to_string())
}

async fn connect_tls(
    host_bare: &str,
    port: u16,
    cfg: &RunConfig,
    bound: Option<&BoundNet>,
    deadline: Instant,
) -> Result<TlsStream<TcpStream>, RequestError> {
    let tls_cfg = fetch::build_tls_config(&cfg.roots)
        .map_err(|_| RequestError::Network("ошибка конфигурации tls".into()))?;

    #[cfg(test)]
    let test_override = cfg.test_dns_override.as_ref();
    #[cfg(not(test))]
    let test_override: Option<&(Option<String>, Vec<std::net::SocketAddr>)> = None;

    let tcp = if let Some((iface_opt, servers)) = test_override {
        let addrs = awgm_net::resolve_via_dns(host_bare, port, iface_opt.as_deref(), servers, deadline)
            .await
            .map_err(map_net_err)?;
        awgm_net::connect_tcp_addrs(&addrs, iface_opt.as_deref(), deadline)
            .await
            .map_err(map_net_err)?
    } else if let Some(b) = bound {
        let addrs = if b.dns.is_empty() {
            timeout_at(deadline, tokio::net::lookup_host((host_bare, port)))
                .await
                .map_err(|_| RequestError::Network("таймаут".into()))?
                .map_err(|e| RequestError::Network(format!("dns: {}", e.kind())))?
                .collect()
        } else {
            awgm_net::resolve_via_dns(host_bare, port, Some(&b.interface), &b.dns, deadline)
                .await
                .map_err(map_net_err)?
        };
        awgm_net::connect_tcp_addrs(&addrs, Some(&b.interface), deadline)
            .await
            .map_err(map_net_err)?
    } else {
        timeout_at(deadline, TcpStream::connect((host_bare, port)))
            .await
            .map_err(|_| RequestError::Network("таймаут".into()))?
            .map_err(|e| RequestError::Network(format!("сеть: {}", e.kind())))?
    };

    handshake(tls_cfg, host_bare, tcp, deadline).await
}

/// TLS поверх готового соединения.
pub(crate) async fn handshake(cfg: rustls::ClientConfig, host: &str, tcp: TcpStream, deadline: Instant) -> Result<TlsStream<TcpStream>, RequestError> {
    let name = rustls::pki_types::ServerName::try_from(host.to_owned()).map_err(|_| RequestError::Network("неверное имя узла".into()))?;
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

        let tls = connect_tls(host_bare, port, cfg, req.bound.as_ref(), deadline).await?;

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
