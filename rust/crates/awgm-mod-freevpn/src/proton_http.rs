//! Реальный HTTP-клиент ProtonVPN через `awgm-fetch request` (`MODULES.md` §9).
//!
//! Синхронный: вызывающая сторона (HTTP-обработчик `api.rs`) уводит вызов в
//! `tokio::task::spawn_blocking`, чтобы процесс `awgm-fetch` не блокировал рантайм модуля.
//! Секреты (токены, refresh-токен, seed, ключи) не попадают ни в `Debug`, ни в сообщения
//! ошибок; протокол повторяет `core-proton` (`https://vpn-api.proton.me`): credentialless
//! гостевая сессия, сертификат, список серверов v2 и refresh токена. Сторонние сервисы
//! не используются.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    PROTON_MAX_SERVERS, PROTON_PORT, ProtonApiClient, ProtonApiError, ProtonCertInfo,
    ProtonGuestSession, ProtonLogicalEntry, ProtonLogicalServer, ProtonSecrets, ProtonServer,
    sort_proton_servers,
};
use crate::warp::{canonical_base64, is_disallowed_relay_ip};

/// Официальный API ProtonVPN (как `DEFAULT_PROTON_API_BASE_URL` в `core-proton`).
pub const PROTON_API_BASE: &str = "https://vpn-api.proton.me";
/// Заголовок `x-pm-appversion`, без которого API Proton отвечает 422.
pub const PROTON_APP_VERSION: &str = "android-vpn@5.22.38.0";
/// Заголовок `user-agent` клиента Proton API (как в `core-proton`).
pub const PROTON_USER_AGENT: &str = "AWGM/3.0.0";

const PROTON_ACCEPT: &str = "application/vnd.protonmail.v1+json";
/// Предел тела ответа для коротких управляющих вызовов API Proton.
const PROTON_MAX_BODY: usize = 4 << 20;
/// Предел тела ответа и таймаут для каталога `/vpn/v2/logicals` (несжатый JSON, `MODULES.md` §9).
const PROTON_LOGICALS_MAX_BODY: usize = crate::transport::MAX_RESPONSE_BODY_BYTES;
const PROTON_LOGICALS_TIMEOUT_SEC: u32 = 60;
const PROTON_LOGICALS_PATH: &str = "/vpn/v2/logicals?WithEntriesForProtocols=WireGuardUDP&WithState=true";

type TransportReply = (u16, BTreeMap<String, String>, String);
type TransportResult = Result<TransportReply, String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TransportLimits {
    max_body: usize,
    timeout_sec: Option<u32>,
}

const DEFAULT_LIMITS: TransportLimits = TransportLimits {
    max_body: PROTON_MAX_BODY,
    timeout_sec: None,
};

const LOGICALS_LIMITS: TransportLimits = TransportLimits {
    max_body: PROTON_LOGICALS_MAX_BODY,
    timeout_sec: Some(PROTON_LOGICALS_TIMEOUT_SEC),
};

trait Transport: Send + Sync {
    fn request(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: &str,
        limits: TransportLimits,
    ) -> TransportResult;
}

/// Штатный транспорт: вызов `awgm-fetch request` через `crate::transport::request_with_options_cancel`.
/// При заданной паре `(interface, dns)` на прямой путь не откатывается (`MODULES.md` §9).
struct FetchTransport {
    route: Option<(String, Vec<String>)>,
    cancel: Option<Arc<AtomicBool>>,
}

impl FetchTransport {
    #[cfg(test)]
    fn request_options(&self) -> crate::transport::RequestOptions<'_> {
        self.request_options_for(DEFAULT_LIMITS)
    }

    fn request_options_for(&self, limits: TransportLimits) -> crate::transport::RequestOptions<'_> {
        match &self.route {
            Some((iface, dns)) => crate::transport::RequestOptions {
                interface: Some(iface.as_str()),
                dns: dns.as_slice(),
                max_response_bytes: Some(limits.max_body),
                timeout_sec: limits.timeout_sec,
            },
            None => crate::transport::RequestOptions {
                interface: None,
                dns: &[],
                max_response_bytes: Some(limits.max_body),
                timeout_sec: limits.timeout_sec,
            },
        }
    }
}

impl Transport for FetchTransport {
    fn request(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: &str,
        limits: TransportLimits,
    ) -> TransportResult {
        crate::transport::request_with_options_cancel(
            method,
            url,
            headers,
            body,
            self.request_options_for(limits),
            self.cancel.as_deref(),
        )
    }
}

/// Клиент API ProtonVPN поверх `awgm-fetch`.
pub struct ProtonHttpApi {
    api_base: String,
    transport: Arc<dyn Transport>,
}

impl fmt::Debug for ProtonHttpApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProtonHttpApi")
            .field("api_base", &self.api_base)
            .finish()
    }
}

impl Default for ProtonHttpApi {
    fn default() -> Self {
        Self::new()
    }
}

impl ProtonHttpApi {
    pub fn new() -> Self {
        Self::with_route(None)
    }

    pub fn with_route(route: Option<(String, Vec<String>)>) -> Self {
        Self::with_route_and_cancel(route, None)
    }

    pub(crate) fn with_route_and_cancel(
        route: Option<(String, Vec<String>)>,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Self {
        Self {
            api_base: PROTON_API_BASE.to_owned(),
            transport: Arc::new(FetchTransport { route, cancel }),
        }
    }

    #[cfg(test)]
    fn with_fake(api_base: &str, transport: Arc<dyn Transport>) -> Self {
        Self {
            api_base: api_base.trim_end_matches('/').to_owned(),
            transport,
        }
    }

    fn call_with_limits(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: &str,
        limits: TransportLimits,
    ) -> Result<(u16, String), ProtonApiError> {
        let (status, _headers, response_body) = self
            .transport
            .request(method, url, headers, body, limits)
            .map_err(|message| ProtonApiError {
                status: 0,
                code: 0,
                message,
            })?;
        if response_body.len() > limits.max_body {
            return Err(ProtonApiError {
                status,
                code: 0,
                message: "ответ больше допустимого".to_owned(),
            });
        }
        Ok((status, response_body))
    }

    fn send_proton_raw(
        &self,
        method: &str,
        path: &str,
        uid: &str,
        access_token: &str,
        body: Option<&str>,
        limits: TransportLimits,
    ) -> Result<(u16, String), ProtonApiError> {
        let url = format!("{}{}", self.api_base.trim_end_matches('/'), path);
        let mut headers: Vec<(&str, String)> = Vec::with_capacity(6);
        headers.push(("x-pm-appversion", PROTON_APP_VERSION.to_owned()));
        headers.push(("user-agent", PROTON_USER_AGENT.to_owned()));
        headers.push(("accept", PROTON_ACCEPT.to_owned()));
        if body.is_some() {
            headers.push(("content-type", "application/json".to_owned()));
        }
        if !uid.is_empty() {
            headers.push(("x-pm-uid", uid.to_owned()));
        }
        if !access_token.is_empty() {
            headers.push(("authorization", format!("Bearer {access_token}")));
        }
        let header_refs: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        self.call_with_limits(method, &url, &header_refs, body.unwrap_or(""), limits)
    }

    /// Запрос к API Proton с сессионными заголовками и разбором конверта `Code`/`Error`.
    /// `Authorization` не отправляется, если `access_token` пуст (так делает `/auth/v4/refresh`).
    fn send_proton(
        &self,
        method: &str,
        path: &str,
        uid: &str,
        access_token: &str,
        body: Option<&str>,
    ) -> Result<(u16, Value), ProtonApiError> {
        let (status, reply_body) =
            self.send_proton_raw(method, path, uid, access_token, body, DEFAULT_LIMITS)?;
        let value = parse_envelope(status, &reply_body)?;
        Ok((status, value))
    }
}

fn parse_envelope(status: u16, body: &str) -> Result<Value, ProtonApiError> {
    let value: Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(e) => {
            if status != 200 {
                return Err(ProtonApiError {
                    status,
                    code: 0,
                    message: format!("HTTP {status}"),
                });
            }
            return Err(json_parse_error(status, &e));
        }
    };
    let code = value.get("Code").and_then(Value::as_i64).unwrap_or(0);
    let message = value
        .get("Error")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let success_code = matches!(code, 1000 | 1001);
    if status >= 400 || !success_code {
        let code = i32::try_from(code).unwrap_or(if code < 0 { i32::MIN } else { i32::MAX });
        return Err(ProtonApiError {
            status,
            code,
            message,
        });
    }
    Ok(value)
}

fn json_parse_error(status: u16, error: &serde_json::Error) -> ProtonApiError {
    ProtonApiError {
        status,
        code: 0,
        message: format!(
            "API Proton: разбор ответа: строка {}, колонка {}",
            error.line(),
            error.column()
        ),
    }
}

fn clean_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn required_field(status: u16, value: &Value, key: &str) -> Result<String, ProtonApiError> {
    clean_field(value, key).ok_or_else(|| ProtonApiError {
        status,
        code: 0,
        message: format!("API Proton: в ответе нет обязательного поля {key}"),
    })
}

/// Закрытая реализация провайдера — `ProtonHttpApi` поверх `awgm-fetch`.
impl ProtonApiClient for ProtonHttpApi {
    fn fetch_guest_session(&mut self) -> Result<ProtonGuestSession, ProtonApiError> {
        let (init_status, init) =
            self.send_proton("POST", "/auth/v4/sessions", "", "", Some("{}"))?;
        let init_uid = required_field(init_status, &init, "UID")?;
        let init_access = required_field(init_status, &init, "AccessToken")?;
        let init_refresh = clean_field(&init, "RefreshToken").unwrap_or_default();

        let (guest_status, guest) = self.send_proton(
            "POST",
            "/auth/v4/credentialless",
            &init_uid,
            &init_access,
            Some("{}"),
        )?;
        let uid = clean_field(&guest, "UID").unwrap_or(init_uid);
        let access_token = clean_field(&guest, "AccessToken").unwrap_or(init_access);
        let refresh_token = clean_field(&guest, "RefreshToken").unwrap_or(init_refresh);
        if uid.is_empty() || access_token.is_empty() {
            return Err(ProtonApiError {
                status: guest_status,
                code: 0,
                message: "API Proton: сервис вернул неполную гостевую сессию".to_owned(),
            });
        }
        Ok(ProtonGuestSession {
            uid,
            access_token,
            refresh_token,
        })
    }

    fn refresh_access_token(
        &mut self,
        secrets: &ProtonSecrets,
    ) -> Result<(String, Option<String>), ProtonApiError> {
        if secrets.refresh_token.is_empty() {
            return Err(ProtonApiError {
                status: 0,
                code: 0,
                message: "нет refresh-токена".to_owned(),
            });
        }
        #[derive(Serialize)]
        struct RefreshBody<'a> {
            #[serde(rename = "UID")]
            uid: &'a str,
            #[serde(rename = "RefreshToken")]
            refresh_token: &'a str,
            #[serde(rename = "ResponseType")]
            response_type: &'static str,
            #[serde(rename = "GrantType")]
            grant_type: &'static str,
            #[serde(rename = "RedirectURI")]
            redirect_uri: &'static str,
        }
        #[derive(Deserialize, Default)]
        struct RefreshResp {
            #[serde(rename = "AccessToken", default)]
            access_token: Option<String>,
            #[serde(rename = "RefreshToken", default)]
            refresh_token: Option<String>,
        }

        let body = RefreshBody {
            uid: &secrets.uid,
            refresh_token: &secrets.refresh_token,
            response_type: "token",
            grant_type: "refresh_token",
            redirect_uri: "https://protonvpn.com",
        };
        let body = serde_json::to_string(&body)
            .map_err(|e| ProtonApiError {
                status: 0,
                code: 0,
                message: format!("API Proton: тело запроса: {e}"),
            })?;
        let (status, value) =
            self.send_proton("POST", "/auth/v4/refresh", &secrets.uid, "", Some(&body))?;
        let resp: RefreshResp = serde_json::from_value(value).map_err(|e| json_parse_error(status, &e))?;
        let access_token = resp.access_token.unwrap_or_default();
        if access_token.is_empty() {
            return Err(ProtonApiError {
                status,
                code: 0,
                message: "API Proton: пустой токен".to_owned(),
            });
        }
        let refresh_token = resp.refresh_token.filter(|token| !token.is_empty());
        Ok((access_token, refresh_token))
    }

    fn register_certificate(
        &mut self,
        secrets: &ProtonSecrets,
        cert_pem: &str,
    ) -> Result<ProtonCertInfo, ProtonApiError> {
        #[derive(Serialize)]
        struct CertBody<'a> {
            #[serde(rename = "ClientPublicKey")]
            client_public_key: &'a str,
            #[serde(rename = "ClientPublicKeyMode")]
            client_public_key_mode: &'static str,
            #[serde(rename = "DeviceName")]
            device_name: &'static str,
            #[serde(rename = "Mode")]
            mode: &'static str,
        }
        #[derive(Deserialize, Default)]
        struct CertResp {
            #[serde(rename = "Certificate", default)]
            certificate: Option<String>,
            #[serde(rename = "ExpirationTime", default)]
            expiration_time: Option<Value>,
            #[serde(rename = "RefreshTime", default)]
            refresh_time: Option<Value>,
        }

        let body = CertBody {
            client_public_key: cert_pem,
            client_public_key_mode: "EC",
            device_name: "awgm-core",
            mode: "session",
        };
        let body = serde_json::to_string(&body)
            .map_err(|e| ProtonApiError {
                status: 0,
                code: 0,
                message: format!("API Proton: тело запроса: {e}"),
            })?;
        let (status, value) = self.send_proton(
            "POST",
            "/vpn/v1/certificate",
            &secrets.uid,
            &secrets.access_token,
            Some(&body),
        )?;
        let resp: CertResp = serde_json::from_value(value).map_err(|e| json_parse_error(status, &e))?;
        if resp
            .certificate
            .as_deref()
            .is_none_or(|certificate| certificate.trim().is_empty())
        {
            return Err(ProtonApiError {
                status,
                code: 0,
                message: "API Proton: в ответе нет Certificate".to_owned(),
            });
        }
        let expiration_unix = resp
            .expiration_time
            .as_ref()
            .and_then(Value::as_u64)
            .and_then(|value| i64::try_from(value).ok())
            .unwrap_or(0);
        let refresh_unix = resp
            .refresh_time
            .as_ref()
            .and_then(Value::as_u64)
            .and_then(|value| i64::try_from(value).ok())
            .unwrap_or(0);
        Ok(ProtonCertInfo {
            expiration_unix,
            refresh_unix,
        })
    }

    fn fetch_logicals(
        &mut self,
        secrets: &ProtonSecrets,
    ) -> Result<Vec<ProtonLogicalServer>, ProtonApiError> {
        let (status, reply_body) = self.send_proton_raw(
            "GET",
            PROTON_LOGICALS_PATH,
            &secrets.uid,
            &secrets.access_token,
            None,
            LOGICALS_LIMITS,
        )?;
        stream_parse_logicals_all(status, &reply_body)
    }

    fn fetch_free_servers(
        &mut self,
        secrets: &ProtonSecrets,
    ) -> Result<Vec<ProtonServer>, ProtonApiError> {
        let (status, reply_body) = self.send_proton_raw(
            "GET",
            PROTON_LOGICALS_PATH,
            &secrets.uid,
            &secrets.access_token,
            None,
            LOGICALS_LIMITS,
        )?;
        stream_parse_free_servers(status, &reply_body)
    }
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

fn convert_raw_logical(logical: RawLogical) -> ProtonLogicalServer {
    let entry_country = clean_field_value(logical.entry_country);
    let exit_country = clean_field_value(logical.exit_country)
        .or_else(|| entry_country.clone())
        .unwrap_or_default();
    let tier = small_value(logical.tier).map_or(0, i32::from);
    let offline = small_value(logical.status) == Some(0);
    let load = small_value(logical.load).map_or(100, u32::from);
    let servers = logical
        .servers
        .unwrap_or_default()
        .into_iter()
        .map(|entry| {
            let entry_ip = entry
                .entry_per_protocol
                .and_then(|protocols| protocols.wireguard_udp)
                .and_then(|wireguard| clean_field_value(wireguard.ipv4))
                .or_else(|| clean_field_value(entry.entry_ip))
                .unwrap_or_default();
            let physical_online = small_value(entry.status).is_some_and(|status| status != 0);
            ProtonLogicalEntry {
                entry_ip,
                x25519_public_key: clean_field_value(entry.x25519_public_key).unwrap_or_default(),
                status: if physical_online { 1 } else { 0 },
            }
        })
        .collect();
    ProtonLogicalServer {
        name: clean_field_value(logical.name).unwrap_or_default(),
        exit_country,
        city: clean_field_value(logical.city).unwrap_or_default(),
        tier,
        status: if offline { 0 } else { 1 },
        load,
        servers,
    }
}

/// Потоковый разбор конверта `/vpn/v2/logicals` без построения `serde_json::Value` DOM:
/// пропускает незнакомые поля через `IgnoredAny` и передаёт каждую запись в `sink`.
struct StreamEnvelope<S> {
    code: i64,
    error: String,
    saw_logical_servers: bool,
    sink: S,
}

trait LogicalSink {
    fn ingest(&mut self, logical: RawLogical);
}

struct AllLogicalsSink(Vec<ProtonLogicalServer>);

impl LogicalSink for AllLogicalsSink {
    fn ingest(&mut self, logical: RawLogical) {
        self.0.push(convert_raw_logical(logical));
    }
}

/// Ограниченный потоковый сборщик бесплатных рабочих серверов (для KN-1010 с 128 МиБ RAM):
/// отбрасывает `Tier != 0`, `Status == 0` и нерабочие узлы на лету, удерживая компактный список.
struct FreeServersSink {
    seen_ips: BTreeSet<Ipv4Addr>,
    servers: Vec<ProtonServer>,
}

const MAX_STREAM_SEEN_IPS: usize = 8192;
const COMPACT_FREE_THRESHOLD: usize = PROTON_MAX_SERVERS * 4;

impl FreeServersSink {
    fn new() -> Self {
        Self {
            seen_ips: BTreeSet::new(),
            servers: Vec::new(),
        }
    }

    fn finish(mut self) -> Vec<ProtonServer> {
        sort_proton_servers(&mut self.servers);
        if self.servers.len() > PROTON_MAX_SERVERS {
            self.servers.truncate(PROTON_MAX_SERVERS);
        }
        self.servers
    }
}

impl LogicalSink for FreeServersSink {
    fn ingest(&mut self, logical: RawLogical) {
        let tier = small_value(logical.tier).map_or(0, i32::from);
        let offline = small_value(logical.status) == Some(0);
        if tier != 0 || offline {
            return;
        }
        let Some(entries) = logical.servers else {
            return;
        };
        let load = small_value(logical.load).map_or(100, u32::from);
        for entry in entries {
            if small_value(entry.status).is_none_or(|status| status == 0) {
                continue;
            }
            let entry_ip = entry
                .entry_per_protocol
                .and_then(|protocols| protocols.wireguard_udp)
                .and_then(|wireguard| clean_field_value(wireguard.ipv4))
                .or_else(|| clean_field_value(entry.entry_ip));
            let Some(ip_text) = entry_ip else {
                continue;
            };
            let Ok(ip) = ip_text.parse::<Ipv4Addr>() else {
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
            if self.seen_ips.contains(&ip) {
                break;
            }
            if self.seen_ips.len() < MAX_STREAM_SEEN_IPS {
                self.seen_ips.insert(ip);
            }
            let entry_country = clean_field_value(logical.entry_country);
            let exit_country = clean_field_value(logical.exit_country)
                .or(entry_country)
                .unwrap_or_default()
                .to_ascii_uppercase();
            self.servers.push(ProtonServer {
                name: clean_field_value(logical.name).unwrap_or_default(),
                country: exit_country,
                city: clean_field_value(logical.city).unwrap_or_default(),
                load,
                endpoint: format!("{ip}:{PROTON_PORT}"),
                public_key: key,
                ping_ms: 0,
            });
            if self.servers.len() >= COMPACT_FREE_THRESHOLD {
                sort_proton_servers(&mut self.servers);
                self.servers.truncate(PROTON_MAX_SERVERS);
            }
            break;
        }
    }
}

struct LogicalArraySeed<'a, S>(&'a mut S);

impl<'de, S: LogicalSink> DeserializeSeed<'de> for LogicalArraySeed<'_, S> {
    type Value = bool;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct ArrayVisitor<'a, S>(&'a mut S);

        impl<'de, S: LogicalSink> Visitor<'de> for ArrayVisitor<'_, S> {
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

struct EnvelopeSeed<S>(S);

impl<'de, S: LogicalSink> DeserializeSeed<'de> for EnvelopeSeed<S> {
    type Value = StreamEnvelope<S>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct EnvVisitor<S>(S);

        impl<'de, S: LogicalSink> Visitor<'de> for EnvVisitor<S> {
            type Value = StreamEnvelope<S>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("Proton /vpn/v2/logicals JSON object")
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

fn stream_parse_envelope<S: LogicalSink>(
    status: u16,
    body: &str,
    sink: S,
) -> Result<S, ProtonApiError> {
    let mut de = serde_json::Deserializer::from_str(body);
    let parsed = match EnvelopeSeed(sink).deserialize(&mut de) {
        Ok(env) => match de.end() {
            Ok(()) => env,
            Err(e) => {
                if status != 200 {
                    return Err(ProtonApiError {
                        status,
                        code: 0,
                        message: format!("HTTP {status}"),
                    });
                }
                return Err(json_parse_error(status, &e));
            }
        },
        Err(e) => {
            if status != 200 {
                return Err(ProtonApiError {
                    status,
                    code: 0,
                    message: format!("HTTP {status}"),
                });
            }
            return Err(json_parse_error(status, &e));
        }
    };
    let success_code = matches!(parsed.code, 1000 | 1001);
    if status >= 400 || !success_code {
        let code = i32::try_from(parsed.code)
            .unwrap_or(if parsed.code < 0 { i32::MIN } else { i32::MAX });
        return Err(ProtonApiError {
            status,
            code,
            message: parsed.error,
        });
    }
    if !parsed.saw_logical_servers {
        return Err(ProtonApiError {
            status,
            code: 0,
            message: "API Proton: разбор ответа: missing LogicalServers array".to_owned(),
        });
    }
    Ok(parsed.sink)
}

fn stream_parse_logicals_all(
    status: u16,
    body: &str,
) -> Result<Vec<ProtonLogicalServer>, ProtonApiError> {
    let sink = stream_parse_envelope(status, body, AllLogicalsSink(Vec::new()))?;
    Ok(sink.0)
}

fn stream_parse_free_servers(status: u16, body: &str) -> Result<Vec<ProtonServer>, ProtonApiError> {
    let sink = stream_parse_envelope(status, body, FreeServersSink::new())?;
    Ok(sink.finish())
}

fn small_value(raw: Option<i64>) -> Option<u8> {
    raw.and_then(|value| u64::try_from(value).ok())
        .map(|value| value.min(255) as u8)
}

fn clean_field_value(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as B64_STD;
    use serde_json::json;

    use super::*;
    use crate::error::FreeVpnError;
    use crate::proton::{
        ProtonAccount, ProtonApiClient, ProtonCertInfo, ProtonConnectRequest, ProtonGuestSession,
        ProtonLogicalServer, ProtonSecrets, ProtonServer, ProtonService, ProtonSource,
        derive_proton_keys,
    };
    use crate::store::ModuleData;
    use crate::warp::{
        ObfuscationSource, SwapOptions, TargetMode, TunnelDirectory, TunnelKeyRef, TunnelRef,
    };

    const API_BASE: &str = "https://api.test";
    const SESSIONS_URL: &str = "https://api.test/auth/v4/sessions";
    const CREDLESS_URL: &str = "https://api.test/auth/v4/credentialless";
    const CERT_URL: &str = "https://api.test/vpn/v1/certificate";
    const REFRESH_URL: &str = "https://api.test/auth/v4/refresh";
    const LOGICALS_URL: &str =
        "https://api.test/vpn/v2/logicals?WithEntriesForProtocols=WireGuardUDP&WithState=true";
    const CERT_PEM: &str = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";

    #[derive(Debug, Clone)]
    struct Call {
        method: String,
        url: String,
        headers: BTreeMap<String, String>,
        body: String,
        limits: TransportLimits,
    }

    type Reply = Result<TransportReply, String>;
    type Responder = dyn Fn(&Call) -> Reply + Send + Sync;

    struct FakeHttp {
        calls: Mutex<Vec<Call>>,
        responder: Box<Responder>,
    }

    impl FakeHttp {
        fn new<F>(responder: F) -> Self
        where
            F: Fn(&Call) -> Reply + Send + Sync + 'static,
        {
            Self {
                calls: Mutex::new(Vec::new()),
                responder: Box::new(responder),
            }
        }

        fn calls(&self) -> Vec<Call> {
            self.calls.lock().expect("calls").clone()
        }
    }

    impl Transport for FakeHttp {
        fn request(
            &self,
            method: &str,
            url: &str,
            headers: &[(&str, &str)],
            body: &str,
            limits: TransportLimits,
        ) -> TransportResult {
            let call = Call {
                method: method.to_owned(),
                url: url.to_owned(),
                headers: headers
                    .iter()
                    .map(|(name, value)| (name.to_ascii_lowercase(), (*value).to_owned()))
                    .collect(),
                body: body.to_owned(),
                limits,
            };
            self.calls.lock().expect("calls").push(call.clone());
            (self.responder)(&call)
        }
    }

    fn json_reply(status: u16, value: Value) -> Reply {
        Ok((status, BTreeMap::new(), value.to_string()))
    }

    fn key_b64(byte: u8) -> String {
        B64_STD.encode([byte; 32])
    }

    fn make_client<F>(responder: F) -> ProtonHttpApi
    where
        F: Fn(&Call) -> Reply + Send + Sync + 'static,
    {
        ProtonHttpApi::with_fake(API_BASE, Arc::new(FakeHttp::new(responder)))
    }

    struct NoTunnels;

    impl TunnelDirectory for NoTunnels {
        fn list_tunnels(&self) -> Result<Vec<TunnelRef>, FreeVpnError> {
            Ok(Vec::new())
        }

        fn list_keys(&self) -> Result<Vec<TunnelKeyRef>, FreeVpnError> {
            Ok(Vec::new())
        }

        fn get_tunnel(&self, _mode: TargetMode, id: &str) -> Result<TunnelRef, FreeVpnError> {
            Err(FreeVpnError::InvalidInput(format!("туннель {id} не найден")))
        }

        fn used_ipv4(&self) -> Result<Vec<String>, FreeVpnError> {
            Ok(Vec::new())
        }

        fn obfuscation_sources(&self) -> Result<Vec<ObfuscationSource>, FreeVpnError> {
            Ok(Vec::new())
        }

        fn create_tunnel(
            &mut self,
            _mode: TargetMode,
            _name: &str,
            _conf: &str,
        ) -> Result<TunnelRef, FreeVpnError> {
            Err(FreeVpnError::InvalidInput("только чтение".to_owned()))
        }

        fn swap_endpoint(
            &mut self,
            _mode: TargetMode,
            _id: &str,
            _endpoint: &str,
            _opts: &SwapOptions,
        ) -> Result<(), FreeVpnError> {
            Err(FreeVpnError::InvalidInput("только чтение".to_owned()))
        }

        fn rename_tunnel(
            &mut self,
            _mode: TargetMode,
            _id: &str,
            _new_name: &str,
        ) -> Result<(), FreeVpnError> {
            Err(FreeVpnError::InvalidInput("только чтение".to_owned()))
        }
    }

    #[test]
    fn default_client_uses_official_proton_api() {
        assert_eq!(PROTON_API_BASE, "https://vpn-api.proton.me");
        assert_eq!(PROTON_APP_VERSION, "android-vpn@5.22.38.0");
        let api = ProtonHttpApi::new();
        assert_eq!(api.api_base, PROTON_API_BASE);
    }

    #[test]
    fn b7_b53_proton_fetch_transport_passes_dedicated_interface_and_dns_without_fallback() {
        let default_t = FetchTransport { route: None, cancel: None };
        let opts_default = default_t.request_options();
        assert_eq!(opts_default.interface, None);
        assert!(opts_default.dns.is_empty());
        assert_eq!(opts_default.max_response_bytes, Some(PROTON_MAX_BODY));

        let bound_t = FetchTransport {
            route: Some((
                "opkgtun3".to_owned(),
                vec!["1.1.1.1".to_owned(), "2606:4700:4700::1111".to_owned()],
            )),
            cancel: None,
        };
        let opts_bound = bound_t.request_options();
        assert_eq!(opts_bound.interface, Some("opkgtun3"));
        assert_eq!(
            opts_bound.dns,
            &["1.1.1.1".to_owned(), "2606:4700:4700::1111".to_owned()]
        );
        assert_eq!(opts_bound.max_response_bytes, Some(PROTON_MAX_BODY));
        let opts_logicals = bound_t.request_options_for(LOGICALS_LIMITS);
        assert_eq!(opts_logicals.max_response_bytes, Some(PROTON_LOGICALS_MAX_BODY));
        assert_eq!(opts_logicals.timeout_sec, Some(PROTON_LOGICALS_TIMEOUT_SEC));

        // Ошибка на выделенном интерфейсе (например, интерфейс не поднят / код 10)
        // возвращает отказ сразу, без автоматического отката на прямой путь.
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_in = calls.clone();
        let mut api = make_client(move |_call| {
            calls_in.fetch_add(1, Ordering::SeqCst);
            Err("awgm-fetch network error (code 10)".to_owned())
        });
        let err = api.fetch_guest_session().unwrap_err();
        assert_eq!(err.status, 0);
        assert!(err.message.contains("code 10"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn connect_real_client_uses_core_guest_session_and_v2_logicals() {
        let seed = [0x33u8; 32];
        let derived = derive_proton_keys(&seed).expect("derive");
        let expected_pem = derived.cert_public_pem.clone();
        let key2 = key_b64(2);
        let key3 = key_b64(3);
        let key4 = key_b64(4);
        let fake = Arc::new(FakeHttp::new(move |call| {
            if call.url == SESSIONS_URL {
                assert_eq!(call.method, "POST");
                assert_eq!(call.body, "{}");
                assert_eq!(call.headers.get("content-type").map(String::as_str), Some("application/json"));
                assert_eq!(call.headers.get("x-pm-appversion").map(String::as_str), Some(PROTON_APP_VERSION));
                assert_eq!(call.headers.get("user-agent").map(String::as_str), Some(PROTON_USER_AGENT));
                assert!(!call.headers.contains_key("authorization"));
                assert!(!call.headers.contains_key("x-pm-uid"));
                return json_reply(
                    200,
                    json!({
                        "Code": 1000,
                        "UID": "uid-init",
                        "AccessToken": "at-init",
                        "RefreshToken": "rt-init",
                        "Scopes": ["full"]
                    }),
                );
            }
            if call.url == CREDLESS_URL {
                assert_eq!(call.method, "POST");
                assert_eq!(call.body, "{}");
                assert_eq!(call.headers.get("x-pm-uid").map(String::as_str), Some("uid-init"));
                assert_eq!(call.headers.get("authorization").map(String::as_str), Some("Bearer at-init"));
                assert_eq!(call.headers.get("x-pm-appversion").map(String::as_str), Some(PROTON_APP_VERSION));
                return json_reply(
                    200,
                    json!({"Code": 1000, "UID": "uid-guest", "AccessToken": "at-guest", "RefreshToken": "rt-guest"}),
                );
            }
            if call.url == CERT_URL {
                assert_eq!(call.method, "POST");
                assert_eq!(call.headers.get("x-pm-uid").map(String::as_str), Some("uid-guest"));
                assert_eq!(call.headers.get("authorization").map(String::as_str), Some("Bearer at-guest"));
                assert_eq!(call.headers.get("x-pm-appversion").map(String::as_str), Some(PROTON_APP_VERSION));
                assert_eq!(call.headers.get("user-agent").map(String::as_str), Some(PROTON_USER_AGENT));
                assert_eq!(
                    call.headers.get("accept").map(String::as_str),
                    Some("application/vnd.protonmail.v1+json")
                );
                let body: Value = serde_json::from_str(&call.body).expect("cert body");
                assert_eq!(body["ClientPublicKey"], expected_pem.as_str());
                assert_eq!(body["ClientPublicKeyMode"], "EC");
                assert_eq!(body["Mode"], "session");
                assert_eq!(body["DeviceName"], "awgm-core");
                assert!(body.get("Duration").is_none());
                return json_reply(
                    200,
                    json!({
                        "Code": 1000,
                        "Certificate": CERT_PEM,
                        "ExpirationTime": 4102444800i64,
                        "RefreshTime": 4102358400i64
                    }),
                );
            }
            if call.url == LOGICALS_URL {
                assert_eq!(call.method, "GET");
                assert_eq!(call.body, "");
                assert_eq!(call.headers.get("x-pm-uid").map(String::as_str), Some("uid-guest"));
                assert_eq!(call.headers.get("authorization").map(String::as_str), Some("Bearer at-guest"));
                return json_reply(
                    200,
                    json!({
                        "Code": 1000,
                        "LogicalServers": [
                            {
                                "ID": "log-nl",
                                "Name": "NL-FREE#1",
                                "EntryCountry": "NL",
                                "ExitCountry": "NL",
                                "Domain": "node-nl.protonvpn.net",
                                "City": "Amsterdam",
                                "Tier": 0,
                                "Status": 512,
                                "Load": 50,
                                "Score": 1.0,
                                "Servers": [
                                    {
                                        "EntryIP": "203.0.113.11",
                                        "X25519PublicKey": key4.clone(),
                                        "Status": 1,
                                        "EntryPerProtocol": {
                                            "WireGuardUDP": {"IPv4": "203.0.113.10", "Ports": [443, 51820]}
                                        }
                                    }
                                ]
                            },
                            {
                                "Name": "JP-FREE#2",
                                "EntryCountry": "JP",
                                "ExitCountry": "JP",
                                "Domain": "node-jp.protonvpn.net",
                                "Tier": 0,
                                "Status": 1,
                                "Load": 20,
                                "Servers": [
                                    {"EntryIP": "203.0.113.20", "X25519PublicKey": key2.clone(), "Status": 1}
                                ]
                            },
                            {
                                "Name": "PAID#1",
                                "EntryCountry": "CH",
                                "ExitCountry": "CH",
                                "Tier": 2,
                                "Status": 1,
                                "Load": 1,
                                "Servers": [
                                    {"EntryIP": "203.0.113.40", "X25519PublicKey": key3.clone(), "Status": 1}
                                ]
                            },
                            {
                                "Name": "DE-OFF",
                                "EntryCountry": "DE",
                                "ExitCountry": "DE",
                                "Tier": 0,
                                "Status": 0,
                                "Load": 1,
                                "Servers": [
                                    {"EntryIP": "203.0.113.50", "X25519PublicKey": key3.clone(), "Status": 1}
                                ]
                            }
                        ]
                    }),
                );
            }
            panic!("unexpected request {} {}", call.method, call.url);
        }));
        let mut api = ProtonHttpApi::with_fake(API_BASE, fake.clone());
        let mut data = ModuleData::default();
        let req = ProtonConnectRequest::default();
        let public = ProtonService::connect(&mut data, &mut api, &NoTunnels, &req, seed, 1000)
            .expect("connect");
        assert_eq!(public.public_key, derived.wg_public_key);
        assert!(public.has_session);
        assert_eq!(public.cert_expires_unix, 4_102_444_800);
        assert_eq!(public.cert_refresh_unix, 4_102_358_400);
        assert_eq!(public.servers.len(), 2);
        assert_eq!(public.servers[0].name, "JP-FREE#2");
        assert_eq!(public.servers[0].endpoint, "203.0.113.20:51820");
        assert_eq!(public.servers[1].name, "NL-FREE#1");
        assert_eq!(public.servers[1].country, "NL");
        assert_eq!(public.servers[1].endpoint, "203.0.113.10:51820");
        let account = data.proton.expect("account saved");
        assert_eq!(account.secrets.uid, "uid-guest");
        assert_eq!(account.secrets.access_token, "at-guest");
        assert_eq!(account.secrets.refresh_token, "rt-guest");
        assert_eq!(account.secrets.private_key, derived.wg_private_key);
        let public_json = serde_json::to_string(&public).expect("public json");
        for secret in ["at-guest", "rt-guest", "uid-guest", derived.wg_private_key.as_str()] {
            assert!(!public_json.contains(secret), "secret leak: {public_json}");
        }
        let calls = fake.calls();
        let urls: Vec<String> = calls.iter().map(|call| call.url.clone()).collect();
        assert_eq!(
            urls,
            [
                SESSIONS_URL.to_owned(),
                CREDLESS_URL.to_owned(),
                CERT_URL.to_owned(),
                LOGICALS_URL.to_owned()
            ]
        );
    }

    #[test]
    fn refresh_real_client_renews_token_once_after_401_and_reports_failure_without_changes() {
        let seed = [0x44u8; 32];
        let derived = derive_proton_keys(&seed).expect("derive");
        let server = ProtonServer {
            name: "NL-FREE#1".to_owned(),
            country: "NL".to_owned(),
            city: "Amsterdam".to_owned(),
            load: 20,
            endpoint: "203.0.113.10:51820".to_owned(),
            public_key: key_b64(1),
            ping_ms: 0,
        };
        let account = ProtonAccount {
            source: ProtonSource::Free,
            public_key: derived.wg_public_key.clone(),
            cert_expires_unix: 0,
            cert_refresh_unix: 0,
            servers: vec![server.clone()],
            servers_at_unix: 100,
            secrets: ProtonSecrets {
                seed: B64_STD.encode(seed),
                private_key: derived.wg_private_key.clone(),
                uid: "uid1".to_owned(),
                access_token: "old-at".to_owned(),
                refresh_token: "old-rt".to_owned(),
            },
        };
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_in = attempts.clone();
        let key2 = key_b64(2);
        let fake = Arc::new(FakeHttp::new(move |call| {
            if call.url == SESSIONS_URL || call.url == CREDLESS_URL {
                panic!("refresh must not create a new credentialless session");
            }
            if call.url == CERT_URL {
                assert_eq!(call.method, "POST");
                assert_eq!(call.headers.get("x-pm-uid").map(String::as_str), Some("uid1"));
                assert_eq!(call.headers.get("x-pm-appversion").map(String::as_str), Some(PROTON_APP_VERSION));
                let attempt = attempts_in.fetch_add(1, Ordering::SeqCst);
                if attempt == 0 {
                    assert_eq!(call.headers.get("authorization").map(String::as_str), Some("Bearer old-at"));
                    return json_reply(401, json!({"Code": 401, "Error": "Invalid access token"}));
                }
                assert_eq!(call.headers.get("authorization").map(String::as_str), Some("Bearer new-at"));
                return json_reply(
                    200,
                    json!({
                        "Code": 1000,
                        "Certificate": CERT_PEM,
                        "ExpirationTime": 4102444800i64,
                        "RefreshTime": 4102358400i64
                    }),
                );
            }
            if call.url == REFRESH_URL {
                assert_eq!(call.method, "POST");
                assert_eq!(call.headers.get("x-pm-uid").map(String::as_str), Some("uid1"));
                assert!(!call.headers.contains_key("authorization"));
                assert_eq!(call.headers.get("x-pm-appversion").map(String::as_str), Some(PROTON_APP_VERSION));
                assert_eq!(call.headers.get("user-agent").map(String::as_str), Some(PROTON_USER_AGENT));
                let body: Value = serde_json::from_str(&call.body).expect("refresh body");
                assert_eq!(body["UID"], "uid1");
                assert_eq!(body["RefreshToken"], "old-rt");
                assert_eq!(body["ResponseType"], "token");
                assert_eq!(body["GrantType"], "refresh_token");
                assert_eq!(body["RedirectURI"], "https://protonvpn.com");
                return json_reply(
                    200,
                    json!({"Code": 1000, "UID": "uid1", "AccessToken": "new-at", "RefreshToken": "new-rt"}),
                );
            }
            if call.url == LOGICALS_URL {
                assert_eq!(call.method, "GET");
                assert_eq!(call.headers.get("authorization").map(String::as_str), Some("Bearer new-at"));
                assert_eq!(call.headers.get("x-pm-uid").map(String::as_str), Some("uid1"));
                return json_reply(
                    200,
                    json!({
                        "Code": 1000,
                        "LogicalServers": [{
                            "Name": "JP-FREE#2",
                            "EntryCountry": "JP",
                            "ExitCountry": "JP",
                            "Tier": 0,
                            "Status": 1,
                            "Load": 10,
                            "Servers": [
                                {"EntryIP": "203.0.113.20", "X25519PublicKey": key2.clone(), "Status": 1}
                            ]
                        }]
                    }),
                );
            }
            panic!("unexpected request {} {}", call.method, call.url);
        }));
        let mut api = ProtonHttpApi::with_fake(API_BASE, fake.clone());
        let mut data = ModuleData {
            proton: Some(account.clone()),
            ..ModuleData::default()
        };
        let public = ProtonService::refresh(&mut data, &mut api, 2000).expect("refresh");
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_eq!(public.servers.len(), 1);
        assert_eq!(public.servers[0].name, "JP-FREE#2");
        assert_eq!(public.cert_expires_unix, 4_102_444_800);
        let saved = data.proton.expect("account");
        assert_eq!(saved.secrets.access_token, "new-at");
        assert_eq!(saved.secrets.refresh_token, "new-rt");
        let urls: Vec<String> = fake.calls().into_iter().map(|call| call.url).collect();
        assert_eq!(
            urls,
            [CERT_URL.to_owned(), REFRESH_URL.to_owned(), CERT_URL.to_owned(), LOGICALS_URL.to_owned()]
        );

        // Отказ refresh: ошибка upstream, данные не меняются, новая сессия не запрашивается.
        let fake = Arc::new(FakeHttp::new(|call| {
            if call.url == CERT_URL {
                return json_reply(401, json!({"Code": 401, "Error": "Invalid access token"}));
            }
            if call.url == REFRESH_URL {
                return json_reply(401, json!({"Code": 401, "Error": "Invalid refresh token"}));
            }
            panic!("unexpected request {} {}", call.method, call.url);
        }));
        let mut api = ProtonHttpApi::with_fake(API_BASE, fake.clone());
        let mut data = ModuleData {
            proton: Some(account.clone()),
            ..ModuleData::default()
        };
        let err = ProtonService::refresh(&mut data, &mut api, 2000).expect_err("refresh failure");
        assert_eq!(err.code(), "freevpn.upstream_error");
        assert_eq!(data.proton, Some(account));
        let urls: Vec<String> = fake.calls().into_iter().map(|call| call.url).collect();
        assert_eq!(urls, [CERT_URL.to_owned(), REFRESH_URL.to_owned()]);
    }

    #[test]
    fn client_maps_api_errors_transport_errors_and_tolerates_explicit_nulls() {
        let secrets = ProtonSecrets::default();

        let mut api = make_client(|_| json_reply(200, json!({"Code": 0, "Error": "bad key"})));
        let err = api.register_certificate(&secrets, "PEM").expect_err("api error");
        assert_eq!((err.status, err.code, err.message.as_str()), (200, 0, "bad key"));
        assert!(!err.is_unauthorized());

        let mut api = make_client(|_| json_reply(200, json!({"Code": 401, "Error": "Invalid access token"})));
        let err = api.register_certificate(&secrets, "PEM").expect_err("auth code");
        assert_eq!((err.status, err.code), (200, 401));
        assert!(err.is_unauthorized());

        let mut api = make_client(|_| Ok((401, BTreeMap::new(), "not json".to_owned())));
        let err = api.register_certificate(&secrets, "PEM").expect_err("http 401");
        assert_eq!(err.status, 401);
        assert!(err.is_unauthorized());

        let mut api = make_client(|_| Ok((500, BTreeMap::new(), "oops".to_owned())));
        let err = api.register_certificate(&secrets, "PEM").expect_err("http 500");
        assert_eq!((err.status, err.code), (500, 0));
        assert!(!err.is_unauthorized());
        assert_eq!(err.message, "HTTP 500");

        let mut api = make_client(|_| Err("awgm-fetch: exit 1".to_owned()));
        let err = api.register_certificate(&secrets, "PEM").expect_err("transport");
        assert_eq!(err.status, 0);
        assert_eq!(err.message, "awgm-fetch: exit 1");

        let mut api = make_client(|_| {
            json_reply(
                200,
                json!({
                    "Code": 1001,
                    "Certificate": CERT_PEM,
                    "ExpirationTime": null,
                    "RefreshTime": null
                }),
            )
        });
        let info = api.register_certificate(&secrets, "PEM").expect("code 1001 and null times");
        assert_eq!((info.expiration_unix, info.refresh_unix), (0, 0));
        let mut api = make_client(|_| {
            json_reply(200, json!({"Code": 1000, "ExpirationTime": 1, "RefreshTime": 2}))
        });
        let err = api.register_certificate(&secrets, "PEM").expect_err("missing certificate");
        assert!(err.message.contains("Certificate"));

        let oversized = format!("{{\"Code\":1000,\"x\":\"{}\"}}", "a".repeat(PROTON_MAX_BODY));
        let mut api = make_client(move |_| Ok((200, BTreeMap::new(), oversized.clone())));
        let err = api.register_certificate(&secrets, "PEM").expect_err("oversized");
        assert_eq!(err.status, 200);
        assert!(err.message.contains("больше допустимого"));

        let mut api = make_client(|call| {
            assert_eq!(call.url, SESSIONS_URL);
            json_reply(200, json!({"Code": 1000, "AccessToken": "a"}))
        });
        let err = api.fetch_guest_session().expect_err("missing session uid");
        assert!(err.message.contains("UID"));
        let mut api = make_client(|call| {
            if call.url == SESSIONS_URL {
                assert_eq!(call.method, "POST");
                assert_eq!(call.body, "{}");
                assert!(!call.headers.contains_key("authorization"));
                assert!(!call.headers.contains_key("x-pm-uid"));
                return json_reply(
                    200,
                    json!({"Code": 1000, "UID": "u0", "AccessToken": "a0", "RefreshToken": "r0"}),
                );
            }
            if call.url == CREDLESS_URL {
                assert_eq!(call.method, "POST");
                assert_eq!(call.body, "{}");
                assert_eq!(call.headers.get("x-pm-uid").map(String::as_str), Some("u0"));
                assert_eq!(call.headers.get("authorization").map(String::as_str), Some("Bearer a0"));
                return json_reply(200, json!({"Code": 1000}));
            }
            panic!("unexpected request {} {}", call.method, call.url);
        });
        let session = api.fetch_guest_session().expect("bootstrap fallback");
        assert_eq!((session.uid.as_str(), session.access_token.as_str(), session.refresh_token.as_str()), ("u0", "a0", "r0"));
        let mut api = make_client(|call| {
            if call.url == SESSIONS_URL {
                return json_reply(
                    200,
                    json!({"Code": 1000, "UID": "u0", "AccessToken": "a0", "RefreshToken": "r0"}),
                );
            }
            assert_eq!(call.url, CREDLESS_URL);
            json_reply(200, json!({"Code": 1000, "AccessToken": "a1", "RefreshToken": null}))
        });
        let session = api.fetch_guest_session().expect("partial credentialless");
        assert_eq!((session.uid.as_str(), session.access_token.as_str(), session.refresh_token.as_str()), ("u0", "a1", "r0"));
        let mut api = make_client(|_| json_reply(200, json!({"Code": 1000, "UID": "u"})));
        let err = api.fetch_guest_session().expect_err("missing access token");
        assert!(err.message.contains("AccessToken"));
        let mut api = make_client(|_| Ok((500, BTreeMap::new(), "nope".to_owned())));
        let err = api.fetch_guest_session().expect_err("session http 500");
        assert_eq!(err.status, 500);
        let mut api = make_client(|_| Ok((200, BTreeMap::new(), "not json".to_owned())));
        let err = api.fetch_guest_session().expect_err("session invalid json");
        assert_eq!(err.status, 200);
        assert!(err.message.contains("разбор"));

        let mut api = make_client(|_| json_reply(200, json!({"Code": 1000, "LogicalServers": null})));
        assert!(api.fetch_logicals(&secrets).expect_err("null logicals").message.contains("LogicalServers"));
        let mut api = make_client(|_| json_reply(200, json!({"Code": 1000})));
        assert!(api.fetch_logicals(&secrets).expect_err("missing logicals").message.contains("LogicalServers"));
        let mut api = make_client(|_| json_reply(200, json!({"Code": 1000, "LogicalServers": "bad"})));
        let err = api.fetch_logicals(&secrets).expect_err("bad logicals type");
        assert_eq!(err.status, 200);
        assert!(err.message.contains("разбор"));
        let key = key_b64(7);
        let mut api = make_client(move |_| {
            json_reply(
                200,
                json!({
                    "Code": 1000,
                    "LogicalServers": [{
                        "Name": null,
                        "EntryCountry": " NL ",
                        "ExitCountry": null,
                        "City": null,
                        "Tier": null,
                        "Status": null,
                        "Load": null,
                        "Servers": [
                            {
                                "EntryIP": "203.0.113.19",
                                "X25519PublicKey": key.clone(),
                                "Status": null,
                                "EntryPerProtocol": null
                            },
                            {
                                "EntryIP": "203.0.113.19",
                                "X25519PublicKey": key.clone(),
                                "Status": 512,
                                "EntryPerProtocol": {
                                    "WireGuardUDP": {"IPv4": "203.0.113.9", "Ports": [443, 51820]}
                                }
                            }
                        ]
                    }]
                }),
            )
        });
        let list = api.fetch_logicals(&secrets).expect("explicit nulls and v2 entries");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "");
        assert_eq!(list[0].exit_country, "NL");
        assert_eq!(list[0].city, "");
        assert_eq!(list[0].tier, 0);
        assert_eq!(list[0].status, 1);
        assert_eq!(list[0].load, 100);
        assert_eq!(list[0].servers.len(), 2);
        assert_eq!(list[0].servers[0].status, 0);
        assert_eq!(list[0].servers[0].entry_ip, "203.0.113.19");
        assert_eq!(list[0].servers[1].status, 1);
        assert_eq!(list[0].servers[1].entry_ip, "203.0.113.9");
        let mut api = make_client(|_| {
            json_reply(
                200,
                json!({
                    "Code": 1000,
                    "LogicalServers": [{
                        "Name": "PAID",
                        "ExitCountry": "CH",
                        "Tier": 256,
                        "Status": 0,
                        "Load": 300,
                        "Servers": []
                    }]
                }),
            )
        });
        let list = api.fetch_logicals(&secrets).expect("clamped v2 fields");
        assert_eq!(list[0].tier, 255);
        assert_eq!(list[0].status, 0);
        assert_eq!(list[0].load, 255);

        let mut secrets = ProtonSecrets::default();
        secrets.uid = "u".to_owned();
        secrets.refresh_token = "r".to_owned();
        let mut api = make_client(|_| json_reply(200, json!({"Code": 1000, "AccessToken": ""})));
        let err = api.refresh_access_token(&secrets).expect_err("empty access token");
        assert!(err.message.contains("пустой токен"));

        let fake = Arc::new(FakeHttp::new(|_: &Call| -> Reply {
            panic!("empty refresh token must not call transport")
        }));
        let mut api = ProtonHttpApi::with_fake(API_BASE, fake.clone());
        let no_refresh = ProtonSecrets::default();
        let err = api.refresh_access_token(&no_refresh).expect_err("no refresh token");
        assert!(err.message.contains("нет refresh-токена"));
        assert!(fake.calls().is_empty());
    }

    struct RotatingFakeApi {
        events: Arc<Mutex<Vec<String>>>,
        cert_attempts: usize,
        fail_cert_once: bool,
    }

    impl RotatingFakeApi {
        fn new(fail_cert_once: bool) -> (Self, Arc<Mutex<Vec<String>>>) {
            let events = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    events: events.clone(),
                    cert_attempts: 0,
                    fail_cert_once,
                },
                events,
            )
        }

        fn record(&self, event: &str) {
            self.events.lock().expect("events").push(event.to_owned());
        }
    }

    impl ProtonApiClient for RotatingFakeApi {
        fn fetch_guest_session(&mut self) -> Result<ProtonGuestSession, ProtonApiError> {
            panic!("not used in refresh test")
        }

        fn refresh_access_token(
            &mut self,
            _secrets: &ProtonSecrets,
        ) -> Result<(String, Option<String>), ProtonApiError> {
            self.record("refresh");
            Ok(("new-at".to_owned(), Some("new-rt".to_owned())))
        }

        fn register_certificate(
            &mut self,
            _secrets: &ProtonSecrets,
            _cert_pem: &str,
        ) -> Result<ProtonCertInfo, ProtonApiError> {
            self.record("cert");
            let attempt = self.cert_attempts;
            self.cert_attempts += 1;
            if self.fail_cert_once && attempt == 0 {
                return Err(ProtonApiError {
                    status: 401,
                    code: 401,
                    message: "Invalid access token".to_owned(),
                });
            }
            Ok(ProtonCertInfo {
                expiration_unix: 4_102_444_800,
                refresh_unix: 4_102_358_400,
            })
        }

        fn fetch_logicals(
            &mut self,
            _secrets: &ProtonSecrets,
        ) -> Result<Vec<ProtonLogicalServer>, ProtonApiError> {
            self.record("logicals");
            Ok(Vec::new())
        }
    }

    fn rotating_account(seed: [u8; 32]) -> ProtonAccount {
        let derived = derive_proton_keys(&seed).expect("derive");
        ProtonAccount {
            source: ProtonSource::Free,
            public_key: derived.wg_public_key.clone(),
            cert_expires_unix: 0,
            cert_refresh_unix: 0,
            servers: vec![ProtonServer {
                name: "NL-FREE#1".to_owned(),
                country: "NL".to_owned(),
                city: String::new(),
                load: 10,
                endpoint: "203.0.113.10:51820".to_owned(),
                public_key: key_b64(1),
                ping_ms: 0,
            }],
            servers_at_unix: 100,
            secrets: ProtonSecrets {
                seed: B64_STD.encode(seed),
                private_key: derived.wg_private_key.clone(),
                uid: "uid-rot".to_owned(),
                access_token: "old-at".to_owned(),
                refresh_token: "old-rt".to_owned(),
            },
        }
    }

    #[test]
    fn proton_refresh_persists_rotation_before_retry_and_keeps_it_after_later_failure() {
        let seed = [0x55u8; 32];
        let mut data = ModuleData {
            proton: Some(rotating_account(seed)),
            ..ModuleData::default()
        };
        let (mut api, events) = RotatingFakeApi::new(true);
        let persist_events = events.clone();
        let mut persist = move |updated: &ProtonAccount| -> Result<(), FreeVpnError> {
            persist_events.lock().expect("events").push(format!(
                "persist:{}:{}",
                updated.secrets.access_token, updated.secrets.refresh_token
            ));
            Ok(())
        };
        let err = ProtonService::refresh_with_persist(&mut data, &mut api, 2000, &mut persist)
            .expect_err("empty servers after rotation");
        assert_eq!(err.code(), "freevpn.upstream_error");
        assert_eq!(
            events.lock().expect("events").clone(),
            [
                "cert".to_owned(),
                "refresh".to_owned(),
                "persist:new-at:new-rt".to_owned(),
                "cert".to_owned(),
                "logicals".to_owned(),
            ]
        );
        let saved = data.proton.expect("account");
        assert_eq!(saved.secrets.access_token, "new-at");
        assert_eq!(saved.secrets.refresh_token, "new-rt");

        // Прямой ProtonService::refresh тоже сохраняет ротацию в черновике,
        // даже если следующий шаг (пустой список серверов) завершился ошибкой.
        let mut data = ModuleData {
            proton: Some(rotating_account(seed)),
            ..ModuleData::default()
        };
        let (mut api, _) = RotatingFakeApi::new(true);
        let err = ProtonService::refresh(&mut data, &mut api, 2000).expect_err("empty servers");
        assert_eq!(err.code(), "freevpn.upstream_error");
        let saved = data.proton.expect("account");
        assert_eq!(saved.secrets.access_token, "new-at");
        assert_eq!(saved.secrets.refresh_token, "new-rt");
    }

    #[test]
    fn proton_refresh_storage_failure_aborts_before_retry_and_reports_error() {
        let mut data = ModuleData {
            proton: Some(rotating_account([0x56u8; 32])),
            ..ModuleData::default()
        };
        let (mut api, events) = RotatingFakeApi::new(true);
        let mut persist = |_: &ProtonAccount| -> Result<(), FreeVpnError> {
            events.lock().expect("events").push("persist-fail".to_owned());
            Err(FreeVpnError::Storage("disk full".to_owned()))
        };
        let err = ProtonService::refresh_with_persist(&mut data, &mut api, 2000, &mut persist)
            .expect_err("storage failure");
        assert_eq!(err.code(), "freevpn.storage_error");
        assert_eq!(err.http_status(), 500);
        assert_eq!(
            events.lock().expect("events").clone(),
            ["cert".to_owned(), "refresh".to_owned(), "persist-fail".to_owned()]
        );
        assert_eq!(api.cert_attempts, 1);
        let saved = data.proton.expect("account");
        assert_eq!(saved.secrets.access_token, "old-at");
        assert_eq!(saved.secrets.refresh_token, "old-rt");
    }

    #[test]
    fn proton_rotation_and_commit_do_not_overwrite_newer_state() {
        let seed = [0x57u8; 32];
        let account = rotating_account(seed);
        let mut data = ModuleData {
            proton: Some(account.clone()),
            ..ModuleData::default()
        };
        crate::proton::apply_proton_credential_rotation(
            &mut data,
            "uid-rot",
            &account.public_key,
            "old-at",
            "old-rt",
            "new-at",
            "new-rt",
        )
        .expect("first rotation");
        let saved = data.proton.as_ref().expect("account");
        assert_eq!(saved.secrets.access_token, "new-at");
        assert_eq!(saved.secrets.refresh_token, "new-rt");

        let stale = crate::proton::apply_proton_credential_rotation(
            &mut data,
            "uid-rot",
            &account.public_key,
            "old-at",
            "old-rt",
            "stale-at",
            "stale-rt",
        )
        .expect_err("stale rotation");
        assert_eq!(stale.code(), "freevpn.conflict");
        let saved = data.proton.as_ref().expect("account");
        assert_eq!(saved.secrets.access_token, "new-at");
        assert_eq!(saved.secrets.refresh_token, "new-rt");

        let stale_commit =
            crate::proton::commit_refreshed_proton_account(&mut data, account.clone())
                .expect_err("stale commit");
        assert_eq!(stale_commit.code(), "freevpn.conflict");
        let saved = data.proton.as_ref().expect("account");
        assert_eq!(saved.secrets.access_token, "new-at");
        assert_eq!(saved.secrets.refresh_token, "new-rt");

        let mut updated = data.proton.as_ref().expect("account").clone();
        updated.cert_expires_unix = 123;
        updated.servers_at_unix = 300;
        let public = crate::proton::commit_refreshed_proton_account(&mut data, updated)
            .expect("matching commit");
        assert_eq!(public.cert_expires_unix, 123);
        let saved = data.proton.expect("account");
        assert_eq!(saved.cert_expires_unix, 123);
        assert_eq!(saved.servers_at_unix, 300);

        let mut empty = ModuleData::default();
        let missing = crate::proton::commit_refreshed_proton_account(&mut empty, account)
            .expect_err("deleted account");
        assert_eq!(missing.code(), "freevpn.conflict");
        assert!(empty.proton.is_none());
    }

    #[test]
    fn regression_fetch_free_servers_streams_over_4mib_logicals_with_16mib_limit_and_60s_timeout() {
        let key_nl = key_b64(11);
        let key_jp = key_b64(12);
        let key_us = key_b64(13);
        let key_paid = key_b64(99);
        // Генерируем ответ > 4.5 МиБ с тысячами платных/офлайн серверов и неизвестными полями.
        let mut big = String::with_capacity(5 * 1024 * 1024);
        big.push_str(r#"{"Code":1000,"ExtraMetadata":{"nested":[1,2,3]},"LogicalServers":["#);
        let padding = "x".repeat(1200);
        for i in 0..3400 {
            if i > 0 {
                big.push(',');
            }
            big.push_str(&format!(
                r#"{{"ID":"paid-{i}","Name":"CH#{i}","EntryCountry":"CH","ExitCountry":"CH","City":"Zurich","Tier":2,"Status":1,"Load":15,"Blob":"{padding}","Servers":[{{"EntryIP":"198.51.100.1","X25519PublicKey":"{key_paid}","Status":1}}]}}"#,
            ));
        }
        big.push_str(&format!(
            r#",
            {{"Name":"NL-FREE#1","EntryCountry":"NL","ExitCountry":"NL","City":"Amsterdam","Tier":0,"Status":1,"Load":25,"Servers":[{{"EntryIP":"203.0.113.10","X25519PublicKey":"{key_nl}","Status":1}}]}},
            {{"Name":"JP-FREE#2","EntryCountry":"JP","ExitCountry":"JP","City":"Tokyo","Tier":0,"Status":1,"Load":10,"Servers":[{{"EntryIP":"203.0.113.20","X25519PublicKey":"{key_jp}","Status":1,"EntryPerProtocol":{{"WireGuardUDP":{{"IPv4":"203.0.113.21","Ports":[51820]}}}}}}]}},
            {{"Name":"US-OFFLINE","EntryCountry":"US","ExitCountry":"US","City":"NY","Tier":0,"Status":0,"Load":5,"Servers":[{{"EntryIP":"203.0.113.30","X25519PublicKey":"{key_us}","Status":1}}]}}
            ]}}"#,
        ));
        assert!(big.len() > 4 * 1024 * 1024, "тестовый JSON должен быть > 4 МиБ, сейчас {}", big.len());

        let big_body = Arc::new(big);
        let body_in = big_body.clone();
        let fake = Arc::new(FakeHttp::new(move |call| {
            assert_eq!(call.url, LOGICALS_URL);
            assert_eq!(call.limits, LOGICALS_LIMITS);
            assert_eq!(call.limits.max_body, 16 << 20);
            assert_eq!(call.limits.timeout_sec, Some(60));
            Ok((200, BTreeMap::new(), (*body_in).clone()))
        }));
        let mut api = ProtonHttpApi::with_fake(API_BASE, fake.clone());
        let mut secrets = ProtonSecrets::default();
        secrets.uid = "uid-big".to_owned();
        secrets.access_token = "at-big".to_owned();

        let servers = api
            .fetch_free_servers(&secrets)
            .expect("потоковый разбор > 4 МиБ должен успешно извлечь только free-серверы");
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0].name, "JP-FREE#2");
        assert_eq!(servers[0].endpoint, "203.0.113.21:51820");
        assert_eq!(servers[1].name, "NL-FREE#1");
        assert_eq!(servers[1].endpoint, "203.0.113.10:51820");
        assert_eq!(fake.calls().len(), 1);
    }

    #[test]
    fn regression_proton_json_parse_error_redacts_payload_values() {
        let secret = "PROTON_JSON_SECRET_TOKEN_XYZ";
        let mut api = make_client(move |_| {
            Ok((
                200,
                BTreeMap::new(),
                format!(r#"{{"Code":1000,"LogicalServers":"{secret}"}}"#),
            ))
        });
        let err = api
            .fetch_free_servers(&ProtonSecrets::default())
            .expect_err("неверный тип LogicalServers");
        assert!(!err.message.contains(secret), "утечка значения в ошибке: {}", err.message);
        assert!(err.message.contains("строка"), "{}", err.message);

        let mut api2 = make_client(move |_| {
            Ok((
                200,
                BTreeMap::new(),
                format!(r#"{{"Code":"{secret}"}}"#),
            ))
        });
        let err2 = api2
            .register_certificate(&ProtonSecrets::default(), "PEM")
            .expect_err("неверный тип Code");
        assert!(!err2.message.contains(secret), "утечка значения в ошибке: {}", err2.message);
    }

    #[test]
    fn regression_repeated_proton_connect_uses_fresh_key_and_blocks_collision_without_burning_session() {
        let old_seed = [0x61u8; 32];
        let old_account = rotating_account(old_seed);
        let old_pub = old_account.public_key.clone();

        // 1. Повторный connect с тем же seed на активной Free-сессии -> 409 conflict, 0 HTTP-запросов (сессия не сжигается).
        let fake_zero = Arc::new(FakeHttp::new(|call| {
            panic!("нельзя сжигать гостевую сессию при конфликте ключа: {}", call.url);
        }));
        let mut api_zero = ProtonHttpApi::with_fake(API_BASE, fake_zero);
        let mut data = ModuleData {
            proton: Some(old_account.clone()),
            ..ModuleData::default()
        };
        let err = ProtonService::connect(
            &mut data,
            &mut api_zero,
            &NoTunnels,
            &ProtonConnectRequest::default(),
            old_seed,
            3000,
        )
        .expect_err("тот же ключ должен отклоняться до fetch_guest_session");
        assert_eq!(err.code(), "freevpn.conflict");

        // 2. Если старый ключ занят живым туннелем -> 409 key_in_use ДО fetch_guest_session (0 HTTP-запросов).
        struct BusyTunnelDir {
            pub_key: String,
        }
        impl TunnelDirectory for BusyTunnelDir {
            fn list_tunnels(&self) -> Result<Vec<TunnelRef>, FreeVpnError> {
                Ok(vec![TunnelRef {
                    mode: TargetMode::Kernel,
                    id: "t-proton-busy".to_owned(),
                    name: "Proton".to_owned(),
                    iface: "awg9".to_owned(),
                    endpoint: "203.0.113.10:51820".to_owned(),
                    address_v4: "10.2.0.2".to_owned(),
                    local_public_key: self.pub_key.clone(),
                    peer_public_key: key_b64(1),
                    is_warp: false,
                    is_proton: true,
                    running: true,
                    protected: false,
                    protect_reason: String::new(),
                }])
            }
            fn list_keys(&self) -> Result<Vec<TunnelKeyRef>, FreeVpnError> {
                Ok(vec![TunnelKeyRef {
                    mode: TargetMode::Kernel,
                    id: "t-proton-busy".to_owned(),
                    name: "Proton".to_owned(),
                    local_public_key: self.pub_key.clone(),
                    protected: false,
                }])
            }
            fn get_tunnel(&self, _: TargetMode, _: &str) -> Result<TunnelRef, FreeVpnError> {
                Err(FreeVpnError::InvalidInput("нет".to_owned()))
            }
            fn used_ipv4(&self) -> Result<Vec<String>, FreeVpnError> {
                Ok(Vec::new())
            }
            fn obfuscation_sources(&self) -> Result<Vec<ObfuscationSource>, FreeVpnError> {
                Ok(Vec::new())
            }
            fn create_tunnel(&mut self, _: TargetMode, _: &str, _: &str) -> Result<TunnelRef, FreeVpnError> {
                Err(FreeVpnError::Conflict("нет".to_owned()))
            }
            fn swap_endpoint(&mut self, _: TargetMode, _: &str, _: &str, _: &SwapOptions) -> Result<(), FreeVpnError> {
                Err(FreeVpnError::Conflict("нет".to_owned()))
            }
            fn rename_tunnel(&mut self, _: TargetMode, _: &str, _: &str) -> Result<(), FreeVpnError> {
                Err(FreeVpnError::Conflict("нет".to_owned()))
            }
        }
        let busy_dir = BusyTunnelDir { pub_key: old_pub.clone() };
        let err_busy = ProtonService::connect(
            &mut data,
            &mut api_zero,
            &busy_dir,
            &ProtonConnectRequest::default(),
            [0x62u8; 32],
            3000,
        )
        .expect_err("занятый ключ должен отклоняться до fetch_guest_session");
        assert_eq!(err_busy.code(), "freevpn.key_in_use");

        // 3. Повторный connect с НОВЫМ seed (туннеля нет) всегда регистрирует НОВЫЙ ключ под новым UID (без Code 2500).
        let new_seed = [0x63u8; 32];
        let new_derived = derive_proton_keys(&new_seed).expect("derive");
        assert_ne!(new_derived.wg_public_key, old_pub);
        let expected_pem = new_derived.cert_public_pem.clone();
        let key_srv = key_b64(42);
        let fake_new = Arc::new(FakeHttp::new(move |call| {
            if call.url == SESSIONS_URL {
                return json_reply(200, json!({"Code": 1000, "UID": "uid-n0", "AccessToken": "at-n0", "RefreshToken": "rt-n0"}));
            }
            if call.url == CREDLESS_URL {
                return json_reply(200, json!({"Code": 1000, "UID": "uid-new", "AccessToken": "at-new", "RefreshToken": "rt-new"}));
            }
            if call.url == CERT_URL {
                let body: Value = serde_json::from_str(&call.body).unwrap();
                assert_eq!(body["ClientPublicKey"], expected_pem.as_str(), "должен регистрироваться НОВЫЙ ключ");
                return json_reply(200, json!({"Code": 1000, "Certificate": CERT_PEM, "ExpirationTime": 4102444800i64, "RefreshTime": 4102358400i64}));
            }
            if call.url == LOGICALS_URL {
                return json_reply(200, json!({"Code": 1000, "LogicalServers": [{
                    "Name": "NL-FREE#9", "EntryCountry": "NL", "ExitCountry": "NL",
                    "Tier": 0, "Status": 1, "Load": 5,
                    "Servers": [{"EntryIP": "203.0.113.99", "X25519PublicKey": key_srv.clone(), "Status": 1}]
                }]}));
            }
            panic!("unexpected {}", call.url);
        }));
        let mut api_new = ProtonHttpApi::with_fake(API_BASE, fake_new);
        let public = ProtonService::connect(
            &mut data,
            &mut api_new,
            &NoTunnels,
            &ProtonConnectRequest::default(),
            new_seed,
            3001,
        )
        .expect("перевыпуск с новым seed");
        assert_eq!(public.public_key, new_derived.wg_public_key);
        assert_ne!(public.public_key, old_pub);
        assert_eq!(data.proton.as_ref().unwrap().secrets.uid, "uid-new");
    }
}
