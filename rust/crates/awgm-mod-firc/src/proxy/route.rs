//! Какие пути API FIRC прокси пропускает и какие из них меняют данные (B15, B16, B19, B20).

const V1_PREFIX: &str = "/api/m/firc/v1";

/// Маршрут после проверки пути и списков (B15, B16, B19, B20).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// Канонический путь у демона: `/api/v1/...` с исходным кодированием.
    pub upstream_path: String,
    /// Запрос может изменить данные FIRC (B19).
    pub mutating: bool,
    /// Существующий SSE синхронизации списков (B20).
    pub sse: bool,
}

/// Отказ проверки пути до сокета (B16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteError {
    /// Обход каталога, закодированный разделитель, NUL, кривой путь — 400.
    InvalidPath,
    /// Явно запрещённое семейство (`/auth*`, `/system/restart`, `/system/update*`,
    /// `/system/hooks/*`) — 403.
    Forbidden,
    /// Маршрут вне разрешённого списка — 404.
    NotFound,
}

/// Проверяет путь запроса к модулю и возвращает маршрут демона.
pub fn classify(raw_path: &str, method: &str) -> Result<Route, RouteError> {
    let sub_raw = raw_path
        .strip_prefix(V1_PREFIX)
        .ok_or(RouteError::InvalidPath)?;
    if sub_raw.is_empty() || !sub_raw.starts_with('/') {
        return Err(RouteError::InvalidPath);
    }
    let decoded = decode_path(sub_raw).ok_or(RouteError::InvalidPath)?;
    if decoded == "/" {
        return Err(RouteError::InvalidPath);
    }
    let segments: Vec<&str> = decoded[1..].split('/').collect();
    if segments.iter().any(|s| s.is_empty() || *s == "." || *s == "..") {
        return Err(RouteError::InvalidPath);
    }
    if forbidden(&decoded) {
        return Err(RouteError::Forbidden);
    }
    if !allowed(&decoded) {
        return Err(RouteError::NotFound);
    }
    let sse = method == "GET" && is_sync_events(&segments);
    let mutating = is_mutating(method, &decoded);
    Ok(Route {
        upstream_path: format!("/api/v1{sub_raw}"),
        mutating,
        sse,
    })
}

fn decode_path(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'%' {
            let hi = hex(*bytes.get(i + 1)?)?;
            let lo = hex(*bytes.get(i + 2)?)?;
            let decoded = (hi << 4) | lo;
            // Закодированные разделители, NUL и управляющие символы запрещены.
            if decoded == b'/'
                || decoded == b'\\'
                || decoded == 0
                || decoded == b'?'
                || decoded == b'#'
                || decoded == b'%'
                || decoded < 0x20
                || decoded == 0x7f
            {
                return None;
            }
            out.push(decoded);
            i += 3;
        } else {
            if byte == b'\\' || byte == 0 || byte < 0x20 || byte == 0x7f {
                return None;
            }
            out.push(byte);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn forbidden(path: &str) -> bool {
    path.starts_with("/auth")
        || path == "/system/restart"
        || path.starts_with("/system/restart/")
        || path.starts_with("/system/update")
        || path.starts_with("/system/hooks")
}

fn allowed(path: &str) -> bool {
    path == "/groups"
        || path.starts_with("/groups/")
        || path == "/tunnels"
        || path.starts_with("/tunnels/")
        || path == "/strategies"
        || path.starts_with("/strategies/")
        || path == "/strategy-files"
        || path.starts_with("/strategy-files/")
        || matches!(
            path,
            "/strategy-check"
                | "/strategy-finds"
                | "/system/settings"
                | "/system/dnsproxy"
                | "/system/hosts"
                | "/system/pool"
                | "/system/policies"
                | "/system/resolvers"
                | "/system/netfilter"
                | "/system/autolist"
                | "/system/dnsstats"
                | "/system/capture"
                | "/system/interfaces"
                | "/system/config/save"
                | "/system/events"
        )
        || path.starts_with("/system/autolist/")
        || path.starts_with("/system/events/")
}

fn is_sync_events(segments: &[&str]) -> bool {
    segments.len() == 4
        && segments[0] == "groups"
        && segments[2] == "sync"
        && segments[3] == "events"
}

/// Не меняют данные только чтения, предпросмотр и проба туннеля, разбор стратегий и их проверка
/// (`DELETE` — стоп). `autolist/check` выключает правила, `autolist/probe` может добавить домен,
/// `config/save` пишет файл. `/strategies/parse` — разбор только для `POST`: `DELETE` удаляет
/// стратегию с именем `parse` (маршрут `/strategies/{name}`).
fn is_mutating(method: &str, path: &str) -> bool {
    if matches!(method, "GET" | "HEAD" | "OPTIONS") {
        return false;
    }
    match path {
        "/tunnels/preview" | "/tunnels/probe" | "/strategy-check" => false,
        "/strategies/parse" => method != "POST",
        _ => true,
    }
}
