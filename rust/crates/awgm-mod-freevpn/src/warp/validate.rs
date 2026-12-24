//! Валидация ключей X25519, адресов, эндпоинтов, URL relay и разбор ответов Cloudflare WARP API.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
use serde::Deserialize;
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519StaticSecret};

use crate::error::FreeVpnError;

use super::{
    AccountMeta, DEFAULT_TUNNEL_IPV4, TokenOrigin, WARP_PEER_PUBLIC_KEY, WarpAccount,
    deserialize_null_default,
};

pub fn keypair_from_secret_bytes(secret_bytes: [u8; 32]) -> (String, String) {
    let secret = X25519StaticSecret::from(secret_bytes);
    let public = X25519PublicKey::from(&secret);
    (
        B64_STD.encode(secret.to_bytes()),
        B64_STD.encode(public.to_bytes()),
    )
}

pub fn public_key_of(priv_b64: &str) -> Result<String, FreeVpnError> {
    let raw = decode_b64_ignoring_ws(priv_b64)
        .map_err(|_| FreeVpnError::InvalidInput("некорректный приватный ключ".to_owned()))?;
    let bytes: [u8; 32] = raw
        .try_into()
        .map_err(|_| FreeVpnError::InvalidInput("некорректный приватный ключ".to_owned()))?;
    let secret = X25519StaticSecret::from(bytes);
    let public = X25519PublicKey::from(&secret);
    Ok(B64_STD.encode(public.to_bytes()))
}

pub fn canonical_base64(input: &str, expected_len: usize) -> Option<String> {
    let raw = decode_b64_ignoring_ws(input).ok()?;
    if raw.len() != expected_len {
        return None;
    }
    Some(B64_STD.encode(&raw))
}

fn decode_b64_ignoring_ws(input: &str) -> Result<Vec<u8>, base64::DecodeError> {
    let cleaned: String = input
        .trim()
        .chars()
        .filter(|&c| c != '\r' && c != '\n')
        .collect();
    B64_STD.decode(cleaned)
}

pub fn is_valid_registration_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(crate) fn has_control_bytes(s: &str) -> bool {
    s.bytes().any(|b| b < 0x20 || b == 0x7f)
}

/// Запрещённые диапазоны IP-адресов для внешнего пользовательского relay (B7):
/// unspecified, loopback, private/ULA, CGNAT (`100.64.0.0/10`), link-local, multicast,
/// broadcast (включая IPv4-mapped IPv6).
pub fn is_disallowed_relay_ip(addr: IpAddr) -> bool {
    let addr = match addr {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        IpAddr::V4(v4) => IpAddr::V4(v4),
    };
    match addr {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            let cgnat = o[0] == 100 && (64..=127).contains(&o[1]);
            v4.is_link_local()
                || v4.is_multicast()
                || v4.is_unspecified()
                || v4.is_loopback()
                || v4.is_private()
                || v4.is_broadcast()
                || cgnat
        }
        IpAddr::V6(v6) => {
            v6.is_unicast_link_local()
                || v6.is_multicast()
                || v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_unique_local()
        }
    }
}

pub fn is_disallowed_relay_literal_ip(host: &str) -> bool {
    let trimmed = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    if trimmed.is_empty() {
        return false;
    }
    let addr_str = if trimmed.contains(':')
        && let Some((ip_part, _zone)) = trimmed.split_once('%')
    {
        ip_part
    } else {
        trimmed
    };
    addr_str
        .parse::<IpAddr>()
        .map(is_disallowed_relay_ip)
        .unwrap_or(false)
}

/// Проверяет и нормализует пользовательский URL HTTP-relay (B7); текст ошибки не раскрывает URL.
pub fn normalize_relay_base_url(raw: &str) -> Result<String, FreeVpnError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.bytes().any(|b| b <= b' ' || b == 0x7f || b == b'\\') {
        return Err(FreeVpnError::InvalidInput(
            "некорректный URL relay".to_owned(),
        ));
    }
    let Some((scheme_raw, rest)) = trimmed.split_once("://") else {
        return Err(FreeVpnError::InvalidInput(
            "URL relay должен начинаться с https://".to_owned(),
        ));
    };
    let scheme = scheme_raw.trim().to_ascii_lowercase();
    if scheme != "https" {
        return Err(FreeVpnError::InvalidInput(
            "URL relay должен начинаться с https://".to_owned(),
        ));
    }
    if rest.contains('?') || rest.contains('#') {
        return Err(FreeVpnError::InvalidInput(
            "укажите чистый URL relay без параметров и учётных данных".to_owned(),
        ));
    }
    let (authority, path_raw) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err(FreeVpnError::InvalidInput(
            "укажите чистый URL relay без параметров и учётных данных".to_owned(),
        ));
    }
    let (host_only, _port) = split_authority_host_port(authority)
        .ok_or_else(|| FreeVpnError::InvalidInput("некорректный URL relay".to_owned()))?;
    if host_only.contains('%') {
        return Err(FreeVpnError::InvalidInput(
            "некорректный URL relay".to_owned(),
        ));
    }
    let host = host_only
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "укажите чистый URL relay без параметров и учётных данных".to_owned(),
        ));
    }
    if host == "localhost" || host.ends_with(".localhost") {
        return Err(FreeVpnError::InvalidInput(
            "локальный адрес relay не допускается".to_owned(),
        ));
    }
    if is_disallowed_relay_literal_ip(&host) {
        return Err(FreeVpnError::InvalidInput(
            "указанный IP-адрес relay не допускается".to_owned(),
        ));
    }
    let authority_lower = authority.to_ascii_lowercase();
    let mut path = path_raw.trim_end_matches('/').to_owned();
    if path.is_empty() || !path.contains("/v0") {
        path.push_str("/v0a4005");
    }
    Ok(format!("{scheme}://{authority_lower}{path}"))
}

pub fn alt_api_base_for(primary_base: &str, relay_url: &str, alt_base: &str) -> Option<String> {
    if !relay_url.trim().is_empty() || alt_base.is_empty() || alt_base == primary_base {
        return None;
    }
    Some(alt_base.to_owned())
}

fn parse_u16_digits(s: &str) -> Option<u16> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u16>().ok()
}

fn split_authority_host_port(authority: &str) -> Option<(&str, Option<u16>)> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let close = after_open.find(']')?;
        let host = &after_open[..close];
        if host.contains('%') || host.parse::<Ipv6Addr>().is_err() {
            return None;
        }
        let rest = &after_open[close + 1..];
        if rest.is_empty() {
            return Some((host, None));
        }
        let port = parse_u16_digits(rest.strip_prefix(':')?)?;
        return (port != 0).then_some((host, Some(port)));
    }
    if let Some((host, port_str)) = authority.rsplit_once(':') {
        if host.contains(':') {
            return None;
        }
        let port = parse_u16_digits(port_str)?;
        return (port != 0).then_some((host, Some(port)));
    }
    Some((authority, None))
}

fn parse_cidr_prefix_len(raw: &str, min: u8, max: u8) -> Option<u8> {
    if raw.is_empty()
        || !raw.bytes().all(|b| b.is_ascii_digit())
        || (raw.len() > 1 && raw.starts_with('0'))
    {
        return None;
    }
    let bits = raw.parse::<u8>().ok()?;
    (min..=max).contains(&bits).then_some(bits)
}

pub(crate) fn normalize_imported_ipv6(raw: &str) -> Result<String, FreeVpnError> {
    let v = raw.trim();
    if v.is_empty() {
        return Ok(String::new());
    }
    if v.contains('%') || has_control_bytes(v) {
        return Err(FreeVpnError::InvalidInput(
            "некорректный IPv6-адрес".to_owned(),
        ));
    }
    if let Some((ip_str, bits_str)) = v.split_once('/') {
        let addr: Ipv6Addr = ip_str
            .parse()
            .map_err(|_| FreeVpnError::InvalidInput("некорректный IPv6-адрес".to_owned()))?;
        let bits = parse_cidr_prefix_len(bits_str, 0, 128)
            .ok_or_else(|| FreeVpnError::InvalidInput("некорректный IPv6-адрес".to_owned()))?;
        return Ok(format!("{addr}/{bits}"));
    }
    let addr: Ipv6Addr = v
        .parse()
        .map_err(|_| FreeVpnError::InvalidInput("некорректный IPv6-адрес".to_owned()))?;
    Ok(addr.to_string())
}

/// Проверяет и нормализует локальный IPv4 туннеля (`172.16.0.3` или `172.16.0.3/32` → `172.16.0.3`).
pub fn normalize_tunnel_ipv4(raw: &str) -> Result<String, FreeVpnError> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "укажите IPv4-адрес туннеля".to_owned(),
        ));
    }
    let (addr, bits) = if let Some((ip_part, bits_part)) = s.split_once('/') {
        let addr: IpAddr = ip_part
            .parse()
            .map_err(|_| FreeVpnError::InvalidInput("неверный IPv4-адрес туннеля".to_owned()))?;
        let bits = parse_cidr_prefix_len(bits_part, 1, 32)
            .ok_or_else(|| FreeVpnError::InvalidInput("неверный IPv4-адрес туннеля".to_owned()))?;
        (addr, bits)
    } else {
        let addr: IpAddr = s
            .parse()
            .map_err(|_| FreeVpnError::InvalidInput("неверный IPv4-адрес туннеля".to_owned()))?;
        (addr, 32)
    };
    let IpAddr::V4(v4) = addr else {
        return Err(FreeVpnError::InvalidInput(
            "допустим только IPv4-адрес".to_owned(),
        ));
    };
    if v4.is_unspecified()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_multicast()
        || v4.is_broadcast()
    {
        return Err(FreeVpnError::InvalidInput(
            "этот IPv4-адрес не может использоваться как адрес туннеля".to_owned(),
        ));
    }
    if bits == 32 {
        Ok(v4.to_string())
    } else {
        Ok(format!("{v4}/{bits}"))
    }
}

pub fn bare_ip_host(raw: &str) -> Option<String> {
    let head = raw.split('/').next().unwrap_or("").trim();
    head.parse::<Ipv4Addr>().ok().map(|ip| ip.to_string())
}

/// Проверяет эндпоинт строго в формате `ip:port` (`[ipv6]:port`), порт `1..=65535`.
pub fn valid_endpoint(ep: &str) -> Result<(), FreeVpnError> {
    if has_control_bytes(ep) {
        return Err(FreeVpnError::InvalidInput(
            "адрес сервера должен быть вида ip:port".to_owned(),
        ));
    }
    let (host, port_str) = split_host_port(ep).ok_or_else(|| {
        FreeVpnError::InvalidInput("адрес сервера должен быть вида ip:port".to_owned())
    })?;
    if host.contains('%') {
        return Err(FreeVpnError::InvalidInput(
            "адрес сервера должен быть вида ip:port".to_owned(),
        ));
    }
    let _addr: IpAddr = host.parse().map_err(|_| {
        FreeVpnError::InvalidInput("адрес сервера должен быть вида ip:port".to_owned())
    })?;
    let port = parse_u16_digits(port_str).ok_or_else(|| {
        FreeVpnError::InvalidInput("адрес сервера должен быть вида ip:port".to_owned())
    })?;
    if port == 0 {
        return Err(FreeVpnError::InvalidInput(
            "адрес сервера должен быть вида ip:port".to_owned(),
        ));
    }
    Ok(())
}

/// Проверяет адрес сервера для сканера строго в формате `ipv4:port`, порт `1..=65535`
/// (`c-core/warpscout` поддерживает только IPv4 `AF_INET`).
pub fn valid_ipv4_endpoint(ep: &str) -> Result<(), FreeVpnError> {
    if has_control_bytes(ep) {
        return Err(FreeVpnError::InvalidInput(
            "адрес сервера для сканера должен быть вида ipv4:port".to_owned(),
        ));
    }
    let (host, port_str) = ep.rsplit_once(':').ok_or_else(|| {
        FreeVpnError::InvalidInput("адрес сервера для сканера должен быть вида ipv4:port".to_owned())
    })?;
    if host.contains(':') || host.contains('%') || host.parse::<Ipv4Addr>().is_err() {
        return Err(FreeVpnError::InvalidInput(
            "адрес сервера для сканера должен быть вида ipv4:port".to_owned(),
        ));
    }
    let port = parse_u16_digits(port_str).ok_or_else(|| {
        FreeVpnError::InvalidInput("адрес сервера для сканера должен быть вида ipv4:port".to_owned())
    })?;
    if port == 0 {
        return Err(FreeVpnError::InvalidInput(
            "адрес сервера для сканера должен быть вида ipv4:port".to_owned(),
        ));
    }
    Ok(())
}

fn split_host_port(ep: &str) -> Option<(&str, &str)> {
    if let Some(rest) = ep.strip_prefix('[') {
        let close = rest.find(']')?;
        let host = &rest[..close];
        let port = rest[close + 1..].strip_prefix(':')?;
        return Some((host, port));
    }
    let (host, port) = ep.rsplit_once(':')?;
    if host.contains(':') {
        return None;
    }
    Some((host, port))
}

#[derive(Deserialize)]
struct RegPeer {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    public_key: String,
}

#[derive(Deserialize, Default)]
struct RegAddrs {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    v4: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    v6: String,
}

#[derive(Deserialize, Default)]
struct RegIface {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    addresses: RegAddrs,
}

#[derive(Deserialize, Default)]
struct RegConfig {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    client_id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    peers: Vec<RegPeer>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    interface: RegIface,
}

#[derive(Deserialize, Default)]
struct RegResp {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    token: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    warp_enabled: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    account: AccountMeta,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    config: RegConfig,
}

fn finalize_registration_response(
    r: RegResp,
    priv_b64: &str,
    pub_b64: &str,
    now_unix: i64,
) -> Result<WarpAccount, FreeVpnError> {
    if r.id.is_empty() || r.token.is_empty() {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: в ответе нет id/token".to_owned(),
        ));
    }
    if !is_valid_registration_id(&r.id) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный id регистрации".to_owned(),
        ));
    }
    if has_control_bytes(&r.token) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный token регистрации".to_owned(),
        ));
    }
    if has_control_bytes(&r.account.account_type) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный тип аккаунта".to_owned(),
        ));
    }

    let peer_public_key = match r.config.peers.first().map(|p| p.public_key.as_str()) {
        Some(raw) if !raw.is_empty() => canonical_base64(raw, 32).ok_or_else(|| {
            FreeVpnError::Upstream("Cloudflare API: некорректный ключ пира".to_owned())
        })?,
        _ => WARP_PEER_PUBLIC_KEY.to_owned(),
    };

    let client_id = if r.config.client_id.is_empty() {
        String::new()
    } else {
        canonical_base64(&r.config.client_id, 3).ok_or_else(|| {
            FreeVpnError::Upstream("Cloudflare API: некорректный client_id".to_owned())
        })?
    };

    let address_v4 = if r.config.interface.addresses.v4.is_empty() {
        DEFAULT_TUNNEL_IPV4.to_owned()
    } else {
        let addr = r
            .config
            .interface
            .addresses
            .v4
            .parse::<Ipv4Addr>()
            .map_err(|_| {
                FreeVpnError::Upstream("Cloudflare API: некорректный IPv4-адрес".to_owned())
            })?;
        if addr.is_unspecified()
            || addr.is_loopback()
            || addr.is_link_local()
            || addr.is_multicast()
            || addr.is_broadcast()
        {
            return Err(FreeVpnError::Upstream(
                "Cloudflare API: недопустимый IPv4-адрес".to_owned(),
            ));
        }
        addr.to_string()
    };

    let address_v6 = normalize_imported_ipv6(&r.config.interface.addresses.v6).map_err(|_| {
        FreeVpnError::Upstream("Cloudflare API: некорректный IPv6-адрес".to_owned())
    })?;

    let is_plus = r.account.is_warp_plus();
    let license = if is_plus {
        let trimmed = r.account.license.trim();
        if has_control_bytes(trimmed) {
            return Err(FreeVpnError::Upstream(
                "Cloudflare API: некорректный ключ лицензии".to_owned(),
            ));
        }
        trimmed.to_owned()
    } else {
        String::new()
    };

    Ok(WarpAccount {
        id: r.id,
        token: r.token,
        private_key: priv_b64.to_owned(),
        public_key: pub_b64.to_owned(),
        peer_public_key,
        address_v4,
        address_v6,
        client_id,
        account_type: r.account.account_type,
        warp_plus: is_plus,
        license_unverified: false,
        has_token: true,
        imported: false,
        license,
        created_at_unix: now_unix,
        token_origin: TokenOrigin::Official,
    })
}

pub(crate) fn registration_status(body: &[u8]) -> Result<(String, String, bool), FreeVpnError> {
    let r: RegResp = serde_json::from_slice(body).map_err(|e| {
        FreeVpnError::Upstream(format!(
            "Cloudflare API: разбор ответа: строка {}, колонка {}",
            e.line(),
            e.column()
        ))
    })?;
    if r.id.is_empty() || r.token.is_empty() {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: в ответе нет id/token".to_owned(),
        ));
    }
    if !is_valid_registration_id(&r.id) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный id регистрации".to_owned(),
        ));
    }
    if has_control_bytes(&r.token) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный token регистрации".to_owned(),
        ));
    }
    Ok((r.id, r.token, r.warp_enabled))
}

/// Предварительная запись аккаунта сразу после ответа `POST /reg` (для записи на диск до `PATCH`).
pub(crate) fn preliminary_registration_account(
    id: String,
    token: String,
    priv_b64: &str,
    pub_b64: &str,
    now_unix: i64,
    token_origin: TokenOrigin,
) -> WarpAccount {
    WarpAccount {
        id,
        token,
        private_key: priv_b64.to_owned(),
        public_key: pub_b64.to_owned(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        address_v4: DEFAULT_TUNNEL_IPV4.to_owned(),
        address_v6: String::new(),
        client_id: String::new(),
        account_type: "free".to_owned(),
        warp_plus: false,
        license_unverified: false,
        has_token: true,
        imported: false,
        license: String::new(),
        created_at_unix: now_unix,
        token_origin,
    }
}

pub(crate) fn parse_registration_response_with_patch(
    reg_body: &[u8],
    patch_body: Option<&[u8]>,
    priv_b64: &str,
    pub_b64: &str,
    now_unix: i64,
) -> Result<(WarpAccount, bool), FreeVpnError> {
    let mut r: RegResp = serde_json::from_slice(reg_body).map_err(|e| {
        FreeVpnError::Upstream(format!(
            "Cloudflare API: разбор ответа: строка {}, колонка {}",
            e.line(),
            e.column()
        ))
    })?;
    if r.id.is_empty() || r.token.is_empty() {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: в ответе нет id/token".to_owned(),
        ));
    }
    if !is_valid_registration_id(&r.id) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный id регистрации".to_owned(),
        ));
    }
    if has_control_bytes(&r.token) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный token регистрации".to_owned(),
        ));
    }
    let needs_warp_enable = !r.warp_enabled;
    if needs_warp_enable
        && let Some(pb) = patch_body
        && !pb.iter().all(u8::is_ascii_whitespace)
    {
        let mut patched: RegResp = serde_json::from_slice(pb).map_err(|e| {
            FreeVpnError::Upstream(format!(
                "Cloudflare API: разбор ответа PATCH: строка {}, колонка {}",
                e.line(),
                e.column()
            ))
        })?;
        if !patched.config.peers.is_empty() {
            patched.id = r.id;
            patched.token = r.token;
            r = patched;
        }
    }
    let acct = finalize_registration_response(r, priv_b64, pub_b64, now_unix)?;
    Ok((acct, needs_warp_enable))
}

/// Разбирает ответ успешного `PATCH /reg/{id} {"key": ...}`.
/// Пустое тело (например 204 или 200 `""`) принимается, как в 2.x.
pub(crate) fn parse_rotation_account_response(
    body: &[u8],
    existing: &WarpAccount,
    priv_b64: &str,
    pub_b64: &str,
    now_unix: i64,
) -> Result<WarpAccount, FreeVpnError> {
    let r: RegResp = if body.iter().all(u8::is_ascii_whitespace) {
        RegResp::default()
    } else {
        serde_json::from_slice(body).map_err(|e| {
            FreeVpnError::Upstream(format!(
                "Cloudflare API: разбор ответа: строка {}, колонка {}",
                e.line(),
                e.column()
            ))
        })?
    };
    let raw_type_empty = r.account.account_type.trim().is_empty();
    let raw_no_quota = r.account.quota == 0 && r.account.premium_data == 0;
    let peer_public_key = match r.config.peers.first().map(|p| p.public_key.as_str()) {
        Some(raw) if !raw.is_empty() => canonical_base64(raw, 32)
            .unwrap_or_else(|| existing.peer_public_key.clone()),
        _ => existing.peer_public_key.clone(),
    };
    let client_id = if r.config.client_id.is_empty() {
        existing.client_id.clone()
    } else {
        canonical_base64(&r.config.client_id, 3).unwrap_or_else(|| existing.client_id.clone())
    };
    let address_v4 = if r.config.interface.addresses.v4.is_empty() {
        existing.address_v4.clone()
    } else {
        normalize_tunnel_ipv4(&r.config.interface.addresses.v4)
            .unwrap_or_else(|_| existing.address_v4.clone())
    };
    let address_v6 = if r.config.interface.addresses.v6.is_empty() {
        existing.address_v6.clone()
    } else {
        normalize_imported_ipv6(&r.config.interface.addresses.v6)
            .unwrap_or_else(|_| existing.address_v6.clone())
    };
    let (account_type, warp_plus, license_unverified, license) = if raw_type_empty && raw_no_quota {
        (
            existing.account_type.clone(),
            existing.warp_plus,
            existing.license_unverified,
            existing.license.clone(),
        )
    } else {
        let plus = r.account.is_warp_plus();
        let lic = if plus && !r.account.license.trim().is_empty() {
            r.account.license.trim().to_owned()
        } else if plus {
            existing.license.clone()
        } else {
            String::new()
        };
        (r.account.account_type, plus, false, lic)
    };

    Ok(WarpAccount {
        id: existing.id.clone(),
        token: existing.token.clone(),
        private_key: priv_b64.to_owned(),
        public_key: pub_b64.to_owned(),
        peer_public_key,
        address_v4,
        address_v6,
        client_id,
        account_type,
        warp_plus,
        license_unverified,
        has_token: true,
        imported: false,
        license,
        created_at_unix: now_unix,
        token_origin: existing.token_origin.clone(),
    })
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub(super) fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    if !s.len().is_multiple_of(2) {
        return Err("нечётная длина hex-строки".to_owned());
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let hi = hex_nibble(chunk[0]).ok_or_else(|| "некорректный hex-символ".to_owned())?;
        let lo = hex_nibble(chunk[1]).ok_or_else(|| "некорректный hex-символ".to_owned())?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
