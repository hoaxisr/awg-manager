//! Проверка значений записи и связи с родителем.

use super::*;
use super::edit::record;

/// Проверки значений записи — общие для `create` и `edit`.
pub(super) fn check(t: &Tunnel) -> Result<(), RecordError> {
    // Только имя поля: по ошибке в нём бывает ключ, а отказ уходит вызывающему.
    let bad = |what: &str| Err(RecordError::Invalid(what.to_owned()));
    if t.name.is_empty() || t.name.len() > NAME_MAX {
        return bad("имя: не пустое и не длиннее 256 байт");
    }
    if !MTU.contains(&t.interface.mtu) {
        return bad("mtu 576…1500");
    }
    if !is_key(&t.interface.private_key) {
        return bad("privateKey");
    }
    if !is_key(&t.peer.public_key) {
        return bad("publicKey");
    }
    if t.peer.preshared_key.as_deref().is_some_and(|k| !is_key(k)) {
        return bad("presharedKey");
    }
    // Без адреса интерфейс не работает (Go 2.x требует Address).
    if t.interface.addresses.is_empty() {
        return bad("адрес интерфейса");
    }
    if !t.interface.addresses.iter().all(|a| is_prefix(a)) {
        return bad("адрес интерфейса");
    }
    if !t.peer.allowed_ips.iter().all(|a| is_prefix(a)) {
        return bad("allowedIps");
    }
    if !is_endpoint(&t.peer.endpoint) {
        return bad("endpoint host:port");
    }
    // Выключенный keepalive — только `None`: "0" и "" не значат «выкл.» неявно.
    if t.peer.persistent_keepalive.as_deref().is_some_and(|k| !is_keepalive(k)) {
        return bad("persistentKeepalive N | A-B, 1…65535");
    }
    if let WanRef::Iface(i) = &t.wan
        && (i.is_empty() || i.trim() != i)
    {
        return bad("wan: id интерфейса пустой или с пробелами");
    }
    // NativeWG через другой туннель не ходит (Р26).
    if t.backend == Backend::NativeWg && matches!(t.wan, WanRef::Tunnel(_)) {
        return bad("nativewg через туннель");
    }
    // Маршрут по умолчанию через nativewg бэкенд не ставит и не снимает (R4): флаг молча
    // ничего бы не делал.
    if t.backend == Backend::NativeWg && t.default_route {
        return bad("маршрут по умолчанию у nativewg не поддерживается");
    }
    let c = &t.check;
    if !CHECK_INTERVAL.contains(&c.interval_sec) {
        return bad("check.intervalSec 10…3600");
    }
    if !CHECK_THRESHOLD.contains(&c.fail_threshold) {
        return bad("check.failThreshold 1…10");
    }
    if c.target.len() > CHECK_TARGET_MAX {
        return bad("check.target: не длиннее 2048 байт");
    }
    // Адрес способа `warp` постоянный: заданный молча ничего бы не делал.
    if c.method == CheckMethod::Warp && !c.target.is_empty() {
        return bad("check.target: у способа warp не задаётся");
    }
    if !is_check_url(&effective_url(c, DEFAULT_URL)) {
        return bad("check.target: адрес http://узел[:порт][/путь], только IPv4 или имя; https не проверяется");
    }
    if c.exclude_colos.len() > COLOS_MAX {
        return bad("check.excludeColos: не больше 64");
    }
    if !c.exclude_colos.iter().all(|k| is_colo(k)) {
        return bad("check.excludeColos: код города [A-Z0-9]{1,7}");
    }
    Ok(())
}

/// Родитель существует, не сам туннель, цепочка родителей не возвращается к `id` (Q12).
pub(super) fn check_parent(r: &Records, id: &TunnelId, wan: &WanRef) -> Result<(), RecordError> {
    let WanRef::Tunnel(p) = wan else { return Ok(()) };
    if p == id {
        return Err(RecordError::Cycle(id.clone()));
    }
    let mut cur = record(r, p).map_err(|_| RecordError::UnknownParent(p.clone()))?;
    // Цепочка длиннее числа записей — сама замкнута (файл правили руками): тоже цикл.
    for _ in 0..r.len() {
        match &cur.wan {
            WanRef::Tunnel(next) if next == id => return Err(RecordError::Cycle(id.clone())),
            WanRef::Tunnel(next) => match r.0.get(next) {
                Some(t) => cur = t,
                None => return Ok(()),
            },
            _ => return Ok(()),
        }
    }
    Err(RecordError::Cycle(id.clone()))
}

/// Модуль (`by`) ведёт туннель только через свой туннель: родитель, созданный пользователем
/// или другим модулем, — `NotOwned(родитель)`. Пользователь (`None`) — через любой. Зовётся
/// после `check_parent`: родитель существует.
pub(super) fn check_parent_owner(r: &Records, wan: &WanRef, by: Option<&ModuleName>) -> Result<(), RecordError> {
    match (wan, by) {
        (WanRef::Tunnel(p), Some(m)) if record(r, p)?.created_by.as_ref() != Some(m) => Err(RecordError::NotOwned(p.clone())),
        _ => Ok(()),
    }
}

/// Ключ WireGuard: каноничный base64 от 32 байт (43 символа и `=`; в последнем символе
/// данных младшие 2 бита — заполнение, нули).
pub(in crate::tunnel) fn is_key(s: &str) -> bool {
    key_bytes(s).is_some()
}

fn key_bytes(s: &str) -> Option<[u8; 32]> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let b: &[u8; 44] = s.as_bytes().try_into().ok()?;
    let (mut key, mut n, mut acc, mut bits) = ([0; 32], 0, 0u32, 0);
    for &c in &b[..43] {
        acc = acc << 6 | u32::from(val(c)?);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            key[n] = (acc >> bits) as u8;
            n += 1;
        }
    }
    // 43 знака — 258 бит: последние два — нули.
    (b[43] == b'=' && acc & 3 == 0).then_some(key)
}

/// Открытый ключ интерфейса (R036). Запись проверена (`check`): `None` — только у правленной
/// руками.
pub fn public_key(i: &AwgInterface) -> Option<String> {
    let secret = StaticSecret::from(key_bytes(&i.private_key)?);
    Some(forms::base64(PublicKey::from(&secret).as_bytes()))
}

/// Десятичное число без ведущих нулей ("0" — можно).
fn number(s: &str) -> Option<u32> {
    let canon = !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()) && (s == "0" || !s.starts_with('0'));
    canon.then(|| s.parse().ok()).flatten()
}

/// `N` или `A-B`, 1 ≤ A ≤ B ≤ 65535.
pub(in crate::tunnel) fn is_keepalive(s: &str) -> bool {
    let secs = |v: &str| number(v).filter(|n| (1..=65535).contains(n));
    match s.split_once('-') {
        None => secs(s).is_some(),
        Some((a, b)) => matches!((secs(a), secs(b)), (Some(a), Some(b)) if a <= b),
    }
}

/// Имя хоста LDH: метки 1…63 из `[A-Za-z0-9-]`, не с `-` по краям, всё ≤ 253; последняя
/// метка не из одних цифр (RFC 3696 §2: такое — испорченный IPv4, а не имя).
fn is_hostname(s: &str) -> bool {
    s.len() <= 253
        && !s.rsplit('.').next().is_some_and(|l| l.bytes().all(|c| c.is_ascii_digit()))
        && s.split('.').all(|l| {
            (1..=63).contains(&l.len())
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

/// `адрес/префикс`.
/// allowedIps — адресом сети, IPv6 — каноничным текстом (ревью приёмки задачи 17): NDMS
/// и дамп ядра держат сеть, и запись сравнивается с ними без лишних снятий. Не префикс —
/// как есть: отвергнет `check`.
pub(super) fn networks(list: &[String]) -> Vec<String> {
    list.iter()
        .map(|s| {
            let net = s.split_once('/').filter(|_| is_prefix(s)).and_then(|(a, p)| {
                let p: u32 = p.parse().ok()?;
                let ip = match a.parse::<IpAddr>().ok()? {
                    IpAddr::V4(v) => IpAddr::V4(Ipv4Addr::from(u32::from(v) & u32::MAX.checked_shl(32 - p).unwrap_or(0))),
                    IpAddr::V6(v) => IpAddr::V6(Ipv6Addr::from(u128::from(v) & u128::MAX.checked_shl(128 - p).unwrap_or(0))),
                };
                Some(format!("{ip}/{p}"))
            });
            net.unwrap_or_else(|| s.clone())
        })
        .collect()
}

pub(in crate::tunnel) fn is_prefix(s: &str) -> bool {
    let Some((a, p)) = s.split_once('/') else { return false };
    let max = match a.parse::<IpAddr>() {
        Ok(IpAddr::V4(_)) => 32,
        Ok(IpAddr::V6(_)) => 128,
        Err(_) => return false,
    };
    number(p).is_some_and(|p| p <= max)
}

/// Имя сервера или IPv4. `_` бывает в именах серверов и резолверу годится; NDMS имени не видит — только адрес.
pub(in crate::tunnel) fn is_server(host: &str) -> bool {
    host.parse::<Ipv4Addr>().is_ok() || is_hostname(&host.replace('_', "a"))
}

/// `host:port`: имя LDH, IPv4 или IPv6 в скобках; порт 1…65535.
pub(in crate::tunnel) fn is_endpoint(s: &str) -> bool {
    let Some((host, port)) = s.rsplit_once(':') else { return false };
    let host_ok = match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        Some(v6) => v6.parse::<Ipv6Addr>().is_ok(),
        None => is_server(host),
    };
    host_ok && number(port).is_some_and(|p| (1..=65535).contains(&p))
}

/// Адрес проверки: `http`, IPv4 или имя, порт 1…65535. Логин с паролем не принимаются: адрес виден в ответах.
pub(in crate::tunnel) fn is_check_url(s: &str) -> bool {
    let Ok(u) = s.parse::<hyper::Uri>() else { return false };
    let (Some(a), Some(host)) = (u.authority(), u.host()) else { return false };
    let port = a.as_str().strip_prefix(host);
    u.scheme_str() == Some("http")
        && (host.parse::<Ipv4Addr>().is_ok() || is_hostname(host))
        && port.is_some_and(|p| p.is_empty() || p.strip_prefix(':').and_then(number).is_some_and(|p| (1..=65535).contains(&p)))
}

/// Код города Cloudflare; проба сравнивает его с ответом в верхнем регистре.
fn is_colo(s: &str) -> bool {
    (1..=7).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}
