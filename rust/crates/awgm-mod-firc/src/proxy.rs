//! Прозрачный прокси существующего API FIRC (`/api/m/firc/v1/...` →
//! `/api/v1/...` на Unix-сокете `fircd`) и SSE синхронизации списков (B15–B20).
//!
//! Прокси открывает только перечисленные семейства маршрутов, отклоняет обход
//! путей и закодированные разделители до сокета, не передаёт `Cookie` и
//! `Authorization` панели, не возвращает `Set-Cookie` демона. Тела, заголовки и
//! ответы не логируются. Поток SSE открывается только при зрителе панели и
//! закрывается при его исчезновении или обрыве клиента.

use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll};

use awgm_proto::core::Core;
use awgm_proto::error::ErrorBody;
use awgm_proto::events::Publish;
use awgm_proto::{HEADER_CORE_VERSION, HEADER_MODULE};
use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::header::{
    self, HeaderMap, HeaderName, HeaderValue,
};
use axum::http::{StatusCode, Uri, Version};
use axum::response::Response;
use futures_core::Stream;
use hyper_util::rt::TokioIo;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};

use awgm_proto::log;

/// Сокет существующего демона FIRC (B10, B15).
pub const DEFAULT_SOCKET: &str = "/tmp/firc/firc.sock";
/// Ресурс инвалидации данных FIRC (B18, B19).
pub const RESOURCE_DATA: &str = "firc.data";
/// Причина инвалидации: путь и идентификаторы в событие не попадают (B17).
const INVALIDATE_REASON: &str = "v1";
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
        || matches!(
            path,
            "/system/settings"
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

fn is_mutating(method: &str, path: &str) -> bool {
    if matches!(method, "GET" | "HEAD" | "OPTIONS") {
        return false;
    }
    if method == "POST"
        && matches!(
            path,
            "/tunnels/preview"
                | "/tunnels/probe"
                | "/system/autolist/probe"
                | "/system/autolist/check"
                | "/system/config/save"
        )
    {
        return false;
    }
    true
}

/// Состояние прокси: сокет `fircd` и признак зрителя панели из `viewers`.
pub struct Proxy {
    socket: PathBuf,
    viewers: watch::Sender<bool>,
}

impl Proxy {
    pub fn new(socket: PathBuf) -> Self {
        let (viewers, _) = watch::channel(false);
        Self { socket, viewers }
    }

    /// Обновляет наличие зрителя панели (`CoreEvent::Viewers`).
    pub fn set_viewers(&self, present: bool) {
        self.viewers.send_replace(present);
    }

    pub fn viewers(&self) -> bool {
        *self.viewers.borrow()
    }

    pub async fn handle(&self, req: Request, core: &Core) -> Response {
        let method = req.method().as_str().to_owned();
        let raw_path = req.uri().path().to_owned();
        let route = match classify(&raw_path, &method) {
            Ok(route) => route,
            Err(error) => return route_failure(error),
        };
        if req.headers().contains_key(header::UPGRADE) {
            return failure(StatusCode::BAD_REQUEST, "firc.upgrade_unsupported", "WebSocket не поддержан");
        }
        let viewer_rx = if route.sse {
            let rx = self.viewers.subscribe();
            if !self.viewers() {
                return failure(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "firc.viewer_required",
                    "поток FIRC доступен только при открытой панели",
                );
            }
            Some(rx)
        } else {
            None
        };
        let uri = match upstream_uri(&route.upstream_path, req.uri().query()) {
            Some(uri) => uri,
            None => return failure(StatusCode::BAD_REQUEST, "firc.invalid_path", "недопустимый путь API FIRC"),
        };
        let stream = match UnixStream::connect(&self.socket).await {
            Ok(stream) => stream,
            Err(_) => return upstream_failure(),
        };
        let (mut sender, conn) = match hyper::client::conn::http1::handshake(TokioIo::new(stream)).await {
            Ok(pair) => pair,
            Err(_) => return upstream_failure(),
        };
        tokio::spawn(async move {
            let _ = conn.await;
        });
        if let Some(rx) = &viewer_rx
            && !*rx.borrow()
        {
            return failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "firc.viewer_required",
                "поток FIRC доступен только при открытой панели",
            );
        }

        let mut guard = route.mutating.then(|| InvalidationGuard::new(core.clone()));
        let (mut parts, body) = req.into_parts();
        strip_request_headers(&mut parts.headers);
        parts.uri = uri;
        parts.version = Version::HTTP_11;
        if let Some(guard) = guard.as_mut() {
            guard.arm();
        }
        let upstream = match sender.send_request(Request::from_parts(parts, body)).await {
            Ok(response) => response,
            Err(_) => {
                if let Some(guard) = guard.as_mut() {
                    guard.fire().await;
                }
                return upstream_failure();
            }
        };
        if let Some(guard) = guard.as_mut() {
            guard.fire().await;
        }
        let (mut parts, body) = upstream.into_parts();
        strip_response_headers(&mut parts.headers);
        let is_sse = route.sse
            && parts.status.is_success()
            && parts
                .headers
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.to_ascii_lowercase().starts_with("text/event-stream"));
        let body = if is_sse {
            let viewer = viewer_rx.expect("SSE-маршрут имеет подписку на зрителя");
            let (tx, rx) = mpsc::channel(4);
            tokio::spawn(forward_stream(body, tx, viewer));
            Body::from_stream(ChannelStream { rx })
        } else {
            Body::new(body)
        };
        Response::from_parts(parts, body)
    }
}

struct ChannelStream {
    rx: mpsc::Receiver<Result<Bytes, io::Error>>,
}

impl Stream for ChannelStream {
    type Item = Result<Bytes, io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

async fn forward_stream(
    mut body: hyper::body::Incoming,
    tx: mpsc::Sender<Result<Bytes, io::Error>>,
    mut viewer: watch::Receiver<bool>,
) {
    use http_body_util::BodyExt;
    loop {
        tokio::select! {
            _ = tx.closed() => break,
            changed = viewer.changed() => {
                if changed.is_err() || !*viewer.borrow() {
                    break;
                }
            }
            frame = body.frame() => {
                match frame {
                    Some(Ok(frame)) => {
                        if let Ok(data) = frame.into_data()
                            && !data.is_empty()
                            && tx.send(Ok(data)).await.is_err()
                        {
                            break;
                        }
                    }
                    Some(Err(_)) | None => break,
                }
            }
        }
    }
}

fn upstream_uri(path: &str, query: Option<&str>) -> Option<Uri> {
    let value = match query {
        Some(query) => format!("{path}?{query}"),
        None => path.to_owned(),
    };
    value.parse().ok()
}

fn failure(status: StatusCode, code: &str, message: &str) -> Response {
    let body = ErrorBody {
        code: code.to_owned(),
        message: message.to_owned(),
        details: None,
    };
    let bytes = serde_json::to_vec(&body).expect("тело ошибки сериализуется");
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(bytes))
        .expect("ответ ошибки собирается")
}

fn route_failure(error: RouteError) -> Response {
    match error {
        RouteError::InvalidPath => failure(StatusCode::BAD_REQUEST, "firc.invalid_path", "недопустимый путь API FIRC"),
        RouteError::Forbidden => failure(StatusCode::FORBIDDEN, "firc.route_forbidden", "маршрут API FIRC запрещён"),
        RouteError::NotFound => failure(StatusCode::NOT_FOUND, "firc.route_not_found", "маршрут API FIRC не разрешён"),
    }
}

fn upstream_failure() -> Response {
    failure(StatusCode::BAD_GATEWAY, "firc.upstream_unavailable", "демон FIRC недоступен")
}

const HOP_BY_HOP: [HeaderName; 8] = [
    header::CONNECTION,
    HeaderName::from_static("keep-alive"),
    header::PROXY_AUTHENTICATE,
    HeaderName::from_static("proxy-authorization"),
    header::TE,
    header::TRAILER,
    header::TRANSFER_ENCODING,
    header::UPGRADE,
];

fn strip_hop_by_hop(headers: &mut HeaderMap) {
    let named: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| HeaderName::from_bytes(name.trim().as_bytes()).ok())
        .collect();
    for name in HOP_BY_HOP.iter().chain(named.iter()) {
        headers.remove(name);
    }
}

fn strip_request_headers(headers: &mut HeaderMap) {
    strip_hop_by_hop(headers);
    for name in [
        header::COOKIE,
        header::AUTHORIZATION,
        header::HOST,
    ] {
        headers.remove(name);
    }
    headers.remove(HEADER_CORE_VERSION);
    headers.remove(HEADER_MODULE);
    headers.insert(header::HOST, HeaderValue::from_static("unix"));
}

fn strip_response_headers(headers: &mut HeaderMap) {
    strip_hop_by_hop(headers);
    headers.remove(header::SET_COOKIE);
}

struct InvalidationGuard {
    core: Core,
    armed: bool,
    fired: bool,
}

impl InvalidationGuard {
    fn new(core: Core) -> Self {
        Self {
            core,
            armed: false,
            fired: false,
        }
    }

    fn arm(&mut self) {
        self.armed = true;
    }

    async fn fire(&mut self) {
        if !self.armed || self.fired {
            return;
        }
        self.fired = true;
        publish_data(&self.core).await;
    }
}

impl Drop for InvalidationGuard {
    fn drop(&mut self) {
        if !self.armed || self.fired {
            return;
        }
        self.fired = true;
        let core = self.core.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                publish_data(&core).await;
            });
        }
    }
}

async fn publish_data(core: &Core) {
    let event = Publish::Invalidate {
        resource: RESOURCE_DATA.to_owned(),
        reason: INVALIDATE_REASON.to_owned(),
    };
    if core.publish(&event).await.is_err() {
        log::warn("событие firc.data не опубликовано");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_devkit::TmpDir;
    use awgm_proto::testkit::FakeCore;
    use axum::Router;
    use axum::extract::Request as AxumRequest;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::Response;
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Duration;
    use tokio::sync::oneshot;

    #[derive(Clone)]
    struct Hit {
        method: String,
        path: String,
        query: Option<String>,
        headers: HeaderMap,
        body: Bytes,
    }

    struct Fx {
        _dir: TmpDir,
        sock: PathBuf,
        hits: Arc<Mutex<Vec<Hit>>>,
        core: Core,
        fake: FakeCore,
    }

    async fn start_fircd(
        dir: &TmpDir,
        respond: impl Fn(AxumRequest) -> Response + Send + Sync + 'static,
    ) -> (PathBuf, Arc<Mutex<Vec<Hit>>>) {
        let sock = dir.join("firc.sock");
        let _ = std::fs::remove_file(&sock);
        let listener = tokio::net::UnixListener::bind(&sock).expect("сокет fircd");
        let hits = Arc::new(Mutex::new(Vec::new()));
        let hits_handler = hits.clone();
        let respond = Arc::new(respond);
        let app = Router::new().fallback(move |req: AxumRequest| {
            let hits = hits_handler.clone();
            let respond = respond.clone();
            async move {
                let (parts, body) = req.into_parts();
                let bytes = body.collect().await.expect("тело запроса").to_bytes();
                hits.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(Hit {
                        method: parts.method.as_str().to_owned(),
                        path: parts.uri.path().to_owned(),
                        query: parts.uri.query().map(str::to_owned),
                        headers: parts.headers.clone(),
                        body: bytes.clone(),
                    });
                respond(AxumRequest::from_parts(parts, Body::from(bytes)))
            }
        });
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (sock, hits)
    }

    async fn fx(name: &str, respond: impl Fn(AxumRequest) -> Response + Send + Sync + 'static) -> Fx {
        let dir = TmpDir::new(name);
        let (sock, hits) = start_fircd(&dir, respond).await;
        let fake = FakeCore::start(&dir.join("core.sock")).await;
        let core = Core::new(dir.join("core.sock"), "firc".parse().expect("имя модуля"));
        Fx { _dir: dir, sock, hits, core, fake }
    }

    /// Прокси к отдельному сокету без запущенного fircd (для проверки недоступности).
    async fn core_only(name: &str) -> (TmpDir, Core, FakeCore) {
        let dir = TmpDir::new(name);
        let fake = FakeCore::start(&dir.join("core.sock")).await;
        let core = Core::new(dir.join("core.sock"), "firc".parse().expect("имя модуля"));
        (dir, core, fake)
    }

    fn request(method: &str, uri: &str, headers: &[(&str, &str)], body: &str) -> Request {
        let mut builder = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        builder.body(Body::from(body.to_owned())).expect("запрос собирается")
    }

    async fn read_json(resp: Response) -> (StatusCode, HeaderMap, Value) {
        let (parts, body) = resp.into_parts();
        let bytes = body.collect().await.expect("тело ответа").to_bytes();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (parts.status, parts.headers, value)
    }

    async fn read_all(resp: Response) -> (StatusCode, HeaderMap, Bytes) {
        let (parts, body) = resp.into_parts();
        let bytes = body.collect().await.expect("тело ответа").to_bytes();
        (parts.status, parts.headers, bytes)
    }

    fn invalidations(fake: &FakeCore) -> Vec<Value> {
        fake.requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == "/events")
            .filter_map(|r| {
                let body = r.body;
                (body["resource"] == "firc.data").then_some(body)
            })
            .collect()
    }

    async fn next_bytes(
        body: &mut Body,
        buf: &mut Vec<u8>,
        marker: &[u8],
    ) -> Vec<u8> {
        loop {
            if let Some(pos) = buf.windows(marker.len()).position(|w| w == marker) {
                let frame: Vec<u8> = buf.drain(..pos + marker.len()).collect();
                return frame;
            }
            let frame = body
                .frame()
                .await
                .expect("поток оборвался до кадра")
                .expect("кадр тела")
                .into_data()
                .expect("кадр данных");
            buf.extend_from_slice(&frame);
        }
    }

    #[test]
    fn b15_route_classification_exact_lists() {
        let allowed = [
            ("GET", "/api/m/firc/v1/groups", "/api/v1/groups", false, false),
            ("POST", "/api/m/firc/v1/groups", "/api/v1/groups", true, false),
            ("PUT", "/api/m/firc/v1/groups/g1/rules/r1", "/api/v1/groups/g1/rules/r1", true, false),
            ("DELETE", "/api/m/firc/v1/tunnels/t-1", "/api/v1/tunnels/t-1", true, false),
            ("GET", "/api/m/firc/v1/system/settings", "/api/v1/system/settings", false, false),
            ("GET", "/api/m/firc/v1/system/dnsproxy", "/api/v1/system/dnsproxy", false, false),
            ("GET", "/api/m/firc/v1/system/hosts", "/api/v1/system/hosts", false, false),
            ("GET", "/api/m/firc/v1/system/pool", "/api/v1/system/pool", false, false),
            ("GET", "/api/m/firc/v1/system/policies", "/api/v1/system/policies", false, false),
            ("GET", "/api/m/firc/v1/system/resolvers", "/api/v1/system/resolvers", false, false),
            ("GET", "/api/m/firc/v1/system/netfilter", "/api/v1/system/netfilter", false, false),
            ("GET", "/api/m/firc/v1/system/autolist", "/api/v1/system/autolist", false, false),
            ("POST", "/api/m/firc/v1/system/autolist/probe", "/api/v1/system/autolist/probe", false, false),
            ("POST", "/api/m/firc/v1/system/autolist/check", "/api/v1/system/autolist/check", false, false),
            ("POST", "/api/m/firc/v1/system/autolist/candidates/example.com/add", "/api/v1/system/autolist/candidates/example.com/add", true, false),
            ("GET", "/api/m/firc/v1/system/dnsstats", "/api/v1/system/dnsstats", false, false),
            ("POST", "/api/m/firc/v1/system/capture", "/api/v1/system/capture", true, false),
            ("GET", "/api/m/firc/v1/system/interfaces", "/api/v1/system/interfaces", false, false),
            ("POST", "/api/m/firc/v1/system/config/save", "/api/v1/system/config/save", false, false),
            ("GET", "/api/m/firc/v1/system/events", "/api/v1/system/events", false, false),
            ("GET", "/api/m/firc/v1/tunnels/preview", "/api/v1/tunnels/preview", false, false),
            ("POST", "/api/m/firc/v1/tunnels/preview", "/api/v1/tunnels/preview", false, false),
            ("POST", "/api/m/firc/v1/tunnels/probe", "/api/v1/tunnels/probe", false, false),
            ("GET", "/api/m/firc/v1/groups/g1/sync/events", "/api/v1/groups/g1/sync/events", false, true),
        ];
        for (method, raw, upstream, mutating, sse) in allowed {
            let route = classify(raw, method).unwrap_or_else(|e| panic!("{method} {raw}: {e:?}"));
            assert_eq!(
                route,
                Route { upstream_path: upstream.to_owned(), mutating, sse },
                "{method} {raw}"
            );
        }
        for raw in [
            "/api/m/firc/v1",
            "/api/m/firc/v1/",
            "/api/m/firc/v1x",
            "/api/m/firc/v1/groups/../status",
            "/api/m/firc/v1/groups/%2e%2e/x",
            "/api/m/firc/v1/groups%2f..%2fx",
            "/api/m/firc/v1/a%5cb",
            "/api/m/firc/v1/a%00b",
            "/api/m/firc/v1/groups//x",
            "/api/m/firc/v1/groups/./x",
            "/api/m/firc/v1/groups/",
            "/api/m/firc/v1/a%zz",
            "/api/m/firc/v1/a\\b",
            "/api/m/firc/v1/groups%252e%252e/x",
            "/api/m/firc/v1/groups%3fx",
            "/api/m/firc/v1/groups%23x",
        ] {
            assert_eq!(classify(raw, "GET"), Err(RouteError::InvalidPath), "{raw}");
        }
        for raw in [
            "/api/m/firc/v1/auth",
            "/api/m/firc/v1/auth/login",
            "/api/m/firc/v1/system/restart",
            "/api/m/firc/v1/system/update",
            "/api/m/firc/v1/system/update/check",
            "/api/m/firc/v1/system/update/install",
            "/api/m/firc/v1/system/hooks",
            "/api/m/firc/v1/system/hooks/iflayer",
            "/api/m/firc/v1/system/hooks/netfilterd",
        ] {
            assert_eq!(classify(raw, "POST"), Err(RouteError::Forbidden), "{raw}");
        }
        for raw in [
            "/api/m/firc/v1/strategies",
            "/api/m/firc/v1/groupsfoo",
            "/api/m/firc/v1/tunnelsx",
            "/api/m/firc/v1/system/settings/extra",
            "/api/m/firc/v1/system/hosts/x",
            "/api/m/firc/v1/system/capture/x",
            "/api/m/firc/v1/system/capturex",
        ] {
            assert_eq!(classify(raw, "GET"), Err(RouteError::NotFound), "{raw}");
        }
    }

    #[tokio::test]
    async fn b15_proxy_forwards_request_and_preserves_daemon_errors() {
        let x = fx("forward", |_| {
            Response::builder()
                .status(StatusCode::UNPROCESSABLE_ENTITY)
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-daemon", "yes")
                .header("set-cookie", "fircsid=1; Path=/")
                .header("connection", "x-hop")
                .header("x-hop", "hidden")
                .body(Body::from(r#"{"error":"daemon says no"}"#))
                .expect("ответ фейка")
        })
        .await;
        let proxy = Proxy::new(x.sock.clone());
        let resp = proxy
            .handle(
                request(
                    "PATCH",
                    "/api/m/firc/v1/groups/g1/list/rules?x=1&y=%2f",
                    &[
                        ("x-test", "abc"),
                        ("cookie", "session=panel-secret"),
                        ("authorization", "Bearer panel-key"),
                        ("awgm-core-version", "1"),
                        ("awgm-module", "firc"),
                        ("connection", "x-remove"),
                        ("x-remove", "secret"),
                    ],
                    r#"{"a":1,"s":"тело"}"#,
                ),
                &x.core,
            )
            .await;
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(resp.headers().get("x-daemon").unwrap(), "yes");
        assert!(resp.headers().get("set-cookie").is_none());
        assert!(resp.headers().get("x-hop").is_none());
        assert!(resp.headers().get("connection").is_none());
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], br#"{"error":"daemon says no"}"#);
        let hits = x.hits.lock().unwrap().clone();
        assert_eq!(hits.len(), 1);
        let hit = &hits[0];
        assert_eq!(hit.method, "PATCH");
        assert_eq!(hit.path, "/api/v1/groups/g1/list/rules");
        assert_eq!(hit.query.as_deref(), Some("x=1&y=%2f"));
        assert_eq!(&hit.body[..], r#"{"a":1,"s":"тело"}"#.as_bytes());
        assert_eq!(hit.headers.get("x-test").unwrap(), "abc");
        assert_eq!(hit.headers.get("host").unwrap(), "unix");
        for gone in ["cookie", "authorization", "awgm-core-version", "awgm-module", "x-remove"] {
            assert!(hit.headers.get(gone).is_none(), "{gone}: {:?}", hit.headers);
        }
        assert_eq!(invalidations(&x.fake).len(), 1);
        let event = &invalidations(&x.fake)[0];
        assert_eq!(event, &json!({"resource": "firc.data", "reason": "v1"}));
        assert!(!String::from_utf8_lossy(&body).contains("panel-secret"));
    }

    #[tokio::test]
    async fn b16_forbidden_and_traversal_paths_never_reach_daemon() {
        let x = fx("reject", |_| Response::builder().status(StatusCode::OK).body(Body::empty()).unwrap()).await;
        let proxy = Proxy::new(x.sock.clone());
        let cases = [
            ("/api/m/firc/v1/groups/../status", "GET", 400, "firc.invalid_path"),
            ("/api/m/firc/v1/groups/%2e%2e/x", "GET", 400, "firc.invalid_path"),
            ("/api/m/firc/v1/groups%2f..%2fx", "GET", 400, "firc.invalid_path"),
            ("/api/m/firc/v1/a%5cb", "GET", 400, "firc.invalid_path"),
            ("/api/m/firc/v1/a%00b", "GET", 400, "firc.invalid_path"),
            ("/api/m/firc/v1x", "GET", 400, "firc.invalid_path"),
            ("/api/m/firc/v1", "GET", 400, "firc.invalid_path"),
            ("/api/m/firc/v1/auth", "GET", 403, "firc.route_forbidden"),
            ("/api/m/firc/v1/auth/login", "POST", 403, "firc.route_forbidden"),
            ("/api/m/firc/v1/system/restart", "POST", 403, "firc.route_forbidden"),
            ("/api/m/firc/v1/system/update", "GET", 403, "firc.route_forbidden"),
            ("/api/m/firc/v1/system/update/check", "POST", 403, "firc.route_forbidden"),
            ("/api/m/firc/v1/system/update/install", "POST", 403, "firc.route_forbidden"),
            ("/api/m/firc/v1/system/hooks/iflayer", "POST", 403, "firc.route_forbidden"),
            ("/api/m/firc/v1/system/hooks/netfilterd", "POST", 403, "firc.route_forbidden"),
            ("/api/m/firc/v1/strategies", "GET", 404, "firc.route_not_found"),
            ("/api/m/firc/v1/groupsfoo", "POST", 404, "firc.route_not_found"),
            ("/api/m/firc/v1/system/settings/extra", "PUT", 404, "firc.route_not_found"),
        ];
        for (path, method, want_status, want_code) in cases {
            let resp = proxy.handle(request(method, path, &[], "SECRET-BODY"), &x.core).await;
            let (status, _, value) = read_json(resp).await;
            assert_eq!(
                (status.as_u16(), value["code"].as_str()),
                (want_status, Some(want_code)),
                "{method} {path}: {value}"
            );
            assert!(!value.to_string().contains("SECRET-BODY"));
        }
        assert!(x.hits.lock().unwrap().is_empty(), "ни один запрещённый путь не дошёл до сокета");
        assert!(invalidations(&x.fake).is_empty());
    }

    #[tokio::test]
    async fn b15_upgrade_is_refused_before_socket() {
        let x = fx("upgrade", |_| Response::builder().status(StatusCode::OK).body(Body::empty()).unwrap()).await;
        let proxy = Proxy::new(x.sock.clone());
        let resp = proxy
            .handle(
                request("GET", "/api/m/firc/v1/groups", &[("upgrade", "websocket"), ("connection", "upgrade")], ""),
                &x.core,
            )
            .await;
        let (status, _, value) = read_json(resp).await;
        assert_eq!((status, value["code"].as_str()), (StatusCode::BAD_REQUEST, Some("firc.upgrade_unsupported")));
        assert!(x.hits.lock().unwrap().is_empty());
        assert!(invalidations(&x.fake).is_empty());
    }

    #[tokio::test]
    async fn b18_invalidation_matrix() {
        let x = fx("invalidate", |req: AxumRequest| {
            let status = match req.uri().path() {
                "/api/v1/groups/g1/rules" => StatusCode::BAD_REQUEST,
                "/api/v1/tunnels/t-1" => StatusCode::INTERNAL_SERVER_ERROR,
                "/api/v1/groups/g1/unknown" => StatusCode::NOT_FOUND,
                _ => StatusCode::OK,
            };
            Response::builder().status(status).body(Body::empty()).unwrap()
        })
        .await;
        let proxy = Proxy::new(x.sock.clone());
        let calls: &[(&str, &str, bool)] = &[
            ("GET", "/api/m/firc/v1/groups", false),
            ("HEAD", "/api/m/firc/v1/tunnels", false),
            ("OPTIONS", "/api/m/firc/v1/system/settings", false),
            ("POST", "/api/m/firc/v1/tunnels/preview", false),
            ("POST", "/api/m/firc/v1/tunnels/probe", false),
            ("POST", "/api/m/firc/v1/system/autolist/probe", false),
            ("POST", "/api/m/firc/v1/system/autolist/check", false),
            ("POST", "/api/m/firc/v1/system/config/save", false),
            ("PUT", "/api/m/firc/v1/groups/g1", true),
            ("POST", "/api/m/firc/v1/groups/g1/rules", true),
            ("DELETE", "/api/m/firc/v1/tunnels/t-1", true),
            ("POST", "/api/m/firc/v1/groups/g1/unknown", true),
        ];
        let mut expected = 0usize;
        for (method, path, mutates) in calls {
            let resp = proxy.handle(request(method, path, &[], "{}"), &x.core).await;
            let (status, _, body) = read_all(resp).await;
            assert!(status.is_success() || status.is_client_error() || status.is_server_error(), "{path}: {body:?}");
            if *mutates {
                expected += 1;
            }
            assert_eq!(invalidations(&x.fake).len(), expected, "{method} {path}");
        }
        assert_eq!(x.hits.lock().unwrap().len(), calls.len());
        assert!(invalidations(&x.fake)
            .iter()
            .all(|e| e == &json!({"resource": "firc.data", "reason": "v1"})));

        // Отказ до отправки — сокет недоступен — не инвалидирует.
        let (_dir, core, fake) = core_only("invalidate-down").await;
        let down = Proxy::new(PathBuf::from("/nonexistent/awgm-firc-proxy.sock"));
        let resp = down
            .handle(request("PUT", "/api/m/firc/v1/groups/g1", &[], "{}"), &core)
            .await;
        let (status, _, value) = read_json(resp).await;
        assert_eq!(
            (status, value["code"].as_str()),
            (StatusCode::BAD_GATEWAY, Some("firc.upstream_unavailable"))
        );
        assert!(invalidations(&fake).is_empty());
        assert!(fake.requests().is_empty());
    }

    #[tokio::test]
    async fn b17_bodies_headers_and_secrets_are_not_logged() {
        let x = fx("logs", |_| {
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-daemon-secret", "RESPONSE-HEADER-SECRET")
                .body(Body::from(r#"{"token":"RESPONSE-SECRET-BODY"}"#))
                .expect("ответ")
        })
        .await;
        let proxy = Proxy::new(x.sock.clone());
        awgm_proto::log::take_lines();
        let resp = proxy
            .handle(
                request(
                    "PUT",
                    "/api/m/firc/v1/groups/g1",
                    &[
                        ("cookie", "COOKIE-SECRET"),
                        ("authorization", "Bearer AUTH-SECRET"),
                        ("x-api-key", "HEADER-SECRET"),
                    ],
                    "BODY-SECRET",
                ),
                &x.core,
            )
            .await;
        let (status, headers, body) = read_all(resp).await;
        assert_eq!(status, StatusCode::OK);
        // Q2: ответ демона (включая секретные поля) сохраняется.
        assert_eq!(&body[..], br#"{"token":"RESPONSE-SECRET-BODY"}"#);
        assert_eq!(headers.get("x-daemon-secret").unwrap(), "RESPONSE-HEADER-SECRET");
        let logs = awgm_proto::log::take_lines().join("\n");
        for secret in [
            "COOKIE-SECRET",
            "AUTH-SECRET",
            "HEADER-SECRET",
            "BODY-SECRET",
            "RESPONSE-SECRET-BODY",
            "RESPONSE-HEADER-SECRET",
            "firc.data",
        ] {
            assert!(!logs.contains(secret), "в журнале {secret:?}: {logs}");
        }
    }

    struct SseStream {
        step: u8,
        go: oneshot::Receiver<()>,
        closed: Option<oneshot::Sender<()>>,
    }

    impl Stream for SseStream {
        type Item = Result<Bytes, io::Error>;

        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            match self.step {
                0 => {
                    self.step = 1;
                    Poll::Ready(Some(Ok(Bytes::from_static(
                        b"event: progress\ndata: {\"n\":1}\n\n",
                    ))))
                }
                1 => {
                    match Pin::new(&mut self.go).poll(cx) {
                        Poll::Ready(_) => {
                            self.step = 2;
                            Poll::Ready(Some(Ok(Bytes::from_static(
                                b"event: done\ndata: {\"n\":2}\n\n",
                            ))))
                        }
                        Poll::Pending => Poll::Pending,
                    }
                }
                _ => Poll::Ready(None),
            }
        }
    }

    impl Drop for SseStream {
        fn drop(&mut self) {
            if let Some(tx) = self.closed.take() {
                let _ = tx.send(());
            }
        }
    }

    struct SseFixture {
        x: Fx,
        go: Option<oneshot::Sender<()>>,
        closed: oneshot::Receiver<()>,
    }

    async fn sse_fixture(name: &str) -> SseFixture {
        let (go_tx, go_rx) = oneshot::channel();
        let (closed_tx, closed_rx) = oneshot::channel();
        let slot = Arc::new(Mutex::new(Some((go_rx, closed_tx))));
        let dir = TmpDir::new(name);
        let (sock, hits) = start_fircd(&dir, move |_| {
            let (go, closed) = slot.lock().unwrap().take().expect("один SSE-запрос");
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from_stream(SseStream {
                    step: 0,
                    go,
                    closed: Some(closed),
                }))
                .expect("SSE-ответ")
        })
        .await;
        let fake = FakeCore::start(&dir.join("core.sock")).await;
        let core = Core::new(dir.join("core.sock"), "firc".parse().expect("имя модуля"));
        SseFixture {
            x: Fx { _dir: dir, sock, hits, core, fake },
            go: Some(go_tx),
            closed: closed_rx,
        }
    }

    #[tokio::test]
    async fn b20_sse_requires_viewer_and_streams_chunks() {
        let mut f = sse_fixture("sse").await;
        let proxy = Proxy::new(f.x.sock.clone());
        let uri = "/api/m/firc/v1/groups/g1/sync/events";

        let resp = proxy.handle(request("GET", uri, &[], ""), &f.x.core).await;
        let (status, _, value) = read_json(resp).await;
        assert_eq!(
            (status, value["code"].as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, Some("firc.viewer_required"))
        );
        assert!(f.x.hits.lock().unwrap().is_empty(), "без зрителя сокет не открыт");

        proxy.set_viewers(true);
        assert!(proxy.viewers());
        let resp = proxy.handle(request("GET", uri, &[], ""), &f.x.core).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers().get(header::CONTENT_TYPE).unwrap(), "text/event-stream");
        let (_, mut body) = resp.into_parts();
        let mut buf = Vec::new();
        assert_eq!(
            next_bytes(&mut body, &mut buf, b"\n\n").await,
            b"event: progress\ndata: {\"n\":1}\n\n"
        );
        // Второй кадр ещё не отправлен — поток не буферизует ответ целиком.
        f.go.take().unwrap().send(()).unwrap();
        assert_eq!(
            next_bytes(&mut body, &mut buf, b"\n\n").await,
            b"event: done\ndata: {\"n\":2}\n\n"
        );
        assert!(tokio::time::timeout(Duration::from_secs(5), body.collect()).await.unwrap().unwrap().to_bytes().is_empty());
        let hits = f.x.hits.lock().unwrap().clone();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "/api/v1/groups/g1/sync/events");
        assert_eq!(hits[0].method, "GET");
    }

    #[tokio::test]
    async fn b20_viewer_loss_and_client_drop_close_upstream_sse() {
        // Зритель исчез — поток закрывается, соединение с fircd рвётся.
        let mut f = sse_fixture("sse-viewer").await;
        let proxy = Proxy::new(f.x.sock.clone());
        proxy.set_viewers(true);
        let resp = proxy
            .handle(request("GET", "/api/m/firc/v1/groups/g1/sync/events", &[], ""), &f.x.core)
            .await;
        let (_, mut body) = resp.into_parts();
        let mut buf = Vec::new();
        next_bytes(&mut body, &mut buf, b"\n\n").await;
        proxy.set_viewers(false);
        let rest = tokio::time::timeout(Duration::from_secs(5), body.collect())
            .await
            .expect("поток должен закрыться при потере зрителя")
            .unwrap()
            .to_bytes();
        assert!(rest.is_empty(), "{rest:?}");
        tokio::time::timeout(Duration::from_secs(5), &mut f.closed)
            .await
            .expect("сокет fircd должен закрыться")
            .unwrap();

        // Клиент оборвал ответ — задача прокси закрывает поток к fircd.
        let mut f = sse_fixture("sse-client").await;
        let proxy = Proxy::new(f.x.sock.clone());
        proxy.set_viewers(true);
        let resp = proxy
            .handle(request("GET", "/api/m/firc/v1/groups/g1/sync/events", &[], ""), &f.x.core)
            .await;
        let (_, mut body) = resp.into_parts();
        let mut buf = Vec::new();
        next_bytes(&mut body, &mut buf, b"\n\n").await;
        drop(body);
        tokio::time::timeout(Duration::from_secs(5), &mut f.closed)
            .await
            .expect("обрыв клиента должен закрыть fircd")
            .unwrap();
    }

    #[test]
    fn b20_proxy_has_no_timers_or_polling() {
        let src = include_str!("proxy.rs");
        let production = src.split("#[cfg(test)]").next().expect("часть без тестов");
        for forbidden in ["tokio::time", "sleep(", "interval(", "Duration::"] {
            assert!(!production.contains(forbidden), "найден таймер/опрос: {forbidden}");
        }
    }
}
