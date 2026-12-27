//! Прозрачный прокси существующего API FIRC (`/api/m/firc/v1/...` →
//! `/api/v1/...` на Unix-сокете `fircd`) и SSE синхронизации списков (B15–B20).
//!
//! Прокси открывает только перечисленные семейства маршрутов, отклоняет обход
//! путей и закодированные разделители до сокета, не передаёт `Cookie` и
//! `Authorization` панели, не возвращает `Set-Cookie` демона. Тела, заголовки и
//! ответы не логируются. Поток SSE открывается только при зрителе панели и
//! закрывается при его исчезновении или обрыве клиента.

mod route;
#[cfg(test)]
mod tests;

use std::convert::Infallible;
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll};

use awgm_proto::core::Core;
use awgm_proto::fail::Fail;
use awgm_proto::invalidate::invalidate;
use awgm_proto::{HEADER_CORE_VERSION, HEADER_MODULE};
use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::header::{
    self, HeaderMap, HeaderName, HeaderValue,
};
use axum::http::{StatusCode, Uri, Version};
use axum::response::{IntoResponse, Response};
use futures_core::Stream;
use http_body_util::BodyExt;
use hyper_util::rt::TokioIo;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};

pub use route::{Route, RouteError, classify};

/// Сокет существующего демона FIRC (B10, B15).
pub const DEFAULT_SOCKET: &str = "/tmp/firc/firc.sock";

/// Ресурс инвалидации данных FIRC (B18, B19).
pub const RESOURCE_DATA: &str = "firc.data";

/// Причина инвалидации: путь и идентификаторы в событие не попадают (B17).
const INVALIDATE_REASON: &str = "v1";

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
        let (mut parts, body) = req.into_parts();
        strip_request_headers(&mut parts.headers);
        parts.uri = uri;
        parts.version = Version::HTTP_11;
        let request = Request::from_parts(parts, body);
        let sent = if route.mutating {
            let core = core.clone();
            // Отдельной задачей: клиент, бросивший ожидание, не отменяет ни запрос, ни событие
            // после ответа демона. Исход неизвестен — событие тоже нужно (B18).
            tokio::spawn(async move {
                let sent = sender.send_request(request).await;
                invalidate(&core, RESOURCE_DATA, INVALIDATE_REASON).await;
                sent
            })
            .await
            .expect("задача запроса не паникует")
        } else {
            sender.send_request(request).await
        };
        let Ok(upstream) = sent else {
            return upstream_failure();
        };
        let (mut parts, body) = upstream.into_parts();
        strip_response_headers(&mut parts.headers);
        let body = if let Some(viewer) = viewer_rx {
            let (tx, rx) = mpsc::channel(4);
            tokio::spawn(forward_stream(Body::new(body), tx, viewer));
            Body::from_stream(ChannelStream { rx })
        } else {
            Body::new(body)
        };
        Response::from_parts(parts, body)
    }
}

struct ChannelStream {
    rx: mpsc::Receiver<Result<Bytes, Infallible>>,
}

impl Stream for ChannelStream {
    type Item = Result<Bytes, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

/// Кадры демона — клиенту, пока демон не закончил, клиент читает и у панели есть зритель. Уход
/// зрителя и клиента виден и посреди отправки: клиент, который не читает, её держит.
async fn forward_stream(mut body: Body, tx: mpsc::Sender<Result<Bytes, Infallible>>, mut viewer: watch::Receiver<bool>) {
    let pump = async {
        while let Some(Ok(frame)) = body.frame().await {
            if let Ok(data) = frame.into_data()
                && tx.send(Ok(data)).await.is_err()
            {
                break;
            }
        }
    };
    tokio::select! {
        () = pump => {}
        () = tx.closed() => {}
        _ = viewer.wait_for(|present| !present) => {}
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
    Fail::module(status.as_u16(), code, message).into_response()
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
