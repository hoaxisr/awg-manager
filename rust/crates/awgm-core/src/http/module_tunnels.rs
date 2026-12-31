//! Туннели модулей: список, переключатель и настройки проверки связи.

use awgm_proto::check::CheckEdit;
use awgm_proto::guest_tunnel::SetEnabled;
use axum::Json;
use axum::extract::{FromRef, Path, State};
use axum::http::StatusCode;
use axum::response::Response;

use super::{ApiError, App, Raw, body};
use crate::tunnel::guest::{Guests, View};

impl FromRef<App> for Guests {
    fn from_ref(a: &App) -> Guests {
        a.guests.clone()
    }
}

pub(super) async fn list(State(g): State<Guests>) -> Json<Vec<View>> {
    Json(g.views().await)
}

pub(super) async fn enabled(State(g): State<Guests>, Path(id): Path<String>, Raw(b): Raw) -> Result<Response, ApiError> {
    let SetEnabled { enabled } = body(&b)?;
    Ok(g.set_enabled(&super::id(&id)?, enabled).await)
}

pub(super) async fn check(State(g): State<Guests>, Path(id): Path<String>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    g.edit_check(&super::id(&id)?, body::<CheckEdit>(&b)?).await?;
    Ok(StatusCode::NO_CONTENT)
}
