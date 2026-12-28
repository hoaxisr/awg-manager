//! Тексты конфигурации AWG: `awg setconf` для kernel, `.conf` для импорта NDMS, тело
//! `wireguard asc` для nativewg — и проверки записи, которых мутаторы сделать не могут
//! (версия прошивки, лимиты модуля ядра).

pub mod read;

use std::net::{IpAddr, SocketAddr};

use serde_json::{Value, json};

use super::record::{self, AwgParams, Backend, Tunnel};
use crate::ndms::firmware::Release;

/// IPv6-endpoint NDMS в импорте отвергает целиком: такой адрес выставит старт.
pub const NDMS_ENDPOINT_PLACEHOLDER: &str = "127.0.0.1:1";

/// Строгий парсер AmneziaWG в NDMS не берёт `<r>`/`<rc>`/`<rd>` больше 1000 байт
/// (`"WireguardN": invalid I1 value.` — интерфейс не создаётся); ядро и чужие клиенты берут.
const MAX_TAG: u64 = 1000;
/// Больше — не спасаемый конфиг (`parse_int` awg_proxy сдаётся на 100000): оставляем как
/// есть, пусть отвергнет получатель; заодно не разворачиваем `<r 10^15>` в память.
const MAX_SPLITTABLE_TAG: u64 = 100_000;
/// Сумма I1–I5 в байтах для `awg setconf`: device-атрибуты идут в 4096-байтный буфер
/// netlink непроверяемым `mnl_attr_put_strz`. Стенд (Go `signature/generate.go`,
/// `MaxSignatureChars`): с полным набором 3.1 и пиром 3710 проходит, 3720 — `awg show`
/// отвечает `Message too large`. 3500 — с запасом; байты, а не символы: в буфер идут байты.
const KERNEL_I_MAX: usize = 3500;
/// Модуль берёт nonce header protection из первых 12 байт Sx-паддинга; конфиг без
/// S-ключей он принимает молча, и туннель встаёт мёртвым — проверяем сами.
const HP_MIN_PADDING: u32 = 12;
const DEFAULT_ALLOWED_IPS: &str = "0.0.0.0/0, ::/0";

/// Текст для `awg setconf`/`syncconf`: без `Address`/`DNS`/`MTU` (их ставит NDMS) и без
/// `ListenPort`; endpoint — только адрес из аргумента, имя хоста в ядро не идёт.
///
/// Годен для свежего устройства (холодный старт: сначала `del`+`add`, задача 12/B6) или
/// для сверки с устройством той же записи. Атрибуты, уже стоящие на устройстве, текст
/// снять не может: незаданные I1–I5, S3/S4 и параметры 3.x просто не пишутся (#1210).
pub fn setconf(t: &Tunnel, endpoint: Option<SocketAddr>) -> String {
    let i = t.interface();
    let mut b = format!("[Interface]\nPrivateKey = {}\n", i.private_key);
    write_awg(&mut b, &i.awg, |v| v.to_owned());
    // Диапазон keepalive модуль 3.x понимает — уходит как есть.
    let keepalive = t.peer().persistent_keepalive.as_deref().unwrap_or("0");
    write_peer(&mut b, t, endpoint, keepalive);
    b
}

/// `.conf` для импорта NDMS. Разрезка тегов и нижняя граница keepalive — только здесь:
/// запись остаётся как есть, выгрузка отдаёт то, что дал пользователь.
pub fn import(t: &Tunnel, endpoint: SocketAddr) -> String {
    let i = t.interface();
    let mut b = format!("[Interface]\nPrivateKey = {}\n", i.private_key);
    // Без `DNS`: импорт поставил бы серверы имён мимо `dns_set` — их ставит старт и снимает
    // стоп (ревью N10), у выключенной записи их быть не должно.
    b += &format!("Address = {}\nMTU = {}\n", i.addresses.join(", "), i.mtu);
    write_awg(&mut b, &i.awg, split_tags);
    // Диапазон строгий парсер NDMS отвергает вместе с файлом; нижняя граница ≥ 1 (record).
    // Без ключа NDMS ставит 15 (стенд 5.02.C.2) — выключенный пишем явным 0.
    let keepalive = t.peer().persistent_keepalive.as_deref().map_or("0", |k| k.split_once('-').map_or(k, |(lo, _)| lo));
    write_peer(&mut b, t, Some(endpoint), keepalive);
    b
}

/// `.conf` для пользователя: запись дословно, как её дали. Внутри закрытые ключи — отдаётся только
/// отдельной ручкой.
pub fn export(t: &Tunnel) -> String {
    let i = t.interface();
    let mut b = format!("[Interface]\nPrivateKey = {}\nAddress = {}\n", i.private_key, i.addresses.join(", "));
    if !i.dns.is_empty() {
        b += &format!("DNS = {}\n", i.dns.iter().map(IpAddr::to_string).collect::<Vec<_>>().join(", "));
    }
    b += &format!("MTU = {}\n", i.mtu);
    write_awg(&mut b, &i.awg, |v| v.to_owned());
    // Выключенный — явным 0: без строки чужая программа поставила бы своё.
    write_peer(&mut b, t, Some(&t.peer().endpoint), t.peer().persistent_keepalive.as_deref().unwrap_or("0"));
    b
}

/// Тело `wireguard asc` (ветка ASC 3.x: nativewg есть только на ≥ 5.02.A.11, Q6);
/// `None` — обфускации нет.
pub fn asc(p: &AwgParams) -> Option<Value> {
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

/// Проверки записи, какой она станет: зовёт супервизор внутри мутатора `store.update`
/// после `record::create`/`record::edit` — проверяется ровно ложащаяся на диск запись.
/// Функция чистая; версию прошивки супервизор берёт до правки (мутаторы `record` её не
/// знают).
pub fn check(t: &Tunnel, release: Option<&Release>) -> Result<(), String> {
    let p = &t.interface().awg;
    match t.backend() {
        Backend::NativeWg if !release.is_some_and(Release::supports_nativewg) => {
            return Err("nativewg — только на KeeneticOS 5.02.A.11 и новее (ASC 3.x); выберите kernel".into());
        }
        Backend::NativeWg => {}
        Backend::Kernel => {
            let n: usize = [&p.i1, &p.i2, &p.i3, &p.i4, &p.i5].iter().map(|s| s.len()).sum();
            if n > KERNEL_I_MAX {
                return Err(format!(
                    "I1–I5: {n} байт, больше {KERNEL_I_MAX} — модуль ядра не прочитает интерфейс (буфер netlink 4096)"
                ));
            }
        }
    }
    check_awg(p)?;
    if t.peer().persistent_keepalive.as_deref().is_some_and(|k| !record::is_keepalive(k)) {
        return Err("PersistentKeepalive: число 1…65535 или диапазон min-max".to_owned());
    }
    Ok(())
}

/// Часть `check` о самой маскировке: общая у своих туннелей и туннелей роутера.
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

/// Задана хоть какая-то маскировка.
pub fn masked(p: &AwgParams) -> bool {
    version(p) != Ver::Wg
}

/// Среди заданного есть параметры 3.x.
pub fn has_awg3(p: &AwgParams) -> bool {
    matches!(version(p), Ver::Awg3 | Ver::Awg31)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ver {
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
fn version(p: &AwgParams) -> Ver {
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
fn header(v: &str, n: u8) -> String {
    if v.trim().is_empty() { n.to_string() } else { v.to_owned() }
}

fn has_i(p: &AwgParams) -> bool {
    [&p.i1, &p.i2, &p.i3, &p.i4, &p.i5].iter().any(|s| !s.is_empty())
}

/// Параметры 3.0 вида «N | N-M»: ключ ASC (без `-start`/`-end`) и значение записи.
fn awg3_ranges(p: &AwgParams) -> [(&'static str, &str); 6] {
    [
        ("content-padding-addition", &p.content_padding_addition),
        ("rekey-after-time", &p.rekey_after_time),
        ("rekey-timeout", &p.rekey_timeout),
        ("reject-after-time", &p.reject_after_time),
        ("keepalive-timeout", &p.keepalive_timeout),
        ("max-handshake-attempts", &p.max_handshake_attempts),
    ]
}

/// Параметры AWG в `[Interface]` — ключи и порядок Go `writeAWGParams`. При обфускации
/// базовый набор пишется целиком, с нулями: импорт NDMS частичный набор отвергает.
fn write_awg(b: &mut String, p: &AwgParams, sig: impl Fn(&str) -> String) {
    if version(p) == Ver::Wg {
        return;
    }
    *b += &format!(
        "Jc = {}\nJmin = {}\nJmax = {}\nS1 = {}\nS2 = {}\nH1 = {}\nH2 = {}\nH3 = {}\nH4 = {}\n",
        p.jc,
        p.jmin,
        p.jmax,
        p.s1,
        p.s2,
        header(&p.h1, 1),
        header(&p.h2, 2),
        header(&p.h3, 3),
        header(&p.h4, 4)
    );
    if p.s3 > 0 || p.s4 > 0 || has_i(p) {
        *b += &format!("S3 = {}\nS4 = {}\n", p.s3, p.s4);
        for (k, v) in [("I1", &p.i1), ("I2", &p.i2), ("I3", &p.i3), ("I4", &p.i4), ("I5", &p.i5)] {
            if !v.is_empty() {
                *b += &format!("{k} = {}\n", sig(v));
            }
        }
    }
    let awg3 = [
        ("HeaderProtectionKey", &p.header_protection_key),
        ("ContentPaddingAddition", &p.content_padding_addition),
        ("RekeyAfterTime", &p.rekey_after_time),
        ("RekeyTimeout", &p.rekey_timeout),
        ("RejectAfterTime", &p.reject_after_time),
        ("KeepaliveTimeout", &p.keepalive_timeout),
        ("MaxHandshakeAttempts", &p.max_handshake_attempts),
    ];
    for (k, v) in awg3 {
        if !v.is_empty() {
            *b += &format!("{k} = {v}\n");
        }
    }
    // `awg` читает флаги через parse_bool: on/off, "true" отвергает. Выключенный — дефолт
    // устройства, не пишем.
    if p.random_trailers {
        *b += "RandomTrailers = on\n";
    }
    if p.disable_cookies {
        *b += "DisableCookies = on\n";
    }
}

fn write_peer(b: &mut String, t: &Tunnel, endpoint: Option<impl std::fmt::Display>, keepalive: &str) {
    let p = t.peer();
    *b += &format!("\n[Peer]\nPublicKey = {}\n", p.public_key);
    if let Some(k) = &p.preshared_key {
        *b += &format!("PresharedKey = {k}\n");
    }
    let allowed = if p.allowed_ips.is_empty() { DEFAULT_ALLOWED_IPS.to_owned() } else { p.allowed_ips.join(", ") };
    *b += &format!("AllowedIPs = {allowed}\n");
    if let Some(e) = endpoint {
        *b += &format!("Endpoint = {e}\n");
    }
    // Явный 0 при выключенном: `syncconf` без ключа оставил бы у живого пира прежний.
    *b += &format!("PersistentKeepalive = {keepalive}\n");
}

/// Порт Go `SplitOversizedTags`: каждый `<\s*(rc|rd|r)\s*(\d+)\s*>` — в каноничную форму
/// `<kind N>`, больше 1000 — серией тегов того же вида (на проводе те же N байт).
/// `<b>`, `<t>`, `<c>`, чужое и текст — байт в байт.
fn split_tags(spec: &str) -> String {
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

fn merge(v: &mut Value, add: Value) {
    if let (Value::Object(v), Value::Object(add)) = (v, add) {
        v.extend(add);
    }
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())
}

/// Порт Go `isU16Range`: "N" или "N-M", без пробелов, не длиннее 5 цифр, N ≤ M ≤ 65535.
fn u16_range(v: &str) -> Option<(u16, u16)> {
    let u16 = |s: &str| (digits(s) && s.len() <= 5).then(|| s.parse::<u16>().ok()).flatten();
    let (lo, hi) = v.split_once('-').unwrap_or((v, v));
    let (lo, hi) = (u16(lo)?, u16(hi)?);
    (lo <= hi).then_some((lo, hi))
}

/// Порт Go `signature.CheckTags`: у `<r>`/`<rc>`/`<rd>` (регистр не важен) — десятичный
/// размер 0…100000. Строку I1–I5 отдаём ядру и NDMS дословно; стенд 08.09: в смеси
/// `<b 0x0102><r -1>` принимается с rc=0, а в модуле остаётся отрицательная длина.
/// Разбор — как `<(\w+)(?:\s+([^>]*))?>`.
fn check_tags(p: &AwgParams) -> Result<(), String> {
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
    if !record::is_key(&p.header_protection_key) {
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

#[cfg(test)]
mod tests;
