//! Сокет модуля за прокси ядра (BEHAVIOR.md B40, B47).

use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::{HEADER_CORE_VERSION, VERSION};
use axum::Router;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Json, Response};

pub fn router() -> Router {
    Router::new()
        .fallback(|| async { Fail::common(Code::NotFound, "нет такого пути") })
        .layer(middleware::from_fn(same_version))
}

/// Тело ошибки контракта (MODULES.md §0) со статусом.
struct Fail(StatusCode, ErrorBody);

impl Fail {
    fn common(code: Code, message: impl Into<String>) -> Fail {
        // Статусы `Code::status` — из стандартного диапазона.
        Fail(StatusCode::from_u16(code.status()).expect("статус Code годен"), ErrorBody::new(code, message))
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}

/// B40: версия ядра в заголовке прокси — только своя; нет заголовка — тоже несовпадение.
async fn same_version(req: Request, next: Next) -> Response {
    let got = req.headers().get(HEADER_CORE_VERSION).and_then(|v| v.to_str().ok());
    if got != Some(VERSION) {
        let msg = format!("версия ядра {}, модуля {VERSION}", got.unwrap_or("не указана"));
        return Fail::common(Code::VersionMismatch, msg).into_response();
    }
    next.run(req).await
}
