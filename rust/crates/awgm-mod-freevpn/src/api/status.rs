//! `GET /status`: модуль отвечает и готов.

use axum::extract::State;
use axum::response::Json;
use serde::Serialize;

use super::{Fail, NAME, St, require_ready};

#[derive(Serialize)]
pub(super) struct StatusOut {
    module: &'static str,
    ready: bool,
}

pub(super) async fn status(State(st): State<St>) -> Result<Json<StatusOut>, Fail> {
    require_ready(&st)?;
    Ok(Json(StatusOut {
        module: NAME,
        ready: true,
    }))
}
