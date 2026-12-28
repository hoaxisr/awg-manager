//! Путь запроса: интерфейс и DNS.

use std::net::IpAddr;

use serde::{Deserialize, Serialize};

const MAX_INTERFACE_BYTES: usize = 15;
pub const MAX_DNS_SERVERS: usize = 8;

/// Пара `(interface, dns)` для исходящих HTTPS-запросов через выделенный интерфейс (MODULES.md §8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchRoute {
    pub ifname: String,
    pub dns: Vec<String>,
}

impl FetchRoute {
    pub fn new(ifname: &str, dns: &[String]) -> Result<Self, String> {
        let Some((valid_iface, valid_dns)) = validate_interface_route(ifname, dns)? else {
            return Err("интерфейс и список DNS должны быть заданы вместе".to_owned());
        };
        Ok(Self {
            ifname: valid_iface,
            dns: valid_dns,
        })
    }

    pub fn to_tuple(&self) -> (String, Vec<String>) {
        (self.ifname.clone(), self.dns.clone())
    }
}

impl<'de> Deserialize<'de> for FetchRoute {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Wire {
            #[serde(alias = "interface")]
            ifname: String,
            dns: Vec<String>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Self::new(&wire.ifname, &wire.dns).map_err(serde::de::Error::custom)
    }
}

/// Проверяет имя сетевого интерфейса Linux (до 15 байт, безопасный ASCII).
pub fn validate_interface_name(raw: &str) -> Result<String, String> {
    let bytes = raw.as_bytes();
    if bytes.is_empty()
        || bytes.len() > MAX_INTERFACE_BYTES
        || bytes == b"."
        || bytes == b".."
        || !bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err("некорректное имя интерфейса".to_owned());
    }
    Ok(raw.to_owned())
}

/// Проверяет список DNS-серверов интерфейса (1..=8 валидных unicast IPv4/IPv6).
pub fn validate_dns_servers(raw: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for item in raw {
        let trimmed = item.trim();
        let ip: IpAddr = trimmed
            .parse()
            .map_err(|_| "некорректный IP-адрес DNS-сервера".to_owned())?;
        if ip.is_unspecified() || ip.is_multicast() {
            return Err("некорректный IP-адрес DNS-сервера".to_owned());
        }
        let canonical = ip.to_string();
        if !out.contains(&canonical) {
            out.push(canonical);
        }
        if out.len() > MAX_DNS_SERVERS {
            return Err("слишком много DNS-серверов (максимум 8)".to_owned());
        }
    }
    if out.is_empty() {
        return Err("для интерфейса нужно указать хотя бы один DNS-сервер".to_owned());
    }
    Ok(out)
}

/// Проверяет пару `(interface, dns)`: либо оба пусты, либо оба заданы и валидны.
pub fn validate_interface_route(
    raw_ifname: &str,
    raw_dns: &[String],
) -> Result<Option<(String, Vec<String>)>, String> {
    let iface = raw_ifname.trim();
    let has_dns = raw_dns.iter().any(|s| !s.trim().is_empty());
    if iface.is_empty() && !has_dns {
        return Ok(None);
    }
    if iface.is_empty() || !has_dns {
        return Err("интерфейс и список DNS-серверов должны задаваться вместе".to_owned());
    }
    let valid_iface = validate_interface_name(iface)?;
    let valid_dns = validate_dns_servers(raw_dns)?;
    Ok(Some((valid_iface, valid_dns)))
}
