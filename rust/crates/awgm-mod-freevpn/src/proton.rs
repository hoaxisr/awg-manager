//! Доменная логика ProtonVPN (пункты 13–17 разбора #1486, #1480/#1482):
//! типы учётных записей и привязок туннелей, вывод ключей Ed25519/X25519 по RFC 8032
//! через audited `ed25519-dalek`/`x25519-dalek`, разбор `.conf`, потоковый разбор
//! `/vpn/v2/logicals` без полного DOM, сохранение серверов собственных туннелей и проверки владения.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
use ed25519_dalek::SigningKey;
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519StaticSecret};
use zeroize::Zeroize;

use crate::data::ModuleData;
use crate::error::FreeVpnError;
use crate::warp::{
    AwgParams, TargetMode, TunnelRef, canonical_base64, is_disallowed_relay_ip, public_key_of,
    valid_endpoint,
};

/// Клиентский IPv4-адрес, который сервер ProtonVPN ждёт от любого пира.
pub const PROTON_TUNNEL_IPV4: &str = "10.2.0.2";

/// Порт WireGuard-серверов ProtonVPN.
pub const PROTON_PORT: u16 = 51820;

/// Максимум серверов ProtonVPN из свежего каталога (серверы своих туннелей сохраняются сверх).
pub const PROTON_MAX_SERVERS: usize = 200;

/// Максимум импортируемых `.conf` за один запрос.
pub const PROTON_MAX_CONFS: usize = 64;

/// Срок сертификата ключа (как в Go 2.x #1480: 7 суток, продлевается по `RefreshTime`).
pub const PROTON_CERT_DURATION: &str = "10080 min";

/// Коды ответов API ProtonVPN.
pub const PROTON_CODE_KEY_CONFLICT: i32 = 2500;
pub const PROTON_CODE_OLD_APP: i32 = 5003;
pub const PROTON_CODE_OLD_API: i32 = 5005;

/// Префикс DER `SubjectPublicKeyInfo` для Ed25519 (RFC 8410, 12 байт).
const ED25519_SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

const MAX_STREAM_SEEN_IPS: usize = 8192;
const COMPACT_FREE_THRESHOLD: usize = PROTON_MAX_SERVERS * 4;

/// Провайдер туннеля в `POST /api/m/freevpn/apply`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    #[default]
    Warp,
    Proton,
}

/// Источник учётной записи ProtonVPN.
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

/// Секреты учётной записи ProtonVPN (никогда не выходят в публичные ответы, события и журнал).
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

/// Внутренняя запись учётной записи ProtonVPN в `AWGM_DATA_FILE`.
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
    /// Прежние открытые ключи, с которых собственные туннели ещё не переведены на `public_key`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub old_keys: Vec<String>,
    /// Причина остановки автозамены ключа (переживает перезапуск, ждёт ручной смены ключа).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub need_key: String,
    pub secrets: ProtonSecrets,
}

impl fmt::Debug for ProtonAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProtonAccount")
            .field("source", &self.source)
            .field("public_key", &self.public_key)
            .field("cert_expires_unix", &self.cert_expires_unix)
            .field("cert_refresh_unix", &self.cert_refresh_unix)
            .field("servers_len", &self.servers.len())
            .field("old_keys_len", &self.old_keys.len())
            .field("need_key", &self.need_key)
            .field("secrets", &"<redacted>")
            .finish()
    }
}

impl ProtonAccount {
    pub fn has_session(&self) -> bool {
        self.source == ProtonSource::Free
            && !self.secrets.uid.trim().is_empty()
            && !self.secrets.access_token.trim().is_empty()
    }

    pub fn is_expired(&self, now_unix: i64) -> bool {
        self.source == ProtonSource::Free
            && self.cert_expires_unix > 0
            && now_unix >= self.cert_expires_unix
    }

    pub fn needs_cert_refresh(&self, now_unix: i64) -> bool {
        self.source == ProtonSource::Free
            && (self.cert_refresh_unix <= 0 || now_unix >= self.cert_refresh_unix)
    }

    /// Нужна ли первичная загрузка каталога серверов (например, после обрыва на `/logicals`).
    /// Возрастного TTL-кэша нет: обновление существующего списка идёт по действию пользователя
    /// или вместе с продлением сертификата.
    pub fn needs_initial_servers(&self) -> bool {
        self.source == ProtonSource::Free && self.servers.is_empty()
    }

    /// Все открытые ключи учётной записи: действующий и непереведённые прежние.
    pub fn all_keys(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(1 + self.old_keys.len());
        let mut seen = BTreeSet::new();
        let cur = self.public_key.trim();
        if !cur.is_empty() && seen.insert(cur.to_owned()) {
            out.push(cur.to_owned());
        }
        for k in &self.old_keys {
            let trimmed = k.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
                out.push(trimmed.to_owned());
            }
        }
        out
    }

    pub fn find_server(&self, endpoint: &str) -> Option<&ProtonServer> {
        let ep = endpoint.trim();
        self.servers.iter().find(|s| s.endpoint == ep)
    }

    /// Публичная карточка ProtonVPN для API и событий: секреты отсутствуют на уровне типа.
    pub fn to_public(&self, now_unix: i64) -> PublicProtonAccount {
        PublicProtonAccount {
            source: self.source,
            public_key: self.public_key.clone(),
            cert_expires_unix: self.cert_expires_unix,
            cert_refresh_unix: self.cert_refresh_unix,
            expired: self.is_expired(now_unix),
            servers: self.servers.clone(),
            servers_at_unix: self.servers_at_unix,
            has_session: self.has_session(),
            old_keys: self.old_keys.clone(),
            need_key: self.need_key.clone(),
        }
    }
}

/// Публичная карточка ProtonVPN без секретных полей.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PublicProtonAccount {
    pub source: ProtonSource,
    pub public_key: String,
    pub cert_expires_unix: i64,
    pub cert_refresh_unix: i64,
    #[serde(default)]
    pub expired: bool,
    pub servers: Vec<ProtonServer>,
    pub servers_at_unix: i64,
    pub has_session: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub old_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub need_key: String,
}

/// Устойчивая связь «собственный туннель ProtonVPN → открытый ключ» в `AWGM_DATA_FILE`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProtonTunnel {
    pub tunnel_mode: TargetMode,
    pub tunnel_id: String,
    pub public_key: String,
}

/// Ключи, выведенные из одного 32-байтового Ed25519 `seed`.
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

/// Запрос `POST /api/m/freevpn/proton/import` (содержит сырые `.conf`, скрывается в `Debug`).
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

/// Запрос создания/смены сервера туннеля ProtonVPN через `POST /api/m/freevpn/apply`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtonApplyRequest {
    pub action: String,
    pub mode: TargetMode,
    pub target_id: String,
    pub name: String,
    pub endpoint: String,
    pub protocol: String,
    pub awg: Option<AwgParams>,
}

/// Ошибка обращения к API ProtonVPN (HTTP, транспорт `awgm-fetch` или разбор ответа).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtonApiError {
    pub status: u16,
    pub code: i32,
    pub message: String,
    pub session_dead: bool,
    pub cancelled: bool,
}

impl ProtonApiError {
    pub fn transport(message: String, cancelled: bool) -> Self {
        Self {
            status: 0,
            code: 0,
            message,
            session_dead: false,
            cancelled,
        }
    }

    pub fn session_dead(status: u16, code: i32, message: String) -> Self {
        Self {
            status,
            code,
            message,
            session_dead: true,
            cancelled: false,
        }
    }

    pub fn is_unauthorized(&self) -> bool {
        self.status == 401 || self.code == 401 || self.code == 10013
    }

    /// Прежним ключом продлиться нельзя: сессия мертва или ключ занят чужой учётной записью.
    pub fn needs_new_key(&self) -> bool {
        self.session_dead || self.is_unauthorized() || self.code == PROTON_CODE_KEY_CONFLICT
    }

    pub fn to_domain_error(&self) -> FreeVpnError {
        if self.status == 429 {
            return FreeVpnError::RateLimited(
                "API Proton: превышен лимит запросов (HTTP 429) — повторите позже".to_owned(),
            );
        }
        if self.status == 0 {
            return FreeVpnError::Upstream(sanitize_api_message(&self.message));
        }
        let mut msg = format!(
            "API Proton: HTTP {}, код {}: {}",
            self.status,
            self.code,
            sanitize_api_message(&self.message)
        );
        if self.session_dead || self.is_unauthorized() {
            msg.push_str(" — сессия больше не действует, нажмите «Сменить ключ»");
        } else if self.code == PROTON_CODE_KEY_CONFLICT {
            msg.push_str(" — ключ занят другой учётной записью, нажмите «Сменить ключ»");
        } else if self.code == PROTON_CODE_OLD_APP || self.code == PROTON_CODE_OLD_API {
            msg.push_str(" — Proton не принимает эту версию клиента, обновите AWG Manager");
        }
        FreeVpnError::Upstream(msg)
    }
}

/// Очищает текст ответа API Proton перед возвратом наружу: без управляющих и невидимых символов.
pub fn sanitize_api_message(raw: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(
                c,
                '\u{AD}'
                    | '\u{61C}'
                    | '\u{200B}'..='\u{200F}'
                    | '\u{2028}'..='\u{202E}'
                    | '\u{2060}'..='\u{2064}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{FEFF}'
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

// ── Криптография RFC 8032 (Ed25519 + X25519) через audited dalek ─────────

/// Выводит 32-байтовый открытый ключ Ed25519 из 32-байтового `seed` (RFC 8032 §5.1.5).
/// Арифметику Ed25519 считает audited `ed25519-dalek`, своей криптографии здесь нет.
pub fn ed25519_public_key_from_seed(seed: &[u8; 32]) -> [u8; 32] {
    SigningKey::from_bytes(seed).verifying_key().to_bytes()
}

/// Выводит из 32-байтового `seed` пару WireGuard X25519 (RFC 8032: `SHA-512(seed)[..32]` с
/// клампингом) и PEM открытого ключа Ed25519 для `POST /vpn/v1/certificate`.
pub fn derive_proton_keys(seed: &[u8]) -> Result<ProtonDerivedKeys, FreeVpnError> {
    let seed_arr: [u8; 32] = seed
        .try_into()
        .map_err(|_| FreeVpnError::InvalidInput("Proton: неверная длина seed".to_owned()))?;

    let ed_pub = ed25519_public_key_from_seed(&seed_arr);
    let mut der = Vec::with_capacity(44);
    der.extend_from_slice(&ED25519_SPKI_PREFIX);
    der.extend_from_slice(&ed_pub);
    let b64_der = B64_STD.encode(&der);
    let cert_public_pem =
        format!("-----BEGIN PUBLIC KEY-----\n{b64_der}\n-----END PUBLIC KEY-----\n");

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

// ── Серверы, `.conf` и потоковый разбор `/vpn/v2/logicals` ─────────────────

/// Сортирует серверы ProtonVPN: сначала измеренные по возрастанию `ping_ms`, затем по `load`.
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

/// Переносит ранее измеренный `ping_ms` на обновлённый список серверов и сортирует его.
pub fn keep_ping(mut fresh: Vec<ProtonServer>, old: &[ProtonServer]) -> Vec<ProtonServer> {
    let pings: BTreeMap<&str, u32> = old
        .iter()
        .map(|s| (s.endpoint.as_str(), s.ping_ms))
        .collect();
    for srv in &mut fresh {
        if srv.ping_ms == 0 {
            srv.ping_ms = pings.get(srv.endpoint.as_str()).copied().unwrap_or(0);
        }
    }
    sort_proton_servers(&mut fresh);
    fresh
}

/// Серверы собственных туннелей ProtonVPN, выпавшие из свежего списка Proton (`fresh`),
/// но не отмеченные им как снятые с работы (`down`).
pub fn proton_used_servers(
    tunnels: &[TunnelRef],
    proton_tunnels: &[ProtonTunnel],
    prev: Option<&ProtonAccount>,
    fresh: &[ProtonServer],
    down: &BTreeSet<String>,
) -> Vec<ProtonServer> {
    let mut have: BTreeSet<String> = fresh.iter().map(|s| s.endpoint.clone()).collect();
    let prev_keys: BTreeSet<String> = prev
        .map(|a| a.all_keys().into_iter().collect())
        .unwrap_or_default();
    let mut out = Vec::new();
    for r in tunnels {
        let ep = r.endpoint.trim();
        if ep.is_empty() || have.contains(ep) || !r.is_proton || down.contains(ep) {
            continue;
        }
        let srv = if let Some(found) = prev.and_then(|p| p.find_server(ep)) {
            found.clone()
        } else {
            let bound_to_prev = prev_keys.contains(r.local_public_key.trim())
                || proton_tunnels.iter().any(|pt| {
                    pt.tunnel_mode == r.mode
                        && pt.tunnel_id == r.id
                        && (prev_keys.is_empty() || prev_keys.contains(pt.public_key.trim()))
                });
            if !bound_to_prev || r.peer_public_key.trim().is_empty() {
                continue;
            }
            ProtonServer {
                name: ep.to_owned(),
                country: String::new(),
                city: String::new(),
                load: 0,
                endpoint: ep.to_owned(),
                public_key: r.peer_public_key.trim().to_owned(),
                ping_ms: 0,
            }
        };
        have.insert(srv.endpoint.clone());
        out.push(srv);
    }
    out
}

/// Объединяет свежий каталог серверов с серверами своих туннелей (не отбрасывая последние)
/// и переносит прежние пинги.
pub fn merge_proton_servers(
    mut fresh: Vec<ProtonServer>,
    used: Vec<ProtonServer>,
    old: &[ProtonServer],
) -> Vec<ProtonServer> {
    let mut seen: BTreeSet<String> = fresh.iter().map(|s| s.endpoint.clone()).collect();
    for srv in used {
        if seen.insert(srv.endpoint.clone()) {
            fresh.push(srv);
        }
    }
    keep_ping(fresh, old)
}

/// Вычисляет сроки действия и продления сертификата из ответа `/vpn/v1/certificate`.
pub fn apply_cert_times(
    acct: &mut ProtonAccount,
    expiration_unix: i64,
    refresh_unix: i64,
    now_unix: i64,
) {
    let exp = if expiration_unix <= 0 {
        now_unix.saturating_add(7 * 86_400)
    } else {
        expiration_unix
    };
    let refresh = if refresh_unix <= 0 || refresh_unix > exp {
        exp.saturating_sub(86_400)
    } else {
        refresh_unix
    };
    acct.cert_expires_unix = exp;
    acct.cert_refresh_unix = refresh;
}

/// Убирает внешние кавычки и хвостовой `#`-комментарий значения в `.conf`.
fn trim_conf_value(raw: &str) -> String {
    let mut s = raw.trim();
    if let Some((before, _)) = s.split_once('#') {
        s = before.trim();
    }
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"'))
            || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s = &s[1..s.len() - 1];
    }
    s.trim().to_owned()
}

/// Извлекает IPv4-хост из `ip:port`.
fn endpoint_ipv4(ep: &str) -> Option<Ipv4Addr> {
    let (host, _) = ep.trim().rsplit_once(':')?;
    host.parse::<Ipv4Addr>().ok()
}

/// Разбирает `.conf` ProtonVPN: `PrivateKey`, `[Peer]` `# Name`, `PublicKey`, `Endpoint`.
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
            "адрес сервера должен быть IPv4 с портом".to_owned(),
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

/// Разбирает набор пользовательских `.conf` для `POST /proton/import`.
pub fn parse_import_confs(
    req: &ProtonImportRequest,
) -> Result<(String, String, Vec<ProtonServer>), FreeVpnError> {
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
        let (pk, srv) = parse_proton_conf(raw)
            .map_err(|e| FreeVpnError::InvalidInput(format!("конфиг {}: {e}", i + 1)))?;
        if i == 0 {
            pub_key = public_key_of(&pk)?;
            priv_key = pk;
        }
        if seen.insert(srv.endpoint.clone()) {
            servers.push(srv);
        }
    }
    Ok((priv_key, pub_key, servers))
}

/// Результат потокового разбора `/vpn/v2/logicals`: бесплатные рабочие серверы и адреса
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
        let logical_online = small_value(logical.status) != Some(0);
        let tier = small_value(logical.tier).map_or(0, i32::from);
        let load = small_value(logical.load).map_or(100, u32::from);
        let Some(entries) = logical.servers else {
            return;
        };

        // Сначала отмечаем рабочее/снятое состояние наблюдаемых адресов своих туннелей:
        // один адрес бывает в нескольких записях, снят — только если не работает ни одна.
        if !self.watched.is_empty() {
            for entry in &entries {
                let entry_ip = entry
                    .entry_per_protocol
                    .as_ref()
                    .and_then(|p| p.wireguard_udp.as_ref())
                    .and_then(|wg| wg.ipv4.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        entry
                            .entry_ip
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    });
                let Some(ip_str) = entry_ip else {
                    continue;
                };
                let Ok(ip) = ip_str.parse::<Ipv4Addr>() else {
                    continue;
                };
                let ep = format!("{ip}:{PROTON_PORT}");
                if !self.watched.contains(&ep) {
                    continue;
                }
                let entry_online = small_value(entry.status).is_some_and(|st| st != 0);
                if logical_online && entry_online {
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

    fn finish(mut self) -> ParsedLogicals {
        sort_proton_servers(&mut self.servers);
        if self.servers.len() > PROTON_MAX_SERVERS {
            self.servers.truncate(PROTON_MAX_SERVERS);
        }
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

fn json_parse_error(status: u16, error: &serde_json::Error) -> ProtonApiError {
    ProtonApiError {
        status,
        code: 0,
        message: format!(
            "API Proton: разбор ответа: строка {}, колонка {}",
            error.line(),
            error.column()
        ),
        session_dead: false,
        cancelled: false,
    }
}

/// Потоковый разбор `/vpn/v2/logicals` без построения `serde_json::Value` DOM.
pub fn stream_parse_free_servers(
    status: u16,
    body: &str,
    watched_endpoints: &BTreeSet<String>,
) -> Result<ParsedLogicals, ProtonApiError> {
    let sink = FreeServersSink::new(watched_endpoints);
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
                        session_dead: false,
                        cancelled: false,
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
                    session_dead: false,
                    cancelled: false,
                });
            }
            return Err(json_parse_error(status, &e));
        }
    };
    if status != 200 || parsed.code != 1000 {
        let code = i32::try_from(parsed.code).unwrap_or(if parsed.code < 0 {
            i32::MIN
        } else {
            i32::MAX
        });
        return Err(ProtonApiError {
            status,
            code,
            message: parsed.error,
            session_dead: false,
            cancelled: false,
        });
    }
    if !parsed.saw_logical_servers {
        return Err(ProtonApiError {
            status,
            code: 0,
            message: "API Proton: в ответе нет LogicalServers".to_owned(),
            session_dead: false,
            cancelled: false,
        });
    }
    Ok(parsed.sink.finish())
}

// ── Проверки занятости ключей и владения туннелями ProtonVPN ───────────────

/// Все живые туннели ядра (свои и чужие), работающие на любом из ключей `keys`:
/// по `publicKey` из `GET /tunnels`, по WARP `tunnel_accounts` и по `proton_tunnels`.
pub fn proton_key_owners(
    tunnels: &[TunnelRef],
    data: &ModuleData,
    keys: &[String],
) -> Vec<TunnelRef> {
    let key_set: BTreeSet<&str> = keys
        .iter()
        .map(|k| k.trim())
        .filter(|k| !k.is_empty())
        .collect();
    if key_set.is_empty() {
        return Vec::new();
    }
    let mut owners = Vec::new();
    let mut seen = BTreeSet::new();
    let mut by_key = BTreeMap::new();
    for t in tunnels {
        let k = (t.mode, t.id.clone());
        let mut entry = t.clone();
        if entry.name.trim().is_empty() {
            entry.name = entry.id.clone();
        }
        if key_set.contains(entry.local_public_key.trim()) && seen.insert(k.clone()) {
            owners.push(entry.clone());
        }
        by_key.insert(k, entry);
    }
    for ta in &data.tunnel_accounts {
        let k = (ta.tunnel_mode, ta.tunnel_id.clone());
        if !key_set.contains(ta.account.public_key.trim()) || seen.contains(&k) {
            continue;
        }
        if let Some(alive) = by_key.get(&k) {
            seen.insert(k);
            owners.push(alive.clone());
        }
    }
    for pt in &data.proton_tunnels {
        let k = (pt.tunnel_mode, pt.tunnel_id.clone());
        if !key_set.contains(pt.public_key.trim()) || seen.contains(&k) {
            continue;
        }
        if let Some(alive) = by_key.get(&k) {
            seen.insert(k);
            owners.push(alive.clone());
        }
    }
    owners
}

/// Проверяет, что новый ключ не занят WARP/чужим туннелем, а все туннели на прежних ключах
/// принадлежат модулю и могут быть переведены на новый ключ через `PUT /tunnels/{id}` без удаления.
pub fn check_proton_key_moveable(
    tunnels: &[TunnelRef],
    data: &ModuleData,
    old_keys: &[String],
    new_pub: &str,
) -> Result<Vec<TunnelRef>, FreeVpnError> {
    let new_key = new_pub.trim();
    if !new_key.is_empty() {
        if data
            .account
            .as_ref()
            .is_some_and(|w| w.public_key.trim() == new_key)
            || data
                .tunnel_accounts
                .iter()
                .any(|ta| ta.account.public_key.trim() == new_key)
        {
            return Err(FreeVpnError::KeyInUse {
                message: "ключ уже используется учётной записью Cloudflare WARP".to_owned(),
                tunnels: Vec::new(),
            });
        }
        let cur_keys: BTreeSet<String> = data.proton_keys().into_iter().collect();
        if !cur_keys.contains(new_key) {
            let clash = proton_key_owners(tunnels, data, &[new_key.to_owned()]);
            if !clash.is_empty() {
                let names: Vec<String> = clash.into_iter().map(|t| t.name).collect();
                return Err(FreeVpnError::KeyInUse {
                    message: format!(
                        "ключ ProtonVPN уже занят туннелями: {}",
                        names.join(", ")
                    ),
                    tunnels: names,
                });
            }
        }
    }

    let owners = proton_key_owners(tunnels, data, old_keys);
    let foreign: Vec<String> = owners
        .iter()
        .filter(|t| !t.owned || t.protected)
        .map(|t| t.name.clone())
        .collect();
    if !foreign.is_empty() {
        return Err(FreeVpnError::KeyInUse {
            message: format!(
                "ключ ProtonVPN занят чужими туннелями: {} — сменить его там нельзя, сначала удалите или измените эти туннели",
                foreign.join(", ")
            ),
            tunnels: foreign,
        });
    }
    Ok(owners)
}

/// Проверяет, что ни один туннель (свой или чужой) не использует ключ ProtonVPN перед удалением.
pub fn check_proton_key_free_for_delete(
    tunnels: &[TunnelRef],
    data: &ModuleData,
) -> Result<(), FreeVpnError> {
    let keys = data.proton_keys();
    let owners = proton_key_owners(tunnels, data, &keys);
    if owners.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = owners.into_iter().map(|t| t.name).collect();
    Err(FreeVpnError::KeyInUse {
        message: format!(
            "ключ ProtonVPN используется туннелями: {} — сначала удалите туннель; для нового ключа удалять ничего не нужно, нажмите «Сменить ключ»",
            names.join(", ")
        ),
        tunnels: names,
    })
}

/// Проверяет, что целевой туннель является собственным незащищённым туннелем ProtonVPN.
pub fn check_owned_proton_target(
    ref_tun: &TunnelRef,
    expected_mode: TargetMode,
    expected_id: &str,
    data: &ModuleData,
) -> Result<(), FreeVpnError> {
    if ref_tun.mode != expected_mode || ref_tun.id != expected_id {
        return Err(FreeVpnError::NotOwned(
            "целевой туннель не совпадает с запрошенным".to_owned(),
        ));
    }
    if ref_tun.protected {
        return Err(FreeVpnError::NotOwned(
            "туннель защищён от изменений".to_owned(),
        ));
    }
    if !data.is_owned(&ref_tun.id) {
        return Err(FreeVpnError::NotOwned(format!(
            "туннель {:?} не создан модулем freevpn",
            ref_tun.id
        )));
    }
    if !ref_tun.is_proton {
        return Err(FreeVpnError::InvalidInput(
            "туннель не является туннелем ProtonVPN".to_owned(),
        ));
    }
    Ok(())
}
