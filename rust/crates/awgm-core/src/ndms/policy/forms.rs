//! Формы команд политик доступа. Политики нет — любая команда `ip policy` её СОЗДАСТ (стенд 5.2.2, 31.12): сначала
//! свежее чтение.

use serde_json::{Map, Value, json};

/// Разрешить `n` на месте `order` среди разрешённых; больше их числа — отказ.
pub(crate) fn permit(n: &str, policy: &str, order: usize) -> Value {
    edit(policy, [("permit".to_owned(), json!({"global": true, "interface": n, "order": order}))].into_iter().collect())
}

/// Снять разрешение.
pub(crate) fn deny(n: &str, policy: &str) -> Value {
    edit(policy, [("permit".to_owned(), json!({"global": true, "interface": n, "no": true}))].into_iter().collect())
}

/// Поля политики: `description`, `standalone`, `permit`.
pub(crate) fn edit(policy: &str, fields: Map<String, Value>) -> Value {
    json!({"ip": {"policy": {policy: fields}}})
}

pub(crate) fn standalone(on: bool) -> Value {
    if on { json!(true) } else { json!({"no": true}) }
}

/// Привязки устройств роутер снимает сам (стенд 01.01.2027).
pub(crate) fn remove(policy: &str) -> Value {
    json!({"ip": {"policy": {policy: {"no": true}}}})
}

/// Политика устройства; `None` — «по умолчанию». Политики нет — отказ, а не создание (стенд 01.01.2027).
pub(crate) fn device(mac: &str, policy: Option<&str>) -> Value {
    let policy = policy.map_or_else(|| json!({"no": true}), |p| json!(p));
    json!({"ip": {"hotspot": {"host": {"mac": mac, "policy": policy}}}})
}
