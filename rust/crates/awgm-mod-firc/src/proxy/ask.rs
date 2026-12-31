//! Собственные вопросы модуля к `fircd`: открытое соседям (B43) и трафик прокси (B44).

use axum::body::Body;
use axum::extract::Request;
use axum::http::header;
use axum::response::Response;
use http_body_util::{BodyExt, Limited};
use serde::de::DeserializeOwned;

use super::{Proxy, daemon_error, dial, failure, upstream_failure};

/// Вместо слов демона: в них могут быть данные пользователя (B17).
const REFUSED: &str = "демон FIRC отказал";
/// Предел разбираемого ответа: список групп без правил и настройки прокси малы.
const BODY_MAX: usize = 1 << 20;

impl Proxy {
    /// Тело успешного ответа на `GET`; отказ — готовым ответом.
    pub(super) async fn ask(&self, path: &str) -> Result<Body, Response> {
        let mut sender = dial(&self.socket).await.ok_or_else(upstream_failure)?;
        let req = Request::get(path).header(header::HOST, "unix").body(Body::empty()).expect("запрос годен");
        let resp = sender.send_request(req).await.map_err(|_| upstream_failure())?;
        if !resp.status().is_success() {
            return Err(failure(resp.status(), daemon_error::CODE, REFUSED));
        }
        Ok(Body::new(resp.into_body()))
    }

    /// То же, разобранное.
    pub(super) async fn read<T: DeserializeOwned>(&self, path: &str) -> Result<T, Response> {
        let body = Limited::new(self.ask(path).await?, BODY_MAX).collect().await.map_err(|_| upstream_failure())?.to_bytes();
        // Текст разбора не повторяется: в нём могут быть значения из ответа.
        serde_json::from_slice(&body).map_err(|_| upstream_failure())
    }
}
