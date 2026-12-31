//! Туннели модулей: список и переключатель.

use awgm_proto::error::Code;
use awgm_proto::guest_tunnel::SetEnabled;
use axum::Json;
use axum::extract::{FromRef, Path, State};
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
    // Негодный id — такого туннеля нет.
    let id = id.parse().map_err(|_| ApiError::new(Code::NotFound, format!("туннеля {id} нет")))?;
    Ok(g.set_enabled(&id, enabled).await)
}
