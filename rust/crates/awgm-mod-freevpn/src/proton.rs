//! Доменная логика ProtonVPN (пункты 13–17 разбора #1486, #1480/#1482):
//! типы учётных записей и привязок туннелей, вывод открытого ключа Ed25519 из закрытого
//! ключа WireGuard через audited `curve25519-dalek`, разбор `.conf`, потоковый разбор
//! `/vpn/v1/logicals` без полного DOM, сохранение серверов собственных туннелей и проверки владения.

use std::collections::BTreeSet;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr};

use awgm_proto::tunnel::WanRef;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
use curve25519_dalek::edwards::EdwardsPoint;
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::data::ModuleData;
use crate::error::FreeVpnError;
use crate::fetch::FetchRoute;
use crate::warp::{
    AwgParams, Protocol, TargetMode, TunnelRef, canonical_base64, is_disallowed_relay_ip,
    keypair_from_secret_bytes, public_key_of, valid_endpoint,
};

mod api_error;
mod conf;
mod logicals;
mod owners;
pub use api_error::{ProtonApiError, sanitize_api_message};
pub use conf::{parse_import_confs, parse_proton_conf};
pub use logicals::{ParsedLogicals, stream_parse_free_servers};
pub use owners::{check_owned_proton_target, check_proton_key_free_for_delete, check_proton_key_moveable, proton_key_owners};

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
    /// Измеренная задержка, мс (B83); 0 — не ответил или не измерялся.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub ping_ms: u32,
    pub endpoint: String,
    pub public_key: String,
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

/// Секреты учётной записи ProtonVPN (никогда не выходят в публичные ответы, события и журнал).
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProtonSecrets {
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
            .field("private_key", &"<redacted>")
            .field("uid", &"<redacted>")
            .field("access_token", &"<redacted>")
            .field("refresh_token", &"<redacted>")
            .finish()
    }
}

impl Drop for ProtonSecrets {
    fn drop(&mut self) {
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

/// Ключи WireGuard X25519 и соответствующий им SPKI PEM открытого ключа Ed25519.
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
    /// Новый `config.protonApiRoute`: сохраняется вместе с учётной записью.
    #[serde(default, deserialize_with = "awgm_proto::body::present")]
    pub proton_api_route: Option<Option<FetchRoute>>,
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

/// Проверенный запрос создания/смены сервера туннеля ProtonVPN через `POST /api/m/freevpn/apply`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtonApplyRequest {
    /// `None` — как у `ApplyRequest`.
    pub mode: Option<TargetMode>,
    pub target_id: String,
    pub name: String,
    pub endpoint: String,
    pub colo: String,
    pub protocol: Protocol,
    pub awg: Option<AwgParams>,
    /// Через что пойдёт новый туннель; смена сервера путь не трогает.
    pub wan: WanRef,
    /// Автоподмена нового туннеля; у существующего её меняет `/autoswap`.
    pub autoswap: bool,
}

// ── Криптография Ed25519/X25519 через audited curve25519-dalek ───────────

/// Выводит 32-байтовый открытый ключ Ed25519 из 32-байтового закрытого ключа WireGuard (X25519)
/// умножением на базовую точку через audited `curve25519-dalek` (`mul_base_clamped`).
/// Для ключей, ранее выведенных из RFC 8032 `seed` (`SHA-512(seed)[..32]` с клампингом),
/// результат побитово совпадает с `ed25519-dalek`.
pub fn ed25519_public_key_from_wg_private(wg_priv_bytes: &[u8; 32]) -> [u8; 32] {
    EdwardsPoint::mul_base_clamped(*wg_priv_bytes)
        .compress()
        .to_bytes()
}

fn ed25519_spki_pem(ed_pub: &[u8; 32]) -> String {
    let mut der = Vec::with_capacity(44);
    der.extend_from_slice(&ED25519_SPKI_PREFIX);
    der.extend_from_slice(ed_pub);
    let b64_der = B64_STD.encode(&der);
    format!("-----BEGIN PUBLIC KEY-----\n{b64_der}\n-----END PUBLIC KEY-----\n")
}

/// Выводит SPKI PEM открытого ключа Ed25519 для `POST /vpn/v1/certificate` из закрытого
/// ключа WireGuard (base64, 32 байта).
pub fn proton_cert_public_pem(wg_priv_b64: &str) -> Result<String, FreeVpnError> {
    let mut raw = B64_STD
        .decode(wg_priv_b64.trim())
        .map_err(|_| FreeVpnError::InvalidInput("Proton: некорректный закрытый ключ".to_owned()))?;
    let arr_res: Result<[u8; 32], _> = raw.as_slice().try_into();
    raw.zeroize();
    let mut priv_arr = arr_res.map_err(|_| {
        FreeVpnError::InvalidInput("Proton: неверная длина закрытого ключа".to_owned())
    })?;
    let ed_pub = ed25519_public_key_from_wg_private(&priv_arr);
    priv_arr.zeroize();
    Ok(ed25519_spki_pem(&ed_pub))
}

/// Создаёт пару ключей WireGuard X25519 и соответствующий ей SPKI PEM открытого ключа Ed25519
/// из 32 случайных байт без SHA-512 и отдельного поля `seed`.
pub fn generate_proton_keys(mut secret_bytes: [u8; 32]) -> ProtonDerivedKeys {
    let (wg_private_key, wg_public_key) = keypair_from_secret_bytes(secret_bytes);
    let ed_pub = ed25519_public_key_from_wg_private(&secret_bytes);
    secret_bytes.zeroize();
    ProtonDerivedKeys {
        wg_private_key,
        wg_public_key,
        cert_public_pem: ed25519_spki_pem(&ed_pub),
    }
}

// ── Серверы, `.conf` и потоковый разбор `/vpn/v1/logicals` ─────────────────

/// Серверы собственных туннелей ProtonVPN на записи Free `prev`, выпавшие из свежего списка
/// Proton (`fresh`), но не отмеченные им как снятые с работы (`down`).
/// Для записей `custom` и при отсутствии `prev` ничего не добавляет; туннели на чужом/старом
/// ключе также пропускаются (как `protonUsedServers` в 2.x).
pub fn proton_used_servers(
    tunnels: &[TunnelRef],
    prev: Option<&ProtonAccount>,
    fresh: &[ProtonServer],
    down: &BTreeSet<String>,
) -> Vec<ProtonServer> {
    let Some(prev) = prev.filter(|p| p.source == ProtonSource::Free) else {
        return Vec::new();
    };
    let prev_pub = prev.public_key.trim();
    let mut have: BTreeSet<String> = fresh.iter().map(|s| s.endpoint.clone()).collect();
    let mut out = Vec::new();
    for r in tunnels {
        let ep = r.endpoint.trim();
        if ep.is_empty() || have.contains(ep) || !r.is_proton || down.contains(ep) {
            continue;
        }
        let srv = if let Some(found) = prev.find_server(ep) {
            found.clone()
        } else {
            let local_pub = r.local_public_key.trim();
            let on_prev_key = !local_pub.is_empty() && local_pub == prev_pub;
            if !on_prev_key || r.peer_public_key.trim().is_empty() {
                continue;
            }
            ProtonServer {
                name: ep.to_owned(),
                country: String::new(),
                city: String::new(),
                load: 0,
                ping_ms: 0,
                endpoint: ep.to_owned(),
                public_key: r.peer_public_key.trim().to_owned(),
            }
        };
        have.insert(srv.endpoint.clone());
        out.push(srv);
    }
    out
}

/// Объединяет свежий каталог серверов с серверами своих туннелей (не отбрасывая последние)
/// и упорядочивает их.
pub fn merge_proton_servers(
    mut fresh: Vec<ProtonServer>,
    used: Vec<ProtonServer>,
) -> Vec<ProtonServer> {
    let mut seen: BTreeSet<String> = fresh.iter().map(|s| s.endpoint.clone()).collect();
    for srv in used {
        if seen.insert(srv.endpoint.clone()) {
            fresh.push(srv);
        }
    }
    sort_proton_servers(&mut fresh);
    fresh
}

/// Порядок списка: измеренные — первыми, быстрые выше, остальные — по нагрузке.
pub fn sort_proton_servers(list: &mut [ProtonServer]) {
    list.sort_by_key(|s| (s.ping_ms == 0, s.ping_ms, s.load));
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
