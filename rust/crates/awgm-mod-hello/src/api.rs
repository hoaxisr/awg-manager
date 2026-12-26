//! API модуля за прокси ядра: `GET`/`PUT /api/m/hello/note` (BEHAVIOR.md B2–B4, B9). Только
//! JSON: ответы с origin панели ядро отдаёт с `CSP: sandbox` (MODULES.md §4 «Работа»).

use std::convert::Infallible;

use awgm_proto::core::{Core, CoreError};
use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::events::Publish;
use awgm_proto::tunnel::TunnelState;
use awgm_proto::{HEADER_CORE_VERSION, VERSION};
use awgm_store::{Changed, StoreHandle, UpdateError};
use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::data::{Data, NOTE_MAX};
use crate::log;

#[path = "card.rs"]
pub(crate) mod card;

/// Ключ инвалидации заметки; тот же — в `resources` манифеста (держит тест манифеста).
pub const RESOURCE: &str = "hello.note";
pub const NOTE_PATH: &str = "/api/m/hello/note";

#[derive(Clone)]
pub struct St {
    pub store: StoreHandle<Data>,
    pub core: Core,
}

pub fn router(st: St) -> Router {
    Router::new()
        .route("/api/m/hello/card", get(card::get))
        .route(NOTE_PATH, get(note_get).put(note_put))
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
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}

/// Доменные коды модуля: префикс — имя модуля (MODULES.md §0).
#[derive(Debug, Clone, Copy)]
enum HelloCode {
    NoteTooLong,
}

impl HelloCode {
    fn fail(self, message: String) -> Fail {
        let (status, code, details) = match self {
            HelloCode::NoteTooLong => (StatusCode::BAD_REQUEST, "hello.note_too_long", json!({ "max": NOTE_MAX })),
        };
        Fail(status, ErrorBody { code: code.into(), message, details: Some(details) })
    }
}

/// B9: версия ядра в заголовке прокси — только своя; нет заголовка — тоже несовпадение.
async fn same_version(req: Request, next: Next) -> Response {
    let got = req.headers().get(HEADER_CORE_VERSION).and_then(|v| v.to_str().ok());
    if got != Some(VERSION) {
        let msg = format!("версия ядра {}, модуля {VERSION}", got.unwrap_or("не указана"));
        return Fail::common(Code::VersionMismatch, msg).into_response();
    }
    next.run(req).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NoteOut {
    note: String,
    tunnels_running: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoteIn {
    note: String,
}

/// B2: число `running` читается у ядра в момент запроса.
async fn note_get(State(st): State<St>) -> Result<Json<NoteOut>, Fail> {
    let n = running(&st.core).await.map_err(|e| Fail::common(Code::Unavailable, e.to_string()))?;
    Ok(Json(NoteOut { note: st.store.get().note.clone(), tunnels_running: n }))
}

/// Тело запроса: отказ экстрактора axum — текстом, здесь — в форме контракта.
fn raw(b: Result<Bytes, BytesRejection>) -> Result<Bytes, Fail> {
    b.map_err(|e| match e.status() {
        StatusCode::PAYLOAD_TOO_LARGE => Fail::common(Code::BodyTooLarge, "тело запроса длиннее 2 МиБ"),
        _ => Fail::common(Code::InvalidBody, e.body_text()),
    })
}

/// B3, B4: правка проверяется целиком до записи; событие — после записи и только если она была.
async fn note_put(State(st): State<St>, b: Result<Bytes, BytesRejection>) -> Result<StatusCode, Fail> {
    let NoteIn { note } = serde_json::from_slice(&raw(b)?).map_err(|e| Fail::common(Code::InvalidBody, e.to_string()))?;
    if note.len() > NOTE_MAX {
        return Err(HelloCode::NoteTooLong.fail(format!("заметка {} байт, предел {NOTE_MAX}", note.len())));
    }
    let set = move |d: &mut Data| {
        d.note = note;
        Ok::<(), Infallible>(())
    };
    match st.store.update(set).await {
        Ok(Changed::Written) => publish(&st.core, "saved").await,
        Ok(Changed::Unchanged) => {}
        Err(UpdateError::Rejected(never)) => match never {},
        Err(UpdateError::Io(e)) => return Err(Fail::common(Code::Internal, e.to_string())),
        Err(UpdateError::Closed) => return Err(Fail::common(Code::Unavailable, "хранилище закрыто")),
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Число туннелей ядра в состоянии `running`.
pub async fn running(core: &Core) -> Result<usize, CoreError> {
    Ok(core.tunnels().await?.iter().filter(|t| t.state == TunnelState::Running).count())
}

/// Инвалидация `hello.note` и карточки: обе показывают одно. Отказ — строка `W`: изменение уже случилось, ответ о нём не зависит.
pub async fn publish(core: &Core, reason: &str) {
    for resource in [RESOURCE, card::RESOURCE] {
        let p = Publish::Invalidate { resource: resource.into(), reason: reason.into() };
        if let Err(e) = core.publish(&p).await {
            log::warn(format_args!("событие {resource} ({reason}) не опубликовано: {e}"));
        }
    }
}
