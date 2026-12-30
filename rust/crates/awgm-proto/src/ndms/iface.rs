//! Настройки интерфейса NDMS, общие у туннеля ядра и сервера модуля. Id интерфейса не несут: в тело
//! `interface.<id>` их кладёт тот, кто доказал, что интерфейс его. Формы сверены со стендом фикстурой ядра
//! (`tunnel/testdata/forms-5.02.C.2.json`).

use std::net::Ipv4Addr;

use serde_json::{Value, json};

pub fn address(address: Ipv4Addr, mask: Ipv4Addr) -> Value {
    json!({"ip": {"address": {"address": address, "mask": mask}}})
}

pub fn mtu_mss(mtu: u16) -> Value {
    json!({"ip": {"mtu": mtu, "tcp": {"adjust-mss": {"pmtu": true}}}})
}

pub fn up(on: bool) -> Value {
    json!({"up": on})
}

/// `params` — [`crate::asc::body`].
pub fn asc(params: Value) -> Value {
    json!({"wireguard": {"asc": params}})
}

pub fn private_key(key: &str) -> Value {
    json!({"wireguard": {"private-key": key}})
}

/// `peer` — формы [`super::peer`].
pub fn peer(peer: Value) -> Value {
    json!({"wireguard": {"peer": [peer]}})
}
