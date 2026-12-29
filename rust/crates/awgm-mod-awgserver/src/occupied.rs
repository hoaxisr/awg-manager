//! Занятые сети всего роутера с подписью владельца (B9, B38): подсети интерфейсов и статические
//! маршруты из `show/ip/route`, подсети своих серверов, сети их клиентов.
#![cfg_attr(not(test), expect(dead_code, reason = "потребитель — М3"))]

use awgm_proto::core::CoreError;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::name::OwnId;
use awgm_proto::ndms::route::entries;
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

fn unreadable() -> Fail {
    Fail::common(Code::Unavailable, "таблица маршрутов роутера (show/ip/route) не разобрана")
}

/// `routes` — ответ на чтение `show/ip/route` как есть: отказ чтения — отказ целиком, а не
/// «занятых нет».
pub fn occupied(routes: Result<Value, CoreError>, ifaces: &[IfaceOut], data: &Data, editing: Editing<'_>) -> Result<Vec<Occupied>, Fail> {
    let routes = routes?;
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
    // Маршруты через интерфейс правимого сервера — его собственные: подсеть и сети клиентов уже
    // учтены по записи.
    let own = server.and_then(|id| data.owned.get(id)).map(|o| o.link.ndms.as_str());
    for route in entries(&routes).ok_or_else(unreadable)? {
        let destination = route["destination"].as_str().ok_or_else(unreadable)?;
        if destination == "default" {
            continue;
        }
        let net = Net::parse(destination).ok_or_else(unreadable)?;
        let id = route["interface"].as_str().unwrap_or_default();
        if net.prefix == 0 || Some(id) == own {
            continue;
        }
        out.push(Occupied { router: true, net, label: label(net, id, ifaces) });
    }
    Ok(out)
}

/// Подсеть самого интерфейса называется по нему, остальное — маршрутом.
fn label(net: Net, id: &str, ifaces: &[IfaceOut]) -> String {
    let iface = ifaces.iter().find(|i| i.id == id);
    let address = iface.and_then(|i| Net::parse(&i.address));
    match iface.filter(|_| address.is_some_and(|a| net.contains(&a))) {
        Some(i) => {
            let name = i.description.split(LABEL_OPEN).next().map(str::trim).filter(|d| !d.is_empty()).unwrap_or(id);
            let kind = if i.r#type == "Bridge" { "домашняя сеть" } else { "интерфейс" };
            format!("{kind} {name}")
        }
        None if id.is_empty() => "статический маршрут".to_owned(),
        None => format!("маршрут через {id}"),
    }
}

#[cfg(test)]
mod tests;
