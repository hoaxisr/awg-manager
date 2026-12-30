//! Подсказки формы нового сервера (B13): чтение роутера в момент запроса, без кэша.

use awgm_proto::error::ErrorBody;
use awgm_proto::fail::Fail;
use awgm_proto::ndms::IfaceOut;
use awgm_proto::net::Net;
use axum::extract::State;
use axum::response::Json;
use serde::Serialize;
use serde_json::Value;

use crate::data::Mode;
use crate::endpoint::{resolve, wan};
use crate::occupied::{Editing, iface_name, occupied};
use crate::ops::St;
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
    /// Оба всегда: по версии прошивки модуль не судит, неподдержанный режим отвергнет сверка (B12).
    modes: [Mode; 2],
}

#[derive(Serialize)]
struct Segment {
    id: String,
    name: String,
    subnet: String,
}

#[derive(Serialize)]
struct Policy {
    id: String,
    name: String,
}

pub async fn get(State(st): State<St>) -> Result<Json<Options>, Fail> {
    let (core, data) = (&st.core, st.store.get());
    let list = core.ndms_interfaces(true).await?;
    let routes = core.ndms_rci("show/ip/route").await?;
    let (policies, policies_reason) = match core.ndms_rci("show/ip/policy").await {
        Ok(answer) => (policies(&answer), None),
        Err(e) => (Vec::new(), Some(Fail::from(e).1)),
    };
    // KeenDNS может и не быть; без него адрес берётся с WAN.
    let ndns = core.ndms_rci("show/ndns").await.ok();
    let endpoint_host = resolve(None, ndns.as_ref(), wan(&routes, &list)).ok();
    let busy = occupied(Ok(routes), core.ndms_rci("ip/route").await, &list, &data, Editing::Create)?;
    Ok(Json(Options {
        subnet: free_subnet(&busy).map(|n| n.to_string()),
        port: free_port(&data.servers),
        segments: list.iter().filter_map(segment).collect(),
        policies,
        policies_reason,
        endpoint_host,
        modes: [Mode::V2, Mode::V31],
    }))
}

/// Домашний сегмент — мост с подсетью.
fn segment(i: &IfaceOut) -> Option<Segment> {
    let subnet = Net::with_mask(&i.address, &i.mask).filter(|_| i.r#type == "Bridge")?;
    Some(Segment { id: i.id.clone(), name: iface_name(i).to_owned(), subnet: subnet.to_string() })
}

/// `show/ip/policy` — объект по id политики; политик нет — пусто.
fn policies(answer: &Value) -> Vec<Policy> {
    let name = |p: &Value| p["description"].as_str().map(str::trim).filter(|d| !d.is_empty()).map(str::to_owned);
    let all = answer.as_object().into_iter().flatten();
    all.map(|(id, p)| Policy { id: id.clone(), name: name(p).unwrap_or_else(|| id.clone()) }).collect()
}

#[cfg(test)]
mod tests;
