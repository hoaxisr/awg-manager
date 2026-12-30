//! Ручки `/servers`.

use awgm_proto::body;
use awgm_proto::fail::Fail;
use awgm_proto::name::OwnId;
use awgm_proto::ndms::FRESH;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::Json;
use serde::Serialize;

use crate::api::server_id;
use crate::api::view::{Listed, ServerRow, ServerView};
use crate::endpoint;
use crate::ops::{St, create, delete, toggle};

/// Интерфейсы для состояний; `?fresh=true` — человек открыл страницу, список читается с роутера заново. Не
/// прочитан — записи всё равно отдаются (B25).
async fn listed(st: &St, query: Option<&str>) -> Listed {
    st.core.ndms_interfaces(query == Some(FRESH)).await.map_err(|e| Fail::from(e).1)
}

pub async fn list(State(st): State<St>, RawQuery(query): RawQuery) -> Json<Vec<ServerRow>> {
    // Серверов нет — роутер не спрашивается: ответ от него не зависит.
    let list = if st.store.get().servers.is_empty() { Ok(Vec::new()) } else { listed(&st, query.as_deref()).await };
    let data = st.store.get();
    Json(data.servers.iter().map(|s| ServerRow::new(&st, &data, &list, s)).collect())
}

pub async fn one(State(st): State<St>, Path(id): Path<String>, RawQuery(query): RawQuery) -> Result<Json<ServerView>, Fail> {
    let data = st.store.get();
    let server = data.server(&server_id(&id)?)?;
    let list = listed(&st, query.as_deref()).await;
    let stored = server.endpoint_host.as_deref();
    let host = match &list {
        Ok(list) => endpoint::find(&st.core, stored, list).await.ok(),
        // Роутер молчит: новых чтений не ждём.
        Err(_) => endpoint::resolve(stored, None, None).ok(),
    };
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
