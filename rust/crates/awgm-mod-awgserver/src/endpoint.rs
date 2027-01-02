//! Адрес для клиентов (B21): заданный → имя KeenDNS при прямом доступе → публичный адрес WAN.
//! Внешние сервисы не опрашиваются.

use std::net::{IpAddr, Ipv4Addr};

use awgm_proto::core::Core;
use awgm_proto::fail::Fail;
use awgm_proto::ndms::IfaceOut;
use awgm_proto::ndms::route::default_iface;
use awgm_proto::ndns::keendns;
use awgm_proto::net::is_public;
use serde_json::Value;

/// Адрес интерфейса маршрута по умолчанию: `routes` — `show/ip/route`.
pub fn wan(routes: &Value, ifaces: &[IfaceOut]) -> Option<IpAddr> {
    let id = default_iface(routes).ok()??;
    ifaces.iter().find(|i| i.id == id)?.address.parse().ok()
}

/// LAN-адрес роутера: `Bridge0` (домашняя сеть), иначе первый мост с адресом.
pub fn lan(list: &[IfaceOut]) -> Option<Ipv4Addr> {
    let bridge = |i: &&IfaceOut| i.r#type == "Bridge" && i.address.parse::<Ipv4Addr>().is_ok();
    let home = list.iter().filter(bridge).find(|i| i.id == "Bridge0").or_else(|| list.iter().find(bridge));
    home?.address.parse().ok()
}

/// Хост без порта и скобок. `stored` проверен записью (`check::host`); `ndns` — `show/ndns`,
/// `None` — не прочитался или не спрашивали.
pub fn resolve(stored: Option<&str>, ndns: Option<&Value>, wan: Option<IpAddr>) -> Result<String, Fail> {
    if let Some(host) = stored.map(str::trim).filter(|h| !h.is_empty()) {
        return Ok(host.to_owned());
    }
    // Только прямой доступ: в облачном режиме имя ведёт на HTTP-прокси, не на порт сервера.
    if let Some(name) = ndns.and_then(keendns).filter(|k| k.direct) {
        return Ok(name.name);
    }
    wan.filter(|a| is_public(*a)).map(|a| a.to_string()).ok_or_else(|| {
        Fail::module(409, "awgserver.endpoint_unknown", "адрес роутера для клиентов не определился: задайте его в настройках сервера")
    })
}

/// `host:порт`; IPv6 — в скобках.
pub fn with_port(host: &str, port: u16) -> String {
    if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") }
}

/// [`resolve`] с чтениями роутера; заданный адрес их не требует. Не прочиталось — источника нет.
pub async fn find(core: &Core, stored: Option<&str>, ifaces: &[IfaceOut]) -> Result<String, Fail> {
    if stored.is_some() {
        return resolve(stored, None, None);
    }
    let (ndns, routes) = (core.ndms_rci("show/ndns").await.ok(), core.ndms_rci("show/ip/route").await.ok());
    resolve(None, ndns.as_ref(), routes.and_then(|r| wan(&r, ifaces)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::iface;
    use serde_json::json;

    fn ndns(access: &str) -> Value {
        json!({"booked": "router", "domain": "keenetic.link", "access": access})
    }

    fn found(stored: Option<&str>, ndns: Option<Value>, wan: Option<&str>) -> String {
        let wan = wan.map(|a| a.parse().expect("адрес"));
        resolve(stored, ndns.as_ref(), wan).unwrap_or_else(|e| e.1.code)
    }

    // Мутации: порядок источников переставлен; облачный KeenDNS принят; серый адрес WAN отдан: красный.
    #[test]
    fn endpoint_b21_order_of_sources() {
        let direct = || Some(ndns("direct"));
        assert_eq!(found(Some("vpn.example.org"), direct(), Some("198.51.101.7")), "vpn.example.org");
        assert_eq!(found(Some(" "), direct(), Some("93.184.216.34")), "router.keenetic.link");
        assert_eq!(found(None, Some(ndns("cloud")), Some("93.184.216.34")), "93.184.216.34");
        assert_eq!(found(None, None, Some("2606:4700::1111")), "2606:4700::1111");
        for grey in ["100.64.0.5", "192.168.1.2", "10.0.0.1", "fd00::1"] {
            assert_eq!(found(None, Some(ndns("cloud")), Some(grey)), "awgserver.endpoint_unknown", "{grey}");
        }
        assert_eq!(found(None, None, None), "awgserver.endpoint_unknown");
    }

    // Мутации: адрес не того интерфейса; `rejecting`-маршрут по умолчанию принят: красный.
    #[test]
    fn endpoint_b21_wan_is_the_default_route_interface() {
        let ifaces = [iface("Bridge0", "Bridge", "", "192.168.1.1", ""), iface("PPPoE0", "PPPoE", "", "93.184.216.34", "")];
        let routes = json!([
            {"destination": "0.0.0.0/0", "interface": "Bridge0", "rejecting": true},
            {"destination": "192.168.1.0/24", "interface": "Bridge0"},
            {"destination": "0.0.0.0/0", "interface": "PPPoE0"},
        ]);
        assert_eq!(wan(&routes, &ifaces), Some("93.184.216.34".parse().expect("адрес")));
        assert_eq!(wan(&json!([]), &ifaces), None);
        let snapshot: Value = serde_json::from_str(crate::fixtures::SHOW_IP_ROUTE).expect("снимок");
        let ifaces = [iface("PPPoE0", "PPPoE", "", "198.51.100.7", "255.255.255.255")];
        assert_eq!(wan(&snapshot, &ifaces), Some("198.51.100.7".parse().expect("адрес")));
    }
}
