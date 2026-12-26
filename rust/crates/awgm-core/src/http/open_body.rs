//! Тело открытых `POST` (B15): читается здесь, до маршрутизации, — не длиннее `MAX` и не дольше срока заголовков.
//! Клиент без входа не держит соединение недосланным телом.

use awgm_proto::error::Code;
use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::Method;
use tokio::time::timeout;

use super::ApiError;
use crate::conn::HEADERS_WAIT;
use crate::guard::Entry;

pub(super) const MAX: usize = 4 * 1024;

/// Прочие запросы не трогает. Недочитанное соединение hyper закрывает сам.
pub(super) async fn read(req: &mut Request) -> Result<(), ApiError> {
    if req.method() != Method::POST || !matches!(req.extensions().get::<Entry>(), Some(Entry::Open)) {
        return Ok(());
    }
    let body = std::mem::take(req.body_mut());
    let Ok(Ok(bytes)) = timeout(HEADERS_WAIT, to_bytes(body, MAX)).await else {
        let text = format!("тело запроса длиннее {MAX} байт или не дошло за {} с", HEADERS_WAIT.as_secs());
        return Err(ApiError::new(Code::InvalidBody, text));
    };
    *req.body_mut() = bytes.into();
    Ok(())
}
