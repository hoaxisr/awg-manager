//! Ручки обновления ядра (package.md B26–B35, Q6).

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use awgm_proto::tunnel::TunnelId;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ApiError, App, Raw, body};
use crate::update::{Channel, Updates, View};

pub(super) fn routes() -> Router<App> {
    Router::new().route("/api/update", get(view)).route("/api/update/check", post(check)).route("/api/update/install", post(install)).route("/api/settings/updates", put(edit))
}

async fn view(State(a): State<App>) -> Json<View> {
    Json(a.updates.view().await)
}

async fn check(State(a): State<App>) -> (StatusCode, Json<Value>) {
    a.updates.check();
    (StatusCode::ACCEPTED, Json(json!({})))
}

async fn install(State(a): State<App>, Raw(b): Raw) -> Result<(StatusCode, Json<Value>), ApiError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Install {
        /// Какую версию показали: сменилась — отказ `stale`, а не другая установка.
        version: String,
    }
    a.updates.install(&a.installer, body::<Install>(&b)?.version).await?;
    Ok((StatusCode::ACCEPTED, Json(json!({}))))
}

/// Раздел `updates` настроек.
#[derive(Serialize)]
pub(super) struct Section {
    /// `null` — в `awgm.conf` свой адрес.
    channel: Option<Channel>,
    /// `null` — напрямую.
    via: Option<TunnelId>,
}

pub(super) async fn section(u: &Updates) -> Section {
    Section { channel: u.channel().await, via: u.via() }
}

async fn edit(State(a): State<App>, Raw(b): Raw) -> Result<Json<Section>, ApiError> {
    /// Раздел — целиком: без поля отказ, а не сброс (`deserialize_with` делает `Option` обязательным).
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Edit {
        /// `null` — свой адрес не трогать.
        #[serde(deserialize_with = "Option::deserialize")]
        channel: Option<Channel>,
        #[serde(deserialize_with = "Option::deserialize")]
        via: Option<TunnelId>,
    }
    let Edit { channel, via } = body(&b)?;
    a.updates.edit(channel, via).await?;
    Ok(Json(section(&a.updates).await))
}
