//! Маршруты: разбор `show/ip/route` и команды `ip route` / `ipv6 route` через интерфейс.

use std::net::{IpAddr, Ipv4Addr};

use serde_json::{Value, json};

use crate::net::Net;

/// Записи ответа `show/ip/route`: массив, у части прошивок — под `route`. `None` — другая форма.
pub fn entries(routes: &Value) -> Option<&Vec<Value>> {
    routes.as_array().or_else(|| routes.get("route").and_then(Value::as_array))
}

/// Интерфейс действующего маршрута по умолчанию.
pub fn default_iface(routes: &Value) -> Option<String> {
    let text = |e: &Value, key: &str| e[key].as_str().map(str::trim).unwrap_or_default().to_owned();
    let default = entries(routes)?.iter().filter(|e| matches!(text(e, "destination").as_str(), "0.0.0.0/0" | "default") && e["reject"] != true);
    default.map(|e| text(e, "interface")).find(|i| !i.is_empty())
}

/// Постановка маршрута. Повтор с другим `comment` заменяет комментарий имеющегося.
/// `reject`: пока интерфейс никто не держит, трафик не идёт мимо него.
pub fn route_add(iface: &str, net: Net, comment: &str, reject: bool) -> Value {
    command(iface, net, |route| {
        route["auto"] = json!(true);
        if reject {
            route["reject"] = json!(true);
        }
        route["comment"] = json!(comment);
    })
}

/// Снятие: называется сеть и интерфейс.
pub fn route_no(iface: &str, net: Net) -> Value {
    command(iface, net, |route| route["no"] = json!(true))
}

fn command(iface: &str, net: Net, rest: impl FnOnce(&mut Value)) -> Value {
    let (family, mut route) = match net.address {
        IpAddr::V4(address) => {
            let mask = u32::MAX.checked_shl(32 - u32::from(net.prefix)).unwrap_or(0);
            ("ip", json!({"network": address, "mask": Ipv4Addr::from(mask)}))
        }
        IpAddr::V6(_) => ("ipv6", json!({"prefix": net.to_string()})),
    };
    route["interface"] = json!(iface);
    rest(&mut route);
    json!({family: {"route": route}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Формы — 2.x и проба KN-1810 29.12 (комментарий с `+` и `/`). Мутации: маска не по префиксу;
    // `reject` всегда; снятие с комментарием: красный.
    #[test]
    fn route_b39_commands() {
        let net = |s| Net::parse(s).expect("сеть");
        assert_eq!(
            route_add("Wireguard5", net("192.168.77.0/24"), "awgm-peer:AbCd+/12", false),
            json!({"ip": {"route": {"network": "192.168.77.0", "mask": "255.255.255.0", "interface": "Wireguard5",
                                    "auto": true, "comment": "awgm-peer:AbCd+/12"}}})
        );
        assert_eq!(route_add("Wireguard5", net("10.0.0.1/32"), "c", true)["ip"]["route"]["reject"], json!(true));
        assert_eq!(
            route_no("Wireguard5", net("192.168.77.0/24")),
            json!({"ip": {"route": {"network": "192.168.77.0", "mask": "255.255.255.0", "interface": "Wireguard5", "no": true}}})
        );
        assert_eq!(route_no("W", net("fc00::/18")), json!({"ipv6": {"route": {"prefix": "fc00::/18", "interface": "W", "no": true}}}));
    }

    // Мутации: `reject` не пропускается; запись без интерфейса принята; форма `route` не читается: красный.
    #[test]
    fn default_iface_b21_skips_rejecting_and_unnamed() {
        let routes = json!([
            {"destination": "0.0.0.0/0", "interface": "Bridge0", "reject": true},
            {"destination": "default", "interface": " "},
            {"destination": "10.0.0.0/8", "interface": "Wireguard0"},
            {"destination": "default", "interface": "PPPoE0"},
        ]);
        assert_eq!(default_iface(&routes).as_deref(), Some("PPPoE0"));
        assert_eq!(default_iface(&json!({"route": routes})).as_deref(), Some("PPPoE0"));
        assert_eq!(default_iface(&json!({})), None);
    }
}
