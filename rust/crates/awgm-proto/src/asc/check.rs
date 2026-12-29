//! Проверка значений маскировки: то, что отвергли бы `awg`, модуль ядра или прошивка.

use super::tags::check_tags;
use super::{awg3_ranges, digits, u16_range};
use crate::keys::is_key;
use crate::tunnel::AwgParams;

/// Сумма I1–I5 в байтах для `awg setconf`: device-атрибуты идут в 4096-байтный буфер
/// netlink непроверяемым `mnl_attr_put_strz`. Стенд (Go `signature/generate.go`,
/// `MaxSignatureChars`): с полным набором 3.1 и пиром 3710 проходит, 3720 — `awg show`
/// отвечает `Message too large`. 3500 — с запасом; байты, а не символы: в буфер идут байты.
pub const I_MAX: usize = 3500;

/// Сумма I1–I5 в байтах — то, что сравнивают с `I_MAX`.
pub fn i_bytes(p: &AwgParams) -> usize {
    [&p.i1, &p.i2, &p.i3, &p.i4, &p.i5].iter().map(|s| s.len()).sum()
}
/// Модуль берёт nonce header protection из первых 12 байт Sx-паддинга; конфиг без
/// S-ключей он принимает молча, и туннель встаёт мёртвым — проверяем сами.
const HP_MIN_PADDING: u32 = 12;
/// Проверка самой маскировки: общая у своих туннелей, туннелей роутера и сервера.
pub fn check_awg(p: &AwgParams) -> Result<(), String> {
    // `awg` читает их parse_uint16: больше — setconf отвергается целиком.
    for (name, v) in [("Jc", p.jc), ("Jmin", p.jmin), ("Jmax", p.jmax), ("S1", p.s1), ("S2", p.s2), ("S3", p.s3), ("S4", p.s4)] {
        if v > u32::from(u16::MAX) {
            return Err(format!("{name} = {v}: больше 65535"));
        }
    }
    check_tags(p)?;
    check_awg3(p)?;
    check_headers(p)
}

/// Порт Go `ValidateAWG3`.
fn check_awg3(p: &AwgParams) -> Result<(), String> {
    let names = [
        "ContentPaddingAddition",
        "RekeyAfterTime",
        "RekeyTimeout",
        "RejectAfterTime",
        "KeepaliveTimeout",
        "MaxHandshakeAttempts",
    ];
    for (name, (_, v)) in names.into_iter().zip(awg3_ranges(p)) {
        if !v.is_empty() && u16_range(v).is_none() {
            return Err(format!("{name}: укажите число 0-65535 или диапазон min-max"));
        }
    }
    if p.header_protection_key.is_empty() {
        return Ok(());
    }
    // Битый ключ модуль молча не применит — туннель встанет без header protection, а
    // сервер ждёт её: каждое рукопожатие отброшено без следа в журнале.
    if !is_key(&p.header_protection_key) {
        return Err("HeaderProtectionKey должен быть base64-ключом из 32 байт".into());
    }
    for (name, s) in [("S1", p.s1), ("S2", p.s2), ("S3", p.s3), ("S4", p.s4)] {
        if s < HP_MIN_PADDING {
            return Err(format!(
                "{name} = {s}: при заданном HeaderProtectionKey S1-S4 должны быть не меньше {HP_MIN_PADDING} — из этих байт берётся nonce"
            ));
        }
    }
    Ok(())
}

/// Порт Go `ValidateHeaderRanges`: модуль отвергает setconf, если отрезки H1–H4
/// пересекаются; незаданный H — текущее значение устройства, дефолт 1/2/3/4.
fn check_headers(p: &AwgParams) -> Result<(), String> {
    let u32 = |s: &str| digits(s.trim()).then(|| s.trim().parse::<u32>().ok()).flatten();
    let mut r = [(0u32, 0u32); 4];
    let vals = [&p.h1, &p.h2, &p.h3, &p.h4];
    let mut shown = [String::new(), String::new(), String::new(), String::new()];
    for (i, v) in vals.iter().enumerate() {
        let v = if v.trim().is_empty() { (i + 1).to_string() } else { v.trim().to_owned() };
        let range = match v.split_once('-') {
            Some((a, b)) => u32(a).zip(u32(b)).filter(|(a, b)| a <= b),
            None => u32(&v).map(|n| (n, n)),
        };
        r[i] = range.ok_or_else(|| format!("H{}: ожидается число или диапазон min-max", i + 1))?;
        shown[i] = v;
    }
    for i in 0..4 {
        for j in i + 1..4 {
            let (a, b) = (r[i], r[j]);
            if a.0 <= b.1 && b.0 <= a.1 {
                return Err(format!(
                    "H{} и H{} пересекаются ({}, {}): модуль отвергает такой конфиг (незаданный H = дефолт 1/2/3/4)",
                    i + 1,
                    j + 1,
                    shown[i],
                    shown[j]
                ));
            }
        }
    }
    Ok(())
}
