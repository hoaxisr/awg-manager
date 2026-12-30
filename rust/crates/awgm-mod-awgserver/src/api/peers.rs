//! Ручки `/servers/{id}/peers`. Тело ответа с секретом здесь одно — `.conf` (B7).

use awgm_proto::body;
use awgm_proto::fail::Fail;
use awgm_proto::log;
use awgm_proto::ndms::IfaceOut;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::response::{IntoResponse, Json, Response};
use serde::Serialize;

use crate::api::server_id;
use crate::ops::{St, peers};
use crate::conf;

#[derive(Serialize)]
pub struct Added {
    id: String,
}

pub async fn add(State(st): State<St>, Path(id): Path<String>, body: Result<Bytes, BytesRejection>) -> Result<(StatusCode, Json<Added>), Fail> {
    let (id, new) = (server_id(&id)?, body::json(body)?);
    let id = st.alone_on(&id, peers::add(st.clone(), id.clone(), new)).await?;
    Ok((StatusCode::CREATED, Json(Added { id })))
}

pub async fn edit(State(st): State<St>, Path((id, pid)): Path<(String, String)>, body: Result<Bytes, BytesRejection>) -> Result<StatusCode, Fail> {
    let (id, patch) = (server_id(&id)?, body::json(body)?);
    st.alone_on(&id, peers::edit(st.clone(), id.clone(), pid, patch)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete(State(st): State<St>, Path((id, pid)): Path<(String, String)>) -> Result<StatusCode, Fail> {
    let id = server_id(&id)?;
    st.alone_on(&id, peers::delete(st.clone(), id.clone(), pid)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Текст `.conf` (B20): только по явному действию человека, в кэш не кладётся.
pub async fn conf(State(st): State<St>, Path((id, pid)): Path<(String, String)>) -> Result<Response, Fail> {
    let data = st.store.get();
    let server = data.server(&server_id(&id)?)?;
    let peer = server.peer(&pid)?;
    if peer.private_key.is_none() {
        return Err(conf::no_secret());
    }
    let stored = server.endpoint_host.as_deref();
    let list = match st.core.ndms_interfaces(false).await {
        Ok(list) => list,
        // Заданный адрес не требует роутера: без LAN-адреса пропадёт только DNS по умолчанию.
        Err(_) if stored.is_some() => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    let host = st.endpoint(stored, &list).await?;
    let conf = conf::client(server, peer, &host, lan(&list))?;
    if conf.no_dns {
        log::warn(format_args!("у клиента «{}» ({pid}) в .conf нет DNS: LAN-адрес роутера не определён", peer.name));
    }
    Ok(([(CONTENT_TYPE, "text/plain; charset=utf-8"), (CACHE_CONTROL, "no-store")], conf.text).into_response())
}

/// LAN-адрес роутера: `Bridge0` (домашняя сеть), иначе первый мост с адресом.
pub fn lan(list: &[IfaceOut]) -> Option<std::net::Ipv4Addr> {
    let bridge = |i: &&IfaceOut| i.r#type == "Bridge" && i.address.parse::<std::net::Ipv4Addr>().is_ok();
    let home = list.iter().filter(bridge).find(|i| i.id == "Bridge0").or_else(|| list.iter().find(bridge));
    home?.address.parse().ok()
}

#[cfg(test)]
mod tests;
