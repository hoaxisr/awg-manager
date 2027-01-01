//! Ошибки API и разбор тела и параметров запроса.

use std::str::FromStr;

use super::*;

/// Ошибка API (ADR-0008): статус выводится из кода контракта.
#[derive(Debug)]
pub(crate) struct ApiError {
    code: Code,
    pub(super) message: String,
    details: Option<serde_json::Value>,
}

impl ApiError {
    pub(crate) fn new(code: Code, message: impl Into<String>) -> ApiError {
        ApiError { code, message: message.into(), details: None }
    }

    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    pub(crate) fn with_details(mut self, details: serde_json::Value) -> ApiError {
        self.details = Some(details);
        self
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        // Статусы таблицы `Code::status` — все из стандартного диапазона 100..=999.
        let status = StatusCode::from_u16(self.code.status()).expect("status of Code is valid");
        // Срок повтора — и заголовком: его понимают клиенты, которые тела ошибки не читают.
        let retry = self.details.as_ref().filter(|_| self.code == Code::TooManyAttempts).and_then(|d| d["retryAfter"].as_u64());
        let mut body = ErrorBody::new(self.code, self.message);
        body.details = self.details;
        let mut r = (status, Json(body)).into_response();
        if let Some(secs) = retry {
            r.headers_mut().insert(RETRY_AFTER, secs.into());
        }
        r
    }
}

impl From<TunnelError> for ApiError {
    fn from(e: TunnelError) -> ApiError {
        let code = match &e {
            TunnelError::Record(RecordError::NotFound(_)) => Code::NotFound,
            TunnelError::Record(RecordError::NotOwned(_)) => Code::NotOwned,
            TunnelError::Record(RecordError::ThirdParty) => Code::Forbidden,
            TunnelError::Record(RecordError::Exists(_) | RecordError::Taken { .. } | RecordError::HasChildren { .. } | RecordError::RelayTaken(_) | RecordError::Relayed(_) | RecordError::NoConvert(_)) => {
                Code::Conflict
            }
            TunnelError::Record(RecordError::UnknownParent(_) | RecordError::Cycle(_) | RecordError::Invalid(_)) => Code::InvalidBody,
            TunnelError::Store(_) => Code::Internal,
            TunnelError::Failed(_) | TunnelError::Closed => Code::Unavailable,
        };
        let a = ApiError::new(code, e.to_string());
        match e {
            TunnelError::Record(RecordError::Taken { holder, .. }) => a.with_details(serde_json::json!({ "holder": holder })),
            _ => a,
        }
    }
}

impl From<OpError> for ApiError {
    fn from(e: OpError) -> ApiError {
        ApiError { code: e.code, message: e.message, details: e.details }
    }
}

impl From<ApiError> for OpError {
    fn from(e: ApiError) -> OpError {
        OpError { code: e.code, message: e.message, details: e.details, forcible: false }
    }
}

/// Предел тела запроса, если у ручки нет своего.
pub(super) const BODY_MAX: usize = 2 * 1024 * 1024;

/// Тело запроса целиком, не длиннее `MAX` байт. Отказ экстрактора axum — текстом, здесь — в
/// форме контракта: длиннее — 413 `body_too_large` с пределом.
pub(crate) struct Raw<const MAX: usize = BODY_MAX>(pub Bytes);

impl<S: Send + Sync, const MAX: usize> FromRequest<S> for Raw<MAX> {
    type Rejection = ApiError;

    async fn from_request(mut req: Request, s: &S) -> Result<Self, ApiError> {
        DefaultBodyLimit::max(MAX).apply(&mut req);
        Bytes::from_request(req, s).await.map(Raw).map_err(|e| match e.status() {
            StatusCode::PAYLOAD_TOO_LARGE => ApiError::new(Code::BodyTooLarge, format!("тело запроса длиннее {MAX} байт")),
            _ => ApiError::new(Code::InvalidBody, e.body_text()),
        })
    }
}

/// Тело разбирается здесь, а не экстрактором `Json`: отказ — в формате ADR-0008, с текстом
/// serde (у неизвестного поля — его имя), и без требования `Content-Type`.
pub(crate) fn body<T: DeserializeOwned>(b: &Bytes) -> Result<T, ApiError> {
    serde_json::from_slice(b).map_err(|e| ApiError::new(Code::InvalidBody, e.to_string()))
}

/// Значение `name` из строки запроса; без percent-декодирования.
pub(crate) fn param<'a>(uri: &'a Uri, name: &str) -> Option<&'a str> {
    uri.query()?.split('&').find_map(|p| p.strip_prefix(name)?.strip_prefix('='))
}

/// Негодный id — такого туннеля нет.
pub(crate) fn id<T: FromStr>(s: &str) -> Result<T, ApiError> {
    s.parse().map_err(|_| ApiError::new(Code::NotFound, format!("туннеля {s} нет")))
}
