//! Отказ `fircd` в форме контракта (`MODULES.md` §0): `{"error","field"?,"group"?,"tunnel"?,"code"?,"arg"?,"name"?}` →
//! `firc.daemon` с текстом демона, местом, кодом причины и именем отвергнутого способа. В тексте могут быть данные пользователя (B17):
//! он уходит только в ответ, в журнал — никогда.

use axum::body::Body;
use axum::http::header::{self, HeaderValue};
use axum::http::StatusCode;
use axum::http::response::Parts;
use axum::response::{IntoResponse, Response};
use awgm_proto::fail::Fail;
use http_body_util::{BodyExt, Limited};
use serde_json::{Map, Value};

pub(super) const CODE: &str = "firc.daemon";
/// Тела иной формы или длиннее [`BODY_MAX`] не повторяются (B17).
const UNREADABLE: &str = "демон FIRC отказал, причина не разобрана";
/// Предел тела отказа.
const BODY_MAX: usize = 64 << 10;

/// Тот же статус и заголовки демона, тело — в форме панели.
pub(super) async fn reshape(mut parts: Parts, body: Body) -> Response {
    let body = match Limited::new(body, BODY_MAX).collect().await {
        Ok(body) => body.to_bytes(),
        Err(_) => Default::default(),
    };
    let fail = fail(parts.status, &body);
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    Response::from_parts(parts, fail.into_response().into_body())
}

fn fail(status: StatusCode, body: &[u8]) -> Fail {
    let mut said: Map<String, Value> = serde_json::from_slice(body).unwrap_or_default();
    let Some(Value::String(message)) = said.remove("error") else {
        return Fail::module(status.as_u16(), CODE, UNREADABLE);
    };
    said.retain(|key, value| matches!(key.as_str(), "field" | "group" | "tunnel" | "code" | "arg" | "name") && value.is_string());
    let fail = Fail::module(status.as_u16(), CODE, message);
    if said.is_empty() { fail } else { fail.with_details(said.into()) }
}
