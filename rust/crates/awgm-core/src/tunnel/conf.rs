//! Тексты конфигурации AWG: `awg setconf` для kernel, `.conf` для импорта NDMS, тело
//! `wireguard asc` для nativewg — и проверки записи, которых мутаторы сделать не могут
//! (версия прошивки, лимиты модуля ядра).

use std::net::SocketAddr;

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
    if matches!(ver, Ver::Awg3 | Ver::Awg31) {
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
    // `awg` читает их parse_uint16: больше — setconf отвергается целиком.
    for (name, v) in [("Jc", p.jc), ("Jmin", p.jmin), ("Jmax", p.jmax), ("S1", p.s1), ("S2", p.s2), ("S3", p.s3), ("S4", p.s4)] {
        if v > u32::from(u16::MAX) {
            return Err(format!("{name} = {v}: больше 65535"));
        }
    }
    check_tags(p)?;
    check_awg3(p)?;
    check_headers(p)?;
    if t.peer().persistent_keepalive.as_deref().is_some_and(|k| !record::is_keepalive(k)) {
        return Err("PersistentKeepalive: число 1…65535 или диапазон min-max".to_owned());
    }
    Ok(())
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

fn write_peer(b: &mut String, t: &Tunnel, endpoint: Option<SocketAddr>, keepalive: &str) {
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
mod tests {
    use super::*;
    use crate::data::CoreData;
    use crate::ndms::Firmware;
    use crate::tunnel::record::{TunnelCreate, TunnelId};

    const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    const HPK: &str = "YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXoxMjM0NTY=";
    // I1 контейнера docker-amneziawg: QUIC Initial с <r 1178> — больше лимита тега NDMS.
    const CONTAINER_I1: &str = "<b 0xc3><b 0x00000001><b 0x08><r 8><b 0x00><b 0x00><b 0x449e><r 4><r 1178>";
    const CONTAINER_I1_SPLIT: &str =
        "<b 0xc3><b 0x00000001><b 0x08><r 8><b 0x00><b 0x00><b 0x449e><r 4><r 1000><r 178>";

    fn tunnel(f: impl FnOnce(&mut TunnelCreate)) -> Tunnel {
        let mut c = record::sample("t");
        f(&mut c);
        let mut d = CoreData::default();
        let id: TunnelId = "t-aaaaaa".parse().unwrap();
        record::create(&mut d, id.clone(), c, None, 1).unwrap();
        d.tunnels.get(&id).unwrap().clone()
    }

    /// Запись в обход проверок `record` — как прочитанная из файла, правленного руками.
    fn raw(t: &Tunnel, f: impl FnOnce(&mut Value)) -> Tunnel {
        let mut v = serde_json::to_value(t).unwrap();
        f(&mut v);
        serde_json::from_value(v).unwrap()
    }

    fn sa(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    fn release(minor: u32, stage: char, build: u32) -> Release {
        Release { fw: Firmware { major: 5, minor }, stage, build, model: "KN-1810".into() }
    }

    /// Конфиг 3.1 из Go `nwg/import_awg3_test.go` (`awg3Tunnel`) с S3/S4 и I1–I5.
    fn awg31() -> AwgParams {
        AwgParams {
            jc: 4,
            jmin: 40,
            jmax: 70,
            s1: 80,
            s2: 90,
            s3: 20,
            s4: 21,
            h1: "1000000-1100000".into(),
            h2: "1200000-1300000".into(),
            h3: "1400000-1500000".into(),
            h4: "1600000-1700000".into(),
            i1: "<b 0x01>".into(),
            i2: "<b 0x02>".into(),
            i3: "<b 0x03>".into(),
            i4: "<b 0x04>".into(),
            i5: "<b 0x05>".into(),
            header_protection_key: HPK.into(),
            content_padding_addition: "16".into(),
            rekey_after_time: "100-120".into(),
            rekey_timeout: "5-7".into(),
            reject_after_time: "180-200".into(),
            keepalive_timeout: "10-12".into(),
            max_handshake_attempts: "5".into(),
            random_trailers: true,
            disable_cookies: true,
            ..AwgParams::default()
        }
    }

    // Мутация: Endpoint из записи вместо аргумента → красный (имя хоста в тексте).
    #[test]
    fn tunnels_b8_setconf_has_no_address_dns_mtu_and_no_hostname() {
        let t = tunnel(|c| {
            c.peer.endpoint = "vpn.example.com:51820".into();
            c.interface.dns = vec!["1.1.1.1".parse().unwrap()];
        });
        let s = setconf(&t, Some(sa("203.0.113.5:51820")));
        assert!(s.contains("\nEndpoint = 203.0.113.5:51820\n"), "{s}");
        for bad in ["example.com", "Address", "DNS", "MTU", "ListenPort"] {
            assert!(!s.contains(bad), "{bad} в тексте setconf:\n{s}");
        }
        let s = setconf(&t, None);
        assert!(!s.contains("Endpoint"), "{s}");
        assert!(s.contains("[Peer]\nPublicKey = "), "{s}");
    }

    #[test]
    fn tunnels_b6_setconf_carries_all_awg_params() {
        let t = tunnel(|c| {
            c.interface.awg = AwgParams { i1: CONTAINER_I1.into(), ..awg31() };
            c.peer.preshared_key = Some(KEY.into());
            c.peer.allowed_ips = vec![];
            c.peer.persistent_keepalive = Some("20-30".into());
        });
        let want = format!(
            "[Interface]\nPrivateKey = {KEY}\nJc = 4\nJmin = 40\nJmax = 70\nS1 = 80\nS2 = 90\n\
             H1 = 1000000-1100000\nH2 = 1200000-1300000\nH3 = 1400000-1500000\nH4 = 1600000-1700000\n\
             S3 = 20\nS4 = 21\nI1 = {CONTAINER_I1}\nI2 = <b 0x02>\nI3 = <b 0x03>\nI4 = <b 0x04>\nI5 = <b 0x05>\n\
             HeaderProtectionKey = {HPK}\nContentPaddingAddition = 16\nRekeyAfterTime = 100-120\n\
             RekeyTimeout = 5-7\nRejectAfterTime = 180-200\nKeepaliveTimeout = 10-12\nMaxHandshakeAttempts = 5\n\
             RandomTrailers = on\nDisableCookies = on\n\n\
             [Peer]\nPublicKey = {KEY}\nPresharedKey = {KEY}\nAllowedIPs = 0.0.0.0/0, ::/0\n\
             Endpoint = 203.0.113.5:51820\nPersistentKeepalive = 20-30\n"
        );
        // Ядро тег больше 1000 принимает: режется только то, что уходит в NDMS.
        assert_eq!(setconf(&t, Some(sa("203.0.113.5:51820"))), want);

        // Пустые не пишутся: обфускация 1.5 без 3.x, только I1.
        let t = tunnel(|c| c.interface.awg = AwgParams { jc: 3, i1: "<b 0x01>".into(), ..AwgParams::default() });
        let s = setconf(&t, None);
        assert!(s.contains("Jc = 3\n") && s.contains("S1 = 0\n") && s.contains("H1 = 1\n") && s.contains("H4 = 4\n"));
        assert!(s.contains("S3 = 0\nS4 = 0\nI1 = <b 0x01>\n"), "{s}");
        for absent in ["I2", "I5", "HeaderProtectionKey", "Rekey", "RandomTrailers", "DisableCookies"] {
            assert!(!s.contains(absent), "{absent}:\n{s}");
        }
        // Выключенный keepalive — явный 0: syncconf без ключа оставил бы прежний.
        assert!(s.ends_with("PersistentKeepalive = 0\n"), "{s}");

        // Без обфускации — ни одного параметра AWG.
        let s = setconf(&tunnel(|_| {}), None);
        assert_eq!(s, format!("[Interface]\nPrivateKey = {KEY}\n\n[Peer]\nPublicKey = {KEY}\nAllowedIPs = 0.0.0.0/0\nPersistentKeepalive = 0\n"));
    }

    #[test]
    fn tunnels_b11_import_conf_fields_and_keepalive_zero() {
        let t = tunnel(|c| {
            c.interface.addresses = vec!["10.0.0.2/32".into(), "fd00::2/128".into()];
            c.interface.dns = vec!["1.1.1.1".parse().unwrap(), "2606:4700::1111".parse().unwrap()];
            c.peer.endpoint = "vpn.example.com:51820".into();
        });
        let want = format!(
            "[Interface]\nPrivateKey = {KEY}\nAddress = 10.0.0.2/32, fd00::2/128\nMTU = 1420\n\n\
             [Peer]\nPublicKey = {KEY}\nAllowedIPs = 0.0.0.0/0\nEndpoint = 127.0.0.1:1\nPersistentKeepalive = 0\n"
        );
        assert_eq!(import(&t, sa(NDMS_ENDPOINT_PLACEHOLDER)), want);

        // Строгий парсер NDMS диапазон не берёт: уходит нижняя граница; одиночное — как есть.
        for (k, line) in [("40-50", "PersistentKeepalive = 40\n"), ("25", "PersistentKeepalive = 25\n")] {
            let t = tunnel(|c| c.peer.persistent_keepalive = Some(k.into()));
            let s = import(&t, sa("203.0.113.5:51820"));
            assert!(s.ends_with(line) && s.contains("Endpoint = 203.0.113.5:51820\n"), "{k}:\n{s}");
        }

        // Параметры 3.x импорт несёт: nativewg только на прошивке с ASC 3.x (Q6).
        let t = tunnel(|c| c.interface.awg = awg31());
        let s = import(&t, sa("203.0.113.5:51820"));
        for line in [
            "Jc = 4\n",
            "H1 = 1000000-1100000\n",
            "S3 = 20\n",
            "I5 = <b 0x05>\n",
            "HeaderProtectionKey = YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXoxMjM0NTY=\n",
            "ContentPaddingAddition = 16\n",
            "MaxHandshakeAttempts = 5\n",
            "RandomTrailers = on\n",
            "DisableCookies = on\n",
        ] {
            assert!(s.contains(line), "нет {line:?}:\n{s}");
        }
    }

    // Мутация: без разрезки в import → красный; разрезка `<b …>` → красный.
    #[test]
    fn tunnels_b11_import_splits_tags_over_1000() {
        let big_b = format!("<b 0x{}>", "ab".repeat(1200));
        let t = tunnel(|c| {
            c.interface.awg = AwgParams {
                jc: 6,
                i1: CONTAINER_I1.into(),
                i2: big_b.clone(),
                i3: "<b 0xdead><r500>< rc 1001 ><rd 2000>".into(),
                i4: "<r 100001><r 99999999999999999999999><r><rx 5>".into(),
                i5: "<r 1000><t><c>".into(),
                ..AwgParams::default()
            }
        });
        let s = import(&t, sa("203.0.113.5:51820"));
        assert!(s.contains(&format!("\nI1 = {CONTAINER_I1_SPLIT}\n")), "{s}");
        assert!(s.contains(&format!("\nI2 = {big_b}\n")), "<b> в 1200 байт режется");
        assert!(s.contains("\nI3 = <b 0xdead><r 500><rc 1000><rc 1><rd 1000><rd 1000>\n"), "{s}");
        // Больше 100000 — не наш конфиг: оставить как есть, отвергнет получатель.
        assert!(s.contains("\nI4 = <r 100001><r 99999999999999999999999><r><rx 5>\n"), "{s}");
        assert!(s.contains("\nI5 = <r 1000><t><c>\n"), "{s}");
        // Запись не тронута.
        assert_eq!(t.interface().awg.i1, CONTAINER_I1);
    }

    // Фикстура — Go `TestASC3PathAndPayload` (ветка asc3 = true).
    #[test]
    fn tunnels_b11_asc_json_matches_go_fixture() {
        let p = AwgParams { s3: 0, s4: 0, i1: "".into(), i2: "".into(), i3: "".into(), i4: "".into(), i5: "".into(), ..awg31() };
        let mut want = json!({
            "jc": 4, "jmin": 40, "jmax": 70, "s1": 80, "s2": 90,
            "h1": "1000000-1100000", "h2": "1200000-1300000", "h3": "1400000-1500000", "h4": "1600000-1700000",
            "s3": 0, "s4": 0, "i1": "", "i2": "", "i3": "", "i4": "", "i5": "",
            "header-protection-key": HPK,
            "content-padding-addition-start": 16, "content-padding-addition-end": 16,
            "rekey-after-time-start": 100, "rekey-after-time-end": 120,
            "rekey-timeout-start": 5, "rekey-timeout-end": 7,
            "reject-after-time-start": 180, "reject-after-time-end": 200,
            "keepalive-timeout-start": 10, "keepalive-timeout-end": 12,
            "max-handshake-attempts-start": 5, "max-handshake-attempts-end": 5,
            "random-trailers": 1, "disable-cookies": 1,
        });
        assert_eq!(asc(&p), Some(want.clone()));

        // 3.0: флаги нулями, набор полей прежний (прошивка берёт его только целиком).
        want["random-trailers"] = json!(0);
        want["disable-cookies"] = json!(0);
        assert_eq!(asc(&AwgParams { random_trailers: false, disable_cookies: false, ..p.clone() }), Some(want.clone()));

        // Незаданный параметр 3.x — ноль в обеих половинах.
        let only_rekey = AwgParams { header_protection_key: "".into(), content_padding_addition: "".into(), ..p.clone() };
        let v = asc(&only_rekey).unwrap();
        assert_eq!((v["header-protection-key"].clone(), v["content-padding-addition-end"].clone()), (json!(""), json!(0)));

        // 2.0 (диапазоны H): расширенный набор без ключей 3.x; тег режется и здесь.
        let p20 = AwgParams {
            jc: 6,
            jmin: 76,
            jmax: 236,
            s1: 12,
            s2: 12,
            s3: 12,
            s4: 12,
            h1: "205127846-255127846".into(),
            h2: "592243917-642243917".into(),
            h3: "1526611121-1576611121".into(),
            h4: "1669322812-1719322812".into(),
            i1: CONTAINER_I1.into(),
            ..AwgParams::default()
        };
        assert_eq!(
            asc(&p20),
            Some(json!({
                "jc": 6, "jmin": 76, "jmax": 236, "s1": 12, "s2": 12,
                "h1": "205127846-255127846", "h2": "592243917-642243917",
                "h3": "1526611121-1576611121", "h4": "1669322812-1719322812",
                "s3": 12, "s4": 12, "i1": CONTAINER_I1_SPLIT, "i2": "", "i3": "", "i4": "", "i5": "",
            }))
        );

        // 1.0 (все четыре H одиночные): только базовый набор.
        let p10 = AwgParams { jc: 4, jmin: 40, jmax: 70, h1: "5".into(), h2: "6".into(), h3: "7".into(), h4: "8".into(), ..AwgParams::default() };
        assert_eq!(
            asc(&p10),
            Some(json!({"jc": 4, "jmin": 40, "jmax": 70, "s1": 0, "s2": 0, "h1": "5", "h2": "6", "h3": "7", "h4": "8"}))
        );
    }

    #[test]
    fn tunnels_b11_asc_none_without_obfuscation() {
        assert_eq!(asc(&AwgParams::default()), None);
        // qlen — не обфускация.
        assert_eq!(asc(&AwgParams { qlen: 1000, ..AwgParams::default() }), None);
        assert!(asc(&AwgParams { i1: "<b 0x01>".into(), ..AwgParams::default() }).is_some());
        assert!(asc(&AwgParams { max_handshake_attempts: "5".into(), ..AwgParams::default() }).is_some());
        assert!(asc(&AwgParams { random_trailers: true, ..AwgParams::default() }).is_some());
    }

    // Мутация: `None` прошивки пропускается / сравнение без сборки → красный.
    #[test]
    fn tunnels_q6_nativewg_refused_below_502a11_or_unknown() {
        let nwg = tunnel(|c| c.backend = Backend::NativeWg);
        for r in [None, Some(release(2, 'A', 10)), Some(release(1, 'C', 3)), Some(release(0, 'C', 9))] {
            let e = check(&nwg, r.as_ref()).unwrap_err();
            assert!(e.contains("5.02.A.11"), "{r:?}: {e}");
        }
        for r in [release(2, 'A', 11), release(2, 'B', 1), release(2, 'C', 2), release(3, 'A', 0)] {
            assert_eq!(check(&nwg, Some(&r)), Ok(()), "{r:?}");
        }
        let kernel = tunnel(|_| {});
        assert_eq!(check(&kernel, None), Ok(()));
        assert_eq!(check(&kernel, Some(&release(0, 'C', 9))), Ok(()));
    }

    // Мутация: символы вместо байт / `>=` вместо `>` → красный.
    #[test]
    fn tunnels_kernel_i_fields_over_3500_bytes_rejected() {
        let with = |backend, i4: String, n: usize| {
            tunnel(|c| {
                c.backend = backend;
                c.interface.awg = AwgParams {
                    i1: "a".repeat(1000),
                    i2: "a".repeat(1000),
                    i3: "a".repeat(1000),
                    i4,
                    i5: "a".repeat(n),
                    ..AwgParams::default()
                };
            })
        };
        let r = release(2, 'C', 2);
        assert_eq!(check(&with(Backend::Kernel, "a".repeat(400), 100), Some(&r)), Ok(()));
        let e = check(&with(Backend::Kernel, "a".repeat(400), 101), Some(&r)).unwrap_err();
        assert!(e.contains("3500") && e.contains("3501"), "{e}");
        // Кириллица: 3251 символ, 3502 байта — в буфер netlink идут байты.
        let e = check(&with(Backend::Kernel, "я".repeat(251), 0), Some(&r)).unwrap_err();
        assert!(e.contains("3502"), "{e}");
        assert_eq!(check(&with(Backend::Kernel, "я".repeat(200), 100), Some(&r)), Ok(()));
        assert_eq!(check(&with(Backend::NativeWg, "a".repeat(400), 101), Some(&r)), Ok(()));
    }

    // Мутация: без check_tags / без верхней границы → красный. Случаи — Go `CheckTags`.
    #[test]
    fn tunnels_conf_signature_tags_checked_both_backends() {
        let r = release(2, 'C', 2);
        for backend in [Backend::Kernel, Backend::NativeWg] {
            let with = |i1: &str| {
                check(&tunnel(|c| {
                    c.backend = backend;
                    c.interface.awg = AwgParams { jc: 3, i1: i1.into(), ..AwgParams::default() };
                }), Some(&r))
            };
            for bad in ["<r>", "<r x>", "<r 100001>", "<b 0x0102><r -1>", "<R +5>", "<rc 5x>", "<rd>", "<r <b 0x01>"] {
                assert!(with(bad).is_err(), "{backend:?} {bad:?}");
            }
            for ok in ["<r 100000>", "<rc 0>", "<rd 5>", "<R  7 >", "<b 0x01><t><c>", "<rx 5>", "< r 5>", "<r5>", "<r 5"] {
                assert_eq!(with(ok), Ok(()), "{backend:?} {ok:?}");
            }
        }
    }

    // Мутация: прежняя классификация Go (без всех четырёх H — WireGuard) → красный.
    #[test]
    fn tunnels_conf_junk_only_is_obfuscation_with_default_h() {
        let p = AwgParams { jc: 4, jmin: 40, jmax: 70, s1: 15, s2: 20, ..AwgParams::default() };
        let s = setconf(&tunnel(|c| c.interface.awg = p.clone()), None);
        assert!(s.contains("Jc = 4\nJmin = 40\nJmax = 70\nS1 = 15\nS2 = 20\nH1 = 1\nH2 = 2\nH3 = 3\nH4 = 4\n"), "{s}");
        assert!(!s.contains("S3"), "{s}");
        assert_eq!(
            asc(&p),
            Some(json!({"jc": 4, "jmin": 40, "jmax": 70, "s1": 15, "s2": 20, "h1": "1", "h2": "2", "h3": "3", "h4": "4"}))
        );
        // Один H — тоже обфускация; пустые в ASC — дефолтами, не "".
        let v = asc(&AwgParams { h2: "7".into(), ..AwgParams::default() }).unwrap();
        assert_eq!((v["h1"].clone(), v["h2"].clone(), v["h4"].clone()), (json!("1"), json!("7"), json!("4")));
        // I без H: расширенный набор с дефолтными H.
        let v = asc(&AwgParams { i1: "<b 0x01>".into(), ..AwgParams::default() }).unwrap();
        assert_eq!((v["h3"].clone(), v["i1"].clone()), (json!("3"), json!("<b 0x01>")));
        // S3 без I — расширенный набор, иначе ASC S3 не донёс бы.
        assert_eq!(asc(&AwgParams { s3: 12, ..AwgParams::default() }).unwrap()["s3"], json!(12));
    }

    // Мутация: без проверки u16 → красный.
    #[test]
    fn tunnels_conf_junk_params_u16() {
        let r = release(2, 'C', 2);
        let with = |p: AwgParams| check(&tunnel(|c| c.interface.awg = p), Some(&r));
        assert_eq!(with(AwgParams { jc: 65535, jmin: 65535, jmax: 65535, ..AwgParams::default() }), Ok(()));
        for p in [
            AwgParams { jc: 65536, ..AwgParams::default() },
            AwgParams { jmax: 65536, ..AwgParams::default() },
            AwgParams { s4: 70000, ..AwgParams::default() },
        ] {
            assert!(with(p.clone()).is_err_and(|e| e.contains("65535")), "{p:?}");
        }
    }

    // Случаи — Go `validate_{headers,awg3,keepalive}_test.go`.
    #[test]
    fn tunnels_conf_validators_port_go_cases() {
        let r = release(2, 'C', 2);
        let with = |p: AwgParams| check(&tunnel(|c| c.interface.awg = p), Some(&r));

        // H1–H4: пересечение отрезков; незаданный H — дефолт модуля 1/2/3/4.
        for (h, want) in [
            (["10", "20", "30", "40"], ""),
            (["1", "2", "3", "4"], ""),
            (["", "", "", ""], ""),
            (["2", "", "", ""], "H1 и H2"),
            (["1-10", "20", "30", ""], "H1 и H4"),
            (["10", "10", "30", "40"], "H1 и H2"),
            (["5-100", "101-200", "201-300", "301-400"], ""),
            (["5-100", "50", "201-300", "301-400"], "H1 и H2"),
            (["5-100", "200-300", "90-110", "400"], "H1 и H3"),
            ([" 10 ", "20", "30", "40"], ""),
            (["abc", "2", "3", "4"], "H1"),
            (["10-x", "20", "30", "40"], "H1"),
            (["+10", "20", "30", "40"], "H1"),
            (["20-10", "30", "40", "50"], "H1"),
            (["4294967296", "2", "3", "4"], "H1"),
        ] {
            let [h1, h2, h3, h4] = h.map(String::from);
            let got = with(AwgParams { h1, h2, h3, h4, ..AwgParams::default() });
            match want {
                "" => assert_eq!(got, Ok(()), "{h:?}"),
                w => assert!(got.as_ref().is_err_and(|e| e.contains(w)), "{h:?}: {got:?}"),
            }
        }

        // Header protection: ключ из 32 байт, S1–S4 ≥ 12.
        let hp = |k: &str, s: [u32; 4]| AwgParams {
            header_protection_key: k.into(),
            s1: s[0],
            s2: s[1],
            s3: s[2],
            s4: s[3],
            ..AwgParams::default()
        };
        assert_eq!(with(hp("", [0; 4])), Ok(()));
        assert_eq!(with(hp(HPK, [12; 4])), Ok(()));
        assert!(with(hp(HPK, [0; 4])).is_err_and(|e| e.contains("S1 = 0")));
        assert!(with(hp(HPK, [87, 118, 36, 11])).is_err_and(|e| e.contains("S4 = 11")));
        assert!(with(hp("dGVzdA==", [12; 4])).is_err_and(|e| e.contains("HeaderProtectionKey")));
        // Флаги 3.1 правило S ≥ 12 не отменяют и сами не запрещены.
        let flags = |p: AwgParams| AwgParams { random_trailers: true, disable_cookies: true, ..p };
        assert_eq!(with(flags(hp(HPK, [12; 4]))), Ok(()));
        assert!(with(flags(hp(HPK, [11, 12, 12, 12]))).is_err());

        // Поля 3.x: число 0…65535 или диапазон min-max.
        for (v, ok) in [
            ("", true),
            ("0", true),
            ("80", true),
            ("0-80", true),
            ("65535", true),
            ("120-120", true),
            ("abc", false),
            ("5-", false),
            ("-5", false),
            ("120-150-180", false),
            ("65536", false),
            ("150-120", false),
            (" 5", false),
            ("5 - 7", false),
            ("000001", false),
            ("+5", false),
        ] {
            let all = [
                AwgParams { content_padding_addition: v.into(), ..AwgParams::default() },
                AwgParams { rekey_after_time: v.into(), ..AwgParams::default() },
                AwgParams { rekey_timeout: v.into(), ..AwgParams::default() },
                AwgParams { reject_after_time: v.into(), ..AwgParams::default() },
                AwgParams { keepalive_timeout: v.into(), ..AwgParams::default() },
                AwgParams { max_handshake_attempts: v.into(), ..AwgParams::default() },
            ];
            for p in all {
                assert_eq!(with(p.clone()).is_ok(), ok, "{v:?}: {p:?}");
            }
        }

        // Keepalive: запись, прочитанная из файла в обход `record`, проверяется тоже.
        let base = tunnel(|_| {});
        for (k, ok) in [("25", true), ("22-30", true), ("65535", true), ("0", false), ("0-80", false), ("abc", false), ("30-22", false), ("70000", false), ("22-", false)] {
            let t = raw(&base, |v| v["peer"]["persistentKeepalive"] = json!(k));
            assert_eq!(check(&t, Some(&r)).is_ok(), ok, "{k}");
        }
    }

    // Значения полей в тексте отказа нет: по ошибке там бывает ключ.
    #[test]
    fn conf_refusals_carry_no_value() {
        const S: &str = "SECRETsecretSECRETsecretSECRETsecretSECRET1=";
        type Case = (&'static str, fn(&mut AwgParams));
        let cases: &[Case] = &[
            ("H1", |p| p.h1 = S.into()),
            ("RekeyAfterTime", |p| p.rekey_after_time = S.into()),
            ("I1", |p| p.i1 = format!("<r {S}>")),
        ];
        for (field, f) in cases {
            let mut p = AwgParams::default();
            f(&mut p);
            let t = raw(&tunnel(|_| {}), |v| v["interface"]["awg"] = serde_json::to_value(&p).unwrap());
            let e = check(&t, None).unwrap_err();
            assert!(e.starts_with(field) && !e.contains("SECRET"), "{field}: {e}");
        }
        let t = raw(&tunnel(|_| {}), |v| v["peer"]["persistentKeepalive"] = S.into());
        assert!(!check(&t, None).unwrap_err().contains("SECRET"));
    }
}
