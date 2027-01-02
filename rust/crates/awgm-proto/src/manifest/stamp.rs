//! Упаковка манифеста: поля, которые ставит она, и сверка новых полей с `requires.core`.

use serde_json::Value;

use super::ManifestError;
use crate::CONTRACT;
use crate::name::THIRD_PARTY;
use crate::opkg::compare_versions;

/// Поля и значения манифеста, которых не знает ядро раньше названной версии: оно отвергло бы манифест целиком. Строка
/// — путь через точку, списки по дороге не называются; последним бывает и значение строки (`capabilities.backup`).
/// Новое поле — новая строка: без неё краснеет `every_field_is_known_or_listed`.
const SINCE: &[(&str, &str)] = &[("requires.core", "3.0.0~beta7")];

/// Дописывает `contract` в исходный манифест (упаковка, решение В2). Поле уже есть — отказ: его ставит только
/// упаковка. У стороннего модуля наоборот: своё (Q11). `version` у всех своя, из исходника; без неё — отказ.
/// Результат — канонический вид: ключи по алфавиту, с отступами; порядок ключей в контракт не входит.
pub fn stamp(source: &[u8]) -> Result<Vec<u8>, ManifestError> {
    let mut v: Value = serde_json::from_slice(source).map_err(|e| ManifestError::Json(e.to_string()))?;
    needs_core(&v, SINCE)?;
    let Some(obj) = v.as_object_mut() else {
        return Err(ManifestError::Invalid("манифест — не объект JSON".into()));
    };
    if !obj.contains_key("version") {
        return Err(ManifestError::Invalid("version: модуль указывает свою версию в исходном манифесте".into()));
    }
    let third = obj.get("name").and_then(Value::as_str).is_some_and(|n| n.starts_with(THIRD_PARTY));
    if !third && obj.insert("contract".to_owned(), CONTRACT.into()).is_some() {
        return Err(ManifestError::Invalid("contract уже есть в исходнике: его дописывает упаковка".into()));
    }
    serde_json::to_vec_pretty(&v).map_err(|e| ManifestError::Json(e.to_string()))
}

/// Занятое поле из `since` требует `requires.core` не раньше своей версии.
fn needs_core(v: &Value, since: &[(&str, &str)]) -> Result<(), ManifestError> {
    let core = v["requires"]["core"].as_str();
    match since.iter().find(|(path, from)| has(v, path) && core.is_none_or(|c| compare_versions(c, from).is_lt())) {
        Some((path, from)) => Err(ManifestError::Invalid(format!("{path} ядро знает с {from}: нужно requires.core не раньше этой версии"))),
        None => Ok(()),
    }
}

/// Есть ли в `v` поле или значение `path`.
fn has(v: &Value, path: &str) -> bool {
    match v {
        Value::Array(items) => items.iter().any(|v| has(v, path)),
        // Ключ с точкой (`tunnels.read`) — одно значение.
        Value::String(s) => s == path,
        Value::Object(map) => {
            let (key, rest) = path.split_once('.').unwrap_or((path, ""));
            map.get(key).is_some_and(|v| rest.is_empty() || has(v, rest))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests;
