//! Отказ API модуля: тело ошибки контракта (MODULES.md §0) со статусом.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use serde_json::Value;

use crate::core::CoreError;
use crate::error::{Code, ErrorBody};
use crate::whole::Lost;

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

    /// `details.field` — поле тела запроса, к которому относится отказ: по нему страница ставит текст на место.
    /// Прочие `details` остаются.
    pub fn at_field(mut self, field: impl Into<String>) -> Fail {
        let mut details = match self.1.details.take() {
            Some(Value::Object(details)) => details,
            _ => serde_json::Map::new(),
        };
        details.insert("field".into(), Value::String(field.into()));
        self.with_details(details.into())
    }

    fn new(status: u16, body: ErrorBody) -> Fail {
        Fail(StatusCode::from_u16(status).expect("статус из стандартного диапазона"), body)
    }
}

/// What the core answered is passed on with its details; no answer is `unavailable`.
impl From<CoreError> for Fail {
    fn from(error: CoreError) -> Fail {
        match error {
            CoreError::Api { status, body } => Fail(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY), body),
            other => Fail::common(Code::Unavailable, other.to_string()),
        }
    }
}

impl From<Lost> for Fail {
    fn from(lost: Lost) -> Fail {
        Fail::common(Code::Internal, lost.to_string())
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

    // Мутация: статус ядра заменён своим или тело потеряно → красный.
    #[test]
    fn a_core_refusal_is_passed_on() {
        let body = ErrorBody::new(Code::NdmsTimeout, "долго").with_details(json!({"step": "x"}));
        let Fail(status, sent) = Fail::from(CoreError::Api { status: 504, body: body.clone() });
        assert_eq!((status.as_u16(), sent), (504, body));
        let Fail(status, sent) = Fail::from(CoreError::Transport("обрыв".into()));
        assert_eq!((status.as_u16(), sent.code.as_str()), (503, "unavailable"));
    }

    // Мутация: `at_field` стирает прочие `details` → красный.
    #[test]
    fn a_field_joins_the_details() {
        let fail = Fail::module(409, "hello.busy", "занят").with_details(json!({"by": 1})).at_field("port");
        assert_eq!(fail.1.details, Some(json!({"by": 1, "field": "port"})));
        assert_eq!(Fail::module(400, "hello.bad", "нет").at_field("a[0]").1.details, Some(json!({"field": "a[0]"})));
    }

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
