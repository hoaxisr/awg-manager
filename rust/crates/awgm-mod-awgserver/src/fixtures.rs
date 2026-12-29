//! Записи и интерфейсы роутера для тестов модуля.

use awgm_proto::ndms::IfaceOut;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::data::Server;

/// Значения-метки секретов: в ответах и текстах отказов их быть не должно (B7).
pub fn server() -> Value {
    json!({
        "id": "s-0a1b2c3d", "name": "Дом", "mode": "2.0", "address": "10.8.0.1", "prefix": 24,
        "port": 51820, "mtu": 1376, "privateKey": "SERVER-PRIVATE", "publicKey": "SERVER-PUBLIC",
        "asc": {"qlen": 1000, "jc": 4, "jmin": 70, "jmax": 300, "s1": 20, "s2": 25, "s3": 10, "s4": 8,
                "h1": "1", "h2": "2", "h3": "3", "h4": "4"},
        "dns": [], "nat": "internet-only", "lanSegments": ["Bridge0"],
        "peers": [{"id": "p-1", "name": "Ноутбук", "publicKey": "PEER-PUBLIC", "privateKey": "PEER-PRIVATE",
                   "presharedKey": "PEER-PSK", "address": "10.8.0.2", "enabled": true, "dns": [],
                   "allowedIps": ["0.0.0.0/0"], "remoteSubnets": []}]
    })
}

/// У типов записи нет `Debug`, у `Result` с ними — тоже: разбор с отказом словами.
pub fn parse<T: DeserializeOwned>(value: Value) -> T {
    match serde_json::from_value(value) {
        Ok(parsed) => parsed,
        Err(e) => panic!("разбор: {e}"),
    }
}

pub fn record(value: Value) -> Server {
    parse(value)
}

/// Снимки KN-1810, см. `fixtures/README.md`.
pub const SHOW_IP_ROUTE: &str = include_str!("fixtures/show_ip_route.json");
pub const SHOW_IP_POLICY: &str = include_str!("fixtures/show_ip_policy.json");

pub fn iface(id: &str, kind: &str, description: &str, address: &str, mask: &str) -> IfaceOut {
    parse(json!({"id": id, "type": kind, "description": description, "state": "up", "linkUp": true,
                 "conf": "running", "address": address, "mask": mask, "kernel": null}))
}
