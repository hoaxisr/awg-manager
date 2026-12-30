//! Ручки `/servers`.

use awgm_proto::body;
use awgm_proto::fail::Fail;
use awgm_proto::name::OwnId;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Json;
use serde::Serialize;

use crate::api::server_id;
use crate::api::view::{ServerRow, ServerView};
use crate::endpoint;
use crate::ops::{St, create, delete, toggle};

pub async fn list(State(st): State<St>) -> Result<Json<Vec<ServerRow>>, Fail> {
    let data = st.store.get();
    // Серверов нет — роутер не спрашивается: ответ от него не зависит.
    let list = if data.servers.is_empty() { Vec::new() } else { st.core.ndms_interfaces(false).await? };
    Ok(Json(data.servers.iter().map(|s| ServerRow::new(&st, &data, &list, s)).collect()))
}

pub async fn one(State(st): State<St>, Path(id): Path<String>) -> Result<Json<ServerView>, Fail> {
    let data = st.store.get();
    let server = data.server(&server_id(&id)?)?;
    let list = st.core.ndms_interfaces(false).await?;
    let host = endpoint::find(&st.core, server.endpoint_host.as_deref(), &list).await.ok();
    let endpoint = host.map(|h| endpoint::with_port(&h, server.port));
    Ok(Json(ServerView::new(&st, &data, &list, server, endpoint)))
}

#[derive(Serialize)]
pub struct Created {
    id: OwnId,
}

pub async fn create(State(st): State<St>, body: Result<Bytes, BytesRejection>) -> Result<(StatusCode, Json<Created>), Fail> {
    let new = body::json(body)?;
    let id = st.alone(create::create(st.clone(), new)).await?;
    Ok((StatusCode::CREATED, Json(Created { id })))
}

pub async fn delete(State(st): State<St>, Path(id): Path<String>) -> Result<StatusCode, Fail> {
    st.alone(delete::delete(st.clone(), server_id(&id)?)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn start(State(st): State<St>, Path(id): Path<String>) -> Result<StatusCode, Fail> {
    switch(st, &id, true).await
}

pub async fn stop(State(st): State<St>, Path(id): Path<String>) -> Result<StatusCode, Fail> {
    switch(st, &id, false).await
}

async fn switch(st: St, id: &str, on: bool) -> Result<StatusCode, Fail> {
    st.alone(toggle::toggle(st.clone(), server_id(id)?, on)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests;
