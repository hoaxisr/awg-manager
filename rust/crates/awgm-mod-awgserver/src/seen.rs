//! Сервер, каким он стоит в Keenetic (B33): один разбор настроек — для принятия, для сверки в карточке и для
//! «Взять из Keenetic». Чего модуль потом не сможет править, он не берёт; отказ называет причину и клиента.

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr};

use awgm_proto::asc::{check_awg, has_awg3, masked, read as settings};
use awgm_proto::fail::Fail;
use awgm_proto::net::Net;
use awgm_proto::tunnel::AwgParams;
use serde_json::Value;

use crate::data::{Awg, Mode, Peer, Server};
use crate::forms::Stands;
use crate::ops::peernets::{nets_on, peers_in};
use crate::peernets;
use crate::subnet::{is_host, server_net};

/// MTU, с которым прошивка поднимает WireGuard, пока его не задали.
const MTU: u16 = 1420;

pub struct Seen {
    pub mode: Mode,
    pub address: Ipv4Addr,
    pub prefix: u8,
    pub port: u16,
    pub mtu: u16,
    pub asc: AwgParams,
    pub peers: Vec<SeenPeer>,
}

pub struct SeenPeer {
    pub key: String,
    pub name: String,
    pub address: Ipv4Addr,
    pub enabled: bool,
    /// Сети за клиентом в каноническом виде.
    pub subnets: Vec<String>,
}

/// Такой сервер под управление не берётся.
pub fn unfit(why: impl Into<String>) -> Fail {
    Fail::module(409, "awgserver.not_adoptable", why)
}

/// По `show/rc/interface/<имя>`.
pub fn read(rc: &Value) -> Result<Seen, Fail> {
    let stands = Stands::read(rc);
    let (address, mask) = stands.address.ok_or_else(|| unfit("у сервера не задан адрес"))?;
    let port = stands.port.ok_or_else(|| unfit("у сервера не задан порт"))?;
    let prefix = u32::from(mask).leading_ones() as u8;
    let asc = settings::asc(rc.pointer("/wireguard/asc")).and_then(|asc| check_awg(&asc).map(|()| asc));
    let asc = asc.map_err(|e| unfit(format!("маскировку модуль не поддерживает: {e}")))?;
    let (mode, asc) = match masked(&asc) {
        false => (Mode::Wireguard, AwgParams::default()),
        true => (Mode::Awg(if has_awg3(&asc) { Awg::V31 } else { Awg::V2 }), asc),
    };
    let mut peers: Vec<SeenPeer> = Vec::new();
    for p in peers_in(rc)? {
        let p = peer(p, server_net(address, prefix), address)?;
        if let Some(other) = peers.iter().find(|o| o.address == p.address) {
            return Err(unfit(format!("у клиентов «{}» и «{}» один адрес {}", other.name, p.name, p.address)));
        }
        peers.push(p);
    }
    Ok(Seen { mode, address, prefix, port, mtu: stands.mtu.unwrap_or(MTU), asc, peers })
}

fn peer(p: &Value, net: Net, server: Ipv4Addr) -> Result<SeenPeer, Fail> {
    let key = p["key"].as_str().unwrap_or_default().to_owned();
    let comment = p["comment"].as_str().unwrap_or_default().trim();
    let unfit = |why: &str| unfit(format!("клиент «{}»: {why}", if comment.is_empty() { &key } else { comment }));
    let nets = nets_on(p).map_err(|e| unfit(&e.1.message))?;
    if let Some(wide) = nets.iter().find(|n| n.address.is_ipv6() || n.prefix == 0) {
        return Err(unfit(&format!("в allow-ips стоит {wide}, а модуль ставит только сети IPv4")));
    }
    let (own, behind): (Vec<_>, Vec<_>) = nets.into_iter().partition(|n| n.overlaps(&net));
    let address = match own[..] {
        [Net { address: IpAddr::V4(a), prefix: 32 }] if is_host(net, a) && a != server => a,
        _ => return Err(unfit(&format!("в allow-ips нужен один адрес клиента /32 из подсети сервера {net}"))),
    };
    let subnets: Vec<_> = behind.iter().map(Net::to_string).collect();
    peernets::parse(&subnets).map_err(|e| unfit(&e.1.message))?;
    let name = if comment.is_empty() { format!("Клиент {address}") } else { comment.to_owned() };
    Ok(SeenPeer { key, name, address, enabled: p["connect"]["no"] != true, subnets })
}

/// Чем роутер разошёлся с записью: клиенты, порт, адрес, MTU, маскировка. Пусто — совпадает.
pub fn drift(s: &Server, now: &Seen) -> Vec<String> {
    let mut all = Vec::new();
    for p in now.peers.iter().filter(|p| s.peers.iter().all(|r| r.public_key != p.key)) {
        all.push(format!("добавлен «{}»", p.name));
    }
    for r in &s.peers {
        match now.peers.iter().find(|p| p.key == r.public_key) {
            None => all.push(format!("удалён «{}»", r.name)),
            Some(p) if !same(r, p) => all.push(format!("изменён «{}»", r.name)),
            Some(_) => {}
        }
    }
    if s.port != now.port {
        all.push(format!("порт {} → {}", s.port, now.port));
    }
    if (s.address, s.prefix) != (now.address, now.prefix) {
        all.push(format!("адрес {}/{} → {}/{}", s.address, s.prefix, now.address, now.prefix));
    }
    if s.mtu != now.mtu {
        all.push(format!("MTU {} → {}", s.mtu, now.mtu));
    }
    // Значений в ответе нет: среди них ключ.
    if Stands::of(s).asc.as_ref() != Some(&now.asc) {
        all.push("параметры маскировки".into());
    }
    all
}

fn same(r: &Peer, p: &SeenPeer) -> bool {
    let nets = |list: &[String]| list.iter().cloned().collect::<BTreeSet<_>>();
    (&r.name, r.address, r.enabled, nets(&r.remote_subnets)) == (&p.name, p.address, p.enabled, nets(&p.subnets))
}

#[cfg(test)]
mod tests;
