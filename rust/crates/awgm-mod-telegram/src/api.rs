//! HTTP API модуля на `AWGM_MODULE_SOCK` за прокси ядра (`/api/m/telegram/*`).
//!
//! Все запросы требуют заголовок `Awgm-Core-Version` своей версии (кроме проверки
//! версии, её делает прокси ядра). Ответы — голый JSON в `camelCase`; ошибки —
//! `{"code","message","details"?}`. Секреты отдаются только явными ручками
//! `POST /reveal` с `Cache-Control: no-store` и ограничением частоты.

use std::sync::Arc;

use awgm_proto::{HEADER_CORE_VERSION, VERSION};
use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Request, State};
use axum::http::header::{CACHE_CONTROL, PRAGMA};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::egress::EgressOption;
use crate::service::{
    ActionRequest, ApiError, MODULE_NAME, ResetResponse, TelegramService, WizardVerifyResponse,
};
use crate::views::{REVEAL_CACHE_CONTROL, REVEAL_PRAGMA};
use crate::wizard::{
    CdnProfile, MAX_WIZARD_BODY_BYTES, WizardDesiredRequest, WizardPreflightReport,
    list_cdn_profiles,
};

/// Базовый префикс ручек модуля (его сохраняет прокси ядра, `MODULES.md §4`).
pub const API_PREFIX: &str = "/api/m/telegram";

/// Состояние роутера.
#[derive(Clone)]
pub struct ApiState {
    pub service: Arc<TelegramService>,
}

/// Собирает маршруты модуля.
pub fn router(service: Arc<TelegramService>, engines: &crate::executor::MtprotoExecutor) -> Router {
    Router::new()
        .route("/api/m/telegram/status", get(status_get))
        .route("/api/m/telegram/state", get(state_get))
        .route("/api/m/telegram/limits", get(limits_get))
        .route(
            "/api/m/telegram/config",
            get(config_get).put(config_put),
        )
        .route("/api/m/telegram/users", get(users_get))
        .route("/api/m/telegram/action", post(action_post))
        .route("/api/m/telegram/reveal", post(reveal_post))
        .route("/api/m/telegram/reset", post(reset_post))
        .route("/api/m/telegram/egress", get(egress_get))
        .route("/api/m/telegram/wizard/profiles", get(wizard_profiles_get))
        .route(
            "/api/m/telegram/wizard/preflight",
            post(wizard_preflight_post),
        )
        .route("/api/m/telegram/wizard/verify", post(wizard_verify_post))
        .merge(engines.routes())
        .fallback(|| async { ApiError::new(404, "not_found", "нет такого пути").into_response() })
        .method_not_allowed_fallback(|| async {
            ApiError::new(405, "method_not_allowed", "метод не поддерживается").into_response()
        })
        .layer(middleware::from_fn(same_version))
        .with_state(ApiState { service })
}

/// MODULES.md §4: версия ядра в заголовке прокси — только своя; нет заголовка — тоже отказ.
async fn same_version(req: Request, next: Next) -> Response {
    let got = req
        .headers()
        .get(HEADER_CORE_VERSION)
        .and_then(|value| value.to_str().ok());
    if got != Some(VERSION) {
        let message = format!(
            "версия ядра {}, модуля {VERSION}",
            got.unwrap_or("не указана")
        );
        return ApiError::new(409, "version_mismatch", message).into_response();
    }
    next.run(req).await
}

#[derive(Serialize)]
struct ErrorOut {
    code: String,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<Value>,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = ErrorOut {
            code: self.code,
            message: self.message,
            details: self.details,
        };
        (status, Json(body)).into_response()
    }
}

fn raw_body(body: Result<Bytes, BytesRejection>) -> Result<Bytes, ApiError> {
    body.map_err(|e| match e.status() {
        StatusCode::PAYLOAD_TOO_LARGE => {
            ApiError::new(413, "body_too_large", "тело запроса длиннее 2 МиБ")
        }
        _ => ApiError::new(400, "invalid_body", e.body_text()),
    })
}

fn parse_body<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ApiError> {
    serde_json::from_slice(bytes)
        .map_err(|e| ApiError::new(400, "invalid_body", format!("некорректное тело запроса: {e}")))
}

#[derive(Serialize)]
struct ReadyStatus {
    module: &'static str,
    ready: bool,
}

/// `GET /api/m/telegram/status` — обязательный голый ответ готовности.
async fn status_get(State(st): State<ApiState>) -> Response {
    let ready = st.service.is_ready();
    let body = Json(ReadyStatus {
        module: MODULE_NAME,
        ready,
    });
    if ready {
        (StatusCode::OK, body).into_response()
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, body).into_response()
    }
}

async fn state_get(State(st): State<ApiState>) -> Json<crate::service::StateResponse> {
    Json(st.service.state().await)
}

async fn limits_get(
    State(st): State<ApiState>,
) -> Result<Json<crate::service::LimitsResponse>, ApiError> {
    st.service.limits().map(Json)
}

async fn config_get(State(st): State<ApiState>) -> Json<crate::views::PublicConfig> {
    Json(st.service.public_config())
}

async fn config_put(
    State(st): State<ApiState>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<crate::views::PublicConfig>, ApiError> {
    let bytes = raw_body(body)?;
    let patch: crate::config::ConfigPatch = parse_body(&bytes)?;
    let service = Arc::clone(&st.service);
    tokio::spawn(async move { service.put_config(patch).await })
        .await
        .map_err(|e| ApiError::new(500, "internal", format!("ошибка задачи сохранения: {e}")))?
        .map(Json)
}

async fn users_get(
    State(st): State<ApiState>,
) -> Json<Vec<crate::users::PublicTelegramUser>> {
    Json(st.service.users())
}

async fn action_post(
    State(st): State<ApiState>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<crate::views::TelegramStatus>, ApiError> {
    let bytes = raw_body(body)?;
    let req: ActionRequest = parse_body(&bytes)?;
    let service = Arc::clone(&st.service);
    tokio::spawn(async move { service.action(req).await })
        .await
        .map_err(|e| ApiError::new(500, "internal", format!("ошибка задачи действия: {e}")))?
        .map(Json)
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RevealRequest {
    #[serde(default)]
    user_id: Option<String>,
}

async fn reveal_post(
    State(st): State<ApiState>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, ApiError> {
    let bytes = raw_body(body)?;
    let req: RevealRequest = if bytes.is_empty() {
        RevealRequest::default()
    } else {
        parse_body(&bytes)?
    };
    let revealed = st.service.reveal(req.user_id.as_deref())?;
    let mut response = Json(revealed).into_response();
    response.headers_mut().insert(
        CACHE_CONTROL,
        HeaderValue::from_static(REVEAL_CACHE_CONTROL),
    );
    response
        .headers_mut()
        .insert(PRAGMA, HeaderValue::from_static(REVEAL_PRAGMA));
    Ok(response)
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ResetRequest {}

async fn reset_post(
    State(st): State<ApiState>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<ResetResponse>, ApiError> {
    let bytes = raw_body(body)?;
    if !bytes.is_empty() {
        let _: ResetRequest = parse_body(&bytes)?;
    }
    let service = Arc::clone(&st.service);
    tokio::spawn(async move { service.reset().await })
        .await
        .map_err(|e| ApiError::new(500, "internal", format!("ошибка задачи сброса: {e}")))?
        .map(Json)
}

async fn egress_get(State(st): State<ApiState>) -> Result<Json<Vec<EgressOption>>, ApiError> {
    st.service.list_egress().await.map(Json)
}

async fn wizard_profiles_get() -> Json<Vec<CdnProfile>> {
    Json(list_cdn_profiles())
}

async fn wizard_preflight_post(
    State(st): State<ApiState>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<WizardPreflightReport>, ApiError> {
    let bytes = raw_body(body)?;
    if bytes.len() > MAX_WIZARD_BODY_BYTES {
        return Err(ApiError::new(
            413,
            "body_too_large",
            "тело запроса мастера длиннее 64 КиБ",
        ));
    }
    let req: WizardDesiredRequest = parse_body(&bytes)?;
    st.service.wizard_preflight(&req).await.map(Json)
}

async fn wizard_verify_post(
    State(st): State<ApiState>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<WizardVerifyResponse>, ApiError> {
    let bytes = raw_body(body)?;
    if bytes.len() > MAX_WIZARD_BODY_BYTES {
        return Err(ApiError::new(
            413,
            "body_too_large",
            "тело запроса мастера длиннее 64 КиБ",
        ));
    }
    if !bytes.is_empty() {
        let _: ResetRequest = parse_body(&bytes)?;
    }
    Ok(Json(st.service.wizard_verify().await))
}
