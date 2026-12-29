//! Маскировка AWG: тело `wireguard asc` для NDMS, чтение из настроек (`read`), проверка значений (`check_awg`), строки
//! `.conf` (`text`). Общее у туннелей ядра и модуля сервера AmneziaWG.

mod check;
#[cfg(any(test, feature = "testkit"))]
pub mod fixtures;
pub mod read;
mod tags;
mod text;

use serde_json::{Value, json};

pub use check::{I_MAX, check_awg, i_bytes};
pub use tags::split_tags;
pub use text::{write_awg, write_peer};

use crate::tunnel::AwgParams;

/// Тело `wireguard asc` (ветка ASC 3.x: nativewg есть только на ≥ 5.02.A.11, Q6);
/// `None` — обфускации нет.
pub fn body(p: &AwgParams) -> Option<Value> {
    let ver = version(p);
    if ver == Ver::Wg {
        return None;
    }
    // Незаданный H — дефолт 1/2/3/4, как в setconf (Go слал пустую строку).
    let mut v = json!({
        "jc": p.jc, "jmin": p.jmin, "jmax": p.jmax, "s1": p.s1, "s2": p.s2,
        "h1": header(&p.h1, 1), "h2": header(&p.h2, 2), "h3": header(&p.h3, 3), "h4": header(&p.h4, 4),
    });
    if ver == Ver::Awg10 {
        return Some(v);
    }
    let ext = json!({
        "s3": p.s3, "s4": p.s4,
        "i1": split_tags(&p.i1), "i2": split_tags(&p.i2), "i3": split_tags(&p.i3),
        "i4": split_tags(&p.i4), "i5": split_tags(&p.i5),
    });
    merge(&mut v, ext);
    if has_awg3(p) {
        // Набор 3.x прошивка берёт только целиком (иначе молча ничего не применяет,
        // стенд 5.02.A.11): незаданное — ноль, одиночное значение — start = end.
        let mut x = json!({
            "header-protection-key": p.header_protection_key,
            "random-trailers": u8::from(p.random_trailers),
            "disable-cookies": u8::from(p.disable_cookies),
        });
        for (key, val) in awg3_ranges(p) {
            // Форму `check` проверяет до записи и непарсящееся отвергает; сюда оно может
            // дойти лишь в обход `check` (файл правили руками) — уходит нулём.
            let (lo, hi) = if val.is_empty() { (0, 0) } else { u16_range(val).unwrap_or((0, 0)) };
            x[format!("{key}-start")] = json!(lo);
            x[format!("{key}-end")] = json!(hi);
        }
        merge(&mut v, x);
    }
    Some(v)
}

/// Задана хоть какая-то маскировка.
pub fn masked(p: &AwgParams) -> bool {
    version(p) != Ver::Wg
}

/// Среди заданного есть параметры 3.x.
pub fn has_awg3(p: &AwgParams) -> bool {
    matches!(version(p), Ver::Awg3 | Ver::Awg31)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ver {
    Wg,
    Awg10,
    Awg15,
    Awg20,
    Awg3,
    Awg31,
}

/// Версия AWG по параметрам — порт Go `ClassifyAWGVersion`; старшая перекрывает младшие.
/// Отступление от Go: там Jc/S без I, диапазонов и всех четырёх H считались обычным
/// WireGuard, и junk-пакеты молча терялись. Здесь обфускация есть, если задано хоть
/// что-то; S3/S4 без I — расширенный набор (иначе ASC их бы не донёс).
pub(super) fn version(p: &AwgParams) -> Ver {
    let is_range = |h: &str| h.split_once('-').is_some_and(|(a, b)| digits(a) && digits(b));
    if p.random_trailers || p.disable_cookies {
        Ver::Awg31
    } else if !p.header_protection_key.is_empty() || awg3_ranges(p).iter().any(|(_, v)| !v.is_empty()) {
        Ver::Awg3
    } else if [&p.h1, &p.h2, &p.h3, &p.h4].iter().any(|h| is_range(h)) {
        Ver::Awg20
    } else if has_i(p) || p.s3 != 0 || p.s4 != 0 {
        Ver::Awg15
    } else if [p.jc, p.jmin, p.jmax, p.s1, p.s2].iter().any(|n| *n != 0)
        || [&p.h1, &p.h2, &p.h3, &p.h4].iter().any(|h| !h.trim().is_empty())
    {
        Ver::Awg10
    } else {
        Ver::Wg
    }
}

/// Незаданный H — дефолт устройства 1/2/3/4.
pub(super) fn header(v: &str, n: u8) -> String {
    if v.trim().is_empty() { n.to_string() } else { v.to_owned() }
}

pub(super) fn has_i(p: &AwgParams) -> bool {
    [&p.i1, &p.i2, &p.i3, &p.i4, &p.i5].iter().any(|s| !s.is_empty())
}

/// Параметры 3.0 вида «N | N-M»: ключ ASC (без `-start`/`-end`) и значение записи.
pub(super) fn awg3_ranges(p: &AwgParams) -> [(&'static str, &str); 6] {
    [
        ("content-padding-addition", &p.content_padding_addition),
        ("rekey-after-time", &p.rekey_after_time),
        ("rekey-timeout", &p.rekey_timeout),
        ("reject-after-time", &p.reject_after_time),
        ("keepalive-timeout", &p.keepalive_timeout),
        ("max-handshake-attempts", &p.max_handshake_attempts),
    ]
}

fn merge(v: &mut Value, add: Value) {
    if let (Value::Object(v), Value::Object(add)) = (v, add) {
        v.extend(add);
    }
}

pub(super) fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())
}

/// Порт Go `isU16Range`: "N" или "N-M", без пробелов, не длиннее 5 цифр, N ≤ M ≤ 65535.
pub(super) fn u16_range(v: &str) -> Option<(u16, u16)> {
    let u16 = |s: &str| (digits(s) && s.len() <= 5).then(|| s.parse::<u16>().ok()).flatten();
    let (lo, hi) = v.split_once('-').unwrap_or((v, v));
    let (lo, hi) = (u16(lo)?, u16(hi)?);
    (lo <= hi).then_some((lo, hi))
}

#[cfg(test)]
mod tests;
