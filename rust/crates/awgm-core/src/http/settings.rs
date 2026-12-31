//! Настройки ядра по разделам: `/api/settings*` (system B12).

use axum::Json;
use axum::extract::State;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, App, Raw, body};
use crate::auth::access::{Access, AuthEdit, AuthView};
use crate::data::ChecksSettings;
use crate::tunnel::supervisor::Tunnels;

/// Все разделы без секретов.
pub(super) async fn all(State(a): State<App>) -> Json<Value> {
    Json(json!({ "auth": a.access.settings(), "checks": a.tunnels.check_settings(), "updates": super::update::section(&a.updates).await }))
}

pub(super) async fn auth(State(x): State<Access>, Raw(b): Raw) -> Result<Json<AuthView>, ApiError> {
    Ok(Json(x.set_ttl(body::<AuthEdit>(&b)?).await?))
}

pub(super) async fn checks(State(t): State<Tunnels>, Raw(b): Raw) -> Result<Json<ChecksSettings>, ApiError> {
    /// Раздел — целиком: без `url` отказ, а не сброс.
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Edit {
        url: String,
    }
    t.set_check_url(body::<Edit>(&b)?.url).await?;
    Ok(Json(t.check_settings()))
}
