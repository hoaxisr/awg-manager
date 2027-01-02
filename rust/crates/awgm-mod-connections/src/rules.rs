//! Имена узлов и группы DNS роутера: `show/object-group/fqdn` — какие адреса роутер узнал для имён своих групп.

use std::collections::HashMap;
use std::net::IpAddr;

use awgm_proto::ndms::answer::accepted;
use serde::de::Error as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const OBJECT_GROUPS: &str = "show/object-group/fqdn";

/// Адрес узнан по имени `host` из группы `group`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct Hit {
    pub group: String,
    pub host: String,
    /// `host` найдено, а не записано в самой группе.
    #[serde(skip)]
    exact: bool,
}

/// 5.02.C.2 кладёт группы внутрь `policy[]`, даже когда политик доступа нет; раньше они лежали сверху.
#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    group: Vec<Group>,
    #[serde(default)]
    policy: Vec<Policy>,
}

#[derive(Deserialize)]
struct Policy {
    #[serde(default)]
    group: Vec<Group>,
}

#[derive(Deserialize)]
struct Group {
    #[serde(rename = "group-name")]
    name: String,
    #[serde(default)]
    entry: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(default)]
    fqdn: String,
    /// Имя в настройках группы, по которому найдено `fqdn`; у него самого — оно же.
    #[serde(default)]
    parent: String,
    #[serde(default)]
    ipv4: Vec<Address>,
    #[serde(default)]
    ipv6: Vec<Address>,
}

#[derive(Deserialize)]
struct Address {
    #[serde(default)]
    address: String,
}

/// Группа у адреса — один раз. Роутер повторяет адрес и под найденным именем, и под тем, что записано в группе:
/// остаётся найденное, оно точнее. Отказ внутри ответа 200 — не прочитано.
pub fn by_address(answer: Value) -> Result<HashMap<IpAddr, Vec<Hit>>, serde_json::Error> {
    accepted(&answer).map_err(serde_json::Error::custom)?;
    let mut out: HashMap<IpAddr, Vec<Hit>> = HashMap::new();
    let Answer { group, policy } = Answer::deserialize(answer)?;
    for g in group.into_iter().chain(policy.into_iter().flat_map(|p| p.group)) {
        for e in &g.entry {
            // 5.02.C.2 пишет найденное с точкой на конце, записанное в группе — без неё.
            let host = e.fqdn.trim_end_matches('.');
            let hit = Hit { group: g.name.clone(), host: host.to_owned(), exact: host != e.parent.trim_end_matches('.') };
            for ip in e.ipv4.iter().chain(&e.ipv6).filter_map(|a| a.address.parse().ok()) {
                let hits = out.entry(ip).or_default();
                match hits.iter_mut().find(|h| h.group == g.name) {
                    None => hits.push(hit.clone()),
                    Some(known) if hit.exact && !known.exact => known.clone_from(&hit),
                    Some(_) => {}
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hits(answer: Value, ip: &str) -> Vec<(String, String)> {
        let all = by_address(answer).unwrap();
        all.get(&ip.parse().unwrap()).into_iter().flatten().map(|h| (h.group.clone(), h.host.clone())).collect()
    }

    fn pair(group: &str, host: &str) -> (String, String) {
        (group.into(), host.into())
    }

    // Мутации: адреса v6 не берутся; группа в нескольких экземплярах; точное имя не вытесняет записанное в группе;
    // записанное вытесняет точное; вторая группа того же адреса потеряна; `policy` не читается; точка остаётся в `host`
    // или в сравнении с `parent` → красный.
    #[test]
    fn address_knows_its_groups_and_the_exact_name() {
        let group = |name: &str, entry: Value| json!({"group-name": name, "entry": entry});
        let one = |fqdn: &str, parent: &str, v4: &str| json!({"fqdn": fqdn, "type": "runtime", "parent": parent, "ipv4": [{"address": v4}], "ipv6": []});
        let (own, exact) = (one("example.com", "example.com", "198.51.100.1"), one("m.example.com", "example.com", "198.51.100.1"));
        for entries in [json!([own, exact]), json!([exact, own])] {
            assert_eq!(hits(json!({"group": [group("Видео", entries)]}), "198.51.100.1"), [pair("Видео", "m.example.com")]);
        }
        // Два найденных имени: остаётся первое.
        let other = one("cdn.example.com", "example.com", "198.51.100.1");
        assert_eq!(hits(json!({"group": [group("Видео", json!([exact, other]))]}), "198.51.100.1"), [pair("Видео", "m.example.com")]);
        // Общий адрес двух групп.
        let two = json!({"group": [group("Видео", json!([exact])), group("hosting_p1", json!([other]))]});
        assert_eq!(hits(two, "198.51.100.1"), [pair("Видео", "m.example.com"), pair("hosting_p1", "cdn.example.com")]);

        // Точка на конце — не часть домена, и сам домен группы с ней не становится найденным.
        let dotted = json!({"group": [group("Видео", json!([one("example.com.", "example.com", "198.51.100.1"), exact]))]});
        assert_eq!(hits(dotted, "198.51.100.1"), [pair("Видео", "m.example.com")]);
        let dotted = json!({"group": [group("Видео", json!([one("m.example.com.", "example.com", "198.51.100.1")]))]});
        assert_eq!(hits(dotted, "198.51.100.1"), [pair("Видео", "m.example.com")]);

        // Форма 5.02.C.2: группы внутри политик, одна и та же — у каждой.
        let nested = json!({"policy": [{"policy-name": "default", "group": [group("Видео", json!([own]))]}, {"policy-name": "Policy0", "group": [group("Видео", json!([exact]))]}]});
        assert_eq!(hits(nested, "198.51.100.1"), [pair("Видео", "m.example.com")]);

        let both = json!({"fqdn": "a.example", "parent": "a.example", "ipv4": [{"address": "203.0.113.1"}, {"address": "мусор"}], "ipv6": [{"address": "2001:db8:0:0::84"}]});
        let all = json!({"group": [group("A", json!([both]))]});
        for ip in ["203.0.113.1", "2001:db8::84"] {
            assert_eq!(hits(all.clone(), ip), [pair("A", "a.example")]);
        }
    }

    // Мутации: нет групп — отказ; отказ внутри ответа — «групп нет» → красный.
    #[test]
    fn no_groups_is_not_a_refusal() {
        for none in [json!({}), json!({"group": []}), json!({"policy": [{"policy-name": "default", "group": []}]}), json!([]), json!({"group": [{"group-name": "пустая"}]})] {
            assert_eq!(by_address(none).unwrap(), HashMap::new());
        }
        assert!(by_address(json!("ошибка")).is_err() && by_address(awgm_devkit::unread()).is_err());
    }
}
