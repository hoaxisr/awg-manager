//! `GET state`: движок и туннели модуля. Записи туннелей — из ядра на момент запроса.

use awgm_proto::fail::Fail;
use axum::Json;
use axum::extract::State;
use serde::Serialize;

use crate::engine::{self, Engine};
use crate::state::{View, own, view};

#[derive(Serialize)]
pub struct Answer {
    engine: EngineView,
    tunnels: Vec<View>,
}

#[derive(Serialize)]
struct EngineView {
    version: &'static str,
    state: engine::State,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

pub async fn get(State(engine): State<Engine>) -> Result<Json<Answer>, Fail> {
    let tunnels = engine.core.tunnels().await?;
    let data = engine.store.get();
    let tunnels = tunnels.into_iter().filter(own).map(|t| {
        let (ready, phase) = engine.runner.look(&t.id);
        let params = data.tunnels.get(&t.id);
        view(t, params, ready, phase)
    });
    let tunnels = tunnels.collect();
    let (state, reason) = engine.status();
    Ok(Json(Answer { engine: EngineView { version: engine.version(), state, reason }, tunnels }))
}
