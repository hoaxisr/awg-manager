//! Маскировка из JSON: `wireguard asc` настроек NDMS и тело правки панели. Имена полей 2.0 у них общие. Отказ
//! называет поле, а не значение.

use serde_json::{Map, Value, json};

use super::AwgParams;

const FIELDS: usize = 16;

fn fields<E>(num: impl Fn(&str) -> Result<u32, E>, text: impl Fn(&str) -> Result<String, E>) -> Result<AwgParams, E> {
    Ok(AwgParams {
        jc: num("jc")?,
        jmin: num("jmin")?,
        jmax: num("jmax")?,
        s1: num("s1")?,
        s2: num("s2")?,
        s3: num("s3")?,
        s4: num("s4")?,
        h1: text("h1")?,
        h2: text("h2")?,
        h3: text("h3")?,
        h4: text("h4")?,
        i1: text("i1")?,
        i2: text("i2")?,
        i3: text("i3")?,
        i4: text("i4")?,
        i5: text("i5")?,
        ..AwgParams::default()
    })
}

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

/// `wireguard asc` настроек вместе с 3.x. Числа — и строкой: зависит от прошивки. Незнакомая форма — ошибка: принятое
/// за «не задано» следующая запись сняла бы.
pub fn asc(v: Option<&Value>) -> Result<AwgParams, String> {
    let Some(v) = v else { return Ok(AwgParams::default()) };
    let bad = |k: &str| format!("маскировка в настройках роутера: значение {k} незнакомо");
    if !v.is_object() {
        return Err(bad("asc"));
    }
    let num = |k: &str| {
        let n = match &v[k] {
            Value::Null => Some(0),
            Value::Bool(b) => Some(u32::from(*b)),
            Value::String(s) if s.is_empty() => Some(0),
            Value::String(s) => s.parse().ok(),
            n => n.as_u64().and_then(|n| n.try_into().ok()),
        };
        n.ok_or_else(|| bad(k))
    };
    let text = |k: &str| match &v[k] {
        Value::Null => Ok(String::new()),
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        _ => Err(bad(k)),
    };
    let range = |k: &str| {
        Ok::<_, String>(match (num(&format!("{k}-start"))?, num(&format!("{k}-end"))?) {
            (0, 0) => String::new(),
            (lo, hi) if lo == hi => lo.to_string(),
            (lo, hi) => format!("{lo}-{hi}"),
        })
    };
    Ok(AwgParams {
        header_protection_key: text("header-protection-key")?,
        content_padding_addition: range("content-padding-addition")?,
        rekey_after_time: range("rekey-after-time")?,
        rekey_timeout: range("rekey-timeout")?,
        reject_after_time: range("reject-after-time")?,
        keepalive_timeout: range("keepalive-timeout")?,
        max_handshake_attempts: range("max-handshake-attempts")?,
        random_trailers: num("random-trailers")? != 0,
        disable_cookies: num("disable-cookies")? != 0,
        ..fields(num, text)?
    })
}
