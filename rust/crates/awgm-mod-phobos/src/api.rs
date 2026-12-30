//! API за прокси ядра: состояние движка, «Скачать заново» и импорт (BEHAVIOR.md, «API и события»).

use awgm_proto::fail::Fail;
use awgm_proto::routes::{refusals, same_version};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Serialize;

use crate::engine::{self, Engine};

mod import;

pub const STATE_PATH: &str = "/api/m/phobos/state";
pub const DOWNLOAD_PATH: &str = "/api/m/phobos/engine/download";
pub const IMPORT_PATH: &str = "/api/m/phobos/import";

pub fn router(engine: Engine) -> Router {
    let app = Router::new().route(STATE_PATH, get(state)).route(DOWNLOAD_PATH, post(download)).route(IMPORT_PATH, post(import::post));
    same_version(refusals(app)).with_state(engine)
}

#[derive(Serialize)]
struct Answer {
    engine: EngineView,
}

#[derive(Serialize)]
struct EngineView {
    version: &'static str,
    state: engine::State,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

async fn state(State(engine): State<Engine>) -> Json<Answer> {
    let (state, reason) = engine.status();
    Json(Answer { engine: EngineView { version: engine.version(), state, reason } })
}

async fn download(State(engine): State<Engine>) -> Result<StatusCode, Fail> {
    engine.download().map_err(|engine::Busy| Fail::module(409, "phobos.busy", "движок уже скачивается"))?;
    Ok(StatusCode::ACCEPTED)
}
