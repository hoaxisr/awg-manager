//! Запрос самого ядра модулю — на сокет, без входа и имени соседа. Срок — [`BOUND`]: молчит только запущенный,
//! остальным `forward` отвечает сразу.

use awgm_proto::events::ModuleState;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::Request;
use axum::http::Method;
use axum::response::Response;
use serde::Serialize;
use tokio::time::timeout;

use super::Modules;
use super::proxy::{self, BOUND};
use crate::guard::Entry;

async fn send(modules: &Modules, name: &str, method: Method, path: &str, body: Body) -> Response {
    let req = Request::builder().method(method).uri(path).header("host", "localhost").body(body).expect("путь ядра годен");
    proxy::forward(modules, name, Entry::Open, req).await
}

/// Тело успешного ответа на `GET`, не длиннее `max`; срок — вместе с телом. Отказ — текстом.
pub(crate) async fn read(modules: &Modules, name: &str, path: &str, max: usize) -> Result<Bytes, String> {
    let read = async {
        let r = send(modules, name, Method::GET, path, Body::empty()).await;
        let status = r.status();
        let b = to_bytes(r.into_body(), max).await.map_err(|e| format!("ответ не прочитан, предел {max} байт: {e}"))?;
        if status.is_success() { Ok(b) } else { Err(format!("ответ {status}: {}", String::from_utf8_lossy(&b))) }
    };
    timeout(BOUND, read).await.unwrap_or_else(|_| Err(format!("нет ответа за {BOUND:?}")))
}

/// `POST` с телом JSON; ответ модуля — как есть.
pub(crate) async fn post(modules: &Modules, name: &str, path: &str, body: &impl Serialize) -> Response {
    let body = Body::from(serde_json::to_vec(body).expect("ключи — строки"));
    timeout(BOUND, send(modules, name, Method::POST, path, body)).await.unwrap_or_else(|_| proxy::unavailable(name, ModuleState::Running))
}
