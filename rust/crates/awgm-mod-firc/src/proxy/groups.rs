//! Открытое соседям: состояние групп (`firc.groups`, MODULES.md §1). Только названные здесь поля: чего в
//! типе нет, то не уйдёт, а в ответе `fircd` есть адреса списков и проверки, устройства дома и правила.
//! `Debug` у типов нет.

use axum::body::Body;
use axum::extract::Request;
use axum::http::header;
use axum::response::Response;
use http_body_util::{BodyExt, Limited};
use serde::{Deserialize, Serialize};

use super::{Proxy, daemon_error, dial, strip_response_headers, upstream_failure};

/// Предел ответа `fircd`: список без правил мал.
const BODY_MAX: usize = 1 << 20;

#[derive(Deserialize, Serialize)]
pub struct Groups {
    groups: Vec<Group>,
}

/// Значения `liveReason`, `state`, `check` задаёт `fircd` и обновляется без нас — строки, а не перечисления.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Group {
    id: String,
    name: String,
    enable: bool,
    live: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    live_reason: Option<String>,
    interface: Interface,
    #[serde(skip_serializing_if = "Option::is_none")]
    active: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    interfaces: Option<Vec<Entry>>,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Interface {
    One(String),
    Many(Vec<String>),
}

/// Без `error`: это свободный текст `fircd`, в нём может быть адрес проверки или узла.
#[derive(Deserialize, Serialize)]
struct Entry {
    name: String,
    state: String,
    since: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    check: Option<String>,
}

impl Proxy {
    /// Пакет и владельца не проверяет, как `handle`. Отказ — готовым ответом.
    pub async fn groups(&self) -> Result<Groups, Response> {
        let mut sender = dial(&self.socket).await.ok_or_else(upstream_failure)?;
        let req = Request::get("/api/v1/groups").header(header::HOST, "unix").body(Body::empty()).expect("запрос годен");
        let (mut parts, body) = sender.send_request(req).await.map_err(|_| upstream_failure())?.into_parts();
        if !parts.status.is_success() {
            strip_response_headers(&mut parts.headers);
            return Err(daemon_error::reshape(parts, Body::new(body)).await);
        }
        let body = Limited::new(body, BODY_MAX).collect().await.map_err(|_| upstream_failure())?.to_bytes();
        // Текст разбора не повторяется: в нём могут быть значения из ответа.
        serde_json::from_slice(&body).map_err(|_| upstream_failure())
    }
}
