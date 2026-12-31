//! API модуля за прокси ядра: `GET`/`PUT /api/m/hello/note` (BEHAVIOR.md B2–B4, B9). Только
//! JSON: ответы с origin панели ядро отдаёт с `CSP: sandbox` (MODULES.md §4 «Работа»).

use std::convert::Infallible;
use std::sync::Arc;

use awgm_proto::{TUNNELS_PATH, body};
use awgm_proto::core::{Core, CoreError};
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::routes::{refusals, same_version};
use awgm_proto::tunnel::TunnelState;
use awgm_store::{Changed, StoreHandle, UpdateError};
use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::data::{Data, NOTE_MAX};
use crate::tunnels::{self, Demo};

#[path = "card.rs"]
pub(crate) mod card;

/// Ключ инвалидации заметки; тот же — в `resources` манифеста (держит тест манифеста).
pub const RESOURCE: &str = "hello.note";
pub const NOTE_PATH: &str = "/api/m/hello/note";

#[derive(Clone)]
pub struct St {
    pub store: StoreHandle<Data>,
    pub core: Core,
    pub demo: Arc<Demo>,
}

impl St {
    pub fn new(core: Core, store: StoreHandle<Data>) -> St {
        St { store, core, demo: Arc::default() }
    }
}

pub fn router(st: St) -> Router {
    let app = Router::new()
        .route("/api/m/hello/card", get(card::get))
        .route(NOTE_PATH, get(note_get).put(note_put))
        .route(TUNNELS_PATH, get(tunnels::list))
        .route(tunnels::TOGGLE_PATH, post(tunnels::toggle));
    same_version(refusals(app)).with_state(st)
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

/// B3, B4: правка проверяется целиком до записи; событие — после записи и только если она была.
async fn note_put(State(st): State<St>, b: Result<Bytes, BytesRejection>) -> Result<StatusCode, Fail> {
    let NoteIn { note } = body::json(b)?;
    if note.len() > NOTE_MAX {
        let message = format!("заметка {} байт, предел {NOTE_MAX}", note.len());
        return Err(Fail::module(400, "hello.note_too_long", message).with_details(json!({ "max": NOTE_MAX })));
    }
    let set = move |d: &mut Data| {
        d.note = note;
        Ok::<(), Infallible>(())
    };
    if stored(st.store.update(set).await)? == Changed::Written {
        card::publish(&st.core, "saved").await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Итог записи файла данных.
pub fn stored(done: Result<Changed, UpdateError<Infallible>>) -> Result<Changed, Fail> {
    done.map_err(|e| match e {
        UpdateError::Rejected(never) => match never {},
        UpdateError::Io(e) => Fail::common(Code::Internal, e.to_string()),
        UpdateError::Closed => Fail::common(Code::Unavailable, "хранилище закрыто"),
    })
}

/// Число туннелей ядра в состоянии `running`.
pub async fn running(core: &Core) -> Result<usize, CoreError> {
    Ok(core.tunnels().await?.iter().filter(|t| t.state == TunnelState::Running).count())
}
