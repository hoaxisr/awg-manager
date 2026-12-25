//! Каталог прокси-серверов Mozilla Remote Settings (фильтрация `quarantined` и выбор страны).

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::http_client::HttpClient;

pub const RECOMMENDED_COUNTRY_CODE: &str = "REC";
pub const DEFAULT_SERVER_PORT: u16 = 443;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtocolEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub scheme: String,
    #[serde(default, rename = "templateString")]
    pub template_string: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerEntry {
    #[serde(default)]
    pub hostname: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub quarantined: bool,
    #[serde(default)]
    pub protocols: Vec<ProtocolEntry>,
}

fn is_valid_proxy_hostname(host: &str) -> bool {
    if host.is_empty()
        || host.len() > 253
        || host.bytes().any(|b| {
            b.is_ascii_control()
                || b.is_ascii_whitespace()
                || matches!(b, b'/' | b'\\' | b'@' | b':' | b'?' | b'#')
        })
    {
        return false;
    }
    #[cfg(not(test))]
    {
        if host.parse::<std::net::IpAddr>().is_ok() || crate::http_client::is_loopback_host(host) {
            return false;
        }
    }
    true
}

impl ServerEntry {
    pub fn connect_endpoint(&self) -> Option<(String, u16)> {
        if self.quarantined {
            return None;
        }
        for proto in &self.protocols {
            let host = proto.host.trim();
            if proto.name.eq_ignore_ascii_case("connect") && is_valid_proxy_hostname(host) {
                let port = if proto.port != 0 {
                    proto.port
                } else {
                    DEFAULT_SERVER_PORT
                };
                return Some((host.to_string(), port));
            }
        }
        let host = self.hostname.trim();
        if !is_valid_proxy_hostname(host) {
            return None;
        }
        let port = if self.port != 0 {
            self.port
        } else {
            DEFAULT_SERVER_PORT
        };
        Some((host.to_string(), port))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CityEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub servers: Vec<ServerEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CountryEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub cities: Vec<CityEntry>,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedEndpoint {
    pub country_code: String,
    pub country_name: String,
    pub city_name: String,
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerListCache {
    pub saved_at_unix: i64,
    pub countries: Vec<CountryEntry>,
}

#[derive(Debug, Deserialize)]
struct RemoteSettingsEnvelope {
    #[serde(default)]
    data: Vec<serde_json::Value>,
}

pub async fn fetch_server_list(http: &HttpClient, url: &str) -> Result<Vec<CountryEntry>> {
    let resp = http.request("GET", url, &[], None).await?;
    if resp.status != 200 {
        bail!("Remote Settings returned HTTP {}", resp.status);
    }
    parse_server_list_json(&resp.body)
}

pub fn parse_server_list_json(raw: &[u8]) -> Result<Vec<CountryEntry>> {
    let env: RemoteSettingsEnvelope =
        serde_json::from_slice(raw).context("parse Remote Settings vpn-serverlist envelope")?;
    let mut countries = Vec::new();
    for item in env.data {
        let Ok(mut country) = serde_json::from_value::<CountryEntry>(item) else {
            continue;
        };
        if country.code.trim().is_empty() || country.cities.is_empty() {
            continue;
        }
        country.cities.retain_mut(|city| {
            city.servers.retain(|s| s.connect_endpoint().is_some());
            !city.servers.is_empty()
        });
        if !country.cities.is_empty() {
            countries.push(country);
        }
    }
    Ok(countries)
}

static CACHE_TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

pub fn save_cache(data_dir: &Path, countries: &[CountryEntry], now_unix: i64) -> Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join("servers.json");
    let seq = CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = data_dir.join(format!(".servers.json.tmp.{}.{}", std::process::id(), seq));
    let cache = ServerListCache {
        saved_at_unix: now_unix,
        countries: countries.to_vec(),
    };
    let bytes = serde_json::to_vec_pretty(&cache)?;
    std::fs::write(&tmp, &bytes)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

pub fn load_cache(data_dir: &Path) -> Option<ServerListCache> {
    let path = data_dir.join("servers.json");
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn select_endpoints(
    countries: &[CountryEntry],
    desired_country: &str,
) -> Vec<ResolvedEndpoint> {
    let want = desired_country.trim();
    let target_country = if want.is_empty() {
        countries
            .iter()
            .find(|c| c.code.eq_ignore_ascii_case(RECOMMENDED_COUNTRY_CODE))
            .or_else(|| countries.iter().find(|c| !c.locked))
            .or_else(|| countries.first())
    } else {
        countries
            .iter()
            .find(|c| c.code.eq_ignore_ascii_case(want) || c.name.eq_ignore_ascii_case(want))
    };

    let Some(country) = target_country else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for city in &country.cities {
        for srv in &city.servers {
            if let Some((host, port)) = srv.connect_endpoint() {
                out.push(ResolvedEndpoint {
                    country_code: country.code.clone(),
                    country_name: country.name.clone(),
                    city_name: city.name.clone(),
                    host,
                    port,
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_quarantined_and_selects_rec_and_country() {
        let sample = br#"{
            "data": [
                {
                    "name": "Recommended",
                    "code": "REC",
                    "cities": [{
                        "name": "Auto",
                        "code": "auto",
                        "servers": [
                            {"hostname": "bad.example", "port": 443, "quarantined": true},
                            {"hostname": "rec-edge.fastly.example", "port": 443, "protocols": [
                                {"name": "connect", "host": "rec-connect.fastly.example", "port": 443}
                            ]}
                        ]
                    }]
                },
                {
                    "name": "Germany",
                    "code": "DE",
                    "cities": [{
                        "name": "Frankfurt",
                        "code": "fra",
                        "servers": [
                            {"hostname": "de-fra.fastly.example", "port": 443}
                        ]
                    }]
                }
            ]
        }"#;

        let list = parse_server_list_json(sample).unwrap();
        assert_eq!(list.len(), 2);

        let rec = select_endpoints(&list, "");
        assert_eq!(rec.len(), 1);
        assert_eq!(rec[0].host, "rec-connect.fastly.example");

        let de = select_endpoints(&list, "de");
        assert_eq!(de.len(), 1);
        assert_eq!(de[0].host, "de-fra.fastly.example");
        assert_eq!(de[0].city_name, "Frankfurt");
    }
}
