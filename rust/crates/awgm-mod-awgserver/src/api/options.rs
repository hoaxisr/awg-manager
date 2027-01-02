//! Подсказки формы нового сервера (B13): чтение роутера в момент запроса, без кэша.

use std::net::Ipv4Addr;

use awgm_proto::error::ErrorBody;
use awgm_proto::fail::Fail;
use awgm_proto::ndms::IfaceOut;
use axum::extract::State;
use axum::response::Json;
use serde::Serialize;

use crate::{acl, policy};
use crate::data::Awg;
use crate::endpoint::{lan, resolve, wan};
use crate::occupied::{Editing, iface_name, occupied};
use crate::ops::St;
use crate::policy::Policy;
use crate::subnet::{free_port, free_subnet};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    /// Первая свободная /24; нет — свободных не осталось.
    #[serde(skip_serializing_if = "Option::is_none")]
    subnet: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
    segments: Vec<Segment>,
    policies: Vec<Policy>,
    /// Почему `policies` пуст, если политики не прочитались: сервер создаётся и без них.
    #[serde(skip_serializing_if = "Option::is_none")]
    policies_reason: Option<ErrorBody>,
    #[serde(skip_serializing_if = "Option::is_none")]
    endpoint_host: Option<String>,
    /// LAN-адрес роутера: его получает клиент без своего DNS (B20); нет — не определён.
    #[serde(skip_serializing_if = "Option::is_none")]
    router_dns: Option<Ipv4Addr>,
    /// Оба всегда: по версии прошивки модуль не судит, неподдержанный режим отвергнет сверка (B12).
    modes: [Awg; 2],
}

#[derive(Serialize)]
struct Segment {
    id: String,
    name: String,
    subnet: String,
}

pub async fn get(State(st): State<St>) -> Result<Json<Options>, Fail> {
    let (core, data) = (&st.core, st.store.get());
    let list = core.ndms_interfaces(true).await?;
    let wireguard = core.ndms_wireguard().await?;
    let routes = core.ndms_rci("show/ip/route").await?;
    let policies = core.ndms_rci("show/ip/policy").await.map_err(Fail::from).and_then(|answer| policy::all(&answer));
    let (policies, policies_reason) = match policies {
        Ok(all) => (all, None),
        Err(e) => (Vec::new(), Some(e.1)),
    };
    // KeenDNS может и не быть; без него адрес берётся с WAN.
    let ndns = core.ndms_rci("show/ndns").await.ok();
    let endpoint_host = resolve(None, ndns.as_ref(), wan(&routes, &list)).ok();
    let busy = occupied(Ok(routes), core.ndms_rci("ip/route").await, &list, &data, Editing::Create)?;
    Ok(Json(Options {
        subnet: free_subnet(&busy).map(|n| n.to_string()),
        port: free_port(&data.servers, &wireguard),
        segments: list.iter().filter_map(segment).collect(),
        policies,
        policies_reason,
        endpoint_host,
        router_dns: lan(&list),
        modes: [Awg::V2, Awg::V31],
    }))
}

fn segment(i: &IfaceOut) -> Option<Segment> {
    Some(Segment { id: i.id.clone(), name: iface_name(i).to_owned(), subnet: acl::segment(i)?.to_string() })
}

#[cfg(test)]
mod tests;
