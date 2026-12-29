//! Теги сигнатур I1–I5: разрезка крупных под парсер NDMS и проверка размеров.

use super::digits;
use crate::tunnel::AwgParams;

/// Строгий парсер AmneziaWG в NDMS не берёт `<r>`/`<rc>`/`<rd>` больше 1000 байт
/// (`"WireguardN": invalid I1 value.` — интерфейс не создаётся); ядро и чужие клиенты берут.
const MAX_TAG: u64 = 1000;
/// Больше — не спасаемый конфиг (`parse_int` awg_proxy сдаётся на 100000): оставляем как
/// есть, пусть отвергнет получатель; заодно не разворачиваем `<r 10^15>` в память.
const MAX_SPLITTABLE_TAG: u64 = 100_000;
/// Порт Go `SplitOversizedTags`: каждый `<\s*(rc|rd|r)\s*(\d+)\s*>` — в каноничную форму
/// `<kind N>`, больше 1000 — серией тегов того же вида (на проводе те же N байт).
/// `<b>`, `<t>`, `<c>`, чужое и текст — байт в байт.
pub fn split_tags(spec: &str) -> String {
    let mut out = String::with_capacity(spec.len());
    let mut rest = spec;
    while let Some(at) = rest.find('<') {
        out += &rest[..at];
        rest = &rest[at..];
        match rand_tag(rest) {
            Some((kind, n, len)) => {
                let mut left = n;
                while left > MAX_TAG {
                    out += &format!("<{kind} {MAX_TAG}>");
                    left -= MAX_TAG;
                }
                out += &format!("<{kind} {left}>");
                rest = &rest[len..];
            }
            None => {
                out.push('<');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// Тег случайного паддинга в начале `s` (с `<`): вид, размер, длина в байтах. `None` — не
/// тег или размер вне `MAX_SPLITTABLE_TAG` (оставить как есть).
fn rand_tag(s: &str) -> Option<(&str, u64, usize)> {
    // `\s` в RE2 — [\t\n\f\r ].
    let ws = |s: &str| s.trim_start_matches(['\t', '\n', '\x0c', '\r', ' ']).len();
    let body = &s[1..];
    let after_ws = &body[body.len() - ws(body)..];
    // После "r" в "rc"/"rd" ни пробел, ни цифра не стоят — откат regex к "r" всегда
    // проваливается, разбор без отката ему равен.
    let kind = ["rc", "rd", "r"].into_iter().find(|k| after_ws.starts_with(k))?;
    let tail = &after_ws[kind.len()..];
    let tail = &tail[tail.len() - ws(tail)..];
    let nd = tail.bytes().take_while(u8::is_ascii_digit).count();
    let n: u64 = tail[..nd].parse().ok().filter(|n| *n <= MAX_SPLITTABLE_TAG)?;
    let tail = &tail[nd..];
    let tail = &tail[tail.len() - ws(tail)..];
    tail.starts_with('>').then(|| (kind, n, s.len() - tail.len() + 1))
}

/// Порт Go `signature.CheckTags`: у `<r>`/`<rc>`/`<rd>` (регистр не важен) — десятичный
/// размер 0…100000. Строку I1–I5 отдаём ядру и NDMS дословно; стенд 08.09: в смеси
/// `<b 0x0102><r -1>` принимается с rc=0, а в модуле остаётся отрицательная длина.
/// Разбор — как `<(\w+)(?:\s+([^>]*))?>`.
pub(super) fn check_tags(p: &AwgParams) -> Result<(), String> {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let ws = |c: char| matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ');
    for (slot, spec) in [("I1", &p.i1), ("I2", &p.i2), ("I3", &p.i3), ("I4", &p.i4), ("I5", &p.i5)] {
        let mut rest = spec.as_str();
        while let Some(at) = rest.find('<') {
            rest = &rest[at + 1..];
            let name_len = rest.len() - rest.trim_start_matches(word).len();
            let (name, after) = rest.split_at(name_len);
            let arg = if name.is_empty() {
                None
            } else if let Some(r) = after.strip_prefix('>') {
                Some(("", r))
            } else if after.starts_with(ws) {
                after.split_once('>')
            } else {
                None
            };
            // Нет совпадения — поиск со следующего символа, как у FindAll.
            let Some((arg, r)) = arg else { continue };
            rest = r;
            let tag = name.to_ascii_lowercase();
            if !matches!(tag.as_str(), "r" | "rc" | "rd") {
                continue;
            }
            let arg = arg.trim();
            if !(digits(arg) && arg.parse::<u64>().is_ok_and(|n| n <= MAX_SPLITTABLE_TAG)) {
                return Err(format!("{slot}: неверный тег <{tag}> — размер 0…{MAX_SPLITTABLE_TAG}"));
            }
        }
    }
    Ok(())
}
