//! Занятые сети всего роутера с подписью владельца (B9, B38): подсети своих серверов, сети их
//! клиентов, адреса интерфейсов, маршруты из `show/ip/route` и статические из настроек `ip/route`.
//! Одних `show/ip/route` мало: там нет опущенных интерфейсов и части поднятых (KN-1810, 5.2.2).

use std::fmt::Display;

use awgm_proto::core::{Core, CoreError};
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::name::OwnId;
use awgm_proto::ndms::answer::listed;
use awgm_proto::ndms::route::{destination, entries};
use awgm_proto::ndms::{IfaceOut, LABEL_OPEN};
use awgm_proto::net::Net;
use serde_json::Value;

use crate::data::Data;
use crate::subnet::{Occupied, own_servers};

/// Что правится: своё занятым не считается.
#[derive(Clone, Copy)]
pub enum Editing<'a> {
    /// Нового сервера.
    Create,
    /// Подсеть сервера: сети его клиентов по-прежнему заняты.
    Server(&'a OwnId),
    /// Сети клиента; `None` — клиент ещё не заведён.
    Peer(&'a OwnId, Option<&'a str>),
}

fn unreadable(why: impl Display) -> Fail {
    Fail::common(Code::Unavailable, format!("таблица маршрутов роутера (show/ip/route) не прочитана: {why}"))
}

fn unreadable_static(why: impl Display) -> Fail {
    Fail::common(Code::Unavailable, format!("статические маршруты роутера (ip/route) не прочитаны: {why}"))
}

/// Незнакомая форма одной записи.
const ODD: &str = "незнакомая форма маршрута";

/// Статические маршруты из ответа `ip/route`, кроме маршрутов по умолчанию.
pub fn static_routes(answer: &Value) -> Result<impl Iterator<Item = &Value>, Fail> {
    Ok(listed(answer).map_err(unreadable_static)?.iter().filter(|r| r["default"] != true))
}

/// Сеть статического маршрута.
pub fn static_net(route: &Value) -> Result<Net, Fail> {
    destination(route).ok_or_else(|| unreadable_static(ODD))
}

/// Сеть из роутера: первой названный владелец остаётся, поэтому интерфейс называется интерфейсом,
/// а не маршрутом до той же сети. Маршрут по умолчанию сетью не считается.
fn add(out: &mut Vec<Occupied>, net: Net, id: &str, ifaces: &[IfaceOut]) {
    if net.prefix != 0 && out.iter().all(|o| o.net != net) {
        out.push(Occupied { router: true, net, label: label(net, id, ifaces) });
    }
}

/// [`occupied`] по свежему чтению маршрутов.
pub async fn read(core: &Core, ifaces: &[IfaceOut], data: &Data, editing: Editing<'_>) -> Result<Vec<Occupied>, Fail> {
    occupied(core.ndms_rci("show/ip/route").await, core.ndms_rci("ip/route").await, ifaces, data, editing)
}

/// `routes` и `statics` — ответы на чтения `show/ip/route` и `ip/route` как есть (`show/rc/ip/route`
/// модулю ядро не даёт): отказ чтения — отказ целиком, а не «занятых нет».
pub fn occupied(
    routes: Result<Value, CoreError>,
    statics: Result<Value, CoreError>,
    ifaces: &[IfaceOut],
    data: &Data,
    editing: Editing<'_>,
) -> Result<Vec<Occupied>, Fail> {
    let (routes, statics) = (routes?, statics?);
    let (server, skip_server, skip_peer) = match editing {
        Editing::Create => (None, None, None),
        Editing::Server(id) => (Some(id), Some(id), None),
        Editing::Peer(id, peer) => (Some(id), None, peer.map(|p| (id, p))),
    };
    let mut out = own_servers(&data.servers, skip_server);
    for s in &data.servers {
        for p in s.peers.iter().filter(|p| skip_peer != Some((&s.id, p.id.as_str()))) {
            for net in &p.remote_subnets {
                let net = Net::parse(net).ok_or_else(|| Fail::common(Code::Internal, "сеть клиента в файле модуля не разобрана"))?;
                out.push(Occupied { router: false, net, label: format!("клиент «{}» сервера «{}»", p.name, s.name) });
            }
        }
    }
    // Интерфейс правимого сервера и маршруты через него — его собственные: подсеть и сети клиентов уже
    // учтены по записи.
    let own = server.and_then(|id| data.owned.get(id)).map(|o| o.link.ndms.as_str());
    for i in ifaces.iter().filter(|i| Some(i.id.as_str()) != own) {
        let host = || i.address.parse().ok().map(Net::host);
        if let Some(net) = Net::with_mask(&i.address, &i.mask).filter(|n| n.prefix != 0).or_else(host) {
            add(&mut out, net, &i.id, ifaces);
        }
    }
    for route in entries(&routes).map_err(unreadable)? {
        let destination = route["destination"].as_str().ok_or_else(|| unreadable(ODD))?;
        if destination == "default" {
            continue;
        }
        let net = Net::parse(destination).ok_or_else(|| unreadable(ODD))?;
        let id = route["interface"].as_str().unwrap_or_default();
        if Some(id) != own {
            add(&mut out, net, id, ifaces);
        }
    }
    for route in static_routes(&statics)? {
        let net = static_net(route)?;
        let id = route["interface"].as_str().unwrap_or_default();
        if Some(id) != own {
            add(&mut out, net, id, ifaces);
        }
    }
    Ok(out)
}

/// Имя интерфейса для человека: описание без метки владельца, без описания — id.
pub fn iface_name(i: &IfaceOut) -> &str {
    Some(bare(&i.description)).filter(|d| !d.is_empty()).unwrap_or(&i.id)
}

/// Описание без метки владельца.
pub fn bare(description: &str) -> &str {
    description.split(LABEL_OPEN).next().unwrap_or_default().trim()
}

/// Подсеть самого интерфейса называется по нему, остальное — маршрутом.
fn label(net: Net, id: &str, ifaces: &[IfaceOut]) -> String {
    let iface = ifaces.iter().find(|i| i.id == id);
    let address = iface.and_then(|i| Net::parse(&i.address));
    match iface.filter(|_| address.is_some_and(|a| net.contains(&a))) {
        Some(i) => {
            let kind = if i.r#type == "Bridge" { "домашняя сеть" } else { "интерфейс" };
            format!("{kind} {}", iface_name(i))
        }
        None if id.is_empty() => "статический маршрут".to_owned(),
        None => format!("маршрут через {id}"),
    }
}

#[cfg(test)]
mod tests;
