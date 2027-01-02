//! Привязанное к интерфейсам в настройках роутера: маршруты, маршруты по доменам, серверы DNS. Поведение — стенд
//! KN-1810, 5.02.C.2, 02.01.2027. Снятие отсутствующего фейк принимает молча.

use super::*;
use std::hash::{DefaultHasher, Hash, Hasher};

/// Раздел и список: `show/rc/<раздел>/<список>`, он же — путь команды; поля, по которым роутер узнаёт запись; поле,
/// которое он добавляет пустым.
const LISTS: [(&str, &str, &[&str], Option<&str>); 4] = [
    ("ip", "route", &["network", "mask", "host", "default", "interface"], Some("comment")),
    ("ipv6", "route", &["prefix", "default", "interface"], Some("comment")),
    ("dns-proxy", "route", &["group", "interface"], Some("comment")),
    ("ip", "name-server", &["address", "domain", "interface"], Some("domain")),
];
const DOMAINS: usize = 2;
const SERVERS: usize = 3;

/// Записи списков по порядку [`LISTS`], без `index`.
pub type Bound = [Vec<Value>; 4];

fn index(entry: &Value) -> String {
    let mut h = DefaultHasher::new();
    entry.to_string().hash(&mut h);
    format!("{:016x}", h.finish())
}

impl FakeState {
    pub(crate) fn bound_at(&self, path: &str) -> Option<Value> {
        let n = LISTS.iter().position(|(section, list, ..)| path == format!("/rci/show/rc/{section}/{list}"))?;
        let mut all = self.bound[n].clone();
        if n != SERVERS {
            for e in &mut all {
                e["index"] = json!(index(e));
            }
        }
        Some(Value::Array(all))
    }

    pub(crate) fn bound_of_gone(&mut self, id: &str) {
        for list in &mut self.bound {
            list.retain(|e| e["interface"] != id);
        }
    }

    /// `None` — команда не о них.
    pub(crate) fn bound_cmd(&mut self, cmd: &Value) -> Option<Value> {
        let (n, v) = LISTS.iter().enumerate().find_map(|(n, (section, list, ..))| Some((n, cmd.get(section)?.get(list)?)))?;
        let (_, _, key, blank) = LISTS[n];
        let list = &mut self.bound[n];
        for v in v.as_array().map_or(std::slice::from_ref(v), Vec::as_slice) {
            if n == DOMAINS
                && let Some(rule) = v.get("rule")
            {
                let to: usize = rule["new-index"].as_str().and_then(|i| i.parse().ok())?;
                let Some(at) = list.iter().position(|e| rule["index"] == index(e).as_str()).filter(|_| to < list.len()) else {
                    return Some(json!({"dns-proxy": {"route": {"rule": {"status": [{"status": "error", "message": "invalid rule index."}]}}}}));
                };
                let e = list.remove(at);
                list.insert(to, e);
                continue;
            }
            let mut e = v.clone();
            if let Some(blank) = blank
                && e.get(blank).is_none()
            {
                e[blank] = json!("");
            }
            let at = list.iter().position(|x| key.iter().all(|k| x[*k] == e[*k]));
            match at {
                Some(i) if v["no"] == true => drop(list.remove(i)),
                Some(i) => list[i] = e,
                None if v["no"] == true => {}
                None => list.push(e),
            }
        }
        Some(json!({}))
    }
}

impl FakeNdms {
    /// Маршруты IPv4, IPv6, по доменам и серверы DNS — посмотреть или поправить, как человек в веб-интерфейсе.
    pub fn bound<T>(&self, f: impl FnOnce(&mut Bound) -> T) -> T {
        f(&mut self.st.lock().unwrap().bound)
    }
}

#[cfg(test)]
#[path = "bound_tests.rs"]
mod tests;
