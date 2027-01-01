//! Прозрачный прокси существующего API FIRC (`/api/m/firc/v1/...` →
//! `/api/v1/...` на Unix-сокете `fircd`) и SSE синхронизации списков (B15–B20).
//!
//! Прокси открывает только перечисленные семейства маршрутов, отклоняет обход
//! путей и закодированные разделители до сокета, не передаёт `Cookie` и
//! `Authorization` панели, не возвращает `Set-Cookie` демона. Отказ демона отдаётся в
//! форме панели (`daemon_error`), прочие ответы — как есть. Тела, заголовки и
//! ответы не логируются. Поток SSE открывается только при зрителе панели и
//! закрывается при его исчезновении или обрыве клиента.

mod ask;
mod daemon_error;
mod groups;
mod policies;
mod meter;
mod route;
#[cfg(test)]
mod tests;

use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};

use awgm_proto::core::Core;
use awgm_proto::fail::Fail;
use awgm_proto::hop::strip;
use awgm_proto::invalidate::invalidate;
use awgm_proto::{HEADER_CORE_VERSION, HEADER_MODULE};
use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::{StatusCode, Uri, Version};
use axum::response::{IntoResponse, Response};
use futures_core::Stream;
use http_body_util::BodyExt;
use hyper::client::conn::http1::{self, SendRequest};
use hyper_util::rt::TokioIo;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};

pub use groups::Groups;
use meter::Meter;
pub use route::{Route, RouteError, classify};

/// Сокет существующего демона FIRC (B10, B15) от корня системы.
pub const SOCKET_PATH: &str = "tmp/firc/firc.sock";

/// Ресурс инвалидации данных FIRC (B18, B19).
pub const RESOURCE_DATA: &str = "firc.data";

/// Причина инвалидации: путь и идентификаторы в событие не попадают (B17).
const INVALIDATE_REASON: &str = "v1";

/// Состояние прокси: сокет `fircd`, признак зрителя панели из `viewers`, правки пользователя и счёт трафика.
pub struct Proxy {
    socket: PathBuf,
    viewers: watch::Sender<bool>,
    edits: watch::Sender<()>,
    meter: Meter,
}

impl Proxy {
    pub fn new(socket: PathBuf) -> Self {
        let (viewers, _) = watch::channel(false);
        let (edits, _) = watch::channel(());
        Self { socket, viewers, edits, meter: Meter::default() }
    }

    pub(crate) fn socket(&self) -> &Path {
        &self.socket
    }

    /// Появление и уход зрителя панели.
    pub(crate) fn viewer_changes(&self) -> watch::Receiver<bool> {
        self.viewers.subscribe()
    }

    /// Изменяющие запросы, на которые `fircd` ответил или оборвал связь.
    pub(crate) fn edits(&self) -> watch::Receiver<()> {
        self.edits.subscribe()
    }

    /// Обновляет наличие зрителя панели (`CoreEvent::Viewers`). Ядро повторяет его на каждом
    /// переподключении к потоку: то же значение — не появление.
    pub fn set_viewers(&self, present: bool) {
        self.viewers.send_if_modified(|was| std::mem::replace(was, present) != present);
    }

    pub fn viewers(&self) -> bool {
        *self.viewers.borrow()
    }

    /// Пакет и владельца не проверяет: это до вызова делает API модуля.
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
        let turn = self.meter.turn_for(&method, &route.upstream_path).await;
        let Some(mut sender) = dial(&self.socket).await else {
            return upstream_failure();
        };
        let (mut parts, body) = req.into_parts();
        strip_request_headers(&mut parts.headers);
        parts.uri = uri;
        parts.version = Version::HTTP_11;
        let request = Request::from_parts(parts, body);
        let sent = if route.mutating {
            let (core, edits) = (core.clone(), self.edits.clone());
            // Отдельной задачей: клиент, бросивший ожидание, не отменяет ни запрос, ни событие
            // после ответа демона. Исход неизвестен — событие тоже нужно (B18).
            tokio::spawn(async move {
                let sent = sender.send_request(request).await;
                invalidate(&core, RESOURCE_DATA, INVALIDATE_REASON).await;
                edits.send_replace(());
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
        if !route.sse && (parts.status.is_client_error() || parts.status.is_server_error()) {
            return daemon_error::reshape(parts, Body::new(body)).await;
        }
        if let Some(turn) = turn {
            return turn.pass(parts, Body::new(body)).await;
        }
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

/// Соединение с `fircd` на один запрос; `None` — демона нет.
pub(crate) async fn dial(socket: &Path) -> Option<SendRequest<Body>> {
    let stream = UnixStream::connect(socket).await.ok()?;
    let (sender, conn) = http1::handshake(TokioIo::new(stream)).await.ok()?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    Some(sender)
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

fn strip_request_headers(headers: &mut HeaderMap) {
    strip(headers, &["cookie", "authorization", HEADER_CORE_VERSION, HEADER_MODULE]);
    headers.insert(header::HOST, HeaderValue::from_static("unix"));
}

fn strip_response_headers(headers: &mut HeaderMap) {
    strip(headers, &["set-cookie"]);
}
