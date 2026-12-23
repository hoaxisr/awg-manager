//! Изолированный провайдер ProtonVPN (B53–B60, B66).
//!
//! Не зависит от провайдера WARP.
//! Криптография (Ed25519 + X25519 + SHA-512 по RFC 8032) использует стандартные
//! крейты workspace (`ed25519-dalek`, `x25519-dalek`, `sha2`, `base64`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519StaticSecret};
use zeroize::Zeroize;

use crate::error::FreeVpnError;
use crate::store::{ModuleData, PendingOpKind, PendingTunnelOp};
use crate::warp::{
    ApplyResult, AwgParams, ConfOptions, DEFAULT_MTU, ExecutedTunnelSwap, Filters, Profile,
    ProfileMode, Protocol, ProviderKind, SwapExecError, SwapOptions, TargetMode, TunnelDirectory,
    TunnelRef, WarpAccount, WarpService, build_conf_with_options, canonical_base64, cps_to_raw,
    endpoint_ipv4, ensure_signature, is_disallowed_relay_ip, key_owners_in_list,
    normalize_awg_params, normalize_content_padding, public_key_of, trim_conf_value,
    valid_endpoint, validate_override_awg,
};

#[path = "proton_http.rs"]
mod http;

pub use http::{PROTON_API_BASE, PROTON_APP_VERSION, PROTON_USER_AGENT, ProtonHttpApi};

/// Клиентский адрес, который сервер Proton ждёт от любого пира.
pub const PROTON_TUNNEL_IPV4: &str = "10.2.0.2";

/// Порт WireGuard серверов ProtonVPN.
pub const PROTON_PORT: u16 = 51820;

/// Максимум бесплатных серверов Proton в списке.
pub const PROTON_MAX_SERVERS: usize = 200;

/// Максимум импортируемых `.conf` за один запрос.
pub const PROTON_MAX_CONFS: usize = 64;

/// Префикс DER SubjectPublicKeyInfo для Ed25519 (RFC 8410, 12 байт).
const ED25519_SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

/// Источник аккаунта ProtonVPN.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProtonSource {
    #[default]
    Free,
    Custom,
}

/// Сервер ProtonVPN в списке (публичные данные, без секретов).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProtonServer {
    pub name: String,
    pub country: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub city: String,
    #[serde(default)]
    pub load: u32,
    pub endpoint: String,
    pub public_key: String,
    #[serde(default)]
    pub ping_ms: u32,
}

/// Секреты аккаунта ProtonVPN (никогда не выходят в публичные ответы и события, B66).
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProtonSecrets {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub seed: String,
    pub private_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub uid: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub access_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub refresh_token: String,
}

impl fmt::Debug for ProtonSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProtonSecrets")
            .field("seed", &"<redacted>")
            .field("private_key", &"<redacted>")
            .field("uid", &"<redacted>")
            .field("access_token", &"<redacted>")
            .field("refresh_token", &"<redacted>")
            .finish()
    }
}

impl Drop for ProtonSecrets {
    fn drop(&mut self) {
        self.seed.zeroize();
        self.private_key.zeroize();
        self.uid.zeroize();
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}

/// Внутренняя запись аккаунта ProtonVPN в `AWGM_DATA_FILE`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProtonAccount {
    pub source: ProtonSource,
    pub public_key: String,
    #[serde(default)]
    pub cert_expires_unix: i64,
    #[serde(default)]
    pub cert_refresh_unix: i64,
    #[serde(default)]
    pub servers: Vec<ProtonServer>,
    #[serde(default)]
    pub servers_at_unix: i64,
    pub secrets: ProtonSecrets,
}

impl fmt::Debug for ProtonAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProtonAccount")
            .field("source", &self.source)
            .field("public_key", &self.public_key)
            .field("cert_expires_unix", &self.cert_expires_unix)
            .field("servers_len", &self.servers.len())
            .field("secrets", &"<redacted>")
            .finish()
    }
}

impl ProtonAccount {
    /// Публичная сводка аккаунта Proton без секретных полей (компилятор гарантирует B66).
    pub fn to_public(&self) -> PublicProtonAccount {
        PublicProtonAccount {
            source: self.source,
            public_key: self.public_key.clone(),
            cert_expires_unix: self.cert_expires_unix,
            cert_refresh_unix: self.cert_refresh_unix,
            servers: self.servers.clone(),
            servers_at_unix: self.servers_at_unix,
            has_session: !self.secrets.uid.is_empty() && !self.secrets.access_token.is_empty(),
        }
    }

    /// Ищет сервер по точному `endpoint`.
    pub fn find_server(&self, endpoint: &str) -> Option<&ProtonServer> {
        let ep = endpoint.trim();
        self.servers.iter().find(|s| s.endpoint == ep)
    }

    /// Собирает временную структуру для генерации `.conf` туннеля под выбранный сервер.
    pub fn to_tunnel_conf_account(&self, srv: &ProtonServer) -> WarpAccount {
        WarpAccount {
            id: "proton".to_owned(),
            token: String::new(),
            private_key: self.secrets.private_key.clone(),
            public_key: self.public_key.clone(),
            peer_public_key: srv.public_key.clone(),
            address_v4: PROTON_TUNNEL_IPV4.to_owned(),
            address_v6: String::new(),
            client_id: String::new(),
            account_type: String::new(),
            warp_plus: false,
            license_unverified: false,
            has_token: false,
            imported: self.source == ProtonSource::Custom,
            license: String::new(),
            created_at_unix: 0,
            token_origin: crate::warp::TokenOrigin::Unknown,
            api_route: None,
        }
    }
}

/// Публичная карточка ProtonVPN для API и событий: секреты отсутствуют в типе (B53, B66).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PublicProtonAccount {
    pub source: ProtonSource,
    pub public_key: String,
    pub cert_expires_unix: i64,
    pub cert_refresh_unix: i64,
    pub servers: Vec<ProtonServer>,
    pub servers_at_unix: i64,
    pub has_session: bool,
}

/// Ключи, выведенные из одного 32-байтового Ed25519 seed (B53).
#[derive(Clone, PartialEq, Eq)]
pub struct ProtonDerivedKeys {
    pub wg_private_key: String,
    pub wg_public_key: String,
    pub cert_public_pem: String,
}

impl fmt::Debug for ProtonDerivedKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProtonDerivedKeys")
            .field("wg_private_key", &"<redacted>")
            .field("wg_public_key", &self.wg_public_key)
            .field("cert_public_pem", &self.cert_public_pem)
            .finish()
    }
}

impl Drop for ProtonDerivedKeys {
    fn drop(&mut self) {
        self.wg_private_key.zeroize();
    }
}

/// Новый 32-байтовый seed ProtonVPN из `/dev/urandom` (B53).
pub fn generate_proton_seed() -> Result<[u8; 32], FreeVpnError> {
    use std::io::Read;
    let mut seed = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut seed))
        .map_err(|e| FreeVpnError::Storage(format!("чтение /dev/urandom: {e}")))?;
    Ok(seed)
}

/// Выводит из 32-байтового `seed` пару WireGuard X25519 (SHA-512 + clamping по RFC 8032)
/// и PEM открытого ключа Ed25519 для `/vpn/v1/certificate` (B53).
pub fn derive_proton_keys(seed: &[u8]) -> Result<ProtonDerivedKeys, FreeVpnError> {
    let seed_arr: [u8; 32] = seed
        .try_into()
        .map_err(|_| FreeVpnError::InvalidInput("Proton: неверная длина seed".to_owned()))?;

    // 1. Ed25519 SPKI DER -> PEM (12-байтный заголовок RFC 8410 + 32 байта ключа).
    let signing = SigningKey::from_bytes(&seed_arr);
    let verifying = signing.verifying_key();
    let mut der = Vec::with_capacity(44);
    der.extend_from_slice(&ED25519_SPKI_PREFIX);
    der.extend_from_slice(verifying.as_bytes());
    let b64_der = B64_STD.encode(&der);
    let cert_public_pem = format!("-----BEGIN PUBLIC KEY-----\n{b64_der}\n-----END PUBLIC KEY-----\n");

    // 2. X25519 по RFC 8032: SHA-512(seed)[..32] с клампингом.
    let digest = Sha512::digest(seed_arr);
    let mut k = [0u8; 32];
    k.copy_from_slice(&digest[..32]);
    k[0] &= 248;
    k[31] = (k[31] & 127) | 64;
    let secret = X25519StaticSecret::from(k);
    let public = X25519PublicKey::from(&secret);
    let wg_private_key = B64_STD.encode(secret.to_bytes());
    let wg_public_key = B64_STD.encode(public.to_bytes());
    k.zeroize();

    Ok(ProtonDerivedKeys {
        wg_private_key,
        wg_public_key,
        cert_public_pem,
    })
}

/// Элемент `/vpn/v1/logicals` API ProtonVPN.
#[derive(Debug, Clone, Deserialize)]
pub struct ProtonLogicalEntry {
    #[serde(rename = "EntryIP", default)]
    pub entry_ip: String,
    #[serde(rename = "X25519PublicKey", default)]
    pub x25519_public_key: String,
    #[serde(rename = "Status", default)]
    pub status: i32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProtonLogicalServer {
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "ExitCountry", default)]
    pub exit_country: String,
    #[serde(rename = "City", default)]
    pub city: String,
    #[serde(rename = "Tier", default)]
    pub tier: i32,
    #[serde(rename = "Status", default)]
    pub status: i32,
    #[serde(rename = "Load", default)]
    pub load: u32,
    #[serde(rename = "Servers", default)]
    pub servers: Vec<ProtonLogicalEntry>,
}

/// Фильтрует и сортирует бесплатные рабочие серверы Proton из `/vpn/v1/logicals` (B53).
///
/// Берётся `Tier == 0`, `Status == 1`, один публичный IPv4 на логический сервер
/// с валидным 32-байтным X25519 ключом, сортируется по пингу/нагрузке, не более 200.
pub fn filter_free_servers(logicals: &[ProtonLogicalServer]) -> Vec<ProtonServer> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for l in logicals {
        if l.tier != 0 || l.status != 1 {
            continue;
        }
        for s in &l.servers {
            if s.status != 1 {
                continue;
            }
            let Ok(ip) = s.entry_ip.trim().parse::<Ipv4Addr>() else {
                continue;
            };
            if is_disallowed_relay_ip(IpAddr::V4(ip)) {
                continue;
            }
            let Some(key) = canonical_base64(&s.x25519_public_key, 32) else {
                continue;
            };
            let ep = format!("{ip}:{PROTON_PORT}");
            if !seen.insert(ep.clone()) {
                break;
            }
            out.push(ProtonServer {
                name: l.name.trim().to_owned(),
                country: l.exit_country.trim().to_ascii_uppercase(),
                city: l.city.trim().to_owned(),
                load: l.load,
                endpoint: ep,
                public_key: key,
                ping_ms: 0,
            });
            break;
        }
    }
    sort_proton_servers(&mut out);
    if out.len() > PROTON_MAX_SERVERS {
        out.truncate(PROTON_MAX_SERVERS);
    }
    out
}

/// Сортирует серверы Proton: сначала измеренные по возрастанию `ping_ms`, затем по `load` (B53, B58).
pub fn sort_proton_servers(list: &mut [ProtonServer]) {
    list.sort_by(|a, b| {
        let a_measured = a.ping_ms > 0;
        let b_measured = b.ping_ms > 0;
        b_measured
            .cmp(&a_measured)
            .then_with(|| a.ping_ms.cmp(&b.ping_ms))
            .then_with(|| a.load.cmp(&b.load))
    });
}

/// Переносит ранее измеренный `ping_ms` на обновлённый список серверов и сортирует его (B56).
pub fn keep_ping(mut fresh: Vec<ProtonServer>, old: &[ProtonServer]) -> Vec<ProtonServer> {
    let pings: BTreeMap<&str, u32> = old
        .iter()
        .map(|s| (s.endpoint.as_str(), s.ping_ms))
        .collect();
    for srv in &mut fresh {
        srv.ping_ms = pings.get(srv.endpoint.as_str()).copied().unwrap_or(0);
    }
    sort_proton_servers(&mut fresh);
    fresh
}

/// Выбирает кандидатов для автопереключения ProtonVPN (исключая текущий эндпоинт и учитывая страны, B49).
pub fn select_proton_candidates(
    servers: &[ProtonServer],
    filters: &Filters,
    current_endpoint: &str,
) -> Vec<ProtonServer> {
    servers
        .iter()
        .filter(|srv| {
            if srv.endpoint == current_endpoint {
                return false;
            }
            if !filters.allowed_countries.is_empty()
                && !filters
                    .allowed_countries
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(&srv.country))
            {
                return false;
            }
            true
        })
        .cloned()
        .collect()
}

/// Разбирает `.conf` ProtonVPN: `PrivateKey`, `[Peer]` `# Name`, `PublicKey`, `Endpoint` (B55).
pub fn parse_proton_conf(raw: &str) -> Result<(String, ProtonServer), FreeVpnError> {
    let mut section = String::new();
    let mut priv_raw = String::new();
    let mut srv = ProtonServer {
        name: String::new(),
        country: String::new(),
        city: String::new(),
        load: 0,
        endpoint: String::new(),
        public_key: String::new(),
        ping_ms: 0,
    };

    for line in raw.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        if line.starts_with('#') {
            if section == "peer" && srv.name.is_empty() {
                srv.name = line.trim_start_matches('#').trim().to_owned();
            }
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = trim_conf_value(v);
        match (section.as_str(), key.as_str()) {
            ("interface", "privatekey") => priv_raw = val,
            ("peer", "publickey") => srv.public_key = val,
            ("peer", "endpoint") => srv.endpoint = val,
            _ => {}
        }
    }

    let priv_key = canonical_base64(&priv_raw, 32)
        .ok_or_else(|| FreeVpnError::InvalidInput("в конфиге нет PrivateKey".to_owned()))?;
    srv.public_key = canonical_base64(&srv.public_key, 32)
        .ok_or_else(|| FreeVpnError::InvalidInput("в конфиге нет PublicKey сервера".to_owned()))?;
    if endpoint_ipv4(&srv.endpoint).is_none() {
        return Err(FreeVpnError::InvalidInput(
            "Endpoint сервера должен быть IPv4-адресом с портом".to_owned(),
        ));
    }
    valid_endpoint(&srv.endpoint)?;
    if srv.name.is_empty() {
        srv.name = srv.endpoint.clone();
    }
    if let Some(first) = srv
        .name
        .split(['-', '#', ' '])
        .find(|s| !s.is_empty())
        && first.len() == 2
        && first.bytes().all(|b| b.is_ascii_alphabetic())
    {
        srv.country = first.to_ascii_uppercase();
    }
    Ok((priv_key, srv))
}

/// Запрос `POST /api/m/freevpn/proton/connect` (B53, B54, `MODULES.md` §9).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProtonConnectRequest {
    #[serde(default, alias = "interface")]
    pub ifname: String,
    #[serde(default)]
    pub dns: Vec<String>,
}

/// Запрос `POST /api/m/freevpn/proton/import` (B55).
///
/// Содержит сырые `.conf` с `PrivateKey`, поэтому скрывается в `Debug` и затирается в `Drop`.
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProtonImportRequest {
    pub confs: Vec<String>,
}

impl fmt::Debug for ProtonImportRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProtonImportRequest")
            .field("confs_len", &self.confs.len())
            .finish()
    }
}

impl Drop for ProtonImportRequest {
    fn drop(&mut self) {
        for c in &mut self.confs {
            c.zeroize();
        }
    }
}

/// Запрос создания/смены сервера туннеля ProtonVPN (B60).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProtonApplyRequest {
    pub action: String,
    pub mode: TargetMode,
    #[serde(default)]
    pub target_id: String,
    #[serde(default)]
    pub name: String,
    pub endpoint: String,
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub awg: Option<AwgParams>,
    #[serde(default)]
    pub enable_autopilot: bool,
    #[serde(default)]
    pub filters: Option<Filters>,
}

/// Ошибка изолированного клиента Proton API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtonApiError {
    pub status: u16,
    pub code: i32,
    pub message: String,
}

impl ProtonApiError {
    pub fn is_unauthorized(&self) -> bool {
        self.status == 401 || self.code == 401 || self.code == 10013
    }

    pub fn to_domain_error(&self) -> FreeVpnError {
        FreeVpnError::Upstream(format!(
            "API Proton: HTTP {}, код {}: {}",
            self.status,
            self.code,
            sanitize_api_message(&self.message)
        ))
    }
}

/// Очищает текст ошибки API Proton перед возвратом в HTTP-ответ: без управляющих и
/// невидимых символов, с одиночными пробелами и ограничением длины.
fn sanitize_api_message(raw: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(
                c,
                '\u{AD}' | '\u{61C}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
            )
    };
    let cleaned: String = raw
        .chars()
        .map(|c| if hidden(c) { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let bounded: String = collapsed.chars().take(240).collect();
    if bounded.is_empty() {
        "ошибка API без описания".to_owned()
    } else {
        bounded
    }
}

/// Гостевая сессия ProtonVPN.
#[derive(Clone, PartialEq, Eq)]
pub struct ProtonGuestSession {
    pub uid: String,
    pub access_token: String,
    pub refresh_token: String,
}

impl fmt::Debug for ProtonGuestSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProtonGuestSession")
            .field("uid", &"<redacted>")
            .field("access_token", &"<redacted>")
            .field("refresh_token", &"<redacted>")
            .finish()
    }
}

/// Итог регистрации сертификата ключа Proton.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtonCertInfo {
    pub expiration_unix: i64,
    pub refresh_unix: i64,
}

/// Клиент API ProtonVPN. Тесты подменяют его фейком; рабочая реализация —
/// `ProtonHttpApi` поверх `awgm-fetch` (`crate::transport::request`).
pub trait ProtonApiClient {
    fn fetch_guest_session(&mut self) -> Result<ProtonGuestSession, ProtonApiError>;
    fn refresh_access_token(&mut self, secrets: &ProtonSecrets) -> Result<(String, Option<String>), ProtonApiError>;
    fn register_certificate(
        &mut self,
        secrets: &ProtonSecrets,
        cert_pem: &str,
    ) -> Result<ProtonCertInfo, ProtonApiError>;
    fn fetch_logicals(&mut self, secrets: &ProtonSecrets) -> Result<Vec<ProtonLogicalServer>, ProtonApiError>;
    /// Потоковая загрузка и фильтрация бесплатных серверов Proton без удержания полного списка в RAM.
    fn fetch_free_servers(&mut self, secrets: &ProtonSecrets) -> Result<Vec<ProtonServer>, ProtonApiError> {
        let logicals = self.fetch_logicals(secrets)?;
        Ok(filter_free_servers(&logicals))
    }
}

/// Подготовленная двухфазная смена сервера ProtonVPN (B41, B42, B60).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedProtonSwap {
    pending: PendingTunnelOp,
    swap_opts: SwapOptions,
    current_name: String,
}

impl PreparedProtonSwap {
    pub fn pending_op(&self) -> &PendingTunnelOp {
        &self.pending
    }

    /// Чистая мутация: атомарно фиксирует намерение `pending` в `ModuleData` до вызова
    /// `swap_endpoint`; при уже существующей операции для того же туннеля возвращает `409 Conflict`.
    pub fn record_pending(&self, data: &mut ModuleData) -> Result<(), FreeVpnError> {
        data.try_insert_pending_op(self.pending.clone())
    }

    /// Чистая мутация: снимает только собственную запись `pending` при однозначном отказе `SwapExecError::Definite`.
    pub fn abort_pending(&self, data: &mut ModuleData) -> bool {
        data.clear_matching_pending_op(&self.pending)
    }

    /// Выполняет обновление туннеля ProtonVPN вне мутатора хранилища с повторной проверкой владения.
    pub fn execute(
        &self,
        data: &ModuleData,
        tunnels: &mut dyn TunnelDirectory,
    ) -> Result<ExecutedTunnelSwap, SwapExecError> {
        let mode = self.pending.target_mode;
        let id = &self.pending.target_id;

        let cur = tunnels.get_tunnel(mode, id).map_err(SwapExecError::Definite)?;
        check_owned_proton_target_exact(&cur, mode, id, &data.owned)
            .map_err(SwapExecError::Definite)?;
        if cur.endpoint != self.pending.old_endpoint {
            return Err(SwapExecError::Definite(FreeVpnError::Conflict(
                "endpoint туннеля ProtonVPN изменился во время подготовки обновления".to_owned(),
            )));
        }

        if let Err(err) =
            tunnels.swap_endpoint(mode, id, &self.pending.target_endpoint, &self.swap_opts)
        {
            if matches!(err, FreeVpnError::TunnelsUnavailable(_)) {
                return Err(SwapExecError::Ambiguous {
                    pending: Box::new(self.pending.clone()),
                    error: err,
                });
            }
            return Err(SwapExecError::Definite(err));
        }

        let mut applied_pending = self.pending.clone();
        applied_pending.tunnel_applied = true;

        Ok(ExecutedTunnelSwap {
            result: ApplyResult {
                tunnel_id: cur.id,
                name: self.current_name.clone(),
                endpoint: self.pending.target_endpoint.clone(),
                profile_id: String::new(),
                account_reused: false,
                warnings: Vec::new(),
            },
            pending: applied_pending,
            renamed: None,
        })
    }
}

/// Результат выполненного `create_tunnel` для ProtonVPN с идемпотентной фиксацией в `ModuleData` (B60).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutedProtonCreate {
    result: ApplyResult,
    pending: PendingTunnelOp,
    autopilot: Option<(Protocol, Option<Filters>)>,
}

impl ExecutedProtonCreate {
    pub fn apply_result(&self) -> &ApplyResult {
        &self.result
    }

    pub fn pending_op(&self) -> &PendingTunnelOp {
        &self.pending
    }

    /// Чистая идемпотентная мутация `ModuleData` для `awgm-store::update`.
    pub fn commit_to_data(&self, data: &mut ModuleData, salt: u64) -> ApplyResult {
        data.mark_owned(self.result.tunnel_id.clone());
        data.clear_pending_op(self.pending.target_mode, &self.pending.target_id);

        let mut out = self.result.clone();
        if let Some((protocol, req_filters)) = &self.autopilot
            && let Ok(pid) = attach_proton_autopilot_profile(
                data,
                None,
                ProtonAutopilotAttach {
                    mode: self.pending.target_mode,
                    tunnel_id: &self.result.tunnel_id,
                    tunnel_name: &self.result.name,
                    protocol: *protocol,
                    req_filters: req_filters.as_ref(),
                    salt,
                },
            )
        {
            out.profile_id = pid;
        }
        out
    }
}

/// План создания туннеля ProtonVPN, отделённый от вызова `POST /tunnels` ядра (B60).
///
/// Содержит сгенерированный `.conf` с `PrivateKey`; `Debug` его не печатает.
pub struct ProtonCreatePlan {
    mode: TargetMode,
    name: String,
    conf: String,
    endpoint: String,
    peer_public_key: String,
    protocol: Protocol,
    filters: Option<Filters>,
    enable_autopilot: bool,
    now_unix: i64,
}

impl fmt::Debug for ProtonCreatePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProtonCreatePlan")
            .field("mode", &self.mode)
            .field("name", &self.name)
            .field("conf", &"<redacted conf>")
            .finish()
    }
}

impl ProtonCreatePlan {
    pub fn mode(&self) -> TargetMode {
        self.mode
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn conf(&self) -> &str {
        &self.conf
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn peer_public_key(&self) -> &str {
        &self.peer_public_key
    }

    /// Завершает план по туннелю, созданному ядром.
    pub fn finish(self, created: TunnelRef) -> ExecutedProtonCreate {
        let pending = PendingTunnelOp {
            kind: PendingOpKind::ProtonCreate,
            target_mode: created.mode,
            target_id: created.id.clone(),
            profile_id: String::new(),
            old_endpoint: String::new(),
            target_endpoint: self.endpoint.clone(),
            target_peer_public_key: self.peer_public_key,
            target_name: created.name.clone(),
            started_at_unix: self.now_unix,
            tunnel_applied: true,
        };
        ExecutedProtonCreate {
            result: ApplyResult {
                tunnel_id: created.id,
                name: created.name,
                endpoint: self.endpoint,
                profile_id: String::new(),
                account_reused: false,
                warnings: Vec::new(),
            },
            pending,
            autopilot: if self.enable_autopilot {
                Some((self.protocol, self.filters))
            } else {
                None
            },
        }
    }
}

/// Изолированный сервис ProtonVPN (B53–B60).
pub struct ProtonService;

impl ProtonService {
    /// Подключение ProtonVPN Free (B53, B54, `MODULES.md` §9): официальный гостевой поток
    /// `vpn-api.proton.me`; при задании интерфейса обязательно указывается и список его DNS.
    pub fn connect(
        data: &mut ModuleData,
        api: &mut dyn ProtonApiClient,
        tunnels: &dyn TunnelDirectory,
        req: &ProtonConnectRequest,
        seed_32: [u8; 32],
        now_unix: i64,
    ) -> Result<PublicProtonAccount, FreeVpnError> {
        crate::transport::validate_interface_route(&req.ifname, &req.dns).map_err(|_| {
            FreeVpnError::InvalidInput(
                "интерфейс и список DNS-серверов должны передаваться вместе и быть корректными"
                    .to_owned(),
            )
        })?;

        let cur = data.proton.clone();
        // Новая гостевая сессия получает новый UID: повторная регистрация прежнего ключа под
        // чужим UID всегда отклоняется Proton (Code 2500) и сжигает гостевую сессию.
        let existing_servers = cur
            .as_ref()
            .map(|prev| prev.servers.clone())
            .unwrap_or_default();
        let keys = derive_proton_keys(&seed_32)?;
        if let Some(prev) = &cur
            && prev.source == ProtonSource::Free
            && !prev.secrets.uid.is_empty()
            && prev.public_key == keys.wg_public_key
        {
            return Err(FreeVpnError::Conflict(
                "ключ ProtonVPN уже привязан к текущей сессии — используйте обновление или новый ключ"
                    .to_owned(),
            ));
        }

        // Если ключ меняется, проверяем что прежний не занят туннелем (B18, B59).
        check_proton_key_replaceable(data, tunnels, cur.as_ref(), &keys.wg_public_key)?;

        let session = api.fetch_guest_session().map_err(|e| e.to_domain_error())?;
        if session.uid.trim().is_empty() || session.access_token.trim().is_empty() {
            return Err(FreeVpnError::Upstream(
                "сервис учётных записей вернул неполную сессию".to_owned(),
            ));
        }
        let mut acct = ProtonAccount {
            source: ProtonSource::Free,
            public_key: keys.wg_public_key.clone(),
            cert_expires_unix: 0,
            cert_refresh_unix: 0,
            servers: existing_servers,
            servers_at_unix: 0,
            secrets: ProtonSecrets {
                seed: B64_STD.encode(seed_32),
                private_key: keys.wg_private_key.clone(),
                uid: session.uid,
                access_token: session.access_token,
                refresh_token: session.refresh_token,
            },
        };

        let cert = api
            .register_certificate(&acct.secrets, &keys.cert_public_pem)
            .map_err(|e| e.to_domain_error())?;
        apply_cert_times(&mut acct, cert, now_unix);

        let list = api
            .fetch_free_servers(&acct.secrets)
            .map_err(|e| e.to_domain_error())?;
        if list.is_empty() {
            return Err(FreeVpnError::Upstream(
                "список серверов: бесплатных серверов в работе нет".to_owned(),
            ));
        }
        acct.servers = keep_ping(list, &acct.servers);
        acct.servers_at_unix = now_unix;

        let public = acct.to_public();
        data.proton = Some(acct);
        Ok(public)
    }

    /// Импорт пользовательских `.conf` ProtonVPN (B55).
    pub fn import(
        data: &mut ModuleData,
        tunnels: &dyn TunnelDirectory,
        req: &ProtonImportRequest,
        now_unix: i64,
    ) -> Result<PublicProtonAccount, FreeVpnError> {
        if req.confs.is_empty() || req.confs.len() > PROTON_MAX_CONFS {
            return Err(FreeVpnError::InvalidInput(format!(
                "нужно от 1 до {PROTON_MAX_CONFS} конфигов"
            )));
        }

        let mut priv_key = String::new();
        let mut pub_key = String::new();
        let mut servers = Vec::new();
        let mut seen = BTreeSet::new();

        for (i, raw) in req.confs.iter().enumerate() {
            let (pk, srv) = parse_proton_conf(raw).map_err(|e| {
                FreeVpnError::InvalidInput(format!("конфиг {}: {e}", i + 1))
            })?;
            if i == 0 {
                pub_key = public_key_of(&pk)?;
                priv_key = pk;
            }
            if seen.insert(srv.endpoint.clone()) {
                servers.push(srv);
            }
        }

        let cur = data.proton.clone();
        check_proton_key_replaceable(data, tunnels, cur.as_ref(), &pub_key)?;

        if let Some(prev) = &cur
            && prev.public_key == pub_key
        {
            servers = keep_ping(servers, &prev.servers);
        }

        let acct = ProtonAccount {
            source: ProtonSource::Custom,
            public_key: pub_key,
            cert_expires_unix: 0,
            cert_refresh_unix: 0,
            servers,
            servers_at_unix: now_unix,
            secrets: ProtonSecrets {
                seed: String::new(),
                private_key: priv_key,
                uid: String::new(),
                access_token: String::new(),
                refresh_token: String::new(),
            },
        };

        let public = acct.to_public();
        data.proton = Some(acct);
        Ok(public)
    }

    /// Явное обновление сертификата и списка серверов ProtonVPN (B56, B57).
    ///
    /// При `401` однократно обновляет `access_token` через `/auth/v4/refresh` и повторяет запрос.
    pub fn refresh(
        data: &mut ModuleData,
        api: &mut dyn ProtonApiClient,
        now_unix: i64,
    ) -> Result<PublicProtonAccount, FreeVpnError> {
        let mut no_persist = |_: &ProtonAccount| -> Result<(), FreeVpnError> { Ok(()) };
        Self::refresh_with_persist(data, api, now_unix, &mut no_persist)
    }

    /// Обновление ProtonVPN с фиксацией ротации учётных данных до повторного запроса.
    ///
    /// `persist` вызывается сразу после успешного `/auth/v4/refresh`, до повторной попытки
    /// запроса с новым токеном. Если `persist` вернул ошибку, повторный запрос не выполняется,
    /// а ошибка (включая ошибку хранилища) возвращается вызывающему. Локальный черновик
    /// `data` обновляется только после успешной фиксации, чтобы не перезаписать более свежие
    /// данные при конкурентном изменении.
    pub fn refresh_with_persist(
        data: &mut ModuleData,
        api: &mut dyn ProtonApiClient,
        now_unix: i64,
        persist: &mut dyn FnMut(&ProtonAccount) -> Result<(), FreeVpnError>,
    ) -> Result<PublicProtonAccount, FreeVpnError> {
        let acct = data
            .proton
            .clone()
            .ok_or_else(|| FreeVpnError::NoAccount("ProtonVPN не подключён".to_owned()))?;
        let expected_uid = acct.secrets.uid.clone();
        let expected_public_key = acct.public_key.clone();
        let mut expected_access = acct.secrets.access_token.clone();
        let mut expected_refresh = acct.secrets.refresh_token.clone();
        let updated = {
            let mut on_rotate = |updated: &ProtonAccount| -> Result<(), FreeVpnError> {
                let updated_access = updated.secrets.access_token.clone();
                let updated_refresh = updated.secrets.refresh_token.clone();
                persist(updated)?;
                apply_proton_credential_rotation(
                    data,
                    &expected_uid,
                    &expected_public_key,
                    &expected_access,
                    &expected_refresh,
                    &updated_access,
                    &updated_refresh,
                )?;
                expected_access = updated_access;
                expected_refresh = updated_refresh;
                Ok(())
            };
            refresh_account(acct, api, now_unix, &mut on_rotate)?
        };
        commit_refreshed_proton_account(data, updated)
    }

    /// Обновляет измеренные RTT серверов в памяти (не теряя сохранённый список при сбое, B58).
    ///
    /// Серверы без ответа в новом замере сбрасываются в `ping_ms = 0`, чтобы не
    /// сохранять устаревшую задержку недоступного узла.
    pub fn apply_ping_results(
        servers: &mut [ProtonServer],
        rtt_by_ip: &BTreeMap<String, u32>,
    ) {
        for srv in servers.iter_mut() {
            srv.ping_ms = endpoint_ipv4(&srv.endpoint)
                .and_then(|ip| rtt_by_ip.get(&ip).copied())
                .unwrap_or(0);
        }
        sort_proton_servers(servers);
    }

    /// Удаление аккаунта ProtonVPN с проверкой занятости ключа (B59, B18–B19).
    pub fn delete(
        data: &mut ModuleData,
        tunnels: &dyn TunnelDirectory,
    ) -> Result<(), FreeVpnError> {
        let cur = data.proton.clone();
        check_proton_key_replaceable(data, tunnels, cur.as_ref(), "")?;
        data.proton = None;
        Ok(())
    }

    /// Создание или смена сервера туннеля ProtonVPN (B60).
    pub fn apply(
        data: &mut ModuleData,
        tunnels: &mut dyn TunnelDirectory,
        req: &ProtonApplyRequest,
        salt: u64,
    ) -> Result<ApplyResult, FreeVpnError> {
        valid_endpoint(&req.endpoint)?;
        match req.action.as_str() {
            "create" => Self::apply_create(data, tunnels, req, salt),
            "swap" => Self::apply_swap(data, tunnels, req, salt),
            _ => Err(FreeVpnError::InvalidInput(
                "action должен быть create или swap".to_owned(),
            )),
        }
    }

    /// Выполняет создание туннеля ProtonVPN вне мутатора хранилища (B60).
    pub fn execute_create(
        data: &ModuleData,
        tunnels: &mut dyn TunnelDirectory,
        req: &ProtonApplyRequest,
        now_unix: i64,
    ) -> Result<ExecutedProtonCreate, FreeVpnError> {
        let plan = Self::prepare_create(data, tunnels, req, now_unix)?;
        let created = tunnels.create_tunnel(plan.mode(), plan.name(), plan.conf())?;
        Ok(plan.finish(created))
    }

    /// Проверяет запрос и готовит конфигурацию ProtonVPN для `POST /tunnels`, не обращаясь к ядру.
    pub fn prepare_create(
        data: &ModuleData,
        tunnels: &dyn TunnelDirectory,
        req: &ProtonApplyRequest,
        now_unix: i64,
    ) -> Result<ProtonCreatePlan, FreeVpnError> {
        if has_control_bytes(&req.endpoint) {
            return Err(FreeVpnError::InvalidInput(
                "endpoint должен быть вида ip:port".to_owned(),
            ));
        }
        valid_endpoint(req.endpoint.trim())?;
        if req.action != "create" {
            return Err(FreeVpnError::InvalidInput(
                "ожидается action=\"create\"".to_owned(),
            ));
        }
        let acct = data
            .proton
            .clone()
            .ok_or_else(|| FreeVpnError::NoAccount("ProtonVPN не подключён".to_owned()))?;
        let srv = acct
            .find_server(&req.endpoint)
            .cloned()
            .ok_or_else(|| {
                FreeVpnError::InvalidInput(format!(
                    "сервера {} нет в списке ProtonVPN",
                    req.endpoint
                ))
            })?;

        let protocol = Protocol::parse(&req.protocol)?;
        if req.mode == TargetMode::Native && protocol == Protocol::Wg {
            return Err(FreeVpnError::IncompatibleProtocol(
                "тип Native WG требует протокол AmneziaWG".to_owned(),
            ));
        }

        let awg = resolve_proton_awg_for_create(
            &data.config.awg,
            req.awg.as_ref(),
            protocol,
            now_unix as u64,
        )?;

        // Ключ Proton на два туннеля не делится (B18, B60).
        let keys = tunnels.list_keys()?;
        let owners = key_owners_in_list(&keys, &data.tunnel_accounts, &acct.public_key);
        if let Some(owner) = owners.first() {
            return Err(FreeVpnError::KeyInUse(format!(
                "ключ ProtonVPN уже используется туннелем {:?}",
                owner.name
            )));
        }

        let conf_acct = acct.to_tunnel_conf_account(&srv);
        let conf = build_conf_with_options(
            &conf_acct,
            &awg,
            protocol,
            &srv.endpoint,
            ConfOptions {
                mtu: DEFAULT_MTU,
                include_awg3: true,
                include_awg31: true,
                range_keepalive: req.mode == TargetMode::Kernel,
            },
        );
        let name = if req.name.trim().is_empty() {
            "ProtonVPN".to_owned()
        } else {
            req.name.trim().to_owned()
        };

        Ok(ProtonCreatePlan {
            mode: req.mode,
            name,
            conf,
            endpoint: srv.endpoint,
            peer_public_key: srv.public_key,
            protocol,
            filters: req.filters.clone(),
            enable_autopilot: req.enable_autopilot,
            now_unix,
        })
    }

    /// Подготавливает безопасную двухфазную смену сервера ProtonVPN (B41, B42, B60).
    pub fn prepare_swap(
        data: &ModuleData,
        tunnels: &dyn TunnelDirectory,
        req: &ProtonApplyRequest,
        now_unix: i64,
    ) -> Result<PreparedProtonSwap, FreeVpnError> {
        if has_control_bytes(&req.endpoint) {
            return Err(FreeVpnError::InvalidInput(
                "endpoint должен быть вида ip:port".to_owned(),
            ));
        }
        let endpoint = req.endpoint.trim();
        valid_endpoint(endpoint)?;
        if req.action != "swap" {
            return Err(FreeVpnError::InvalidInput(
                "ожидается action=\"swap\"".to_owned(),
            ));
        }
        let target_id = req.target_id.trim();
        if target_id.is_empty() {
            return Err(FreeVpnError::InvalidInput(
                "не указан target_id для обновления туннеля ProtonVPN".to_owned(),
            ));
        }
        if data.has_pending_op(req.mode, target_id) {
            return Err(FreeVpnError::Conflict(format!(
                "для туннеля {target_id:?} уже есть незавершённая операция обновления"
            )));
        }
        if !req.protocol.trim().is_empty() {
            let protocol = Protocol::parse(&req.protocol)?;
            if req.mode == TargetMode::Native && protocol == Protocol::Wg {
                return Err(FreeVpnError::IncompatibleProtocol(
                    "тип Native WG требует протокол AmneziaWG".to_owned(),
                ));
            }
        }

        let cur = tunnels.get_tunnel(req.mode, target_id)?;
        check_owned_proton_target_exact(&cur, req.mode, target_id, &data.owned)?;

        let acct = data
            .proton
            .as_ref()
            .ok_or_else(|| FreeVpnError::NoAccount("ProtonVPN не подключён".to_owned()))?;
        let srv = acct.find_server(endpoint).ok_or_else(|| {
            FreeVpnError::InvalidInput(format!("сервера {} нет в списке ProtonVPN", req.endpoint))
        })?;
        if srv.public_key.trim().is_empty() {
            return Err(FreeVpnError::InvalidInput(
                "у выбранного сервера ProtonVPN отсутствует публичный ключ".to_owned(),
            ));
        }

        let pending = PendingTunnelOp {
            kind: PendingOpKind::ProtonSwap,
            target_mode: req.mode,
            target_id: target_id.to_owned(),
            profile_id: String::new(),
            old_endpoint: cur.endpoint.clone(),
            target_endpoint: srv.endpoint.clone(),
            target_peer_public_key: srv.public_key.clone(),
            target_name: cur.name.clone(),
            started_at_unix: now_unix,
            tunnel_applied: false,
        };

        Ok(PreparedProtonSwap {
            pending,
            swap_opts: SwapOptions {
                protocol: None,
                awg: None,
                peer_public_key: Some(srv.public_key.clone()),
            },
            current_name: cur.name,
        })
    }

    fn apply_create(
        data: &mut ModuleData,
        tunnels: &mut dyn TunnelDirectory,
        req: &ProtonApplyRequest,
        salt: u64,
    ) -> Result<ApplyResult, FreeVpnError> {
        let executed = Self::execute_create(data, tunnels, req, 0)?;
        Ok(executed.commit_to_data(data, salt))
    }

    fn apply_swap(
        data: &mut ModuleData,
        tunnels: &mut dyn TunnelDirectory,
        req: &ProtonApplyRequest,
        salt: u64,
    ) -> Result<ApplyResult, FreeVpnError> {
        let prepared = Self::prepare_swap(data, tunnels, req, 0)?;
        let mut res = prepared
            .execute(data, tunnels)
            .map_err(SwapExecError::into_error)?
            .result;
        if req.enable_autopilot {
            let protocol = if !req.protocol.trim().is_empty() {
                Protocol::parse(&req.protocol)?
            } else {
                req.filters
                    .as_ref()
                    .map_or(Protocol::Awg, |f| f.protocol)
            };
            if let Ok(pid) = attach_proton_autopilot_profile(
                data,
                Some(&*tunnels),
                ProtonAutopilotAttach {
                    mode: req.mode,
                    tunnel_id: &res.tunnel_id,
                    tunnel_name: &res.name,
                    protocol,
                    req_filters: req.filters.as_ref(),
                    salt,
                },
            ) {
                res.profile_id = pid;
            }
        }
        Ok(res)
    }
}

pub(crate) struct ProtonAutopilotAttach<'a> {
    pub(crate) mode: TargetMode,
    pub(crate) tunnel_id: &'a str,
    pub(crate) tunnel_name: &'a str,
    pub(crate) protocol: Protocol,
    pub(crate) req_filters: Option<&'a Filters>,
    pub(crate) salt: u64,
}

pub(crate) fn attach_proton_autopilot_profile(
    data: &mut ModuleData,
    tunnels: Option<&dyn TunnelDirectory>,
    attach: ProtonAutopilotAttach<'_>,
) -> Result<String, FreeVpnError> {
    let tunnel_id = attach.tunnel_id.trim();
    if tunnel_id.is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "не указан target_id для профиля автопилота ProtonVPN".to_owned(),
        ));
    }
    let mut cfg = data.config.clone();
    let mut filters = attach.req_filters.cloned().unwrap_or_default();
    if attach.protocol == Protocol::Wg {
        filters.protocol = Protocol::Wg;
    }
    filters.exclude_colos.clear();
    let name = if attach.tunnel_name.trim().is_empty() {
        format!("{}:{}", attach.mode.as_str(), tunnel_id)
    } else {
        attach.tunnel_name.trim().to_owned()
    };
    cfg.profiles
        .retain(|old| !(old.target_mode == attach.mode && old.target_id == tunnel_id));
    let mut suffix = attach.salt as u32;
    let pid = loop {
        let candidate = format!("pp{suffix:08x}");
        if !cfg.profiles.iter().any(|p| p.id == candidate) {
            break candidate;
        }
        suffix = suffix.wrapping_add(1);
    };
    cfg.profiles.push(Profile {
        id: pid.clone(),
        name,
        enabled: true,
        target_mode: attach.mode,
        target_id: tunnel_id.to_owned(),
        filters,
        provider: ProviderKind::Proton,
    });
    if cfg.profile_mode == ProfileMode::Single {
        cfg.active_profile_id = pid.clone();
    }
    WarpService::save_config(data, tunnels, cfg, attach.salt)?;
    Ok(pid)
}

fn has_control_bytes(s: &str) -> bool {
    s.bytes().any(|b| b < 0x20 || b == 0x7f)
}

fn resolve_proton_awg_for_create(
    stored: &AwgParams,
    override_awg: Option<&AwgParams>,
    protocol: Protocol,
    salt: u64,
) -> Result<AwgParams, FreeVpnError> {
    if let Some(ovr) = override_awg {
        return validate_override_awg(ovr.clone(), salt);
    }
    if protocol == Protocol::Wg {
        return Ok(AwgParams::default());
    }
    let mut awg = normalize_awg_params(stored.clone());
    awg.content_padding = normalize_content_padding(&awg.content_padding)?;
    for (idx, v) in [&awg.i1, &awg.i2, &awg.i3, &awg.i4, &awg.i5]
        .into_iter()
        .enumerate()
    {
        if v.contains(['\r', '\n', '\0']) {
            return Err(FreeVpnError::InvalidInput(format!(
                "I{} содержит перевод строки",
                idx + 1
            )));
        }
    }
    ensure_signature(&mut awg, salt)?;
    for (idx, spec) in [&awg.i1, &awg.i2, &awg.i3, &awg.i4, &awg.i5]
        .into_iter()
        .enumerate()
    {
        cps_to_raw(spec, 0, |_| {}).map_err(|e| {
            FreeVpnError::InvalidInput(format!("сигнатура I{}: {e}", idx + 1))
        })?;
    }
    Ok(awg)
}

fn check_owned_proton_target_exact(
    ref_tun: &TunnelRef,
    expected_mode: TargetMode,
    expected_id: &str,
    owned: &[String],
) -> Result<(), FreeVpnError> {
    if ref_tun.id != expected_id || ref_tun.mode != expected_mode {
        return Err(FreeVpnError::NotOwned(format!(
            "ответ ядра не соответствует целевому туннелю {}:{expected_id}",
            expected_mode.as_str()
        )));
    }
    check_owned_proton_target(ref_tun, owned)
}

fn check_owned_proton_target(ref_tun: &TunnelRef, owned: &[String]) -> Result<(), FreeVpnError> {
    if !owned.iter().any(|id| id == &ref_tun.id) {
        return Err(FreeVpnError::NotOwned(format!(
            "туннель {:?} не создан модулем freevpn",
            ref_tun.id
        )));
    }
    if ref_tun.protected {
        return Err(FreeVpnError::NotOwned(
            "туннель защищён от изменений".to_owned(),
        ));
    }
    if !ref_tun.is_proton {
        return Err(FreeVpnError::InvalidInput(
            "туннель не является туннелем ProtonVPN".to_owned(),
        ));
    }
    Ok(())
}

fn check_proton_key_replaceable(
    data: &ModuleData,
    tunnels: &dyn TunnelDirectory,
    cur: Option<&ProtonAccount>,
    new_pub: &str,
) -> Result<(), FreeVpnError> {
    let new_key = new_pub.trim();
    if !new_key.is_empty()
        && (data
            .account
            .as_ref()
            .is_some_and(|w| w.public_key.trim() == new_key)
            || data
                .tunnel_accounts
                .iter()
                .any(|ta| ta.account.public_key.trim() == new_key))
    {
        return Err(FreeVpnError::KeyInUse(
            "ключ уже используется учётной записью Cloudflare WARP".to_owned(),
        ));
    }

    let cur_same = cur.is_some_and(|c| c.public_key.trim() == new_key);
    let need_check_cur = cur.is_some() && !cur_same;
    let need_check_new = !new_key.is_empty() && !cur_same;
    if !need_check_cur && !need_check_new {
        return Ok(());
    }

    let keys = tunnels.list_keys()?;
    if need_check_cur
        && let Some(prev) = cur
    {
        let owners = key_owners_in_list(&keys, &data.tunnel_accounts, &prev.public_key);
        if let Some(owner) = owners.first() {
            return Err(FreeVpnError::KeyInUse(format!(
                "ключ ProtonVPN используется туннелем {:?}",
                owner.name
            )));
        }
    }
    if need_check_new {
        let owners = key_owners_in_list(&keys, &data.tunnel_accounts, new_key);
        if let Some(owner) = owners.first() {
            return Err(FreeVpnError::KeyInUse(format!(
                "ключ ProtonVPN уже используется туннелем {:?}",
                owner.name
            )));
        }
    }
    Ok(())
}

fn refresh_account(
    mut acct: ProtonAccount,
    api: &mut dyn ProtonApiClient,
    now_unix: i64,
    persist: &mut dyn FnMut(&ProtonAccount) -> Result<(), FreeVpnError>,
) -> Result<ProtonAccount, FreeVpnError> {
    if acct.source != ProtonSource::Free
        || acct.secrets.uid.is_empty()
        || acct.secrets.access_token.is_empty()
    {
        return Err(FreeVpnError::ProtonNoSession(
            "импортированный аккаунт ProtonVPN не имеет сессии для обновления".to_owned(),
        ));
    }

    let seed_bytes = B64_STD
        .decode(&acct.secrets.seed)
        .map_err(|_| FreeVpnError::Storage("повреждённый seed ProtonVPN".to_owned()))?;
    let keys = derive_proton_keys(&seed_bytes)?;

    let cert = call_with_single_refresh(api, &mut acct, |client, sec| {
        client.register_certificate(sec, &keys.cert_public_pem)
    }, persist)?;
    apply_cert_times(&mut acct, cert, now_unix);

    let list = call_with_single_refresh(api, &mut acct, |client, sec| {
        client.fetch_free_servers(sec)
    }, persist)?;
    if list.is_empty() {
        return Err(FreeVpnError::Upstream(
            "список серверов: бесплатных серверов в работе нет".to_owned(),
        ));
    }
    acct.servers = keep_ping(list, &acct.servers);
    acct.servers_at_unix = now_unix;
    Ok(acct)
}

/// Применяет ротацию токенов к текущему аккаунту только если он не изменился
/// (идентичность и ожидаемая пара токенов совпадают). Иначе — `409 conflict`
/// без перезаписи более свежих данных.
pub(crate) fn apply_proton_credential_rotation(
    data: &mut ModuleData,
    expected_uid: &str,
    expected_public_key: &str,
    expected_access_token: &str,
    expected_refresh_token: &str,
    updated_access_token: &str,
    updated_refresh_token: &str,
) -> Result<(), FreeVpnError> {
    let Some(cur) = data.proton.as_mut() else {
        return Err(FreeVpnError::Conflict(
            "аккаунт ProtonVPN удалён во время обновления".to_owned(),
        ));
    };
    if cur.source != ProtonSource::Free
        || cur.secrets.uid != expected_uid
        || cur.public_key != expected_public_key
        || cur.secrets.access_token != expected_access_token
        || cur.secrets.refresh_token != expected_refresh_token
    {
        return Err(FreeVpnError::Conflict(
            "аккаунт ProtonVPN изменился во время обновления".to_owned(),
        ));
    }
    cur.secrets.access_token = updated_access_token.to_owned();
    cur.secrets.refresh_token = updated_refresh_token.to_owned();
    Ok(())
}

/// Фиксирует итоговое состояние обновлённого аккаунта, не затирая более свежие
/// учётные данные/другой аккаунт, появившиеся за время сетевых запросов.
pub(crate) fn commit_refreshed_proton_account(
    data: &mut ModuleData,
    account: ProtonAccount,
) -> Result<PublicProtonAccount, FreeVpnError> {
    let Some(cur) = data.proton.as_ref() else {
        return Err(FreeVpnError::Conflict(
            "аккаунт ProtonVPN удалён во время обновления".to_owned(),
        ));
    };
    if cur.source != account.source
        || cur.public_key != account.public_key
        || cur.secrets.uid != account.secrets.uid
        || cur.secrets.access_token != account.secrets.access_token
        || cur.secrets.refresh_token != account.secrets.refresh_token
    {
        return Err(FreeVpnError::Conflict(
            "аккаунт ProtonVPN изменился во время обновления".to_owned(),
        ));
    }
    let public = account.to_public();
    data.proton = Some(account);
    Ok(public)
}

fn call_with_single_refresh<T, F>(
    api: &mut dyn ProtonApiClient,
    acct: &mut ProtonAccount,
    mut call: F,
    persist: &mut dyn FnMut(&ProtonAccount) -> Result<(), FreeVpnError>,
) -> Result<T, FreeVpnError>
where
    F: FnMut(&mut dyn ProtonApiClient, &ProtonSecrets) -> Result<T, ProtonApiError>,
{
    match call(api, &acct.secrets) {
        Ok(v) => Ok(v),
        Err(err) if err.is_unauthorized() => {
            if acct.secrets.refresh_token.is_empty() {
                return Err(FreeVpnError::ProtonNoSession(
                    "нет refresh_token для продления сессии ProtonVPN".to_owned(),
                ));
            }
            let (new_access, new_refresh) = api
                .refresh_access_token(&acct.secrets)
                .map_err(|e| e.to_domain_error())?;
            if new_access.is_empty() {
                return Err(FreeVpnError::Upstream(
                    "API Proton: пустой access_token".to_owned(),
                ));
            }
            acct.secrets.access_token = new_access;
            if let Some(rt) = new_refresh
                && !rt.is_empty()
            {
                acct.secrets.refresh_token = rt;
            }
            persist(acct)?;
            call(api, &acct.secrets).map_err(|e| e.to_domain_error())
        }
        Err(err) => Err(err.to_domain_error()),
    }
}

fn apply_cert_times(acct: &mut ProtonAccount, cert: ProtonCertInfo, now_unix: i64) {
    let exp = if cert.expiration_unix == 0 {
        now_unix + 7 * 86_400
    } else {
        cert.expiration_unix
    };
    let refresh = if cert.refresh_unix == 0 || cert.refresh_unix > exp {
        exp - 86_400
    } else {
        cert.refresh_unix
    };
    acct.cert_expires_unix = exp;
    acct.cert_refresh_unix = refresh;
}

#[cfg(test)]
mod message_sanitize_tests {
    use super::sanitize_api_message;

    #[test]
    fn proton_api_error_message_strips_controls_and_bounds_length() {
        let raw = format!("bad\u{0007}\nmessage\u{202e} {}", "я".repeat(300));
        let clean = sanitize_api_message(&raw);
        assert_eq!(clean.chars().count(), 240);
        assert!(clean.starts_with("bad message"));
        assert!(!clean.chars().any(char::is_control));
        assert!(!clean.contains('\u{202e}'));
        assert_eq!(sanitize_api_message(" \n\t "), "ошибка API без описания");
    }
}
