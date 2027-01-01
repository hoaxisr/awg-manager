//! Привязанное к интерфейсу в настройках роутера помимо него самого: статические маршруты, маршруты DNS и серверы имён.
//! Со сносом интерфейса роутер убирает их сам (стенд 5.02.C.2).

use awgm_proto::ndms::route::{configured, destination};
use serde::Serialize;
use serde_json::Value;

use super::facade::Ndms;
use super::transport::RciError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum Bound {
    /// Сеть; маршрут по умолчанию — [`Bound::DEFAULT`].
    Route(String),
    /// Группа имён (`dns-proxy route`).
    DnsRoute(String),
    NameServer(String),
}

impl Bound {
    pub const DEFAULT: &str = "default";
}

fn on<'a>(list: &'a Value, id: &str) -> impl Iterator<Item = &'a Value> {
    configured(list).iter().filter(move |e| e["interface"] == id)
}

fn routes(v: &Value, id: &str) -> Vec<Bound> {
    on(v, id).map(|e| Bound::Route(destination(e).map_or_else(|| Bound::DEFAULT.to_owned(), |n| n.to_string()))).collect()
}

/// Список записей с `group` либо объект, где группа — ключ.
fn dns_routes(v: &Value, id: &str) -> Vec<Bound> {
    let named = |g: &str| Bound::DnsRoute(g.to_owned());
    match v {
        Value::Object(by) => by.iter().filter(|(_, e)| on(e, id).next().is_some()).map(|(g, _)| named(g)).collect(),
        list => on(list, id).filter_map(|e| e["group"].as_str()).map(named).collect(),
    }
}

fn name_servers(v: &Value, id: &str) -> Vec<Bound> {
    on(v, id).filter_map(|e| e["address"].as_str()).map(|a| Bound::NameServer(a.to_owned())).collect()
}

impl Ndms {
    pub async fn bound(&self, id: &str) -> Result<Vec<Bound>, RciError> {
        let mut all = routes(&self.rci.get("show/rc/ip/route").await?, id);
        all.extend(routes(&self.rci.get("show/rc/ipv6/route").await?, id));
        all.extend(dns_routes(&self.rci.get("show/rc/dns-proxy/route").await?, id));
        all.extend(name_servers(&self.rci.get("show/rc/ip/name-server").await?, id));
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const ID: &str = "OpkgTun9";

    // Формы маршрутов и серверов имён — KN-1810, `dns-proxy route` — три формы из 2.x. Мутации: чужой интерфейс тоже;
    // объект групп не разобран / принят за одну запись → красный.
    #[test]
    fn bound_lists_only_this_interface() {
        let v4 = json!([
            {"network": "192.168.77.0", "mask": "255.255.255.0", "interface": ID, "auto": true},
            {"host": "203.0.113.7", "interface": "Wireguard0"},
            {"default": true, "interface": ID},
        ]);
        let route = |s: &str| Bound::Route(s.into());
        assert_eq!(routes(&v4, ID), [route("192.168.77.0/24"), route("default")]);
        assert_eq!(routes(&json!({"prefix": "fc00::/18", "interface": ID}), ID), [route("fc00::/18")]);
        let one = [Bound::DnsRoute("video".into())];
        assert_eq!(dns_routes(&json!([{"group": "video", "interface": ID}, {"group": "other", "interface": "ISP"}]), ID), one);
        assert_eq!(dns_routes(&json!({"video": {"interface": ID, "auto": true}, "other": {"interface": "ISP"}}), ID), one);
        let dns = json!([{"address": "10.9.9.9", "interface": ID}, {"address": "1.1.1.1"}]);
        assert_eq!(name_servers(&dns, ID), [Bound::NameServer("10.9.9.9".into())]);
        for empty in [json!([]), json!({})] {
            assert!(routes(&empty, ID).is_empty() && dns_routes(&empty, ID).is_empty() && name_servers(&empty, ID).is_empty());
        }
        assert_eq!(serde_json::to_value(&one[0]).unwrap(), json!({"kind": "dnsRoute", "value": "video"}));
    }
}
