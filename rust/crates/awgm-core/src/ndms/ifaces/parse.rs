//! Разбор полного списка `show/interface/` в карту.

use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::time::Instant;

use super::Iface;
use super::fetch::LIST;
use crate::ndms::transport::RciError;

/// Ключ записи — `id` тела, не ключ ответа: порты приходят под `"0".."4"` (F473). Запись
/// без `id` пропускается — положить её не под чем. Поле чужого типа читается как пустое,
/// а не роняет запись.
pub(super) fn parse_list(v: &Value, at: Instant) -> Result<BTreeMap<String, Iface>, RciError> {
    let Value::Object(entries) = v else {
        return Err(RciError::Body { op: format!("GET /rci/{LIST}"), msg: "список интерфейсов — не объект".into() });
    };
    let s = |e: &Value, k: &str| e.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    let layer = |e: &Value, k: &str| s(&e["summary"]["layer"], k);
    let mut map = BTreeMap::new();
    for e in entries.values() {
        let id = s(e, "id");
        if id.is_empty() {
            continue;
        }
        // `conf-layer` на старых прошивках; иначе — `summary.layer.conf` (как Go `wireToInterface`).
        let conf = Some(s(e, "conf-layer")).filter(|c| !c.is_empty()).unwrap_or_else(|| layer(e, "conf"));
        let link_up = s(e, "link") == "up";
        let i = Iface {
            id: id.clone(),
            kind: s(e, "type"),
            description: s(e, "description"),
            state: s(e, "state"),
            link_up,
            link_since: e.get("uptime").and_then(Value::as_u64).filter(|_| link_up).and_then(|s| at.checked_sub(Duration::from_secs(s))),
            conf,
            ipv4: layer(e, "ipv4"),
            address: s(e, "address"),
            mask: s(e, "mask"),
            security_level: s(e, "security-level"),
            public_key: s(&e["wireguard"], "public-key"),
            mtu: e.get("mtu").and_then(Value::as_u64).and_then(|m| m.try_into().ok()),
            global: e.get("global").and_then(Value::as_bool).unwrap_or_default(),
            priority: e.get("priority").and_then(Value::as_i64).unwrap_or_default(),
            temperature: e.get("temperature").and_then(Value::as_i64).and_then(|t| t.try_into().ok()).filter(|&t| t != 0),
            fetched_at: at,
            resolved: None,
        };
        map.insert(id, i);
    }
    Ok(map)
}

/// Тот же разбор, что у списка, — для фейка и тестов вне модуля (`resolved` приватно).
#[cfg(test)]
pub(crate) fn map_from_fixture(json: &str) -> BTreeMap<String, Iface> {
    parse_list(&serde_json::from_str(json).unwrap(), Instant::now()).unwrap()
}
