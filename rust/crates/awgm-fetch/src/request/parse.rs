//! Разбор и проверка запроса: одна строка JSON и пределы контракта §8.

use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use awgm_proto::fetch::{
    DEFAULT_MAX_RESPONSE, DEFAULT_TIMEOUT_SEC, HttpRequest, MAX_REDIRECTS, MAX_REQUEST_BODY, MAX_RESPONSE_LIMIT,
    MAX_TIMEOUT_SEC,
};
use hyper::Method;
use hyper::header::{HeaderName, HeaderValue};

use super::{BoundNet, RequestError, ValidatedRequest};
use crate::fetch::{self, FetchError, port_ok};

const MAX_HEADERS: usize = 128;
const MAX_HEADER_BYTES: usize = 64 << 10;
const MAX_METHOD_LEN: usize = 16;
const MAX_DNS_SERVERS: usize = 16;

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

pub(super) fn bare_host(host: &str) -> &str {
    host.trim_start_matches('[').trim_end_matches(']')
}

fn parse_https_uri(url: &str) -> Result<hyper::Uri, FetchError> {
    if url.is_empty() || url.bytes().any(|b| b <= b' ' || b == 0x7f || b == b'#') {
        return Err(FetchError::InvalidUrl);
    }
    let uri = fetch::https_uri(url)?;
    if valid_authority(&uri) { Ok(uri) } else { Err(FetchError::InvalidUrl) }
}

/// Узел без учётных данных, порт годен (`port_ok`), имя годно для сертификата.
pub(super) fn valid_authority(uri: &hyper::Uri) -> bool {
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
