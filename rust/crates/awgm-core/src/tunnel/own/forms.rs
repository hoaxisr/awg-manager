//! Формы команд своего интерфейса (rci B10; тела — со стенда 5.02.C.2, фикстура
//! `tunnel/testdata/forms-5.02.C.2.json`). Модуль приватен внутри `tunnel/own/`: тело,
//! адресующее интерфейс, снаружи получается только методом `OwnedIface` (F517).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use serde_json::{Value, json};

pub(super) fn describe(n: &str, description: &str) -> Value {
    json!({"interface": {n: {"description": description, "security-level": {"public": true}}}})
}

pub(super) fn set_description(n: &str, description: &str) -> Value {
    json!({"interface": {n: {"description": description}}})
}

pub(super) fn address(n: &str, addr: Ipv4Addr, mask: Ipv4Addr) -> Value {
    json!({"interface": {n: {"ip": {"address": {"address": addr.to_string(), "mask": mask.to_string()}}}}})
}

/// Замена, а не добавление: `{"no":true}` снимает прежние адреса (rci B10).
pub(super) fn ipv6_address(n: &str, addr: Ipv6Addr) -> Value {
    json!({"interface": {n: {"ipv6": {"address": [{"no": true}, {"block": format!("{addr}/128")}]}}}})
}

/// Снять все IPv6-адреса: первый элемент `ipv6_address`, принятый на стенде («cleared
/// addresses»), без нового блока.
pub(super) fn clear_ipv6(n: &str) -> Value {
    json!({"interface": {n: {"ipv6": {"address": [{"no": true}]}}}})
}

pub(super) fn mtu_mss(n: &str, mtu: u16) -> Value {
    json!({"interface": {n: {"ip": {"mtu": mtu, "tcp": {"adjust-mss": {"pmtu": true}}}}}})
}

pub(super) fn ip_global(n: &str) -> Value {
    json!({"interface": {n: {"ip": {"global": {"auto": true}}}}})
}

/// JSON-формы снятия нет — только `parse` (rci B10).
pub(super) fn no_ip_global(n: &str) -> Value {
    json!({"parse": format!("interface {n} no ip global")})
}

/// id интерфейса — значением, не ключом пути: `GigabitEthernet0/Vlan2` в пути ломается (rci B4).
pub(super) fn name_server(n: &str, addr: IpAddr, no: bool) -> Value {
    let mut v = json!({"address": addr.to_string(), "interface": n});
    with_no(&mut v, no);
    json!({"ip": {"name-server": v}})
}

pub(super) fn default_route(n: &str, no: bool) -> Value {
    json!({"ip": {"route": route(n, no)}})
}

pub(super) fn default_route6(n: &str, no: bool) -> Value {
    json!({"ipv6": {"route": route(n, no)}})
}

fn route(n: &str, no: bool) -> Value {
    let mut v = json!({"default": true, "interface": n});
    with_no(&mut v, no);
    v
}

fn with_no(v: &mut Value, no: bool) {
    if no {
        v["no"] = json!(true);
    }
}

pub(super) fn up(n: &str, on: bool) -> Value {
    json!({"interface": {n: {"up": on}}})
}

pub(super) fn asc(n: &str, params: Value) -> Value {
    json!({"interface": {n: {"wireguard": {"asc": params}}}})
}

/// JSON-формы снятия нет — только `parse` (rci B10).
pub(super) fn no_asc(n: &str) -> Value {
    json!({"parse": format!("interface {n} no wireguard asc")})
}

pub(super) fn private_key(n: &str, key: &str) -> Value {
    json!({"interface": {n: {"wireguard": {"private-key": key}}}})
}

pub(super) fn peer(n: &str, p: Value) -> Value {
    json!({"interface": {n: {"wireguard": {"peer": [p]}}}})
}
