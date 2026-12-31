//! Формы команд своего интерфейса (rci B10; тела — со стенда 5.02.C.2, фикстура
//! `tunnel/testdata/forms-5.02.C.2.json`). Модуль приватен внутри `tunnel/own/`: тело,
//! адресующее интерфейс, снаружи получается только методом `OwnedIface` (F517).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use awgm_proto::ndms::iface;
use serde_json::{Value, json};

/// Тело своей записи `n`: настройки общих форм (`awgm_proto::ndms::iface`) id не несут.
fn own(n: &str, settings: Value) -> Value {
    json!({"interface": {n: settings}})
}

pub(super) fn describe(n: &str, description: &str) -> Value {
    json!({"interface": {n: {"description": description, "security-level": {"public": true}}}})
}

pub(super) fn set_description(n: &str, description: &str) -> Value {
    json!({"interface": {n: {"description": description}}})
}

pub(super) fn address(n: &str, addr: Ipv4Addr, mask: Ipv4Addr) -> Value {
    own(n, iface::address(addr, mask))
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
    own(n, iface::mtu_mss(mtu))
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

/// Разрешить `n` в политике доступа на месте `order` среди разрешённых. Политики нет —
/// роутер её СОЗДАСТ, `order` больше числа разрешённых — отказ (стенд 5.2.2, 31.12).
pub(super) fn policy_permit(n: &str, policy: &str, order: usize) -> Value {
    permit(policy, json!({"global": true, "interface": n, "order": order}))
}

/// Снять разрешение; политики нет — роутер её СОЗДАСТ.
pub(super) fn policy_deny(n: &str, policy: &str) -> Value {
    permit(policy, json!({"global": true, "interface": n, "no": true}))
}

fn permit(policy: &str, v: Value) -> Value {
    json!({"ip": {"policy": {policy: {"permit": v}}}})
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
    own(n, iface::up(on))
}

pub(super) fn asc(n: &str, params: Value) -> Value {
    own(n, iface::asc(params))
}

/// JSON-формы снятия нет — только `parse` (rci B10).
pub(super) fn no_asc(n: &str) -> Value {
    json!({"parse": format!("interface {n} no wireguard asc")})
}

pub(super) fn private_key(n: &str, key: &str) -> Value {
    own(n, iface::private_key(key))
}

pub(super) fn peer(n: &str, p: Value) -> Value {
    own(n, iface::peer(p))
}
