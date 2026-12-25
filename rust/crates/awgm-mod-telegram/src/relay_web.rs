//! Веб-слой `tproxy`: отрисовка страницы-моста, классификация запросов по
//! секретам и публичный сайт/loopback-апстрим.
//!
//! Страница-мост повторяет Go `tproxy/bridge/page.go` байт-в-байт вместе с
//! исходным JS и CSP. Сканирование запросов повторяет `tproxy/server/secrets.go`
//! и закрывает утечку подлинных секретов в публичный обработчик. Публичная
//! выдача статических файлов и loopback HTTP-апстрима соответствует
//! `tproxy/server/site.go` и публичной части `tproxy/server/server.go`.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Component, Path};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

use crate::address::{
    parse_loopback_http_upstream, validate_base_path, validate_tproxy_hostname, wire_base,
};
use crate::config::{MAX_CARRIER_BATCH_BYTES, ValidatedTproxyConfig};
use crate::relay_http::{Request, Response};
use crate::relay_token::Tokens;
use crate::relay_types::{Fault, Profile};

#[path = "relay_stream.rs"]
mod relay_stream;

/// Политика разрешений для страницы-моста (из `bridge/page.go`).
pub const PERMISSIONS_POLICY: &str = "accelerometer=(), autoplay=(), camera=(), clipboard-read=(), clipboard-write=(), display-capture=(), encrypted-media=(), fullscreen=(), geolocation=(), gyroscope=(), hid=(), idle-detection=(), magnetometer=(), microphone=(), midi=(), payment=(), picture-in-picture=(), publickey-credentials-create=(), publickey-credentials-get=(), screen-wake-lock=(), serial=(), usb=(), web-share=(), xr-spatial-tracking=()";

const BRIDGE_TEMPLATE: &str = include_str!("relay_web_bridge.html");

const BUILTIN_FALLBACK_HTML: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Service</title></head><body><h1>Welcome</h1></body></html>\n";

const MAX_HTTP_RESPONSE_BODY: usize = 64 * 1024 * 1024;

const BRIDGE_PLACEHOLDERS: [&str; 5] = [
    "__NONCE__",
    "__RELAY_BASE__",
    "__BOOTSTRAP__",
    "__CARRIER_MODE__",
    "__BATCH_LIMIT__",
];

/// Отрисованная страница-мост и её CSP.
#[derive(Clone)]
pub struct Page {
    /// HTML-документ с подставленными nonce, адресом, bootstrap и режимом.
    pub html: Vec<u8>,
    /// Значение заголовка `Content-Security-Policy`.
    pub csp: String,
}

impl std::fmt::Debug for Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Page")
            .field("html", &"[REDACTED]")
            .field("csp", &self.csp)
            .finish()
    }
}

/// Отрисовывает страницу-мост по Go `bridge.Render` (`bridge/page.go`).
///
/// Проверяет `host`, `base_path`, `mode` и `batch`; nonce — 18 случайных байт
/// в base64url без дополнения. Ошибка замены плейсхолдеров закрывает отдачу.
pub fn render(
    host: &str,
    base_path: &str,
    bootstrap: &str,
    mode: &str,
    batch: usize,
) -> Result<Page, Fault> {
    validate_tproxy_hostname(host).map_err(|_| Fault::Protocol)?;
    validate_base_path(base_path).map_err(|_| Fault::Protocol)?;
    if batch == 0 || batch > MAX_CARRIER_BATCH_BYTES as usize {
        return Err(Fault::Protocol);
    }
    if !matches!(
        mode,
        "https" | "https-lanes" | "websocket" | "websocket-lanes"
    ) {
        return Err(Fault::Protocol);
    }

    let mut nonce_bytes = [0u8; 18];
    getrandom::getrandom(&mut nonce_bytes).map_err(|_| Fault::Io)?;
    let nonce = URL_SAFE_NO_PAD.encode(nonce_bytes);

    let relay_base = json_string(&format!("https://{host}{}", wire_base(base_path)))?;
    let token_json = json_string(bootstrap)?;
    let mode_json = json_string(mode)?;
    let batch_text = batch.to_string();

    let mut body = BRIDGE_TEMPLATE.to_owned();
    let replacements = [
        ("__NONCE__", nonce.as_str()),
        ("__RELAY_BASE__", relay_base.as_str()),
        ("__BOOTSTRAP__", token_json.as_str()),
        ("__CARRIER_MODE__", mode_json.as_str()),
        ("__BATCH_LIMIT__", batch_text.as_str()),
    ];
    for &(placeholder, value) in &replacements {
        body = body.replace(placeholder, value);
    }
    if BRIDGE_PLACEHOLDERS
        .iter()
        .any(|placeholder| body.contains(placeholder))
    {
        return Err(Fault::Protocol);
    }

    let csp = format!(
        "default-src 'none'; base-uri 'none'; child-src 'none'; connect-src 'self' wss://{host}; font-src 'none'; form-action 'none'; frame-ancestors http://127.0.0.1:*; frame-src 'none'; img-src 'none'; manifest-src 'none'; media-src 'none'; object-src 'none'; script-src 'nonce-{nonce}'; style-src 'none'; worker-src 'none'; sandbox allow-same-origin allow-scripts"
    );

    Ok(Page {
        html: body.into_bytes(),
        csp,
    })
}

fn json_string(value: &str) -> Result<String, Fault> {
    serde_json::to_string(value).map_err(|_| Fault::Protocol)
}

/// Классифицирует запрос по Go `hasInternalSecret` + `bridgeProfile` для корневого `base_path = ""`.
///
/// Для непустого `base_path` используйте [`scan_with_base`].
pub fn scan(
    method: &str,
    uri: &str,
    headers: &[(String, String)],
    profiles: &[Profile],
    tokens: &Tokens,
) -> Result<Option<Profile>, Fault> {
    scan_with_base("", method, uri, headers, profiles, tokens)
}

/// Классифицирует запрос по Go `hasInternalSecret` + `bridgeProfile` с точной сверкой `base_path` (`B54`, `B63`).
///
/// Возвращает `Ok(Some(profile))` только для точного GET-запроса страницы-моста
/// по пути `wire_base(base_path)` с capability профиля; `Err(Fault::Authentication)` —
/// если в метаданных запроса найден подлинный внутренний секрет (Authorization,
/// протокол WebSocket, путь, query, имя или значение любого заголовка), но это не
/// страница-мост на настроенном `base_path`; `Ok(None)` — обычный публичный запрос.
pub fn scan_with_base(
    base_path: &str,
    method: &str,
    uri: &str,
    headers: &[(String, String)],
    profiles: &[Profile],
    tokens: &Tokens,
) -> Result<Option<Profile>, Fault> {
    let expected_base = wire_base(base_path);
    if let Some(profile) = bridge_match(&expected_base, method, uri, profiles) {
        return Ok(Some(profile));
    }
    if has_internal_secret(uri, headers, profiles, tokens) {
        return Err(Fault::Authentication);
    }
    Ok(None)
}

fn bridge_match(
    expected_base: &str,
    method: &str,
    uri: &str,
    profiles: &[Profile],
) -> Option<Profile> {
    if method != "GET" {
        return None;
    }
    let (path, query) = split_uri(uri);
    if path != expected_base {
        return None;
    }
    let text = query.strip_prefix("bridge=")?;
    if text.len() != 43 || query.len() != "bridge=".len() + 43 {
        return None;
    }
    let decoded = URL_SAFE_NO_PAD.decode(text.as_bytes()).ok()?;
    if decoded.len() != 32 || URL_SAFE_NO_PAD.encode(decoded.as_slice()) != text {
        return None;
    }
    let mut capability = [0u8; 32];
    capability.copy_from_slice(&decoded);
    profiles
        .iter()
        .find(|profile| profile.capability == capability)
        .cloned()
}

fn has_internal_secret(
    uri: &str,
    headers: &[(String, String)],
    profiles: &[Profile],
    tokens: &Tokens,
) -> bool {
    if carrier_credential(headers, tokens) {
        return true;
    }
    if contains_secret(uri, profiles, tokens) {
        return true;
    }
    headers.iter().any(|(name, value)| {
        contains_secret(name, profiles, tokens) || contains_secret(value, profiles, tokens)
    })
}

fn carrier_credential(headers: &[(String, String)], tokens: &Tokens) -> bool {
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("Authorization")
            && let Some((decoded, token)) = bearer_credential(value)
            && (tokens.signed(&decoded) || tokens.classify(token).is_some())
        {
            return true;
        }
    }
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("Sec-WebSocket-Protocol") {
            continue;
        }
        for protocol in value.split(',') {
            if let Some(token) = websocket_token(protocol.trim())
                && let Some(decoded) = decode_canonical_token(token)
                && (tokens.signed(&decoded) || tokens.classify(token).is_some())
            {
                return true;
            }
        }
    }
    false
}

fn bearer_credential(value: &str) -> Option<([u8; 32], &str)> {
    if !value.starts_with("Bearer ") || value.bytes().filter(|&byte| byte == b' ').count() != 1 {
        return None;
    }
    let token = &value["Bearer ".len()..];
    let decoded = decode_canonical_token(token)?;
    Some((decoded, token))
}

fn decode_canonical_token(token: &str) -> Option<[u8; 32]> {
    let decoded = URL_SAFE_NO_PAD.decode(token.as_bytes()).ok()?;
    if decoded.len() != 32 || URL_SAFE_NO_PAD.encode(decoded.as_slice()) != token {
        return None;
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&decoded);
    Some(out)
}

fn websocket_token(protocol: &str) -> Option<&str> {
    if let Some(token) = protocol.strip_prefix("tproxy-v1.") {
        return if token.is_empty() { None } else { Some(token) };
    }
    let rest = protocol.strip_prefix("tproxy-lane-v1.")?;
    let (token, lane_text) = rest.split_once('.')?;
    if token.is_empty() {
        return None;
    }
    let lane = canonical_u64(lane_text)?;
    if lane == 0 || lane > 0xFF_FFFF {
        return None;
    }
    Some(token)
}

fn canonical_u64(value: &str) -> Option<u64> {
    if value.is_empty() || (value.len() > 1 && value.starts_with('0')) || value.starts_with('+') {
        return None;
    }
    let parsed: u64 = value.parse().ok()?;
    if parsed.to_string() != value {
        return None;
    }
    Some(parsed)
}

fn contains_secret(text: &str, profiles: &[Profile], tokens: &Tokens) -> bool {
    let decoded;
    let data: &[u8] = if text.as_bytes().contains(&b'%') {
        decoded = percent_decode(text.as_bytes());
        &decoded
    } else {
        text.as_bytes()
    };
    let mut start = 0usize;
    let mut index = 0usize;
    while index <= data.len() {
        if index < data.len() && base64_byte(data[index]) {
            index += 1;
            continue;
        }
        if contains_secret_in_run(&data[start..index], profiles, tokens) {
            return true;
        }
        start = index + 1;
        index += 1;
    }
    false
}

fn base64_byte(byte: u8) -> bool {
    matches!(
        byte,
        b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_'
    )
}

fn contains_secret_in_run(run: &[u8], profiles: &[Profile], tokens: &Tokens) -> bool {
    const WINDOW_CHARS: usize = 43;
    const WINDOW_BYTES: usize = 32;
    if run.len() < WINDOW_CHARS {
        return false;
    }
    for phase in 0..4 {
        if phase + WINDOW_CHARS > run.len() {
            break;
        }
        let mut chars = &run[phase..];
        if chars.len() % 4 == 1 {
            chars = &chars[..chars.len() - 1];
        }
        let Some(decoded) = decode_b64url_lenient(chars) else {
            continue;
        };
        let mut offset = 0usize;
        while offset + WINDOW_BYTES <= decoded.len() {
            let value = &decoded[offset..offset + WINDOW_BYTES];
            if tokens.classify_raw(value).is_some()
                || profiles
                    .iter()
                    .any(|profile| value == profile.capability.as_slice())
            {
                return true;
            }
            offset += 3;
        }
    }
    false
}

// Повторяет нестрогое декодирование Go base64.RawURLEncoding: ненулевые
// хвостовые биты последнего символа допустимы.
fn decode_b64url_lenient(input: &[u8]) -> Option<Vec<u8>> {
    if input.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(input.len() / 4 * 3 + 2);
    let mut index = 0usize;
    while index + 4 <= input.len() {
        let first = base64_value(input[index])?;
        let second = base64_value(input[index + 1])?;
        let third = base64_value(input[index + 2])?;
        let fourth = base64_value(input[index + 3])?;
        out.push((first << 2 | second >> 4) as u8);
        out.push(((second & 0x0f) << 4 | third >> 2) as u8);
        out.push(((third & 0x03) << 6 | fourth) as u8);
        index += 4;
    }
    match input.len() - index {
        0 => {}
        2 => {
            let first = base64_value(input[index])?;
            let second = base64_value(input[index + 1])?;
            out.push((first << 2 | second >> 4) as u8);
        }
        3 => {
            let first = base64_value(input[index])?;
            let second = base64_value(input[index + 1])?;
            let third = base64_value(input[index + 2])?;
            out.push((first << 2 | second >> 4) as u8);
            out.push(((second & 0x0f) << 4 | third >> 2) as u8);
        }
        _ => return None,
    }
    Some(out)
}

fn base64_value(byte: u8) -> Option<u32> {
    let value = match byte {
        b'A'..=b'Z' => byte - b'A',
        b'a'..=b'z' => byte - b'a' + 26,
        b'0'..=b'9' => byte - b'0' + 52,
        b'-' => 62,
        b'_' => 63,
        _ => return None,
    };
    Some(u32::from(value))
}

fn percent_decode(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut index = 0usize;
    while index < input.len() {
        if input[index] == b'%'
            && index + 2 < input.len()
            && let (Some(high), Some(low)) =
                (hex_digit(input[index + 1]), hex_digit(input[index + 2]))
        {
            out.push(high << 4 | low);
            index += 3;
            continue;
        }
        out.push(input[index]);
        index += 1;
    }
    out
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Отдаёт публичный ответ по Go `servePublic` (`server.go`, `site.go`) без тела.
pub fn public(
    cfg: &ValidatedTproxyConfig,
    method: &str,
    uri: &str,
    headers: &[(String, String)],
) -> Response {
    public_with_body(cfg, method, uri, headers, &[])
}

/// Отдаёт публичный ответ с телом запроса по Go `servePublic` (`server.go`, `site.go`).
///
/// Приоритет источников: `public_dir`, затем `public_upstream`, затем
/// `public_fallback`. Размер тела ограничен `limits.max_body_bytes`; некорректные
/// заголовки и неоднозначная длина отклоняются до обращения к апстриму. Ошибки
/// закрываются локальным ответом без эха тела, заголовков или секретов.
pub fn public_with_body(
    cfg: &ValidatedTproxyConfig,
    method: &str,
    uri: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Response {
    if body.len() as u64 > u64::from(cfg.limits.max_body_bytes) {
        return http_error_response(413, "Request Entity Too Large", method);
    }
    if validate_public_request(method, uri, headers, body.len()).is_err() {
        return http_error_response(400, "Bad Request", method);
    }
    if !cfg.public_dir.is_empty() {
        return match load_static_site(&cfg.public_dir) {
            Ok(site) => serve_static_site(&site, cfg, method, uri, headers),
            Err(()) => not_found_response(method),
        };
    }
    if !cfg.public_upstream.is_empty() {
        return proxy_public(cfg, method, uri, headers, body);
    }
    if cfg.public_fallback == "builtin" {
        let path = decoded_path(uri);
        if (method == "GET" || method == "HEAD") && (path == "/" || path == "/index.html") {
            let body = BUILTIN_FALLBACK_HTML.as_bytes();
            let response_headers = vec![
                (
                    "Content-Type".to_owned(),
                    "text/html; charset=utf-8".to_owned(),
                ),
                ("Cache-Control".to_owned(), "no-store".to_owned()),
                ("Content-Length".to_owned(), body.len().to_string()),
            ];
            return Response {
                status: 200,
                headers: response_headers,
                body: if method == "HEAD" {
                    Vec::new()
                } else {
                    body.to_vec()
                },
            };
        }
    }
    not_found_response(method)
}

fn validate_public_request(
    method: &str,
    uri: &str,
    headers: &[(String, String)],
    body_len: usize,
) -> Result<(), ()> {
    if method.is_empty() || !method.bytes().all(is_token_byte) {
        return Err(());
    }
    if uri.bytes().any(|byte| byte <= b' ' || byte == 0x7f) {
        return Err(());
    }
    let body_len = body_len as u64;
    let mut content_length: Option<u64> = None;
    let mut has_transfer_encoding = false;
    let mut host_count = 0usize;
    for (name, value) in headers {
        if name.is_empty() || !name.bytes().all(is_token_byte) {
            return Err(());
        }
        if !value.bytes().all(is_header_value_byte) {
            return Err(());
        }
        if name.eq_ignore_ascii_case("Content-Length") {
            if content_length.is_some() {
                return Err(());
            }
            let Some(length) = parse_content_length(value) else {
                return Err(());
            };
            content_length = Some(length);
        } else if name.eq_ignore_ascii_case("Transfer-Encoding") {
            has_transfer_encoding = true;
        } else if name.eq_ignore_ascii_case("Host") {
            host_count += 1;
            if value.is_empty() || value.bytes().any(|byte| byte <= b' ' || byte == 0x7f) {
                return Err(());
            }
        }
    }
    if host_count > 1 || (has_transfer_encoding && content_length.is_some()) {
        return Err(());
    }
    if let Some(length) = content_length
        && length != body_len
    {
        return Err(());
    }
    Ok(())
}

fn is_token_byte(byte: u8) -> bool {
    matches!(
        byte,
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
            | b'0'..=b'9'
            | b'A'..=b'Z'
            | b'a'..=b'z'
    )
}

fn is_header_value_byte(byte: u8) -> bool {
    byte == b'\t' || (byte >= 0x20 && byte != 0x7f)
}

fn parse_content_length(value: &str) -> Option<u64> {
    let trimmed = value.trim_matches(|character| character == ' ' || character == '\t');
    if trimmed.is_empty()
        || !trimmed.bytes().all(|byte| byte.is_ascii_digit())
        || (trimmed.len() > 1 && trimmed.starts_with('0'))
    {
        return None;
    }
    trimmed.parse().ok()
}

fn connection_tokens(headers: &[(String, String)]) -> Vec<String> {
    let mut tokens = Vec::new();
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("Connection") {
            continue;
        }
        for token in value.split(',') {
            let token = token.trim();
            if !token.is_empty() {
                tokens.push(token.to_owned());
            }
        }
    }
    tokens
}

fn header_listed_in_connection(name: &str, tokens: &[String]) -> bool {
    tokens.iter().any(|token| token.eq_ignore_ascii_case(name))
}

fn header_values<'a>(
    headers: &'a [(String, String)],
    name: &'a str,
) -> impl Iterator<Item = &'a str> + 'a {
    headers
        .iter()
        .filter(move |(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn header_first<'a>(headers: &'a [(String, String)], name: &'a str) -> Option<&'a str> {
    header_values(headers, name).next()
}

fn split_uri(uri: &str) -> (&str, &str) {
    let target = if let Some(index) = uri.find("://") {
        let after = &uri[index + 3..];
        match after.find(['/', '?']) {
            Some(position) => &after[position..],
            None => "/",
        }
    } else {
        uri
    };
    match target.find('?') {
        Some(index) => (&target[..index], &target[index + 1..]),
        None => (target, ""),
    }
}

fn decoded_path(uri: &str) -> String {
    let (path, _) = split_uri(uri);
    let bytes = percent_decode(path.as_bytes());
    match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    }
}

fn not_found_response(method: &str) -> Response {
    let body = b"404 page not found\n";
    let headers = vec![
        (
            "Content-Type".to_owned(),
            "text/plain; charset=utf-8".to_owned(),
        ),
        ("X-Content-Type-Options".to_owned(), "nosniff".to_owned()),
        ("Cache-Control".to_owned(), "no-store".to_owned()),
        ("Content-Length".to_owned(), body.len().to_string()),
    ];
    Response {
        status: 404,
        headers,
        body: if method == "HEAD" {
            Vec::new()
        } else {
            body.to_vec()
        },
    }
}

fn http_error_response(status: u16, text: &str, method: &str) -> Response {
    let body = format!("{text}\n").into_bytes();
    let headers = vec![
        (
            "Content-Type".to_owned(),
            "text/plain; charset=utf-8".to_owned(),
        ),
        ("X-Content-Type-Options".to_owned(), "nosniff".to_owned()),
        ("Content-Length".to_owned(), body.len().to_string()),
    ];
    Response {
        status,
        headers,
        body: if method == "HEAD" { Vec::new() } else { body },
    }
}

struct StaticEntry {
    body: Vec<u8>,
    content_type: String,
    mtime: Option<i64>,
    etag: String,
}

struct StaticSite {
    entries: BTreeMap<String, StaticEntry>,
    not_found_key: String,
}

impl StaticSite {
    fn index(&self) -> &StaticEntry {
        self.entries
            .get("/index.html")
            .expect("static site always has index.html")
    }

    fn not_found(&self) -> &StaticEntry {
        self.entries
            .get(&self.not_found_key)
            .expect("static site always has a not-found entry")
    }

    fn resolve(&self, request_path: &str, legacy_routes: bool) -> Option<&StaticEntry> {
        if request_path.is_empty() || !request_path.starts_with('/') {
            return None;
        }
        if clean_path(request_path) != request_path || request_path.contains('\\') {
            return None;
        }
        if let Some(entry) = self.entries.get(request_path) {
            return Some(entry);
        }
        if !legacy_routes {
            return None;
        }
        if request_path == "/favicon.ico" {
            return self.entries.get("/favicon.svg");
        }
        let last_segment = request_path.rsplit('/').next().unwrap_or("");
        if !last_segment.contains('.') {
            return self.entries.get(&format!("{request_path}.html"));
        }
        None
    }
}

fn load_static_site(root: &str) -> Result<StaticSite, ()> {
    let root_path = Path::new(root);
    let mut entries = BTreeMap::new();
    walk_static(root_path, root_path, &mut entries)?;
    if !entries.contains_key("/index.html") {
        return Err(());
    }
    let not_found_key = if entries.contains_key("/404.html") {
        "/404.html".to_owned()
    } else {
        "/index.html".to_owned()
    };
    Ok(StaticSite {
        entries,
        not_found_key,
    })
}

fn walk_static(
    root: &Path,
    directory: &Path,
    entries: &mut BTreeMap<String, StaticEntry>,
) -> Result<(), ()> {
    let reader = fs::read_dir(directory).map_err(|_| ())?;
    for item in reader {
        let item = item.map_err(|_| ())?;
        let file_type = item.file_type().map_err(|_| ())?;
        let path = item.path();
        if file_type.is_dir() {
            walk_static(root, &path, entries)?;
        } else if file_type.is_file() {
            let relative = path.strip_prefix(root).map_err(|_| ())?;
            let mut relative_text = String::new();
            for component in relative.components() {
                match component {
                    Component::Normal(part) => {
                        if !relative_text.is_empty() {
                            relative_text.push('/');
                        }
                        relative_text.push_str(part.to_str().ok_or(())?);
                    }
                    _ => return Err(()),
                }
            }
            let body = fs::read(&path).map_err(|_| ())?;
            let metadata = fs::metadata(&path).map_err(|_| ())?;
            let mtime = metadata.modified().ok().map(system_time_secs);
            let etag = sha256_etag(&body);
            entries.insert(
                format!("/{relative_text}"),
                StaticEntry {
                    content_type: content_type_for(&relative_text),
                    body,
                    mtime,
                    etag,
                },
            );
        }
    }
    Ok(())
}

fn system_time_secs(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_secs() as i64,
        Err(error) => -(error.duration().as_secs() as i64),
    }
}

fn sha256_etag(body: &[u8]) -> String {
    let digest = Sha256::digest(body);
    let mut text = String::with_capacity(66);
    text.push('"');
    for byte in digest {
        text.push(hex_char(byte >> 4));
        text.push(hex_char(byte & 0x0f));
    }
    text.push('"');
    text
}

fn hex_char(value: u8) -> char {
    char::from(b"0123456789abcdef"[usize::from(value & 0x0f)])
}

fn content_type_for(relative: &str) -> String {
    let name = relative.rsplit('/').next().unwrap_or(relative);
    let extension = name
        .rsplit_once('.')
        .map(|(_, suffix)| suffix.to_ascii_lowercase())
        .unwrap_or_default();
    let value = match extension.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/vnd.microsoft.icon",
        "txt" => "text/plain; charset=utf-8",
        "xml" => "text/xml; charset=utf-8",
        "wasm" => "application/wasm",
        "pdf" => "application/pdf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    };
    value.to_owned()
}

fn clean_path(path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let rooted = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if rooted {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_owned()
    } else {
        joined
    }
}

fn serve_static_site(
    site: &StaticSite,
    cfg: &ValidatedTproxyConfig,
    method: &str,
    uri: &str,
    headers: &[(String, String)],
) -> Response {
    let path = decoded_path(uri);
    if method == "GET" || method == "HEAD" {
        if path == "/" {
            return serve_entry(site.index(), method, headers, 200);
        }
        if let Some(entry) = site.resolve(&path, cfg.static_routes == "legacy") {
            return serve_entry(entry, method, headers, 200);
        }
    }
    serve_entry(site.not_found(), method, headers, 404)
}

fn serve_entry(
    entry: &StaticEntry,
    method: &str,
    request_headers: &[(String, String)],
    status: u16,
) -> Response {
    if status != 200 {
        let headers = vec![
            ("Content-Type".to_owned(), entry.content_type.clone()),
            ("Content-Length".to_owned(), entry.body.len().to_string()),
        ];
        return Response {
            status,
            headers,
            body: if method == "HEAD" {
                Vec::new()
            } else {
                entry.body.clone()
            },
        };
    }

    let mut headers = vec![
        ("Content-Type".to_owned(), entry.content_type.clone()),
        ("Etag".to_owned(), entry.etag.clone()),
        ("Accept-Ranges".to_owned(), "bytes".to_owned()),
    ];
    if let Some(seconds) = entry.mtime
        && seconds != 0
    {
        headers.push(("Last-Modified".to_owned(), http_date(seconds)));
    }

    if let Some(if_none_match) = header_first(request_headers, "If-None-Match")
        && etag_matches(if_none_match, &entry.etag)
    {
        return not_modified_response(headers);
    } else if let Some(if_modified_since) = header_first(request_headers, "If-Modified-Since")
        && let (Some(modified), Some(since)) = (entry.mtime, parse_http_date(if_modified_since))
        && modified <= since
    {
        return not_modified_response(headers);
    }

    let size = entry.body.len();
    if let Some(range_header) = header_first(request_headers, "Range") {
        let apply_range = match header_first(request_headers, "If-Range") {
            Some(if_range) => if_range_matches(if_range, &entry.etag, entry.mtime),
            None => true,
        };
        if apply_range {
            match parse_range(range_header, size) {
                RangeResult::Partial(start, end) => {
                    headers.push((
                        "Content-Range".to_owned(),
                        format!("bytes {start}-{end}/{size}"),
                    ));
                    headers.push(("Content-Length".to_owned(), (end - start + 1).to_string()));
                    let body = if method == "HEAD" {
                        Vec::new()
                    } else {
                        entry.body[start..=end].to_vec()
                    };
                    return Response {
                        status: 206,
                        headers,
                        body,
                    };
                }
                RangeResult::Unsatisfiable => {
                    headers.retain(|(name, _)| !name.eq_ignore_ascii_case("Content-Type"));
                    headers.push(("Content-Range".to_owned(), format!("bytes */{size}")));
                    let body = b"invalid range: failed to overlap\n";
                    headers.push((
                        "Content-Type".to_owned(),
                        "text/plain; charset=utf-8".to_owned(),
                    ));
                    headers.push(("X-Content-Type-Options".to_owned(), "nosniff".to_owned()));
                    headers.push(("Content-Length".to_owned(), body.len().to_string()));
                    return Response {
                        status: 416,
                        headers,
                        body: if method == "HEAD" {
                            Vec::new()
                        } else {
                            body.to_vec()
                        },
                    };
                }
            }
        }
    }

    headers.push(("Content-Length".to_owned(), size.to_string()));
    Response {
        status: 200,
        headers,
        body: if method == "HEAD" {
            Vec::new()
        } else {
            entry.body.clone()
        },
    }
}

fn not_modified_response(mut headers: Vec<(String, String)>) -> Response {
    headers.retain(|(name, _)| {
        !name.eq_ignore_ascii_case("Content-Type")
            && !name.eq_ignore_ascii_case("Content-Length")
            && !name.eq_ignore_ascii_case("Content-Encoding")
    });
    Response {
        status: 304,
        headers,
        body: Vec::new(),
    }
}

enum RangeResult {
    Partial(usize, usize),
    Unsatisfiable,
}

fn parse_range(value: &str, size: usize) -> RangeResult {
    let Some(spec) = value.trim().strip_prefix("bytes=") else {
        return RangeResult::Unsatisfiable;
    };
    if spec.contains(',') {
        return RangeResult::Unsatisfiable;
    }
    let Some((start_text, end_text)) = spec.split_once('-') else {
        return RangeResult::Unsatisfiable;
    };
    if start_text.is_empty() {
        let Ok(suffix) = end_text.trim().parse::<usize>() else {
            return RangeResult::Unsatisfiable;
        };
        if suffix == 0 || size == 0 {
            return RangeResult::Unsatisfiable;
        }
        let start = size.saturating_sub(suffix);
        return RangeResult::Partial(start, size - 1);
    }
    let Ok(start) = start_text.trim().parse::<usize>() else {
        return RangeResult::Unsatisfiable;
    };
    if start >= size {
        return RangeResult::Unsatisfiable;
    }
    let end = if end_text.trim().is_empty() {
        size - 1
    } else {
        let Ok(requested) = end_text.trim().parse::<usize>() else {
            return RangeResult::Unsatisfiable;
        };
        if requested < start {
            return RangeResult::Unsatisfiable;
        }
        requested.min(size - 1)
    };
    RangeResult::Partial(start, end)
}

fn etag_matches(list: &str, etag: &str) -> bool {
    let target = etag.strip_prefix("W/").unwrap_or(etag);
    for candidate in list.split(',') {
        let candidate = candidate.trim();
        if candidate == "*" {
            return true;
        }
        let candidate = candidate.strip_prefix("W/").unwrap_or(candidate);
        if candidate == target {
            return true;
        }
    }
    false
}

fn if_range_matches(value: &str, etag: &str, mtime: Option<i64>) -> bool {
    let value = value.trim();
    if value.starts_with('"') || value.starts_with("W/") {
        return !value.starts_with("W/") && !etag.starts_with("W/") && value == etag;
    }
    match (parse_http_date(value), mtime) {
        (Some(since), Some(modified)) => modified <= since,
        _ => false,
    }
}

fn http_date(seconds: i64) -> String {
    const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = seconds.div_euclid(86_400);
    let rem = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let weekday = WEEKDAYS[(days + 4).rem_euclid(7) as usize];
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;
    format!(
        "{weekday}, {day:02} {} {year:04} {hour:02}:{minute:02}:{second:02} GMT",
        MONTHS[(month - 1) as usize]
    )
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = (if year >= 0 { year } else { year - 399 }) / 400;
    let year_of_era = year - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * mp + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn parse_http_date(value: &str) -> Option<i64> {
    let text = value.trim();
    if let Some((_, rest)) = text.split_once(',') {
        let rest = rest.trim();
        if rest.contains('-') {
            parse_rfc850_date(rest)
        } else {
            parse_imf_fixdate(rest)
        }
    } else {
        parse_ansic_date(text)
    }
}

fn parse_imf_fixdate(text: &str) -> Option<i64> {
    let parts: Vec<&str> = text.split_whitespace().collect();
    if parts.len() != 5 || !parts[4].eq_ignore_ascii_case("GMT") {
        return None;
    }
    let day = parts[0].parse::<i64>().ok()?;
    let month = month_number(parts[1])?;
    let year = parts[2].parse::<i64>().ok()?;
    let (hour, minute, second) = parse_time_of_day(parts[3])?;
    Some(date_to_unix(year, month, day, hour, minute, second))
}

fn parse_rfc850_date(text: &str) -> Option<i64> {
    let parts: Vec<&str> = text.split_whitespace().collect();
    if parts.len() != 3 || !parts[2].eq_ignore_ascii_case("GMT") {
        return None;
    }
    let mut date_parts = parts[0].split('-');
    let day = date_parts.next()?.parse::<i64>().ok()?;
    let month = month_number(date_parts.next()?)?;
    let short_year = date_parts.next()?.parse::<i64>().ok()?;
    if date_parts.next().is_some() {
        return None;
    }
    let year = if short_year >= 69 {
        1900 + short_year
    } else {
        2000 + short_year
    };
    let (hour, minute, second) = parse_time_of_day(parts[1])?;
    Some(date_to_unix(year, month, day, hour, minute, second))
}

fn parse_ansic_date(text: &str) -> Option<i64> {
    let parts: Vec<&str> = text.split_whitespace().collect();
    if parts.len() != 5 {
        return None;
    }
    let month = month_number(parts[1])?;
    let day = parts[2].parse::<i64>().ok()?;
    let (hour, minute, second) = parse_time_of_day(parts[3])?;
    let year = parts[4].parse::<i64>().ok()?;
    Some(date_to_unix(year, month, day, hour, minute, second))
}

fn date_to_unix(year: i64, month: i64, day: i64, hour: i64, minute: i64, second: i64) -> i64 {
    days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second
}

fn month_number(text: &str) -> Option<i64> {
    match text.to_ascii_lowercase().as_str() {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

fn parse_time_of_day(text: &str) -> Option<(i64, i64, i64)> {
    let mut parts = text.split(':');
    let hour = parts.next()?.parse::<i64>().ok()?;
    let minute = parts.next()?.parse::<i64>().ok()?;
    let second = parts.next()?.parse::<i64>().ok()?;
    if parts.next().is_some()
        || !(0..24).contains(&hour)
        || !(0..60).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    Some((hour, minute, second))
}

fn loop_detected(cfg: &ValidatedTproxyConfig, headers: &[(String, String)]) -> bool {
    let hops: Vec<&str> = header_values(headers, "X-Awgm-Proxy-Hop").collect();
    if hops.len() >= 6 {
        return true;
    }
    let self_hop = format!("tproxy:{}", cfg.listen);
    hops.iter()
        .any(|hop| hop.split(',').any(|part| part.trim() == self_hop))
}

fn proxy_public(
    cfg: &ValidatedTproxyConfig,
    method: &str,
    uri: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Response {
    if loop_detected(cfg, headers) {
        return http_error_response(507, "Loop Detected", method);
    }
    let Ok(address) = parse_loopback_http_upstream(&cfg.public_upstream) else {
        return http_error_response(502, "Bad Gateway", method);
    };
    match forward_http(address, cfg, method, uri, headers, body) {
        Ok((status, response_headers, response_body)) => Response {
            status,
            headers: response_headers,
            body: response_body,
        },
        Err(()) => http_error_response(502, "Bad Gateway", method),
    }
}

/// Потоково отдаёт ответ настоящего loopback-апстрима в `out`.
///
/// Возвращает `None`, если запрос должен обрабатываться буферизованным
/// публичным путём (статический сайт, fallback, ошибка валидации, петля или
/// недействительный адрес апстрима).
pub(crate) fn stream_public<W: Write>(
    cfg: &ValidatedTproxyConfig,
    req: &Request,
    headers: &[(String, String)],
    out: &mut W,
    close: bool,
    http10: bool,
) -> Option<std::io::Result<bool>> {
    if req.body.len() as u64 > u64::from(cfg.limits.max_body_bytes)
        || validate_public_request(&req.method, &req.uri, headers, req.body.len()).is_err()
        || !cfg.public_dir.is_empty()
        || cfg.public_upstream.is_empty()
        || loop_detected(cfg, headers)
    {
        return None;
    }
    let Ok(address) = parse_loopback_http_upstream(&cfg.public_upstream) else {
        return None;
    };
    Some(stream_loopback(
        address, cfg, req, headers, out, close, http10,
    ))
}

fn stream_loopback<W: Write>(
    address: SocketAddr,
    cfg: &ValidatedTproxyConfig,
    req: &Request,
    headers: &[(String, String)],
    out: &mut W,
    close: bool,
    http10: bool,
) -> std::io::Result<bool> {
    let mut reader = match prepare_upstream_request(cfg, &req.method, &req.uri, headers, &req.body)
        .and_then(|request| send_upstream_request(address, &request))
    {
        Ok(reader) => reader,
        Err(()) => {
            let mut empty = std::io::empty();
            return relay_stream::forward(&mut empty, out, &req.method, close, http10);
        }
    };
    relay_stream::forward(&mut reader, out, &req.method, close, http10)
}

type UpstreamReply = (u16, Vec<(String, String)>, Vec<u8>);

struct UpstreamRequest<'a> {
    head: String,
    body: &'a [u8],
}

fn prepare_upstream_request<'a>(
    cfg: &ValidatedTproxyConfig,
    method: &str,
    uri: &str,
    headers: &[(String, String)],
    body: &'a [u8],
) -> Result<UpstreamRequest<'a>, ()> {
    if method.is_empty() || method.bytes().any(|byte| byte <= b' ' || byte == 0x7f) {
        return Err(());
    }
    let target = request_target(uri);
    if target
        .bytes()
        .any(|byte| byte == b'\r' || byte == b'\n' || byte == 0)
    {
        return Err(());
    }
    let host = header_first(headers, "Host").unwrap_or(cfg.public_hostname.as_str());
    if host.is_empty() || host.bytes().any(|byte| byte <= b' ' || byte == 0x7f) {
        return Err(());
    }
    let listed_connection = connection_tokens(headers);

    let mut request = String::new();
    request.push_str(method);
    request.push(' ');
    request.push_str(&target);
    request.push_str(" HTTP/1.1\r\nHost: ");
    request.push_str(host);
    request.push_str("\r\n");
    for (name, value) in headers {
        if is_hop_header(name)
            || header_listed_in_connection(name, &listed_connection)
            || name.eq_ignore_ascii_case("Host")
            || name.eq_ignore_ascii_case("Content-Length")
            || name.eq_ignore_ascii_case("Trailer")
        {
            continue;
        }
        if name.is_empty()
            || name
                .bytes()
                .any(|byte| byte == b':' || byte == b'\r' || byte == b'\n' || byte <= b' ')
        {
            return Err(());
        }
        if value
            .bytes()
            .any(|byte| byte == b'\r' || byte == b'\n' || byte == 0)
        {
            return Err(());
        }
        request.push_str(name);
        request.push_str(": ");
        request.push_str(value);
        request.push_str("\r\n");
    }
    if !body.is_empty() || matches!(method, "POST" | "PUT" | "PATCH") {
        request.push_str("Content-Length: ");
        request.push_str(&body.len().to_string());
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    Ok(UpstreamRequest {
        head: request,
        body,
    })
}

fn send_upstream_request(
    address: SocketAddr,
    upstream: &UpstreamRequest<'_>,
) -> Result<BufReader<TcpStream>, ()> {
    let mut stream =
        TcpStream::connect_timeout(&address, Duration::from_secs(5)).map_err(|_| ())?;
    let timeout = Some(Duration::from_secs(10));
    stream.set_read_timeout(timeout).map_err(|_| ())?;
    stream.set_write_timeout(timeout).map_err(|_| ())?;
    stream.write_all(upstream.head.as_bytes()).map_err(|_| ())?;
    if !upstream.body.is_empty() {
        stream.write_all(upstream.body).map_err(|_| ())?;
    }
    stream.flush().map_err(|_| ())?;
    Ok(BufReader::new(stream))
}

fn forward_http(
    address: SocketAddr,
    cfg: &ValidatedTproxyConfig,
    method: &str,
    uri: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Result<UpstreamReply, ()> {
    let upstream = prepare_upstream_request(cfg, method, uri, headers, body)?;
    let mut reader = send_upstream_request(address, &upstream)?;
    read_http_response(&mut reader, method)
}

fn is_hop_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("Connection")
        || name.eq_ignore_ascii_case("Proxy-Connection")
        || name.eq_ignore_ascii_case("Keep-Alive")
        || name.eq_ignore_ascii_case("Proxy-Authenticate")
        || name.eq_ignore_ascii_case("Proxy-Authorization")
        || name.eq_ignore_ascii_case("Transfer-Encoding")
        || name.eq_ignore_ascii_case("TE")
        || name.eq_ignore_ascii_case("Trailer")
        || name.eq_ignore_ascii_case("Upgrade")
}

fn request_target(uri: &str) -> String {
    if uri.is_empty() {
        return "/".to_owned();
    }
    if uri == "*" || uri.starts_with('/') {
        return uri.to_owned();
    }
    if let Some(index) = uri.find("://") {
        let after = &uri[index + 3..];
        if let Some(position) = after.find(['/', '?']) {
            if after.as_bytes()[position] == b'/' {
                return after[position..].to_owned();
            }
            return format!("/{}", &after[position..]);
        }
        return "/".to_owned();
    }
    format!("/{uri}")
}

fn read_http_response<R: BufRead>(reader: &mut R, method: &str) -> Result<UpstreamReply, ()> {
    let status_line = read_http_line(reader)?.ok_or(())?;
    let status_text = String::from_utf8_lossy(&status_line);
    let mut parts = status_text.split_whitespace();
    let version = parts.next().ok_or(())?;
    if !version.starts_with("HTTP/") {
        return Err(());
    }
    let status: u16 = parts.next().ok_or(())?.parse().map_err(|_| ())?;

    let mut raw_headers = Vec::new();
    loop {
        let line = read_http_line(reader)?.ok_or(())?;
        if line.is_empty() {
            break;
        }
        let text = String::from_utf8_lossy(&line);
        let Some((name, value)) = text.split_once(':') else {
            continue;
        };
        raw_headers.push((
            name.trim().to_owned(),
            value
                .trim_matches(|character| character == ' ' || character == '\t')
                .to_owned(),
        ));
        if raw_headers.len() > 1024 {
            return Err(());
        }
    }

    let chunked = raw_headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("Transfer-Encoding")
            && value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case("chunked"))
    });
    let content_length = raw_headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("Content-Length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok());
    let no_body = method.eq_ignore_ascii_case("HEAD")
        || status == 204
        || status == 304
        || (100..200).contains(&status);

    let mut body = Vec::new();
    if !no_body {
        if chunked {
            body = read_chunked_body(reader)?;
        } else if let Some(length) = content_length {
            if length > MAX_HTTP_RESPONSE_BODY {
                return Err(());
            }
            body.resize(length, 0);
            reader.read_exact(&mut body).map_err(|_| ())?;
        } else {
            let mut limited = (&mut *reader).take((MAX_HTTP_RESPONSE_BODY + 1) as u64);
            limited.read_to_end(&mut body).map_err(|_| ())?;
            if body.len() > MAX_HTTP_RESPONSE_BODY {
                return Err(());
            }
        }
    }

    let response_connection = connection_tokens(&raw_headers);
    let mut out_headers = Vec::with_capacity(raw_headers.len());
    for (name, value) in raw_headers {
        if is_hop_header(&name)
            || header_listed_in_connection(&name, &response_connection)
            || (chunked && name.eq_ignore_ascii_case("Content-Length"))
        {
            continue;
        }
        out_headers.push((name, value));
    }
    Ok((status, out_headers, body))
}

fn read_chunked_body<R: BufRead>(reader: &mut R) -> Result<Vec<u8>, ()> {
    let mut body = Vec::new();
    loop {
        let line = read_http_line(reader)?.ok_or(())?;
        let text = String::from_utf8_lossy(&line);
        let size_part = text.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_part, 16).map_err(|_| ())?;
        if size == 0 {
            loop {
                let trailer = read_http_line(reader)?.ok_or(())?;
                if trailer.is_empty() {
                    break;
                }
            }
            break;
        }
        if body.len().saturating_add(size) > MAX_HTTP_RESPONSE_BODY {
            return Err(());
        }
        let start = body.len();
        body.resize(start + size, 0);
        reader.read_exact(&mut body[start..]).map_err(|_| ())?;
        let mut crlf = [0u8; 2];
        reader.read_exact(&mut crlf).map_err(|_| ())?;
        if &crlf != b"\r\n" {
            return Err(());
        }
    }
    Ok(body)
}

fn read_http_line<R: BufRead>(reader: &mut R) -> Result<Option<Vec<u8>>, ()> {
    let mut line = Vec::new();
    let read = reader.read_until(b'\n', &mut line).map_err(|_| ())?;
    if read == 0 {
        return Ok(None);
    }
    if line.len() > 64 * 1024 {
        return Err(());
    }
    while line
        .last()
        .is_some_and(|byte| *byte == b'\n' || *byte == b'\r')
    {
        line.pop();
    }
    Ok(Some(line))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CarrierMode, ProfileLimits, TproxyLimits, TproxyTimeouts};
    use crate::relay_token::Kind;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn http_date_roundtrip() {
        let seconds = date_to_unix(2020, 1, 2, 3, 4, 5);
        assert_eq!(parse_http_date(&http_date(seconds)), Some(seconds));
        assert_eq!(http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
    }

    fn test_profile(capability: [u8; 32]) -> Profile {
        Profile {
            name: "default".to_owned(),
            backend: "127.0.0.1:2398".to_owned(),
            carrier_mode: CarrierMode::Https,
            capability,
            limits: ProfileLimits::default(),
        }
    }

    fn base_config(
        public_dir: String,
        public_upstream: String,
        public_fallback: String,
        static_routes: String,
    ) -> ValidatedTproxyConfig {
        ValidatedTproxyConfig {
            public_hostname: "proxy.example.com".to_owned(),
            base_path: String::new(),
            listen: "127.0.0.1:8080".to_owned(),
            admin_listen: "127.0.0.1:8081".to_owned(),
            public_dir,
            public_upstream,
            public_fallback,
            static_routes,
            token_key_file: String::new(),
            profiles_file: String::new(),
            enable_pprof: false,
            limits: TproxyLimits::default(),
            timeouts: TproxyTimeouts::default(),
        }
    }

    fn response_header<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
        response
            .headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn temp_dir(label: &str) -> std::path::PathBuf {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "awgm-relay-web-{label}-{}-{counter}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn render_binds_nonce_csp_and_configuration() {
        let page = render(
            "proxy.example.com",
            "",
            "bootstrap-token",
            "https",
            2 * 1024 * 1024,
        )
        .expect("render");
        let body = String::from_utf8(page.html).expect("utf8");
        let nonce_start =
            body.find("script nonce=\"").expect("script nonce") + "script nonce=\"".len();
        let nonce_end = nonce_start + body[nonce_start..].find('"').expect("nonce end");
        let nonce = &body[nonce_start..nonce_end];
        assert_eq!(nonce.len(), 24);
        assert!(page.csp.contains(&format!("script-src 'nonce-{nonce}'")));
        assert!(page.csp.contains("frame-ancestors http://127.0.0.1:*"));
        assert!(page.csp.contains("worker-src 'none'"));
        assert!(page.csp.contains("sandbox allow-same-origin allow-scripts"));
        assert!(body.contains("relayBase=\"https://proxy.example.com/\""));
        assert!(body.contains("bootstrap=\"bootstrap-token\""));
        assert!(body.contains("carrierMode=\"https\""));
        assert!(body.contains("batchLimit=2097152"));
        assert!(body.contains("mode:'same-origin',credentials:'omit'"));
        assert!(body.contains("cache:'no-store',redirect:'error',referrerPolicy:'no-referrer'"));
        assert!(body.contains("t:'tproxy-android-init',v:1,nonce:androidNonce"));
        assert!(!body.contains("__NONCE__"));
        assert!(!body.contains("__BOOTSTRAP__"));
        assert!(!body.contains("__BATCH_LIMIT__"));
        assert!(PERMISSIONS_POLICY.contains("autoplay=()"));
        assert!(PERMISSIONS_POLICY.contains("clipboard-read=()"));
    }

    #[test]
    fn render_embeds_base_path_and_supported_modes() {
        let page = render(
            "proxy.example.com",
            "kecjyr5ti4qtvquhyva43e5h24",
            "token",
            "https-lanes",
            512 * 1024,
        )
        .expect("render");
        let body = String::from_utf8(page.html).expect("utf8");
        assert!(
            body.contains("relayBase=\"https://proxy.example.com/kecjyr5ti4qtvquhyva43e5h24/\"")
        );
        assert!(body.contains("carrierMode=\"https-lanes\""));
        for mode in ["https", "https-lanes", "websocket", "websocket-lanes"] {
            let page = render("proxy.example.com", "", "token", mode, 1024 * 1024).expect("mode");
            let body = String::from_utf8(page.html).expect("utf8");
            assert!(body.contains(&format!("carrierMode=\"{mode}\"")));
        }
    }

    #[test]
    fn render_rejects_invalid_arguments() {
        assert!(render("Proxy.Example.com", "", "token", "https", 1024).is_err());
        assert!(render("proxy.example.com/x", "", "token", "https", 1024).is_err());
        assert!(render("proxy.example.com", "/bad", "token", "https", 1024).is_err());
        assert!(render("proxy.example.com", "", "token", "invalid", 1024).is_err());
        assert!(render("proxy.example.com", "", "token", "https", 0).is_err());
        assert!(
            render(
                "proxy.example.com",
                "",
                "token",
                "https",
                MAX_CARRIER_BATCH_BYTES as usize + 1
            )
            .is_err()
        );
    }

    #[test]
    fn scan_recognizes_exact_bridge_and_rejects_secret_leaks() {
        let capability = [7u8; 32];
        let capability_text = URL_SAFE_NO_PAD.encode(capability);
        let profiles = [test_profile(capability)];
        let tokens = Tokens::new([9u8; 32]);
        let uri = format!("/?bridge={capability_text}");

        let matched = scan("GET", &uri, &[], &profiles, &tokens).expect("scan");
        assert_eq!(
            matched.map(|profile| profile.name),
            Some("default".to_owned())
        );

        for target in [
            format!("/?bridge={capability_text}&extra=1"),
            format!("/?bridge=wrong&bridge={capability_text}"),
            format!("/wrong/{capability_text}"),
            format!("/api/v1/up?bridge={capability_text}"),
            format!(
                "/?bridge=%{:02x}{}",
                capability_text.as_bytes()[0],
                &capability_text[1..]
            ),
        ] {
            assert!(matches!(
                scan("GET", &target, &[], &profiles, &tokens),
                Err(Fault::Authentication)
            ));
        }
        assert!(matches!(
            scan("POST", &uri, &[], &profiles, &tokens),
            Err(Fault::Authentication)
        ));
        let unknown = "/?bridge=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        assert!(
            scan("GET", unknown, &[], &profiles, &tokens)
                .expect("scan")
                .is_none()
        );
    }

    #[test]
    fn scan_with_base_enforces_exact_base_path_and_rejects_other_paths() {
        let capability = [0x42u8; 32];
        let capability_text = URL_SAFE_NO_PAD.encode(capability);
        let profiles = [test_profile(capability)];
        let tokens = Tokens::new([0x24u8; 32]);

        let exact = format!("/foo/?bridge={capability_text}");
        let matched = scan_with_base("foo", "GET", &exact, &[], &profiles, &tokens).expect("scan");
        assert_eq!(matched.map(|p| p.name), Some("default".to_owned()));

        // Корень, другой односегментный путь и экранированный путь не проходят мост.
        for bad in [
            format!("/?bridge={capability_text}"),
            format!("/bar/?bridge={capability_text}"),
            format!("/foo?bridge={capability_text}"),
            format!("/%66oo/?bridge={capability_text}"),
            format!("/foo/sub/?bridge={capability_text}"),
        ] {
            assert!(
                matches!(
                    scan_with_base("foo", "GET", &bad, &[], &profiles, &tokens),
                    Err(Fault::Authentication)
                ),
                "unexpected match for {bad}"
            );
        }
    }

    #[test]
    fn scan_rejects_authentic_carrier_credentials_and_header_leaks() {
        let capability = [3u8; 32];
        let profiles = [test_profile(capability)];
        let tokens = Tokens::new([5u8; 32]);
        let (bootstrap, _) = tokens.issue(Kind::Bootstrap).expect("bootstrap");
        let (session, _) = tokens.issue(Kind::Session).expect("session");
        assert!(matches!(
            scan(
                "POST",
                "/api/v1/up",
                &[("Authorization".to_owned(), format!("Bearer {bootstrap}"))],
                &profiles,
                &tokens
            ),
            Err(Fault::Authentication)
        ));
        assert!(matches!(
            scan(
                "GET",
                "/api/v1/ws",
                &[(
                    "Sec-WebSocket-Protocol".to_owned(),
                    format!("chat, tproxy-lane-v1.{session}.17")
                )],
                &profiles,
                &tokens
            ),
            Err(Fault::Authentication)
        ));
        let capability_text = URL_SAFE_NO_PAD.encode(capability);
        assert!(matches!(
            scan(
                "GET",
                "/",
                &[(
                    "Cookie".to_owned(),
                    format!("x=y; bridge={capability_text}")
                )],
                &profiles,
                &tokens
            ),
            Err(Fault::Authentication)
        ));
        assert!(matches!(
            scan(
                "HEAD",
                &format!("/wrong/?bridge={capability_text}"),
                &[],
                &profiles,
                &tokens
            ),
            Err(Fault::Authentication)
        ));
        let unsigned = "A".repeat(43);
        let public = scan(
            "POST",
            "/api/v1/up",
            &[("Authorization".to_owned(), format!("Bearer {unsigned}"))],
            &profiles,
            &tokens,
        )
        .expect("scan");
        assert!(public.is_none());
    }

    #[test]
    fn scan_finds_secret_at_every_offset_in_base64_run() {
        let capability = [0x5au8; 32];
        let capability_text = URL_SAFE_NO_PAD.encode(capability);
        let profiles = [test_profile(capability)];
        let tokens = Tokens::new([0x11u8; 32]);
        let (bootstrap, _) = tokens.issue(Kind::Bootstrap).expect("bootstrap");
        let filler = "Zq9_-xY0aB3cD4eF5gH6";
        for secret in [capability_text.as_str(), bootstrap.as_str()] {
            for before in 0..9 {
                for after in 0..6 {
                    let text = format!("x {}{}{} y", &filler[..before], secret, &filler[..after]);
                    let headers = [("X-Unexpected".to_owned(), text)];
                    assert!(matches!(
                        scan("GET", "/", &headers, &profiles, &tokens),
                        Err(Fault::Authentication)
                    ));
                }
            }
        }
    }

    #[test]
    fn public_serves_static_site_conditionals_ranges_and_aliases() {
        let dir = temp_dir("static");
        fs::write(dir.join("index.html"), b"<h1>index</h1>").expect("write index");
        fs::write(dir.join("404.html"), b"<h1>missing</h1>").expect("write 404");
        fs::write(
            dir.join("about.html"),
            b"<!doctype html><title>About</title>",
        )
        .expect("write about");
        fs::write(
            dir.join("favicon.svg"),
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
        )
        .expect("write favicon");
        let dir_text = dir.to_string_lossy().into_owned();
        let cfg = base_config(dir_text, String::new(), String::new(), "legacy".to_owned());

        let index = public(&cfg, "GET", "/", &[]);
        assert_eq!(index.status, 200);
        assert_eq!(index.body.as_slice(), &b"<h1>index</h1>"[..]);
        assert_eq!(
            response_header(&index, "Content-Type"),
            Some("text/html; charset=utf-8")
        );
        assert_eq!(response_header(&index, "Accept-Ranges"), Some("bytes"));
        let etag = response_header(&index, "Etag").expect("etag").to_owned();
        assert!(response_header(&index, "Last-Modified").is_some());

        let conditional = public(
            &cfg,
            "GET",
            "/",
            &[("If-None-Match".to_owned(), etag.clone())],
        );
        assert_eq!(conditional.status, 304);
        let other = public(
            &cfg,
            "GET",
            "/about.html",
            &[("If-None-Match".to_owned(), etag)],
        );
        assert_eq!(other.status, 200);

        let about = public(&cfg, "GET", "/about", &[]);
        assert_eq!(about.status, 200);
        assert_eq!(
            about.body.as_slice(),
            &b"<!doctype html><title>About</title>"[..]
        );
        let about_etag = response_header(&about, "Etag").expect("etag").to_owned();
        let ranged = public(
            &cfg,
            "GET",
            "/about.html",
            &[
                ("Range".to_owned(), "bytes=2-7".to_owned()),
                ("If-Range".to_owned(), about_etag),
            ],
        );
        assert_eq!(ranged.status, 206);
        assert_eq!(ranged.body.as_slice(), &b"doctyp"[..]);
        assert_eq!(
            response_header(&ranged, "Content-Range"),
            Some("bytes 2-7/35")
        );

        let stale = public(
            &cfg,
            "GET",
            "/about.html",
            &[
                ("Range".to_owned(), "bytes=2-7".to_owned()),
                ("If-Range".to_owned(), "\"old\"".to_owned()),
            ],
        );
        assert_eq!(stale.status, 200);
        assert_eq!(stale.body, about.body);

        let favicon = public(&cfg, "GET", "/favicon.ico", &[]);
        assert_eq!(favicon.status, 200);
        assert_eq!(
            response_header(&favicon, "Content-Type"),
            Some("image/svg+xml")
        );

        let missing = public(&cfg, "GET", "/nonexistent", &[]);
        assert_eq!(missing.status, 404);
        assert_eq!(missing.body.as_slice(), &b"<h1>missing</h1>"[..]);

        let head = public(&cfg, "HEAD", "/", &[]);
        assert_eq!(head.status, 200);
        assert!(head.body.is_empty());
        assert_eq!(response_header(&head, "Content-Length"), Some("14"));

        let exact_cfg = base_config(
            dir.to_string_lossy().into_owned(),
            String::new(),
            String::new(),
            "exact".to_owned(),
        );
        let exact_alias = public(&exact_cfg, "GET", "/about", &[]);
        assert_eq!(exact_alias.status, 404);
        assert_eq!(exact_alias.body.as_slice(), &b"<h1>missing</h1>"[..]);
        let exact_favicon = public(&exact_cfg, "GET", "/favicon.ico", &[]);
        assert_eq!(exact_favicon.status, 404);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn public_serves_builtin_fallback_and_not_found() {
        let cfg = base_config(
            String::new(),
            String::new(),
            "builtin".to_owned(),
            "exact".to_owned(),
        );
        let root = public(&cfg, "GET", "/", &[]);
        assert_eq!(root.status, 200);
        assert_eq!(root.body.as_slice(), BUILTIN_FALLBACK_HTML.as_bytes());
        assert_eq!(response_header(&root, "Cache-Control"), Some("no-store"));
        let index = public(&cfg, "HEAD", "/index.html", &[]);
        assert_eq!(index.status, 200);
        assert!(index.body.is_empty());
        let expected_length = BUILTIN_FALLBACK_HTML.len().to_string();
        assert_eq!(
            response_header(&index, "Content-Length"),
            Some(expected_length.as_str())
        );
        let post = public(&cfg, "POST", "/", &[]);
        assert_eq!(post.status, 404);
        let query = public(&cfg, "GET", "/?bridge=unknown", &[]);
        assert_eq!(query.status, 200);
        let missing = public(&cfg, "GET", "/missing", &[]);
        assert_eq!(missing.status, 404);
        assert_eq!(missing.body.as_slice(), &b"404 page not found\n"[..]);
        assert_eq!(response_header(&missing, "Cache-Control"), Some("no-store"));
    }

    #[test]
    fn public_proxies_loopback_upstream_and_blocks_loops() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("addr");
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream);
            let mut captured = String::new();
            loop {
                let mut line = String::new();
                let read = reader.read_line(&mut line).expect("read request");
                if read == 0 || line == "\r\n" || line == "\n" {
                    break;
                }
                captured.push_str(&line);
            }
            let mut stream = reader.into_inner();
            stream
                .write_all(
                    b"HTTP/1.1 201 Created\r\nContent-Type: text/plain\r\nX-Public: yes\r\nContent-Length: 5\r\nConnection: close\r\n\r\nalive",
                )
                .expect("write response");
            captured
        });
        let cfg = base_config(
            String::new(),
            format!("http://{address}"),
            String::new(),
            "exact".to_owned(),
        );
        let headers = [
            ("Host".to_owned(), "proxy.example.com".to_owned()),
            ("Authorization".to_owned(), "Bearer public".to_owned()),
            ("X-Awgm-Proxy-Hop".to_owned(), "other".to_owned()),
        ];
        let response = public(&cfg, "GET", "/article?id=7", &headers);
        assert_eq!(response.status, 201);
        assert_eq!(response.body.as_slice(), &b"alive"[..]);
        assert_eq!(response_header(&response, "X-Public"), Some("yes"));
        let captured = server.join().expect("join");
        assert!(captured.starts_with("GET /article?id=7 HTTP/1.1\r\n"));
        assert!(captured.contains("Host: proxy.example.com\r\n"));
        assert!(captured.contains("Authorization: Bearer public\r\n"));
        assert!(captured.contains("X-Awgm-Proxy-Hop: other\r\n"));

        let looped = public(
            &cfg,
            "GET",
            "/",
            &[(
                "X-Awgm-Proxy-Hop".to_owned(),
                "tproxy:127.0.0.1:8080".to_owned(),
            )],
        );
        assert_eq!(looped.status, 507);
        assert_eq!(looped.body.as_slice(), &b"Loop Detected\n"[..]);
        let too_many = vec![("X-Awgm-Proxy-Hop".to_owned(), "a".to_owned()); 6];
        assert_eq!(public(&cfg, "GET", "/", &too_many).status, 507);

        let broken = base_config(
            String::new(),
            "http://127.0.0.1:0".to_owned(),
            String::new(),
            "exact".to_owned(),
        );
        let failed = public(&broken, "GET", "/", &[]);
        assert_eq!(failed.status, 502);
        assert_eq!(failed.body.as_slice(), &b"Bad Gateway\n"[..]);
    }

    struct CapturedRequest {
        head: String,
        body: Vec<u8>,
    }

    fn spawn_capturing_backend(
        connections: usize,
    ) -> (SocketAddr, std::thread::JoinHandle<Vec<CapturedRequest>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("addr");
        let handle = std::thread::spawn(move || {
            let mut captured = Vec::with_capacity(connections);
            for _ in 0..connections {
                let (stream, _) = listener.accept().expect("accept");
                let mut reader = BufReader::new(stream);
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    let read = reader.read_line(&mut line).expect("read line");
                    if read == 0 || line == "\r\n" || line == "\n" {
                        break;
                    }
                    head.push_str(&line);
                }
                let content_length = head
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        if name.eq_ignore_ascii_case("Content-Length") {
                            value.trim().parse::<usize>().ok()
                        } else {
                            None
                        }
                    })
                    .unwrap_or(0);
                let mut body = vec![0u8; content_length];
                if content_length > 0 {
                    reader.read_exact(&mut body).expect("read body");
                }
                let mut stream = reader.into_inner();
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                    .expect("write response");
                captured.push(CapturedRequest { head, body });
            }
            captured
        });
        (address, handle)
    }

    #[test]
    fn public_forwards_methods_bodies_and_canonical_framing() {
        let cases = [
            ("GET", "/upload?x=1", "upload-GET"),
            ("HEAD", "/upload?x=1", "upload-HEAD"),
            ("POST", "/upload?x=1", "upload-POST"),
            ("OPTIONS", "/upload?x=1", "upload-OPTIONS"),
            ("PUT", "/upload?x=1", "upload-PUT"),
            ("PATCH", "/upload?x=1", "upload-PATCH"),
            ("DELETE", "/upload?x=1", "upload-DELETE"),
            ("POST", "/empty-post", ""),
            ("DELETE", "/empty-delete", ""),
        ];
        let (address, server) = spawn_capturing_backend(cases.len());
        let cfg = base_config(
            String::new(),
            format!("http://{address}"),
            String::new(),
            "exact".to_owned(),
        );
        let base_headers = vec![
            ("Host".to_owned(), "proxy.example.com".to_owned()),
            (
                "Content-Type".to_owned(),
                "application/octet-stream".to_owned(),
            ),
            ("X-Upload".to_owned(), "yes".to_owned()),
            ("Authorization".to_owned(), "Bearer first".to_owned()),
            ("Authorization".to_owned(), "Bearer second".to_owned()),
        ];
        for &(method, uri, body_text) in &cases {
            let mut headers = base_headers.clone();
            headers.push(("Content-Length".to_owned(), body_text.len().to_string()));
            let response = public_with_body(&cfg, method, uri, &headers, body_text.as_bytes());
            assert_eq!(response.status, 200, "{method} {uri}");
            if method == "HEAD" {
                assert!(response.body.is_empty());
            } else {
                assert_eq!(response.body.as_slice(), &b"ok"[..]);
            }
        }
        let captured = server.join().expect("join");
        assert_eq!(captured.len(), cases.len());
        for (index, &(method, uri, body_text)) in cases.iter().enumerate() {
            let captured = &captured[index];
            assert!(
                captured
                    .head
                    .starts_with(&format!("{method} {uri} HTTP/1.1\r\n"))
            );
            assert!(captured.head.contains("Host: proxy.example.com\r\n"));
            assert!(
                captured
                    .head
                    .contains("Content-Type: application/octet-stream\r\n")
            );
            assert!(captured.head.contains("X-Upload: yes\r\n"));
            assert!(captured.head.contains("Authorization: Bearer first\r\n"));
            assert!(captured.head.contains("Authorization: Bearer second\r\n"));
            assert!(!captured.head.contains("Connection:"));
            assert_eq!(captured.body.as_slice(), body_text.as_bytes());
            if body_text.is_empty() {
                if method == "POST" {
                    assert!(captured.head.contains("Content-Length: 0\r\n"));
                } else {
                    assert!(
                        !captured
                            .head
                            .to_ascii_lowercase()
                            .contains("content-length:")
                    );
                }
            } else {
                assert!(
                    captured
                        .head
                        .contains(&format!("Content-Length: {}\r\n", body_text.len()))
                );
                assert_eq!(
                    captured
                        .head
                        .to_ascii_lowercase()
                        .matches("content-length:")
                        .count(),
                    1
                );
            }
        }
    }

    #[test]
    fn public_strips_hop_headers_and_rejects_ambiguous_framing() {
        let (address, server) = spawn_capturing_backend(1);
        let cfg = base_config(
            String::new(),
            format!("http://{address}"),
            String::new(),
            "exact".to_owned(),
        );
        let headers = vec![
            ("Host".to_owned(), "proxy.example.com".to_owned()),
            ("Connection".to_owned(), "keep-alive, X-Hop".to_owned()),
            ("Keep-Alive".to_owned(), "timeout=5".to_owned()),
            ("X-Hop".to_owned(), "hop-value".to_owned()),
            ("X-Keep".to_owned(), "kept".to_owned()),
            ("TE".to_owned(), "trailers".to_owned()),
            ("Trailer".to_owned(), "X-Trailer".to_owned()),
            ("Transfer-Encoding".to_owned(), "chunked".to_owned()),
            ("Upgrade".to_owned(), "websocket".to_owned()),
            (
                "Proxy-Authorization".to_owned(),
                "Basic secret-proxy".to_owned(),
            ),
            ("Proxy-Authenticate".to_owned(), "Basic".to_owned()),
        ];
        let body = b"upload body";
        let response = public_with_body(&cfg, "POST", "/upload", &headers, body);
        assert_eq!(response.status, 200);
        let captured = server.join().expect("join");
        assert_eq!(captured.len(), 1);
        let head = &captured[0].head;
        assert_eq!(captured[0].body.as_slice(), &body[..]);
        for forbidden in [
            "Connection:",
            "Keep-Alive:",
            "X-Hop:",
            "TE:",
            "Trailer:",
            "Transfer-Encoding:",
            "Upgrade:",
            "Proxy-Authorization:",
            "Proxy-Authenticate:",
        ] {
            assert!(
                !head.contains(forbidden),
                "forwarded forbidden header {forbidden}: {head}"
            );
        }
        assert!(head.contains("X-Keep: kept\r\n"));
        assert!(head.contains("Content-Length: 11\r\n"));
        assert_eq!(
            head.to_ascii_lowercase().matches("content-length:").count(),
            1
        );

        let invalid_cfg = base_config(
            String::new(),
            "http://127.0.0.1:1".to_owned(),
            String::new(),
            "exact".to_owned(),
        );
        let invalid_cases = [
            vec![
                ("Content-Length".to_owned(), "4".to_owned()),
                ("Content-Length".to_owned(), "4".to_owned()),
            ],
            vec![("Content-Length".to_owned(), "5".to_owned())],
            vec![
                ("Content-Length".to_owned(), "4".to_owned()),
                ("Transfer-Encoding".to_owned(), "chunked".to_owned()),
            ],
            vec![("Content-Length".to_owned(), "04".to_owned())],
            vec![("Content-Length".to_owned(), "4, 4".to_owned())],
            vec![("X-Bad".to_owned(), "value\r\nInjected: 1".to_owned())],
            vec![("Bad Name".to_owned(), "value".to_owned())],
            vec![
                ("Host".to_owned(), "a.example".to_owned()),
                ("Host".to_owned(), "b.example".to_owned()),
            ],
        ];
        for headers in invalid_cases {
            let response = public_with_body(&invalid_cfg, "POST", "/", &headers, b"body");
            assert_eq!(response.status, 400);
            let text = String::from_utf8_lossy(&response.body);
            assert!(!text.contains("body"));
            assert!(!text.contains("Injected"));
        }
    }

    #[test]
    fn public_bounds_uploads_and_fallback_never_echoes_body() {
        let mut cfg = base_config(
            String::new(),
            String::new(),
            "builtin".to_owned(),
            "exact".to_owned(),
        );
        cfg.limits.max_body_bytes = 8;
        let allowed = public_with_body(&cfg, "POST", "/", &[], b"12345678");
        assert_eq!(allowed.status, 404);
        let secret = "super-secret";
        let oversized = public_with_body(&cfg, "POST", "/", &[], secret.as_bytes());
        assert_eq!(oversized.status, 413);
        assert!(!String::from_utf8_lossy(&oversized.body).contains(secret));
        let fallback = public_with_body(&cfg, "POST", "/", &[], b"123456");
        assert_eq!(fallback.status, 404);
        assert!(!String::from_utf8_lossy(&fallback.body).contains("123456"));
        assert_eq!(
            response_header(&fallback, "Cache-Control"),
            Some("no-store")
        );

        let mut broken = base_config(
            String::new(),
            "http://127.0.0.1:0".to_owned(),
            String::new(),
            "exact".to_owned(),
        );
        broken.limits.max_body_bytes = 64;
        let failed = public_with_body(&broken, "POST", "/", &[], b"secret-failure");
        assert_eq!(failed.status, 502);
        assert!(!String::from_utf8_lossy(&failed.body).contains("secret-failure"));

        let wrapped = public(&cfg, "GET", "/", &[]);
        assert_eq!(wrapped.status, 200);
    }
}
