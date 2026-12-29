//! Маскировка из `wireguard asc` настроек NDMS. Отказ называет поле, а не значение.

use serde_json::Value;

use crate::tunnel::AwgParams;

/// Поля 2.0 `AwgParams` из любого источника: имена у настроек NDMS и тела панели общие.
pub fn fields<E>(num: impl Fn(&str) -> Result<u32, E>, text: impl Fn(&str) -> Result<String, E>) -> Result<AwgParams, E> {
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
