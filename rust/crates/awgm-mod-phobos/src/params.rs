//! Проверки значений параметров движка и сервера (B18–B21). Одни на импорт, правку (B55) и конфиг движка (B43).
//! `None` — значение негодно.

use std::net::Ipv4Addr;

use awgm_proto::log;
use awgm_proto::net::is_hostname;
use awgm_proto::tunnel::TunnelId;

use crate::data::Masking;

/// Предел MTU туннеля при STUN (R135): 1408 + 32 (WireGuard) + 24 (STUN) + 28 (UDP/IPv4) = 1492, MTU PPPoE.
/// Больше — пакеты дробятся. `MEDIA` укладывается и при 1420, а `AUTO` у клиента не маскирует
/// (`threading.c`: кадр строится обработчиком из конфига, у `AUTO` его нет).
pub const STUN_MTU: u16 = 1408;

/// MTU, которому с этой маскировкой нужно снижение.
pub fn over_stun(masking: Option<Masking>, mtu: u16) -> bool {
    masking == Some(Masking::Stun) && mtu > STUN_MTU
}

pub fn log_lowered(id: &TunnelId, was: u16) {
    log::info(format_args!("туннель {id}: маскировка STUN, MTU снижен с {was} до {STUN_MTU}"));
}

/// Порт 1…65535; только цифры (`+80` разбор числа принял бы).
pub fn port(s: &str) -> Option<u16> {
    digits(s)?.parse().ok().filter(|p| *p != 0)
}

fn digits(s: &str) -> Option<&str> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then_some(s)
}

/// Имя или IPv4 (B19).
pub fn host(s: &str) -> bool {
    match s.parse::<Ipv4Addr>() {
        Ok(ip) => !(ip.is_loopback() || ip.is_link_local() || ip.is_multicast() || ip.is_broadcast() || ip.is_unspecified()),
        Err(_) => is_hostname(s) && !s.eq_ignore_ascii_case("localhost"),
    }
}

/// `узел:порт` (B19); IPv6 не годен: в узле не бывает двоеточий и скобок.
pub fn target(s: &str) -> Option<&str> {
    let (h, p) = s.rsplit_once(':')?;
    (host(h) && port(p).is_some()).then_some(s)
}

/// 1…255 байт, без управляющих символов, кроме табуляции (B13), и пробелов по краям: движок их срезает, и
/// ключ не совпал бы с сервером (B18). `#` и `=` внутри — часть ключа.
pub fn key(s: &str) -> Option<&str> {
    let ok = (1..=255).contains(&s.len()) && !s.contains(|c: char| c.is_control() && c != '\t') && s.trim() == s;
    ok.then_some(s)
}

/// Без учёта регистра (B20); `TLS` — только SOCKS5.
pub fn masking(s: &str) -> Option<Masking> {
    Masking::ALL.into_iter().find(|m| s.eq_ignore_ascii_case(m.as_str()))
}

/// Числовые поля и их пределы из `config.c` (B21); `media-ssrc` — ещё и `0x…`.
pub fn number(field: &str, s: &str) -> Option<u32> {
    let (min, max) = match field {
        "source-lport" => (1024, 65535),
        "idle-timeout" => (1, 2147483),
        "in-timeout" => (0, 2147483),
        "max-dummy" => (0, 1024),
        "media-pt" => (0, 127),
        "media-clock" => (0, 1000),
        "obfuscate-bytes" => (0, 1500),
        "media-ssrc" => (0, u32::MAX),
        _ => return None,
    };
    let hex = (field == "media-ssrc").then(|| s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))).flatten();
    let n = match hex {
        Some(h) if !h.is_empty() && h.bytes().all(|b| b.is_ascii_hexdigit()) => u32::from_str_radix(h, 16).ok()?,
        Some(_) => return None,
        None => digits(s)?.parse().ok()?,
    };
    // Не больше интервала повтора рукопожатия WireGuard (5 с) — сессия сбрасывалась бы раньше повтора (README
    // автора, «устойчивость клиента»).
    if field == "in-timeout" && (1..=5).contains(&n) {
        return None;
    }
    (min..=max).contains(&n).then_some(n)
}
