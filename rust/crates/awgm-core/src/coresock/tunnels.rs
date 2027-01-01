//! Туннели на `core.sock`: туннели ядра — с правом, проверка связи своего туннеля — без него.

use awgm_proto::check::TunnelCheck;
use awgm_proto::error::Code;
use awgm_proto::guest_tunnel::GuestTunnelId;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};

use super::{Caller, St};
use crate::grant::{Granted, TunnelsRead, TunnelsWrite};
use crate::http::{ApiError, App, Raw, id as tunnel_id, out, tunnel_body};
use crate::tunnel::record::{RecordError, TunnelCreate, TunnelEdit};
use crate::tunnel::supervisor::{TunnelError, Tunnels};

/// Части работающего ядра; их нет — 503.
pub(super) fn app(st: &St) -> Result<&App, ApiError> {
    st.s.app.as_ref().ok_or_else(|| ApiError::new(Code::Unavailable, "ядро удаляется"))
}

pub(super) fn tunnels(st: &St) -> Result<&Tunnels, ApiError> {
    app(st).map(|a| &a.tunnels)
}

/// Чтение туннелей модулем — только с правом.
fn tunnels_for<'a>(_: &Granted<TunnelsRead>, st: &'a St) -> Result<&'a Tunnels, ApiError> {
    tunnels(st)
}

pub(super) async fn list(State(st): State<St>, g: Granted<TunnelsRead>) -> Result<Response, ApiError> {
    let views = tunnels_for(&g, &st)?.list().await;
    Ok(Json(views.iter().map(out).collect::<Vec<_>>()).into_response())
}

pub(super) async fn view(State(st): State<St>, g: Granted<TunnelsRead>, UrlPath(s): UrlPath<String>) -> Result<Response, ApiError> {
    let id = tunnel_id(&s)?;
    let v = tunnels_for(&g, &st)?.view(&id).await.ok_or(ApiError::from(TunnelError::Record(RecordError::NotFound(id))))?;
    Ok(Json(out(&v)).into_response())
}

/// Тело и проверки — как у `POST /api/tunnels`; создатель — опознанный модуль. Удаления и
/// вкл/выкл у модуля нет — это действия пользователя.
pub(super) async fn create(State(st): State<St>, c: Caller, g: Granted<TunnelsWrite>, Raw(b): Raw) -> Result<Response, ApiError> {
    let tc: TunnelCreate = tunnel_body(&b, false)?;
    let id = tunnels(&st)?.create_by(&g, &c.name, tc).await?;
    Ok((StatusCode::CREATED, Json(serde_json::json!({ "id": id }))).into_response())
}

pub(super) async fn edit(State(st): State<St>, c: Caller, g: Granted<TunnelsWrite>, UrlPath(s): UrlPath<String>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    let id = tunnel_id(&s)?;
    let e: TunnelEdit = tunnel_body(&b, true)?;
    tunnels(&st)?.edit_by(&g, &c.name, &id, e).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Чужой id, туннель ядра и модуль без `tunnels` в манифесте — такого туннеля у вызывающего нет.
pub(super) async fn check(State(st): State<St>, c: Caller, UrlPath(s): UrlPath<String>) -> Result<Json<TunnelCheck>, ApiError> {
    let id = tunnel_id::<GuestTunnelId>(&s)?;
    let guests = &app(&st)?.guests;
    // Без `tunnels` в манифесте строк у модуля нет.
    let check = if id.module == c.name { guests.check(&id) } else { None };
    check.map(Json).ok_or_else(|| ApiError::new(Code::NotFound, format!("туннеля {id} нет")))
}
