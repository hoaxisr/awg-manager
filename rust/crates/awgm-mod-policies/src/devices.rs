//! Устройства домашней сети из `show/ip/hotspot`. Политику устройства называет ядро — по настройкам роутера: в этом
//! ответе она есть не на всех прошивках.

use std::collections::BTreeMap;

use awgm_proto::policies::Policy;
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Device {
    pub mac: String,
    /// Имя, данное человеком, иначе — каким назвалось само; пусто — безымянное.
    pub name: String,
    /// Пусто — адреса нет.
    pub address: String,
    pub online: bool,
    /// Незарегистрированному роутер политику не назначит.
    pub registered: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
}

/// Устройство на мобильном и на проводе стоит в ответе дважды — остаётся то, что в сети. Назначенное политике, но
/// роутером не названное, — тоже устройство.
pub fn devices(answer: &Value, policies: &[Policy]) -> Vec<Device> {
    let mut bound: BTreeMap<&str, &str> = policies.iter().flat_map(|p| p.devices.iter().map(|mac| (mac.as_str(), p.name.as_str()))).collect();
    let mut all: Vec<Device> = Vec::new();
    for host in answer["host"].as_array().into_iter().flatten() {
        let mac = text(host, "mac").to_ascii_lowercase();
        if mac.is_empty() {
            continue;
        }
        let name = Some(text(host, "name")).filter(|n| !n.is_empty()).unwrap_or_else(|| text(host, "hostname"));
        let address = Some(text(host, "ip")).filter(|a| *a != "0.0.0.0").unwrap_or_default();
        let registered = host.get("registered").is_none_or(yes);
        let d = Device { name: name.to_owned(), address: address.to_owned(), online: yes(&host["active"]), registered, policy: None, mac };
        match all.iter_mut().find(|x| x.mac == d.mac) {
            Some(known) if d.online => *known = d,
            Some(_) => {}
            None => all.push(d),
        }
    }
    for d in &mut all {
        d.policy = bound.remove(d.mac.as_str()).map(str::to_owned);
    }
    let unnamed = |(mac, policy): (&str, &str)| Device { mac: mac.to_owned(), name: String::new(), address: String::new(), online: false, registered: true, policy: Some(policy.to_owned()) };
    all.extend(bound.into_iter().map(unnamed));
    all
}

fn text<'a>(host: &'a Value, key: &str) -> &'a str {
    host[key].as_str().unwrap_or_default()
}

/// Прошивки отдают признак и словом.
fn yes(v: &Value) -> bool {
    v == true || v == "yes" || v == "true"
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn policy(name: &str, devices: &[&str]) -> Policy {
        let devices = devices.iter().map(|d| (*d).to_owned()).collect();
        Policy { name: name.into(), title: name.into(), standard: true, standalone: false, rev: String::new(), exits: vec![], devices, segments: vec![] }
    }

    // Мутации: политика из ответа роутера; второй ряд того же MAC — отдельно или затирает онлайн; «yes» — не в сети;
    // `0.0.0.0` — адрес; нет `registered` — не зарегистрировано; неназванное пропало → красный.
    #[test]
    fn devices_joined_with_bindings() {
        let answer = json!({"host": [
            {"mac": "02:00:00:00:00:0A", "name": "Ноутбук", "hostname": "laptop", "ip": "192.168.1.10", "active": true, "registered": true, "policy": "Policy9"},
            {"mac": "02:00:00:00:00:0a", "name": "Ноутбук", "ip": "0.0.0.0", "active": false},
            {"mac": "02:00:00:00:00:0b", "name": "", "hostname": "phone", "ip": "0.0.0.0", "active": "yes"},
            {"mac": "02:00:00:00:00:0c", "ip": "192.168.1.12", "active": "no", "registered": false},
            {"name": "без адреса"},
        ]});
        let all = devices(&answer, &[policy("Policy0", &["02:00:00:00:00:0a"]), policy("Policy1", &["02:00:00:00:00:0d"])]);
        let want = json!([
            {"mac": "02:00:00:00:00:0a", "name": "Ноутбук", "address": "192.168.1.10", "online": true, "registered": true, "policy": "Policy0"},
            {"mac": "02:00:00:00:00:0b", "name": "phone", "address": "", "online": true, "registered": true},
            {"mac": "02:00:00:00:00:0c", "name": "", "address": "192.168.1.12", "online": false, "registered": false},
            {"mac": "02:00:00:00:00:0d", "name": "", "address": "", "online": false, "registered": true, "policy": "Policy1"},
        ]);
        assert_eq!(serde_json::to_value(all).unwrap(), want);
        assert_eq!(devices(&json!({}), &[]), []);
    }
}
