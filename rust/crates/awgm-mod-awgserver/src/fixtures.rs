//! Записи и интерфейсы роутера для тестов модуля.

use awgm_proto::keys::base64;
use awgm_proto::ndms::{IfaceOut, WireguardOut, owner_of};
use awgm_proto::testkit;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::data::{Data, Server};
use crate::module::NAME;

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

/// Второй сервер: свои id, имя, подсеть и порт.
pub fn second() -> Value {
    let mut s = server();
    for (field, value) in [("id", json!("s-00000002")), ("name", json!("Офис")), ("address", json!("10.9.0.1")), ("port", json!(51821))] {
        s[field] = value;
    }
    s
}

/// Запись `owned`: номера у NDMS и у Linux разные.
pub fn owned(ndms: &str, kernel: &str) -> Value {
    json!({"link": {"ndms": ndms, "kernel": kernel}, "staticNat": []})
}

/// Файл с одним сервером на `Wireguard2`.
pub fn data() -> Data {
    parse(json!({"schema": 1, "servers": [server()], "owned": {"s-0a1b2c3d": owned("Wireguard2", "nwg3")}}))
}

/// Интерфейс роутера; владельца по метке называет ядро.
pub fn iface(id: &str, kind: &str, description: &str, address: &str, mask: &str) -> IfaceOut {
    let owner = owner_of(description).filter(|(module, _)| module.as_str() == NAME).map(|(_, id)| id);
    IfaceOut { owner, ..testkit::iface(id, kind, description, address, mask) }
}

/// Принятый: метки нет, владельца помнит ядро.
pub fn adopted(id: &str, description: &str, server: &str) -> IfaceOut {
    IfaceOut { owner: Some(server.parse().expect("id")), ..iface(id, "Wireguard", description, "10.8.0.1", "255.255.255.0") }
}

/// Интерфейс сервера: описание с меткой модуля.
pub fn ours(id: &str, name: &str, server: &str, address: &str) -> IfaceOut {
    iface(id, "Wireguard", &format!("{name} [awgm:awgserver/{server}]"), address, "255.255.255.0")
}

/// Ключ из одинаковых байтов: настоящий по форме.
pub fn key(n: u8) -> String {
    base64(&[n; 32])
}

/// `show/rc/interface/<id>` сервера, который завёл человек: «Ноутбук» с сетью за ним и выключенный клиент без имени.
pub fn human() -> Value {
    let net = |address: &str, mask: &str| json!({"address": address, "mask": mask});
    json!({
        "security-level": {"public": true},
        "ip": {"address": net("10.20.0.1", "255.255.255.0"), "mtu": "1400"},
        "wireguard": {
            "listen-port": {"port": "51900"},
            "peer": [
                {"key": key(1), "comment": "Ноутбук",
                 "allow-ips": [net("10.20.0.2", "255.255.255.255"), net("192.168.77.0", "255.255.255.0")]},
                {"key": key(2), "allow-ips": [net("10.20.0.3", "255.255.255.255")], "connect": {"no": true}},
            ],
        },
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

/// Запись WireGuard роутера с портом.
pub fn record_on(id: &str, description: &str, port: u16) -> WireguardOut {
    WireguardOut { id: id.into(), description: description.into(), port: Some(port), peers: 0, awg: false, server: true, own: false, builtin: false }
}
