//! Ручки `/servers`.

use std::fs::File;

use awgm_proto::body;
use awgm_proto::clock::unix_now;
use awgm_proto::fail::Fail;
use awgm_proto::name::OwnId;
use awgm_proto::ndms::FRESH;
use awgm_proto::tunnel::AwgParams;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::http::header::{CACHE_CONTROL, HeaderName};
use axum::response::Json;
use serde::Serialize;

use crate::api::server_id;
use crate::api::view::{ServerRow, ServerView};
use crate::observe::{Listed, listed};
use crate::data::{Mode, no_masking};
use crate::ops::{St, adopt, apply, create, delete, edit, no_random, toggle};
use crate::ops::apply::Applied;
use crate::ops::peernets::settings_of;
use crate::owned::prove;
use crate::{acl, ascgen, endpoint, live, seen};

pub async fn list(State(st): State<St>, RawQuery(query): RawQuery) -> Json<Vec<ServerRow>> {
    // Серверов нет — роутер не спрашивается: ответ от него не зависит.
    let list = if st.store.get().servers.is_empty() { Ok(Vec::new()) } else { listed(&st.core, query.as_deref() == Some(FRESH)).await };
    // Один на все серверы без заданного адреса: читается только если такие есть.
    let found = match st.store.get().servers.iter().any(|s| s.endpoint_host.is_none()) {
        true => host(&st, &list, None).await,
        false => None,
    };
    let data = st.store.get();
    // По одному чтению на сервер: «на связи N из M» (B44).
    let now = unix_now();
    let mut rows = Vec::new();
    for s in &data.servers {
        let seen = live::read(&st, &s.id, now, None).await;
        let host = s.endpoint_host.as_deref().or(found.as_deref());
        rows.push(ServerRow::new(&st, &data, &list, s, host.map(|h| endpoint::with_port(h, s.port)), seen.as_ref()));
    }
    Json(rows)
}

/// Адрес для клиентов (B21) без порта; нет — не определился. Список не прочитан — новых чтений не ждём.
async fn host(st: &St, list: &Listed, stored: Option<&str>) -> Option<String> {
    match list {
        Ok(list) => st.endpoint(stored, list).await.ok(),
        Err(_) => endpoint::resolve(stored, None, None).ok(),
    }
}

pub async fn one(State(st): State<St>, Path(id): Path<String>, RawQuery(query): RawQuery) -> Result<Json<ServerView>, Fail> {
    let data = st.store.get();
    let server = data.server(&server_id(&id)?)?;
    let list = listed(&st.core, query.as_deref() == Some(FRESH)).await;
    let host = host(&st, &list, server.endpoint_host.as_deref()).await;
    let endpoint = host.map(|h| endpoint::with_port(&h, server.port));
    let seen = live::read(&st, &server.id, unix_now(), None).await;
    let mut view = ServerView::new(&st, &data, &list, server, endpoint, seen);
    if let Some(own) = list.as_ref().ok().and_then(|list| prove(list, &data, &server.id)) {
        let settings = settings_of(&st.core, &own).await.ok();
        // Чего модуль не берёт, то и есть отличие: его причина — вместо разницы.
        let drift = settings.as_ref().filter(|_| data.is_adopted(&server.id)).map(seen::read);
        view.drift = drift.map(|now| now.map_or_else(|e| vec![e.1.message], |now| seen::drift(server, &now)));
        view.foreign_acl = settings.map(|s| acl::foreign(&own, &s));
    }
    Ok(Json(view))
}

#[derive(Serialize)]
pub struct Created {
    pub id: OwnId,
}

pub async fn create(State(st): State<St>, body: Result<Bytes, BytesRejection>) -> Result<(StatusCode, Json<Created>), Fail> {
    let new = body::json(body)?;
    let id = st.alone(create::create(st.clone(), new)).await?;
    Ok((StatusCode::CREATED, Json(Created { id })))
}

/// В теле бывает ключ защиты заголовков: отказ разбора присланного не цитирует.
pub async fn edit(State(st): State<St>, Path(id): Path<String>, body: Result<Bytes, BytesRejection>) -> Result<StatusCode, Fail> {
    let (id, wanted) = (server_id(&id)?, body::secret(body)?);
    st.alone_on(&id, edit::edit(st.clone(), id.clone(), wanted)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn apply(State(st): State<St>, Path(id): Path<String>) -> Result<Json<Applied>, Fail> {
    let id = server_id(&id)?;
    st.alone_on(&id, apply::apply(st.clone(), id.clone())).await.map(Json)
}

/// Новая маскировка того же режима (B11) — только ответом. Ключ защиты заголовков в нём есть: человек просил новые
/// значения, и другого пути отдать их в `PUT` нет (B7).
pub async fn masking(State(st): State<St>, Path(id): Path<String>) -> Result<([(HeaderName, &'static str); 1], Json<AwgParams>), Fail> {
    let Mode::Awg(mode) = st.store.get().server(&server_id(&id)?)?.mode else { return Err(no_masking()) };
    let new = File::open("/dev/urandom").and_then(|mut random| ascgen::generate(mode, &mut random)).map_err(no_random)?;
    Ok(([(CACHE_CONTROL, "no-store")], Json(new)))
}

pub async fn delete(State(st): State<St>, Path(id): Path<String>) -> Result<StatusCode, Fail> {
    let id = server_id(&id)?;
    st.alone_on(&id, delete::delete(st.clone(), id.clone())).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Правки, сделанные в Keenetic, — в запись (B33).
pub async fn take(State(st): State<St>, Path(id): Path<String>) -> Result<StatusCode, Fail> {
    let id = server_id(&id)?;
    st.alone_on(&id, adopt::take(st.clone(), id.clone())).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Вернуть Keenetic (B33).
pub async fn release(State(st): State<St>, Path(id): Path<String>) -> Result<StatusCode, Fail> {
    let id = server_id(&id)?;
    st.alone_on(&id, adopt::release(st.clone(), id.clone())).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn start(State(st): State<St>, Path(id): Path<String>) -> Result<StatusCode, Fail> {
    switch(st, &id, true).await
}

pub async fn stop(State(st): State<St>, Path(id): Path<String>) -> Result<StatusCode, Fail> {
    switch(st, &id, false).await
}

async fn switch(st: St, id: &str, on: bool) -> Result<StatusCode, Fail> {
    let id = server_id(id)?;
    st.alone_on(&id, toggle::toggle(st.clone(), id.clone(), on)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests;
