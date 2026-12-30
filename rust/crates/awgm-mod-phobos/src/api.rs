//! API за прокси ядра (BEHAVIOR.md, «API и события»): состояние, «Скачать заново», импорт, правка и запуск.

use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::routes::{refusals, same_version};
use awgm_proto::tunnel::{Tunnel, TunnelId};
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post, put};

use crate::engine::{self, Engine};

mod edit;
mod import;
mod start;
mod state;

pub const STATE_PATH: &str = "/api/m/phobos/state";
pub const DOWNLOAD_PATH: &str = "/api/m/phobos/engine/download";
pub const IMPORT_PATH: &str = "/api/m/phobos/import";
const TUNNEL_PATH: &str = "/api/m/phobos/tunnels/{id}";
const START_PATH: &str = "/api/m/phobos/tunnels/{id}/start";

pub fn router(engine: Engine) -> Router {
    let app = Router::new()
        .route(STATE_PATH, get(state::get))
        .route(DOWNLOAD_PATH, post(download))
        .route(IMPORT_PATH, post(import::post))
        .route(TUNNEL_PATH, put(edit::put))
        .route(START_PATH, post(start::post));
    same_version(refusals(app)).with_state(engine)
}

async fn download(State(engine): State<Engine>) -> Result<StatusCode, Fail> {
    engine.download().map_err(|engine::Busy| Fail::module(409, "phobos.busy", "движок уже скачивается"))?;
    Ok(StatusCode::ACCEPTED)
}

/// Свой туннель из пути запроса; чужой, без реле и негодный id — тоже «нет такого» (B58).
async fn tunnel(engine: &Engine, id: &str) -> Result<Tunnel, Fail> {
    let none = || Fail::common(Code::NotFound, "нет такого туннеля");
    let id: TunnelId = id.parse().map_err(|_| none())?;
    let tunnel = engine.core.tunnel(&id).await?;
    if crate::state::own(&tunnel) { Ok(tunnel) } else { Err(none()) }
}

#[cfg(test)]
mod tests;
