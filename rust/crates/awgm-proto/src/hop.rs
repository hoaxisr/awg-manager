//! Заголовки одного соединения HTTP: их снимает каждый, кто пересылает запрос дальше.

use hyper::header::{self, HeaderMap, HeaderName};

/// Заголовки одного соединения (RFC 9110 §7.6.1): не пересылаются ни в одну сторону.
const HOP_BY_HOP: [HeaderName; 8] = [
    header::CONNECTION,
    HeaderName::from_static("keep-alive"),
    header::PROXY_AUTHENTICATE,
    header::PROXY_AUTHORIZATION,
    header::TE,
    header::TRAILER,
    header::TRANSFER_ENCODING,
    header::UPGRADE,
];

/// Названное в `Connection`: списки через запятую во всех его строках.
pub fn named(h: &HeaderMap) -> impl Iterator<Item = &str> {
    h.get_all(header::CONNECTION).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')).map(str::trim)
}

/// Снимает заголовки соединения, названные в `Connection` (имена собираются до его снятия),
/// и `extra`. `Host` остаётся и названный: без него запрос негоден.
pub fn strip(h: &mut HeaderMap, extra: &[&str]) {
    let named: Vec<HeaderName> = named(h).filter_map(|t| HeaderName::from_bytes(t.as_bytes()).ok()).filter(|n| n != header::HOST).collect();
    for n in HOP_BY_HOP.iter().chain(&named) {
        h.remove(n);
    }
    for n in extra {
        h.remove(*n);
    }
}
