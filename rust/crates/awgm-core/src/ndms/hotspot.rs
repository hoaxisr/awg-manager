//! Кто идёт по политикам доступа: `ip hotspot host … policy` и `ip hotspot policy` настроек роутера.

use std::collections::BTreeMap;

use serde_json::Value;

use super::facade::Ndms;
use super::transport::RciError;

#[derive(Debug, PartialEq, Eq)]
pub struct Bindings {
    /// MAC в нижнем регистре → политика.
    pub hosts: BTreeMap<String, String>,
    /// Интерфейс и его политика, по порядку роутера.
    pub segments: Vec<(String, String)>,
}

impl Ndms {
    pub async fn policy_bindings(&self) -> Result<Bindings, RciError> {
        const PATH: &str = "show/rc/ip/hotspot";
        let v = self.rci.get(PATH).await?;
        bindings(&v).map_err(|msg| RciError::Body { op: format!("GET /rci/{PATH}"), msg })
    }
}

fn bindings(v: &Value) -> Result<Bindings, String> {
    let of = |branch: &str, key: &str| -> Result<Vec<(String, String)>, String> {
        let rows = rows(&v[branch], &format!("ip hotspot {branch}"))?;
        Ok(rows.iter().filter_map(|r| Some((text(r, key)?, text(r, "policy")?))).collect())
    };
    Ok(Bindings { hosts: of("host", "mac")?.into_iter().map(|(mac, p)| (mac.to_ascii_lowercase(), p)).collect(), segments: of("policy", "interface")? })
}

pub(super) fn text(row: &Value, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// Строки ветви настроек. Пустая — `null` или `{}`; иная форма — отказ, а не «строк нет».
pub(super) fn rows<'a>(v: &'a Value, what: &str) -> Result<&'a [Value], String> {
    match v {
        Value::Array(rows) => Ok(rows),
        Value::Null => Ok(&[]),
        Value::Object(o) if o.is_empty() => Ok(&[]),
        _ => Err(format!("{what}: не список")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    // Фикстура — с роутера (5.2.2). Мутации: устройство без политики — строка; чужая форма — «строк нет» → красный.
    #[test]
    fn bindings_from_router_settings() {
        let mut v: Value = serde_json::from_str(include_str!("testdata/rc_ip_hotspot.json")).unwrap();
        v["host"].as_array_mut().unwrap().push(json!({"mac": "02:00:00:00:00:0c", "access": "permit"}));
        let b = bindings(&v).unwrap();
        let own = |p: (&str, &str)| (p.0.to_owned(), p.1.to_owned());
        assert_eq!(b.hosts, [("02:00:00:00:00:0a", "Policy0"), ("02:00:00:00:00:0b", "Policy0")].map(own).into());
        assert_eq!(b.segments, [("Wireguard5", "Policy0"), ("Bridge1", "Policy1")].map(own));
        let none = bindings(&json!({"policy": {}})).unwrap();
        assert!(none.hosts.is_empty() && none.segments.is_empty());
        for bad in [json!({"host": {"02:00:00:00:00:0a": {}}}), json!({"policy": "Policy0"})] {
            assert!(bindings(&bad).is_err(), "{bad}");
        }
    }
}
