//! `POST tunnels/{id}/start` — «Запустить» (B49): снимает отказ, работающий процесс перезапускает.

use awgm_proto::fail::Fail;
use axum::extract::{Path, State};
use axum::http::StatusCode;

use crate::engine::Engine;

pub async fn post(State(engine): State<Engine>, Path(id): Path<String>) -> Result<StatusCode, Fail> {
    let tunnel = super::tunnel(&engine, &id).await?;
    if !tunnel.enabled {
        return Err(Fail::module(409, "phobos.tunnel_disabled", "туннель выключен: включите его"));
    }
    engine.runner.start(tunnel.id);
    Ok(StatusCode::NO_CONTENT)
}
