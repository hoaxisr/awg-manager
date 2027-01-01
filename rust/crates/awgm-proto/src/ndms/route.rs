//! Маршруты: разбор `show/ip/route` и команды `ip route` / `ipv6 route` через интерфейс.

use std::net::IpAddr;

use serde_json::{Value, json};

use crate::net::{Net, mask4};

/// Записи ответа `show/ip/route`: массив, у части прошивок — под `route`. `None` — другая форма.
pub fn entries(routes: &Value) -> Option<&Vec<Value>> {
    routes.as_array().or_else(|| routes.get("route").and_then(Value::as_array))
}

/// Записи настроек (`ip/route`, `ipv6/route`): список или одна запись объектом; `{}` — ни одной.
pub fn configured(routes: &Value) -> &[Value] {
    match routes {
        Value::Array(list) => list,
        Value::Object(one) if one.is_empty() => &[],
        one => std::slice::from_ref(one),
    }
}

/// Сеть записи настроек: `prefix`, `host` или `network` с `mask`. `None` — маршрут по умолчанию
/// или другая форма.
pub fn destination(entry: &Value) -> Option<Net> {
    let text = |key: &str| entry[key].as_str();
    match text("prefix").or_else(|| text("host")) {
        Some(one) => Net::parse(one),
        None => Net::with_mask(text("network")?, text("mask")?),
    }
}

/// Интерфейс действующего маршрута по умолчанию из `show/ip/route`. Отвергающий там — `rejecting`
/// (`reject` — поле команды и настроек).
pub fn default_iface(routes: &Value) -> Option<String> {
    let text = |e: &Value, key: &str| e[key].as_str().map(str::trim).unwrap_or_default().to_owned();
    let default = entries(routes)?.iter().filter(|e| matches!(text(e, "destination").as_str(), "0.0.0.0/0" | "default") && e["rejecting"] != true);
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

/// Отказы снятия, после которых маршрута нет: `file exists` роутер отвечает на прошедшее снятие, когда на ту же
/// сеть есть другой маршрут. Для постановки это настоящий отказ.
pub const GONE: &[&str] = &["no such interface", "no such route", "file exists"];

/// Снятие: называется сеть и интерфейс.
pub fn route_no(iface: &str, net: Net) -> Value {
    command(iface, net, |route| route["no"] = json!(true))
}

/// Тело команды о маршруте по умолчанию, одно у `ip` и `ipv6`.
pub fn default_route(iface: &str, no: bool) -> Value {
    let mut route = json!({"default": true, "interface": iface});
    if no {
        route["no"] = json!(true);
    }
    route
}

/// Постановка маршрута по умолчанию IPv4. Повтор роутер принимает.
pub fn default_add(iface: &str, comment: &str) -> Value {
    let mut route = default_route(iface, false);
    route["comment"] = json!(comment);
    json!({"ip": {"route": route}})
}

/// Снятие его же. Роутер отвечает `file exists` и на прошедшее снятие ([`GONE`]).
pub fn default_no(iface: &str) -> Value {
    json!({"ip": {"route": default_route(iface, true)}})
}

fn command(iface: &str, net: Net, rest: impl FnOnce(&mut Value)) -> Value {
    let (family, mut route) = match net.address {
        IpAddr::V4(address) => {
            ("ip", json!({"network": address, "mask": mask4(net.prefix)}))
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

    // Формы — проба KN-1810 01.01.2027. Мутации: снятие без `no`; постановка без комментария: красный.
    #[test]
    fn default_route_commands() {
        assert_eq!(
            default_add("OpkgTun9", "awgm shoes"),
            json!({"ip": {"route": {"default": true, "interface": "OpkgTun9", "comment": "awgm shoes"}}})
        );
        assert_eq!(default_no("OpkgTun9"), json!({"ip": {"route": {"default": true, "interface": "OpkgTun9", "no": true}}}));
    }

    // Формы настроек — стенд 29.12 и 2.x. Мутации: `{}` — запись; одна запись не список; `host` или
    // `prefix` не читаются: красный.
    #[test]
    fn configured_b9_forms() {
        let read = |v: Value| configured(&v).iter().map(|e| destination(e).map(|n| n.to_string())).collect::<Vec<_>>();
        let net = |s: &str| Some(s.to_owned());
        assert_eq!(
            read(json!([{"network": "192.168.77.0", "mask": "255.255.255.0"}, {"host": "192.0.2.7"}, {"default": true}])),
            [net("192.168.77.0/24"), net("192.0.2.7/32"), None]
        );
        assert_eq!(read(json!({"prefix": "2001:db8::/32"})), [net("2001:db8::/32")]);
        assert!(read(json!({})).is_empty() && read(json!([])).is_empty());
    }

    // Мутации: `rejecting` не пропускается; запись без интерфейса принята; форма `route` не читается: красный.
    #[test]
    fn default_iface_b21_skips_rejecting_and_unnamed() {
        let routes = json!([
            {"destination": "0.0.0.0/0", "interface": "Bridge0", "rejecting": true},
            {"destination": "default", "interface": " "},
            {"destination": "10.0.0.0/8", "interface": "Wireguard0"},
            {"destination": "default", "interface": "PPPoE0"},
        ]);
        assert_eq!(default_iface(&routes).as_deref(), Some("PPPoE0"));
        assert_eq!(default_iface(&json!({"route": routes})).as_deref(), Some("PPPoE0"));
        assert_eq!(default_iface(&json!({})), None);
    }
}
