//! Маскировка туннеля роутера для панели: что показать и тело правки. Отказ называет поле, а не значение. Чтение
//! настроек NDMS — `awgm_proto::asc::read`.

use serde_json::{Map, Value, json};

use crate::tunnel::record::AwgParams;
use awgm_proto::asc::read::fields;

const FIELDS: usize = 16;

/// Поля 2.0 для панели; параметров 3.x здесь нет.
pub fn shown(p: &AwgParams) -> Value {
    json!({
        "jc": p.jc, "jmin": p.jmin, "jmax": p.jmax, "s1": p.s1, "s2": p.s2, "s3": p.s3, "s4": p.s4,
        "h1": p.h1, "h2": p.h2, "h3": p.h3, "h4": p.h4,
        "i1": p.i1, "i2": p.i2, "i3": p.i3, "i4": p.i4, "i5": p.i5,
    })
}

/// Тело правки: все поля 2.0 и только они.
pub fn body(m: &Map<String, Value>) -> Result<AwgParams, String> {
    let get = |k: &str| m.get(k).ok_or_else(|| format!("{k}: поля нет"));
    let num = |k: &str| get(k)?.as_u64().and_then(|n| n.try_into().ok()).ok_or_else(|| format!("{k}: ожидается целое число 0…65535"));
    let text = |k: &str| get(k)?.as_str().map(str::to_owned).ok_or_else(|| format!("{k}: ожидается строка"));
    let p = fields(num, text)?;
    if m.len() != FIELDS {
        return Err("в теле есть поле, которого у маскировки нет".to_owned());
    }
    Ok(p)
}
