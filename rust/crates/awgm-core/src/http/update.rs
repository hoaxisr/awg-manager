//! Ручки обновления ядра (package.md B26–B28).

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ApiError, App, Raw, body};
use crate::update::{Channel, Updates, View};

pub(super) fn routes() -> Router<App> {
    Router::new().route("/api/update", get(view)).route("/api/update/check", post(check)).route("/api/settings/updates", put(edit))
}

async fn view(State(a): State<App>) -> Json<View> {
    Json(a.updates.view().await)
}

async fn check(State(a): State<App>) -> (StatusCode, Json<Value>) {
    a.updates.check();
    (StatusCode::ACCEPTED, Json(json!({})))
}

/// Раздел `updates` настроек. `null` — в `awgm.conf` свой адрес.
#[derive(Serialize)]
pub(super) struct Section {
    channel: Option<Channel>,
}

pub(super) async fn section(u: &Updates) -> Section {
    Section { channel: u.channel().await }
}

async fn edit(State(a): State<App>, Raw(b): Raw) -> Result<Json<Section>, ApiError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Edit {
        channel: Channel,
    }
    a.updates.set_channel(body::<Edit>(&b)?.channel).await?;
    Ok(Json(section(&a.updates).await))
}
