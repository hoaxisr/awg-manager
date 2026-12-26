//! Вход и настройки входа: `/api/auth/*`, `/api/settings`.

use awgm_proto::error::Code;
use axum::Json;
use axum::extract::{ConnectInfo, Extension, State};
use axum::http::StatusCode;
use axum::http::header::{CACHE_CONTROL, HeaderMap, SET_COOKIE};
use axum::response::{IntoResponse, Response};

use super::{ApiError, Raw, body, open_body};
use crate::auth::access::{Access, AuthEdit, Credentials};
use crate::auth::limit::Peer;
use crate::auth::session::COOKIE;
use crate::guard::{self, Entry};

/// Срок cookie — от входа, с запасом на самый долгий срок сессии: кончает сессию ядро, а не браузер.
const COOKIE_MAX_AGE: u32 = 720 * 3600;

/// Без `Secure`: панель открывают и по HTTP.
fn session_cookie(token: &str, max_age: u32) -> [(axum::http::HeaderName, String); 1] {
    [(SET_COOKIE, format!("{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}"))]
}

/// Токены сессии, предъявленные запросом; лишние — от соседних сервисов на том же имени узла.
fn presented(h: &HeaderMap) -> Vec<&str> {
    guard::tokens(h).collect()
}

pub(super) async fn auth_status(State(x): State<Access>, h: HeaderMap) -> Response {
    Json(x.status(&presented(&h))).into_response()
}

pub(super) async fn login(State(x): State<Access>, ConnectInfo(peer): ConnectInfo<Peer>, h: HeaderMap, b: Result<Raw<{ open_body::MAX }>, ApiError>) -> Result<Response, ApiError> {
    // Не прочитанное целиком — такое же негодное тело, как пустое: у входа один отказ на все.
    let c = Credentials::parse(&b.map(|Raw(b)| b).unwrap_or_default())?;
    let (who, token) = x.login(&peer, c, &presented(&h)).await?;
    Ok((session_cookie(&token, COOKIE_MAX_AGE), Json(who)).into_response())
}

pub(super) async fn logout(State(x): State<Access>, h: HeaderMap) -> Response {
    x.logout(&presented(&h));
    (StatusCode::NO_CONTENT, session_cookie("", 0)).into_response()
}

/// Ключ виден один раз — в этом ответе.
pub(super) async fn key_issue(State(x): State<Access>) -> Result<Response, ApiError> {
    let key = x.issue_key().await?;
    Ok((StatusCode::CREATED, [(CACHE_CONTROL, "no-store")], Json(serde_json::json!({ "key": key }))).into_response())
}

pub(super) async fn key_revoke(State(x): State<Access>) -> Result<StatusCode, ApiError> {
    x.revoke_key().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Билет на рукопожатие WebSocket. Вошедшему по ключу он не нужен: ключ идёт в самом рукопожатии.
pub(super) async fn ticket(State(x): State<Access>, entry: Option<Extension<Entry>>, h: HeaderMap) -> Result<Response, ApiError> {
    if matches!(entry, Some(Extension(Entry::Key(_)))) {
        return Err(ApiError::new(Code::InvalidBody, "билет выдаётся только сессии: по ключу подключайтесь с заголовком Authorization"));
    }
    let ticket = x.ticket(&presented(&h)).ok_or_else(|| ApiError::new(Code::SessionExpired, "сессия закончилась, войдите снова"))?;
    Ok(Json(serde_json::json!({ "ticket": ticket })).into_response())
}

/// Все разделы без секретов.
pub(super) async fn settings(State(x): State<Access>) -> Response {
    Json(serde_json::json!({ "auth": x.settings() })).into_response()
}

pub(super) async fn settings_auth(State(x): State<Access>, Raw(b): Raw) -> Result<Response, ApiError> {
    let e: AuthEdit = body(&b)?;
    Ok(Json(x.set_ttl(e).await?).into_response())
}
