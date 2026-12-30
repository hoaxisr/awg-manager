//! Команды NDMS о своём интерфейсе. Каждая берёт [`OwnedIface`]: о чужом команду не собрать (B2).

use std::net::Ipv4Addr;

use awgm_proto::asc::{self, read};
use awgm_proto::ndms::{Egress, iface, peer};
use awgm_proto::net::{Net, mask4};
use awgm_proto::tunnel::AwgParams;
use serde_json::{Value, json};

use crate::data::{Peer, Server};
use crate::owned::OwnedIface;

fn own(i: &OwnedIface, settings: Value) -> Value {
    json!({"interface": {i.id(): settings}})
}

/// Настройки, которые уже стоят; у нового интерфейса — ни одной.
#[derive(Default, PartialEq)]
pub struct Stands {
    private: bool,
    pub port: Option<u16>,
    pub address: Option<(Ipv4Addr, Ipv4Addr)>,
    mtu: Option<u16>,
    key: bool,
    /// В виде, в каком маскировку отдают настройки роутера.
    pub asc: Option<AwgParams>,
}

impl Stands {
    /// По `show/rc/interface/<имя>`. Ключа там нет, поэтому он — всегда «не стоит»; непонятое — тоже.
    pub fn read(settings: &Value) -> Stands {
        let number = |v: &Value| v.as_u64().or_else(|| v.as_str()?.parse().ok()).and_then(|n| u16::try_from(n).ok());
        let address = |field: &str| settings["ip"]["address"][field].as_str()?.parse().ok();
        Stands {
            private: settings["security-level"]["private"] == true,
            port: number(&settings["wireguard"]["listen-port"]["port"]),
            address: address("address").zip(address("mask")),
            mtu: number(&settings["ip"]["mtu"]),
            key: false,
            asc: read::asc(settings.pointer("/wireguard/asc")).ok(),
        }
    }

    /// Роутер, который совпадает с записью.
    pub fn of(s: &Server) -> Stands {
        let asc = read::asc(asc::body(&s.asc).as_ref()).ok();
        Stands { private: true, port: Some(s.port), address: Some((s.address, mask4(s.prefix))), mtu: Some(s.mtu), key: true, asc }
    }
}

/// Настройки интерфейса из записи (B8), которых нет среди стоящих, в порядке применения.
pub fn settings(i: &OwnedIface, stands: &Stands, s: &Server) -> Vec<Value> {
    let want = Stands::of(s);
    let all = [
        (!stands.private).then(|| json!({"security-level": {"private": true}})),
        (stands.port != want.port).then(|| json!({"wireguard": {"listen-port": {"port": s.port}}})),
        (stands.address != want.address).then(|| iface::address(s.address, mask4(s.prefix))),
        (stands.mtu != want.mtu).then(|| iface::mtu_mss(s.mtu)),
        (!stands.key).then(|| iface::private_key(&s.private_key)),
        asc::body(&s.asc).filter(|_| stands.asc != want.asc).map(iface::asc),
    ];
    all.into_iter().flatten().map(|settings| own(i, settings)).collect()
}

pub fn up(i: &OwnedIface, on: bool) -> Value {
    own(i, iface::up(on))
}

/// Команда о пире сервера; `peer` — формы [`awgm_proto::ndms::peer`].
pub fn peer(i: &OwnedIface, peer: Value) -> Value {
    own(i, iface::peer(peer))
}

/// Новый клиент (B17): ключ, PSK, имя, адрес /32, `connect` — одной командой; выключенный выключен сразу.
pub fn add_peer(i: &OwnedIface, p: &Peer) -> Value {
    let (key, name) = (&p.public_key, Some(p.name.as_str()));
    let mut fields = if p.enabled { peer::peer_connect(key, None, name) } else { peer::peer_off(key, name) };
    if let Some(psk) = &p.preshared_key {
        fields["preshared-key"] = json!(psk);
    }
    fields["allow-ips"] = peer::nets(&[pair(Net::host(p.address.into()))]);
    self::peer(i, fields)
}

/// Сеть IPv4 парой (адрес, маска), как её берёт `allow-ips`.
pub fn pair(net: Net) -> (String, String) {
    (net.address.to_string(), mask4(net.prefix).to_string())
}

pub fn nat(i: &OwnedIface) -> Value {
    json!({"ip": {"nat": {"interface": i.id()}}})
}

pub fn no_nat(i: &OwnedIface) -> Value {
    json!({"ip": {"nat": [{"no": true, "interface": i.id()}]}})
}

/// Подмена источника только на выходе `to`.
pub fn static_nat(i: &OwnedIface, to: &str) -> Value {
    json!({"ip": {"static": {"interface": i.id(), "to-interface": to}}})
}

pub fn no_static_nat(i: &OwnedIface, to: &str) -> Value {
    json!({"ip": {"static": [{"no": true, "interface": i.id(), "to-interface": to}]}})
}

pub fn policy(i: &OwnedIface, id: &str) -> Value {
    json!({"ip": {"hotspot": {"policy": {"interface": i.id(), "policy": id}}}})
}

pub fn no_policy(i: &OwnedIface) -> Value {
    json!({"ip": {"hotspot": {"policy": {"no": true, "interface": i.id()}}}})
}

/// Снятие привязок, стоящих у интерфейса (B16а). Только стоящих: повтор снятия `ip static` прошивка
/// отвергает.
pub fn unbind(i: &OwnedIface, bound: &Egress) -> Vec<Value> {
    let mut all: Vec<Value> = bound.r#static.iter().map(|to| no_static_nat(i, to)).collect();
    if bound.nat {
        all.push(no_nat(i));
    }
    if bound.policy.is_some() {
        all.push(no_policy(i));
    }
    all
}
