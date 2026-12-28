//! Псевдонимы отчёта (system B26): одно значение — один псевдоним, поэтому связи видны, а сами адреса, имена
//! серверов, MAC и ключи — нет. Частные и служебные адреса остаются. Имена хостов узнаются только известные ядру.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use serde_json::Value;

#[derive(Default)]
pub(super) struct Aliases {
    /// Значение в едином виде (адрес — разобранный, имя и MAC — строчными) → псевдоним.
    known: BTreeMap<String, String>,
    counts: BTreeMap<&'static str, u32>,
    /// Имена хостов из `known`: их ищут и как конец более длинного имени.
    hosts: Vec<String>,
}

impl Aliases {
    /// Сервер туннеля: имя или адрес.
    pub fn server(&mut self, host: &str) {
        let host = host.trim_matches(['[', ']']);
        match host.parse::<IpAddr>() {
            Ok(ip) if public(ip) => drop(self.named("SERVER", ip.to_string())),
            Ok(_) => {}
            Err(_) => self.host(host),
        }
    }

    pub fn host(&mut self, name: &str) {
        let name = name.trim_matches('.').to_ascii_lowercase();
        if !name.is_empty() && !self.known.contains_key(&name) {
            self.hosts.push(name.clone());
            self.named("HOST", name);
        }
    }

    fn named(&mut self, kind: &'static str, value: String) -> String {
        if let Some(a) = self.known.get(&value) {
            return a.clone();
        }
        let n = self.counts.entry(kind).or_default();
        *n += 1;
        let alias = format!("{kind}-{n}");
        self.known.insert(value, alias.clone());
        alias
    }

    /// Все строки значения.
    pub fn apply(&mut self, v: &mut Value) {
        match v {
            Value::String(s) => *s = self.text(s),
            Value::Array(a) => a.iter_mut().for_each(|v| self.apply(v)),
            Value::Object(o) => o.values_mut().for_each(|v| self.apply(v)),
            _ => {}
        }
    }

    pub fn text(&mut self, s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut at = 0;
        while at < s.len() {
            let rest = &s[at..];
            if let Some((len, alias)) = self.found(s[..at].bytes().next_back(), rest) {
                out.push_str(&alias);
                at += len;
                continue;
            }
            // Слово целиком: внутри него искать нечего.
            let len = run(rest, |b| b.is_ascii_alphanumeric()).max(rest.chars().next().map_or(1, char::len_utf8));
            out.push_str(&rest[..len]);
            at += len;
        }
        out
    }

    /// Чувствительное значение в самом начале `rest`: длина и псевдоним.
    fn found(&mut self, prev: Option<u8>, rest: &str) -> Option<(usize, String)> {
        if prev.is_some_and(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        let ends = |len: usize| !rest[len..].bytes().next().is_some_and(|b| b.is_ascii_alphanumeric());
        // Ключ WireGuard: 43 знака base64 и `=`.
        if prev != Some(b'+') && run(rest, |b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/') == 43 && rest[43..].starts_with('=') && ends(44) {
            return Some((44, self.named("KEY", rest[..44].to_owned())));
        }
        let hex = &rest[..run(rest, |b| b.is_ascii_hexdigit() || b == b':' || b == b'.')];
        if prev != Some(b':') {
            if hex.len() == 17 && ends(17) && mac(hex) {
                return Some((17, self.named("MAC", hex.to_ascii_lowercase())));
            }
            for text in [hex, hex.trim_end_matches(['.', ':'])] {
                if let Ok(ip) = text.parse::<Ipv6Addr>() && ends(text.len()) {
                    return Some((text.len(), self.address(ip.into(), text)));
                }
            }
        }
        if prev != Some(b'.') {
            let v4 = hex[..run(hex, |b| b.is_ascii_digit() || b == b'.')].trim_end_matches('.');
            if let Ok(ip) = v4.parse::<Ipv4Addr>() && ends(v4.len()) {
                return Some((v4.len(), self.address(ip.into(), v4)));
            }
        }
        if prev.is_some_and(|b| b"._-".contains(&b)) {
            return None;
        }
        let name = rest[..run(rest, |b| b.is_ascii_alphanumeric() || b"._-".contains(&b))].trim_end_matches(['.', '-', '_']);
        let low = name.to_ascii_lowercase();
        let host = self.hosts.iter().find(|h| low.strip_suffix(h.as_str()).is_some_and(|p| p.is_empty() || p.ends_with('.')))?;
        Some((name.len(), self.known[host].clone()))
    }

    /// Частный адрес остаётся как написан.
    fn address(&mut self, ip: IpAddr, text: &str) -> String {
        if public(ip) { self.named("IP", ip.to_string()) } else { text.to_owned() }
    }
}

fn run(s: &str, of: impl Fn(u8) -> bool) -> usize {
    s.bytes().take_while(|b| of(*b)).count()
}

fn mac(s: &str) -> bool {
    s.split(':').count() == 6 && s.split(':').all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            // 100.64/10 — адреса за NAT провайдера (RFC 6598).
            let shared = a == 100 && (64..128).contains(&b);
            !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_multicast() || a == 0 || ip.is_broadcast() || shared || netmask(ip))
        }
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(v4) => public(v4.into()),
            None => !(ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() || ip.is_unique_local() || ip.is_unicast_link_local()),
        },
    }
}

/// `255.255.255.0`: маска, а не адрес.
fn netmask(ip: Ipv4Addr) -> bool {
    let bits = u32::from(ip);
    bits >> 24 == 255 && bits.leading_ones() + bits.trailing_zeros() == 32
}

#[cfg(test)]
mod tests;
