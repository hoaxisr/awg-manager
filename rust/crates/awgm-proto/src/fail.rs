//! Отказ API модуля: тело ошибки контракта (MODULES.md §0) со статусом.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use serde_json::Value;

use crate::error::{Code, ErrorBody};

#[derive(Debug, Clone)]
pub struct Fail(pub StatusCode, pub ErrorBody);

impl Fail {
    /// Общий код контракта; статус — его.
    pub fn common(code: Code, message: impl Into<String>) -> Fail {
        Fail::new(code.status(), ErrorBody::new(code, message))
    }

    /// Доменный код модуля: префикс — его имя.
    pub fn module(status: u16, code: &str, message: impl Into<String>) -> Fail {
        Fail::new(status, ErrorBody { code: code.to_owned(), message: message.into(), details: None })
    }

    pub fn with_details(self, details: Value) -> Fail {
        Fail(self.0, self.1.with_details(details))
    }

    fn new(status: u16, body: ErrorBody) -> Fail {
        Fail(StatusCode::from_u16(status).expect("статус из стандартного диапазона"), body)
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;
    use serde_json::json;

    // Мутации: статус не из `code`; `details` теряются; тело без `Json` → красный.
    #[tokio::test]
    async fn fail_answers_with_status_and_contract_body() {
        let table = [
            (Fail::common(Code::NotFound, "нет"), 404, json!({"code": "not_found", "message": "нет"})),
            (
                Fail::module(409, "hello.busy", "занят").with_details(json!({"by": 1})),
                409,
                json!({"code": "hello.busy", "message": "занят", "details": {"by": 1}}),
            ),
        ];
        for (fail, status, want) in table {
            let r = fail.into_response();
            assert_eq!((r.status().as_u16(), &r.headers()["content-type"]), (status, &"application/json".parse().unwrap()));
            let body = r.into_body().collect().await.unwrap().to_bytes();
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), want);
        }
    }
}
