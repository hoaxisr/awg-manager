//! Потоковый разбор списка серверов `/vpn/logicals`.

use super::*;

/// Результат потокового разбора `/vpn/v1/logicals`: бесплатные рабочие серверы и адреса
/// наблюдаемых туннелей, которые Proton отметил неработающими.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedLogicals {
    pub servers: Vec<ProtonServer>,
    pub down_endpoints: BTreeSet<String>,
}

#[derive(Deserialize, Default)]
struct RawWireGuardUdp {
    #[serde(rename = "IPv4", default)]
    ipv4: Option<String>,
}

#[derive(Deserialize, Default)]
struct RawEntryPerProtocol {
    #[serde(rename = "WireGuardUDP", default)]
    wireguard_udp: Option<RawWireGuardUdp>,
}

#[derive(Deserialize, Default)]
struct RawEntry {
    #[serde(rename = "EntryIP", default)]
    entry_ip: Option<String>,
    #[serde(rename = "X25519PublicKey", default)]
    x25519_public_key: Option<String>,
    #[serde(rename = "Status", default)]
    status: Option<i64>,
    #[serde(rename = "EntryPerProtocol", default)]
    entry_per_protocol: Option<RawEntryPerProtocol>,
}

impl RawEntry {
    fn entry_ipv4(&self) -> Option<Ipv4Addr> {
        let ip_str = self
            .entry_per_protocol
            .as_ref()
            .and_then(|p| p.wireguard_udp.as_ref())
            .and_then(|wg| wg.ipv4.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.entry_ip
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })?;
        ip_str.parse::<Ipv4Addr>().ok()
    }
}

#[derive(Deserialize, Default)]
struct RawLogical {
    #[serde(rename = "Name", default)]
    name: Option<String>,
    #[serde(rename = "EntryCountry", default)]
    entry_country: Option<String>,
    #[serde(rename = "ExitCountry", default)]
    exit_country: Option<String>,
    #[serde(rename = "City", default)]
    city: Option<String>,
    #[serde(rename = "Tier", default)]
    tier: Option<i64>,
    #[serde(rename = "Status", default)]
    status: Option<i64>,
    #[serde(rename = "Load", default)]
    load: Option<i64>,
    #[serde(rename = "Servers", default)]
    servers: Option<Vec<RawEntry>>,
}

fn clean_field_value(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn small_value(raw: Option<i64>) -> Option<u16> {
    raw.and_then(|v| u16::try_from(v).ok())
}

struct FreeServersSink<'a> {
    watched: &'a BTreeSet<String>,
    working_watched: BTreeSet<String>,
    down_watched: BTreeSet<String>,
    seen_ips: BTreeSet<Ipv4Addr>,
    servers: Vec<ProtonServer>,
}

impl<'a> FreeServersSink<'a> {
    fn new(watched: &'a BTreeSet<String>) -> Self {
        Self {
            watched,
            working_watched: BTreeSet::new(),
            down_watched: BTreeSet::new(),
            seen_ips: BTreeSet::new(),
            servers: Vec::new(),
        }
    }

    fn ingest(&mut self, logical: RawLogical) {
        let logical_online = logical.status == Some(1);
        let tier = logical.tier.unwrap_or(0);
        let load = small_value(logical.load).map_or(100, u32::from);
        let Some(entries) = logical.servers else {
            return;
        };

        // Сначала отмечаем рабочее/снятое состояние наблюдаемых адресов своих туннелей:
        // один адрес бывает в нескольких записях, снят — только если не работает ни одна.
        if !self.watched.is_empty() {
            for entry in &entries {
                let Some(ip) = entry.entry_ipv4() else {
                    continue;
                };
                let ep = format!("{ip}:{PROTON_PORT}");
                if !self.watched.contains(&ep) {
                    continue;
                }
                if logical_online && entry.status == Some(1) {
                    self.working_watched.insert(ep.clone());
                    self.down_watched.remove(&ep);
                } else if !self.working_watched.contains(&ep) {
                    self.down_watched.insert(ep);
                }
            }
        }

        if tier != 0 || !logical_online {
            return;
        }

        for entry in entries {
            if entry.status != Some(1) {
                continue;
            }
            let Some(ip) = entry.entry_ipv4() else {
                continue;
            };
            if is_disallowed_relay_ip(IpAddr::V4(ip)) {
                continue;
            }
            let Some(raw_key) = clean_field_value(entry.x25519_public_key) else {
                continue;
            };
            let Some(key) = canonical_base64(&raw_key, 32) else {
                continue;
            };
            if !self.seen_ips.insert(ip) {
                break;
            }
            let exit_country = clean_field_value(logical.exit_country)
                .or_else(|| clean_field_value(logical.entry_country))
                .unwrap_or_default()
                .to_ascii_uppercase();
            self.servers.push(ProtonServer {
                name: clean_field_value(logical.name).unwrap_or_default(),
                country: exit_country,
                city: clean_field_value(logical.city).unwrap_or_default(),
                load,
                ping_ms: 0,
                endpoint: format!("{ip}:{PROTON_PORT}"),
                public_key: key,
            });
            break;
        }
    }

    fn finish(mut self) -> ParsedLogicals {
        self.servers.sort_by_key(|s| s.load);
        self.servers.truncate(PROTON_MAX_SERVERS);
        ParsedLogicals {
            servers: self.servers,
            down_endpoints: self.down_watched,
        }
    }
}

struct StreamEnvelope<'a> {
    code: i64,
    error: String,
    saw_logical_servers: bool,
    sink: FreeServersSink<'a>,
}

struct LogicalArraySeed<'a, 'w>(&'a mut FreeServersSink<'w>);

impl<'de> DeserializeSeed<'de> for LogicalArraySeed<'_, '_> {
    type Value = bool;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct ArrayVisitor<'a, 'w>(&'a mut FreeServersSink<'w>);

        impl<'de> Visitor<'de> for ArrayVisitor<'_, '_> {
            type Value = bool;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("LogicalServers array or null")
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(false)
            }

            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(false)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while let Some(logical) = seq.next_element::<RawLogical>()? {
                    self.0.ingest(logical);
                }
                Ok(true)
            }
        }

        deserializer.deserialize_any(ArrayVisitor(self.0))
    }
}

struct EnvelopeSeed<'w>(FreeServersSink<'w>);

impl<'de, 'w> DeserializeSeed<'de> for EnvelopeSeed<'w> {
    type Value = StreamEnvelope<'w>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct EnvVisitor<'w>(FreeServersSink<'w>);

        impl<'de, 'w> Visitor<'de> for EnvVisitor<'w> {
            type Value = StreamEnvelope<'w>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("Proton /vpn/v1/logicals JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut code = 0i64;
                let mut error = String::new();
                let mut saw_logical_servers = false;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "Code" => {
                            code = map.next_value::<Option<i64>>()?.unwrap_or(0);
                        }
                        "Error" => {
                            error = map.next_value::<Option<String>>()?.unwrap_or_default();
                        }
                        "LogicalServers" => {
                            saw_logical_servers =
                                map.next_value_seed(LogicalArraySeed(&mut self.0))?;
                        }
                        _ => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(StreamEnvelope {
                    code,
                    error,
                    saw_logical_servers,
                    sink: self.0,
                })
            }
        }

        deserializer.deserialize_map(EnvVisitor(self.0))
    }
}

/// Потоковый разбор `/vpn/v1/logicals` без построения `serde_json::Value` DOM.
pub fn stream_parse_free_servers(
    status: u16,
    body: &str,
    watched_endpoints: &BTreeSet<String>,
) -> Result<ParsedLogicals, ProtonApiError> {
    let sink = FreeServersSink::new(watched_endpoints);
    let mut de = serde_json::Deserializer::from_str(body);
    let parsed = EnvelopeSeed(sink)
        .deserialize(&mut de)
        .and_then(|env| de.end().map(|()| env))
        .map_err(|e| ProtonApiError::parse_or_http(status, &e))?;
    if status != 200 || parsed.code != 1000 {
        let code = i32::try_from(parsed.code).unwrap_or(if parsed.code < 0 {
            i32::MIN
        } else {
            i32::MAX
        });
        return Err(ProtonApiError::api(status, code, parsed.error));
    }
    if !parsed.saw_logical_servers {
        return Err(ProtonApiError::api(
            status,
            0,
            "API Proton: в ответе нет LogicalServers",
        ));
    }
    Ok(parsed.sink.finish())
}
