//! Строки `.conf`: параметры AWG в `[Interface]` и секция `[Peer]`.

use std::fmt::Display;

use super::{Ver, has_i, header, version};
use crate::tunnel::AwgParams;

const DEFAULT_ALLOWED_IPS: &str = "0.0.0.0/0, ::/0";


/// Параметры AWG в `[Interface]` — ключи и порядок Go `writeAWGParams`. При обфускации
/// базовый набор пишется целиком, с нулями: импорт NDMS частичный набор отвергает.
pub fn write_awg(b: &mut String, p: &AwgParams, sig: impl Fn(&str) -> String) {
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

/// Секция `[Peer]`. Пустые `allowed_ips` — весь трафик.
pub fn write_peer(b: &mut String, public_key: &str, psk: Option<&str>, allowed_ips: &[String], endpoint: Option<impl Display>, keepalive: &str) {
    *b += &format!("\n[Peer]\nPublicKey = {public_key}\n");
    if let Some(k) = psk {
        *b += &format!("PresharedKey = {k}\n");
    }
    let allowed = if allowed_ips.is_empty() { DEFAULT_ALLOWED_IPS.to_owned() } else { allowed_ips.join(", ") };
    *b += &format!("AllowedIPs = {allowed}\n");
    if let Some(e) = endpoint {
        *b += &format!("Endpoint = {e}\n");
    }
    // Явный 0 при выключенном: `syncconf` без ключа оставил бы у живого пира прежний.
    *b += &format!("PersistentKeepalive = {keepalive}\n");
}
