//! Ручки за прокси ядра (BEHAVIOR.md «Ручки»).

use awgm_proto::routes::{refusals, same_version};
use axum::Router;
use axum::response::Json;
use axum::routing::get;

use crate::view::View;

pub const STATE_PATH: &str = "/api/m/backup/state";

pub fn router() -> Router {
    same_version(refusals(Router::new().route(STATE_PATH, get(|| async { Json(View::default()) }))))
}
