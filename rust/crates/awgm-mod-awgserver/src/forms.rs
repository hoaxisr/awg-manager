//! Команды NDMS о своём интерфейсе. Каждая берёт [`OwnedIface`]: о чужом команду не собрать (B2).

use std::net::Ipv4Addr;

use awgm_proto::asc;
use awgm_proto::ndms::{Egress, iface, peer};
use awgm_proto::net::mask4;
use serde_json::{Value, json};

use crate::data::{Peer, Server};
use crate::owned::OwnedIface;

fn own(i: &OwnedIface, settings: Value) -> Value {
    json!({"interface": {i.id(): settings}})
}

/// Настройки нового интерфейса из записи (B8), в порядке применения.
pub fn settings(i: &OwnedIface, s: &Server) -> Vec<Value> {
    let mut all = vec![
        json!({"security-level": {"private": true}}),
        json!({"wireguard": {"listen-port": {"port": s.port}}}),
        iface::address(s.address, mask4(s.prefix)),
        iface::mtu_mss(s.mtu),
        iface::private_key(&s.private_key),
    ];
    all.extend(asc::body(&s.asc).map(iface::asc));
    all.into_iter().map(|settings| own(i, settings)).collect()
}

pub fn up(i: &OwnedIface, on: bool) -> Value {
    own(i, iface::up(on))
}

/// Команда о пире сервера; `peer` — формы [`awgm_proto::ndms::peer`].
pub fn peer(i: &OwnedIface, peer: Value) -> Value {
    own(i, iface::peer(peer))
}

/// Новый клиент (B17): ключ, PSK, имя, адрес /32, `connect` — одной командой.
pub fn add_peer(i: &OwnedIface, p: &Peer) -> Value {
    let mut fields = peer::peer_connect(&p.public_key, None, Some(&p.name));
    if let Some(psk) = &p.preshared_key {
        fields["preshared-key"] = json!(psk);
    }
    fields["allow-ips"] = peer::nets(&[host(p.address)]);
    self::peer(i, fields)
}

/// Сеть из одного адреса: пара (адрес, маска), как её берёт `allow-ips`.
pub fn host(address: Ipv4Addr) -> (String, String) {
    (address.to_string(), mask4(32).to_string())
}

pub fn nat(i: &OwnedIface) -> Value {
    json!({"ip": {"nat": {"interface": i.id()}}})
}

/// Снятие привязок, стоящих у интерфейса (B16а). Только стоящих: повтор снятия `ip static` прошивка
/// отвергает.
pub fn unbind(i: &OwnedIface, bound: &Egress) -> Vec<Value> {
    let id = i.id();
    let mut all: Vec<Value> =
        bound.r#static.iter().map(|to| json!({"ip": {"static": [{"no": true, "interface": id, "to-interface": to}]}})).collect();
    if bound.nat {
        all.push(json!({"ip": {"nat": [{"no": true, "interface": id}]}}));
    }
    if bound.policy.is_some() {
        all.push(json!({"ip": {"hotspot": {"policy": {"no": true, "interface": id}}}}));
    }
    all
}
