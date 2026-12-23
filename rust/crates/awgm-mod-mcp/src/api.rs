//! API настроек и ключей за прокси ядра (BEHAVIOR.md B12–B20, B40). Открытый текст ключа есть
//! только в ответе на создание.

use std::convert::Infallible;
use std::fs::File;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use awgm_mod_mcp::data::{Data, KeyNotFound};
use awgm_mod_mcp::keys::{self, KeyOut, LastUsed};
use awgm_proto::core::Core;
use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::events::Publish;
use awgm_proto::{HEADER_CORE_VERSION, VERSION};
use awgm_store::{Changed, StoreHandle, UpdateError};
use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection};
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{delete, get};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::log;

/// Ключи инвалидации; те же — в `resources` манифеста (держит тест манифеста).
pub const KEYS_RESOURCE: &str = "mcp.keys";
pub const SETTINGS_RESOURCE: &str = "mcp.settings";
pub const SETTINGS_PATH: &str = "/api/m/mcp/settings";
pub const KEYS_PATH: &str = "/api/m/mcp/keys";

#[derive(Clone)]
pub struct St {
    pub store: StoreHandle<Data>,
    pub core: Core,
    pub used: Arc<LastUsed>,
}

pub fn router(st: St) -> Router {
    Router::new()
        .route(SETTINGS_PATH, get(settings_get).put(settings_put))
        .route(KEYS_PATH, get(keys_list).post(key_create))
        .route(&format!("{KEYS_PATH}/{{id}}"), delete(key_revoke))
        .fallback(|| async { Fail::common(Code::NotFound, "нет такого пути") })
        .method_not_allowed_fallback(|| async { Fail::common(Code::MethodNotAllowed, "метод не поддерживается") })
        .layer(middleware::from_fn(same_version))
        .with_state(st)
}

/// Тело ошибки контракта (MODULES.md §0) со статусом.
struct Fail(StatusCode, ErrorBody);

impl Fail {
    fn common(code: Code, message: impl Into<String>) -> Fail {
        // Статусы `Code::status` — из стандартного диапазона.
        Fail(StatusCode::from_u16(code.status()).expect("статус Code годен"), ErrorBody::new(code, message))
    }

    /// Доменный код `mcp.invalid_name` (B12).
    fn invalid_name(e: keys::NameError) -> Fail {
        Fail(StatusCode::BAD_REQUEST, ErrorBody { code: "mcp.invalid_name".into(), message: e.to_string(), details: None })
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

/// Тело запроса: отказ экстрактора axum — текстом, здесь — в форме контракта.
fn body<T: DeserializeOwned>(b: Result<Bytes, BytesRejection>) -> Result<T, Fail> {
    let b = b.map_err(|e| match e.status() {
        StatusCode::PAYLOAD_TOO_LARGE => Fail::common(Code::BodyTooLarge, "тело запроса длиннее 2 МиБ"),
        _ => Fail::common(Code::InvalidBody, e.body_text()),
    })?;
    serde_json::from_slice(&b).map_err(|e| Fail::common(Code::InvalidBody, e.to_string()))
}

/// Правка файла данных. Не записалось — состояние прежнее, 500 и строка `E` (B16). `true` —
/// файл изменился.
async fn write<E: Send + 'static>(
    st: &St,
    f: impl FnOnce(&mut Data) -> Result<(), E> + Send + 'static,
) -> Result<Result<bool, E>, Fail> {
    match st.store.update(f).await {
        Ok(changed) => Ok(Ok(changed == Changed::Written)),
        Err(UpdateError::Rejected(e)) => Ok(Err(e)),
        Err(UpdateError::Io(e)) => {
            log::error(format_args!("файл данных не записан: {e}"));
            Err(Fail::common(Code::Internal, "файл данных не записан"))
        }
        Err(UpdateError::Closed) => Err(Fail::common(Code::Unavailable, "хранилище закрыто")),
    }
}

/// Инвалидация (B19). Отказ — строка `W`: изменение уже случилось, ответ о нём не зависит.
async fn publish(st: &St, resource: &str, reason: &str) {
    let p = Publish::Invalidate { resource: resource.into(), reason: reason.into() };
    if let Err(e) = st.core.publish(&p).await {
        log::warn(format_args!("событие {resource} ({reason}) не опубликовано: {e}"));
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    enabled: bool,
}

async fn settings_get(State(st): State<St>) -> Json<Settings> {
    Json(Settings { enabled: st.store.get().enabled })
}

async fn settings_put(State(st): State<St>, b: Result<Bytes, BytesRejection>) -> Result<StatusCode, Fail> {
    let Settings { enabled } = body(b)?;
    let set = move |d: &mut Data| {
        d.enabled = enabled;
        Ok::<(), Infallible>(())
    };
    match write(&st, set).await? {
        Ok(true) => publish(&st, SETTINGS_RESOURCE, "saved").await,
        Ok(false) => {}
        Err(never) => match never {},
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Listed<'a> {
    #[serde(flatten)]
    record: KeyOut<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_used_at: Option<u64>,
}

async fn keys_list(State(st): State<St>) -> Response {
    let data = st.store.get();
    let list: Vec<Listed> =
        data.keys.iter().map(|k| Listed { record: k.into(), last_used_at: st.used.get(&k.id) }).collect();
    Json(list).into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct KeyIn {
    name: String,
    #[serde(default)]
    read_only: bool,
}

/// Единственный тип с открытым текстом ключа.
#[derive(Serialize)]
struct Created<'a> {
    #[serde(flatten)]
    record: KeyOut<'a>,
    key: String,
}

async fn key_create(State(st): State<St>, b: Result<Bytes, BytesRejection>) -> Result<Response, Fail> {
    let KeyIn { name, read_only } = body(b)?;
    let name = keys::name(&name).map_err(Fail::invalid_name)?;
    // Часы до 1970 года — ноль, а не отказ.
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (key, token) =
        File::open("/dev/urandom").and_then(|mut rand| keys::mint(name, read_only, now, &mut rand)).map_err(|e| {
            log::error(format_args!("ключ не выпущен: /dev/urandom: {e}"));
            Fail::common(Code::Internal, "ключ не выпущен")
        })?;
    let record = key.clone();
    let push = move |d: &mut Data| {
        d.keys.push(record);
        Ok::<(), Infallible>(())
    };
    if let Err(never) = write(&st, push).await? {
        match never {}
    }
    publish(&st, KEYS_RESOURCE, "created").await;
    Ok((StatusCode::CREATED, Json(Created { record: (&key).into(), key: token })).into_response())
}

async fn key_revoke(State(st): State<St>, id: Result<Path<String>, PathRejection>) -> Result<StatusCode, Fail> {
    // Отказ разбора — только негодный UTF-8 в пути: такого ключа нет.
    let Path(id) = id.map_err(|_| Fail::common(Code::NotFound, "такого ключа нет"))?;
    write(&st, move |d: &mut Data| d.revoke(&id))
        .await?
        .map_err(|e: KeyNotFound| Fail::common(Code::NotFound, e.to_string()))?;
    publish(&st, KEYS_RESOURCE, "revoked").await;
    Ok(StatusCode::NO_CONTENT)
}
