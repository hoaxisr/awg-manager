//! Вставленная команда `curl … | sh` или адрес установки (B30–B32): из текста берётся одно слово-адрес,
//! команда не исполняется.

use awgm_proto::fail::Fail;

use crate::{params, refusal};

/// Предел адреса (B31).
const URL_MAX: usize = 2048;
const INSTALL: &str = "/api/install/";

/// Без `Debug`: в `token` — доступ к ключам туннеля.
pub struct InstallLink {
    pub host: String,
    pub port: u16,
    pub token: String,
}

pub fn parse(text: &str) -> Result<InstallLink, Fail> {
    let bad = || refusal::link("нужен один адрес вида https://<узел>/api/install/<32 знака>");
    let mut found = text.split_whitespace().map(|w| w.trim_matches(['\'', '"'])).filter(|w| w.contains(INSTALL));
    let (Some(url), None) = (found.next(), found.next()) else { return Err(bad()) };
    let (scheme, rest) = url.split_once("://").ok_or_else(bad)?;
    if scheme.eq_ignore_ascii_case("http") {
        let why = "ссылка установки по http не принимается: вставьте ссылку phobos:// из той же панели";
        return Err(Fail::module(400, "phobos.link_http", why));
    }
    if !scheme.eq_ignore_ascii_case("https") || url.len() > URL_MAX || url.contains(['?', '#']) {
        return Err(bad());
    }
    let (authority, path) = rest.split_at(rest.find('/').ok_or_else(bad)?);
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, params::port(port).ok_or_else(bad)?),
        None => (authority, 443),
    };
    // IPv6 и логин в узле не проходят: там не бывает ни `[`, ни `@`. Внутренние адреса отвергает загрузчик.
    if !(host.parse::<std::net::Ipv4Addr>().is_ok() || awgm_proto::net::is_hostname(host)) {
        return Err(bad());
    }
    let token = path.strip_prefix(INSTALL).ok_or_else(bad)?;
    let token = token.strip_suffix("/package.tar.gz").unwrap_or(token);
    if token.len() != 32 || !token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(bad());
    }
    Ok(InstallLink { host: host.to_owned(), port, token: token.to_owned() })
}

#[cfg(test)]
mod tests;
