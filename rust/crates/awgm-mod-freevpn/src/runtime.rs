//! Адаптер рантайма к ядру (`MODULES.md` §1): реальные `GET/POST /tunnels` и
//! `PUT /tunnels/{id}` через `awgm_proto::Core`, сборка тел запросов из `.conf`,
//! снимок туннелей для синхронной доменной логики и публикация событий.

use std::collections::BTreeMap;

use awgm_proto::core::{Core, CoreError};
use awgm_proto::events::Publish;
use awgm_proto::tunnel::{
    AwgParams as ProtoAwgParams, Backend, Tunnel, TunnelId, TunnelState,
};
use serde::Serialize;
use serde_json::Value;

use crate::error::FreeVpnError;
use crate::log;
use crate::store::ModuleData;
use crate::warp::{
    self, AwgParams as WarpAwgParams, CloudflareApiError, ObfuscationSource, Protocol, SwapOptions,
    TargetMode, TunnelDirectory, TunnelKeyRef, TunnelRef, WARP_JITTER_KEEPALIVE,
    WARP_KEEPALIVE_TIMEOUT, WARP_MAX_HANDSHAKE_ATTEMPTS, WARP_PEER_PUBLIC_KEY,
    WARP_REJECT_AFTER_TIME, WARP_REKEY_AFTER_TIME, WARP_REKEY_TIMEOUT, WarpAccount, WarpApiClient,
};

/// Снимок туннелей ядра, собранный свежим `GET /tunnels` в момент запроса.
///
/// Секретов не содержит: локальный открытый ключ берётся только из данных аккаунтов модуля
/// для собственных туннелей; для чужих туннелей он ядром не отдаётся и остаётся пустым.
#[derive(Debug, Clone)]
pub struct SnapshotDir {
    raw: Vec<Tunnel>,
    tunnels: Vec<TunnelRef>,
    sources: Vec<ObfuscationSource>,
    used_ipv4: Vec<String>,
}

impl SnapshotDir {
    /// Строит снимок по ответу `GET /tunnels` и текущим данным модуля.
    pub fn from_core(raw: Vec<Tunnel>, data: &ModuleData) -> Self {
        let mut tunnels = Vec::with_capacity(raw.len());
        let mut sources = Vec::with_capacity(raw.len());
        let mut used_ipv4 = Vec::new();
        for t in &raw {
            let id = t.id.to_string();
            let mode = mode_of(t.backend);
            let account = data
                .tunnel_accounts
                .iter()
                .find(|ta| ta.tunnel_id == id && ta.tunnel_mode == mode);
            let proton_match = data.proton.as_ref().is_some_and(|p| {
                p.servers
                    .iter()
                    .any(|s| s.endpoint == t.peer.endpoint && s.public_key == t.peer.public_key)
            });
            let is_warp = account.is_some()
                || t.peer.public_key == WARP_PEER_PUBLIC_KEY
                || (data.is_owned(&id)
                    && data
                        .account
                        .as_ref()
                        .is_some_and(|a| a.peer_public_key == t.peer.public_key));
            let is_proton = proton_match;
            let local_public_key = if let Some(ta) = account {
                ta.account.public_key.clone()
            } else if is_proton {
                data.proton
                    .as_ref()
                    .map(|p| p.public_key.clone())
                    .unwrap_or_default()
            } else if is_warp && data.is_owned(&id) {
                data.account
                    .as_ref()
                    .map(|a| a.public_key.clone())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let owned = data.is_owned(&id)
                || t.created_by
                    .as_ref()
                    .is_some_and(|m| m.as_str() == crate::api::NAME);
            let protected = !owned && (is_warp || is_proton);
            let iface = t.link.as_ref().map(|l| l.ndms.clone()).unwrap_or_default();
            let address_v4 = t
                .interface
                .addresses
                .iter()
                .find(|a| !a.contains(':'))
                .map(|a| a.split('/').next().unwrap_or(a).to_owned())
                .unwrap_or_default();
            if !address_v4.is_empty() {
                used_ipv4.push(address_v4.clone());
            }
            let running = t.state == TunnelState::Running;
            let awg = warp_awg_from_proto(&t.interface.awg);
            sources.push(ObfuscationSource {
                id: id.clone(),
                name: t.name.clone(),
                iface: iface.clone(),
                mode,
                running,
                is_warp,
                awg,
            });
            tunnels.push(TunnelRef {
                mode,
                id,
                name: t.name.clone(),
                iface,
                endpoint: t.peer.endpoint.clone(),
                address_v4,
                local_public_key,
                peer_public_key: t.peer.public_key.clone(),
                is_warp,
                is_proton,
                running,
                protected,
                protect_reason: if protected {
                    "внешний туннель не создан модулем freevpn".to_owned()
                } else {
                    String::new()
                },
            });
        }
        Self {
            raw,
            tunnels,
            sources,
            used_ipv4,
        }
    }

    pub fn tunnels(&self) -> &[TunnelRef] {
        &self.tunnels
    }

    pub fn raw(&self, id: &str) -> Option<&Tunnel> {
        self.raw.iter().find(|t| t.id.to_string() == id)
    }

    pub fn raw_tunnel(&self, mode: TargetMode, id: &str) -> Option<Tunnel> {
        self.raw
            .iter()
            .find(|t| t.id.to_string() == id && mode_of(t.backend) == mode)
            .cloned()
    }

    /// Идентификаторы всех туннелей, помеченных ядром как созданные модулем `freevpn`.
    pub fn owned_by_core_ids(&self) -> Vec<String> {
        self.raw
            .iter()
            .filter(|t| {
                t.created_by
                    .as_ref()
                    .is_some_and(|m| m.as_str() == crate::api::NAME)
            })
            .map(|t| t.id.to_string())
            .collect()
    }

    /// Ищет туннель, созданный `freevpn`, для восстановления после неопределённого ответа `POST /tunnels`.
    pub fn find_created_tunnel(
        &self,
        mode: TargetMode,
        name: &str,
        endpoint: &str,
        peer_public_key: &str,
        exclude_ids: &std::collections::BTreeSet<String>,
    ) -> Option<TunnelRef> {
        self.raw.iter().find_map(|raw| {
            let id = raw.id.to_string();
            let is_creator = raw
                .created_by
                .as_ref()
                .is_some_and(|m| m.as_str() == crate::api::NAME);
            if !is_creator || exclude_ids.contains(&id) {
                return None;
            }
            if mode_of(raw.backend) != mode
                || raw.name != name
                || raw.peer.endpoint != endpoint
            {
                return None;
            }
            if !peer_public_key.is_empty() && raw.peer.public_key != peer_public_key {
                return None;
            }
            self.tunnels
                .iter()
                .find(|t| t.id == id && t.mode == mode)
                .cloned()
        })
    }
}

impl TunnelDirectory for SnapshotDir {
    fn list_tunnels(&self) -> Result<Vec<TunnelRef>, FreeVpnError> {
        Ok(self.tunnels.clone())
    }

    fn list_keys(&self) -> Result<Vec<TunnelKeyRef>, FreeVpnError> {
        Ok(self
            .tunnels
            .iter()
            .map(|t| TunnelKeyRef {
                mode: t.mode,
                id: t.id.clone(),
                name: t.name.clone(),
                local_public_key: t.local_public_key.clone(),
                protected: t.protected,
            })
            .collect())
    }

    fn get_tunnel(&self, mode: TargetMode, id: &str) -> Result<TunnelRef, FreeVpnError> {
        self.tunnels
            .iter()
            .find(|t| t.id == id && t.mode == mode)
            .cloned()
            .ok_or_else(|| FreeVpnError::InvalidInput(format!("туннель {id} не найден")))
    }

    fn used_ipv4(&self) -> Result<Vec<String>, FreeVpnError> {
        Ok(self.used_ipv4.clone())
    }

    fn obfuscation_sources(&self) -> Result<Vec<ObfuscationSource>, FreeVpnError> {
        Ok(self.sources.clone())
    }

    fn create_tunnel(&mut self, _mode: TargetMode, _name: &str, _conf: &str) -> Result<TunnelRef, FreeVpnError> {
        Err(FreeVpnError::Conflict(
            "снимок туннелей только для чтения".to_owned(),
        ))
    }

    fn swap_endpoint(
        &mut self,
        _mode: TargetMode,
        _id: &str,
        _endpoint: &str,
        _opts: &SwapOptions,
    ) -> Result<(), FreeVpnError> {
        Err(FreeVpnError::Conflict(
            "снимок туннелей только для чтения".to_owned(),
        ))
    }

    fn rename_tunnel(&mut self, _mode: TargetMode, _id: &str, _new_name: &str) -> Result<(), FreeVpnError> {
        Err(FreeVpnError::Conflict(
            "снимок туннелей только для чтения".to_owned(),
        ))
    }
}

/// Записанный вызов изменения туннеля для последующего асинхронного `PUT /tunnels/{id}`.
#[derive(Debug, Clone)]
pub struct SwapRecord {
    pub mode: TargetMode,
    pub id: String,
    pub endpoint: String,
    pub opts: SwapOptions,
}

/// Записанный вызов переименования туннеля.
#[derive(Debug, Clone)]
pub struct RenameRecord {
    pub mode: TargetMode,
    pub id: String,
    pub new_name: String,
}

/// Снимок с записью мутаций: позволяет синхронной доменной логике подготовить и проверить
/// обновление, не выполняя запрос к ядру внутри синхронного метода. Реальный `PUT` делает
/// обработчик после возврата доменного решения.
#[derive(Debug, Clone)]
pub struct RecordingDir {
    snapshot: SnapshotDir,
    swap: Option<SwapRecord>,
    rename: Option<RenameRecord>,
}

impl RecordingDir {
    pub fn new(snapshot: SnapshotDir) -> Self {
        Self {
            snapshot,
            swap: None,
            rename: None,
        }
    }

    pub fn snapshot(&self) -> &SnapshotDir {
        &self.snapshot
    }

    pub fn take_swap(&mut self) -> Option<SwapRecord> {
        self.swap.take()
    }

    pub fn take_rename(&mut self) -> Option<RenameRecord> {
        self.rename.take()
    }
}

impl TunnelDirectory for RecordingDir {
    fn list_tunnels(&self) -> Result<Vec<TunnelRef>, FreeVpnError> {
        self.snapshot.list_tunnels()
    }

    fn list_keys(&self) -> Result<Vec<TunnelKeyRef>, FreeVpnError> {
        self.snapshot.list_keys()
    }

    fn get_tunnel(&self, mode: TargetMode, id: &str) -> Result<TunnelRef, FreeVpnError> {
        self.snapshot.get_tunnel(mode, id)
    }

    fn used_ipv4(&self) -> Result<Vec<String>, FreeVpnError> {
        self.snapshot.used_ipv4()
    }

    fn obfuscation_sources(&self) -> Result<Vec<ObfuscationSource>, FreeVpnError> {
        self.snapshot.obfuscation_sources()
    }

    fn create_tunnel(&mut self, _mode: TargetMode, _name: &str, _conf: &str) -> Result<TunnelRef, FreeVpnError> {
        Err(FreeVpnError::Conflict(
            "создание выполняется только через POST /tunnels".to_owned(),
        ))
    }

    fn swap_endpoint(
        &mut self,
        mode: TargetMode,
        id: &str,
        endpoint: &str,
        opts: &SwapOptions,
    ) -> Result<(), FreeVpnError> {
        self.swap = Some(SwapRecord {
            mode,
            id: id.to_owned(),
            endpoint: endpoint.to_owned(),
            opts: opts.clone(),
        });
        Ok(())
    }

    fn rename_tunnel(&mut self, mode: TargetMode, id: &str, new_name: &str) -> Result<(), FreeVpnError> {
        self.rename = Some(RenameRecord {
            mode,
            id: id.to_owned(),
            new_name: new_name.to_owned(),
        });
        Ok(())
    }
}

fn mode_of(backend: Backend) -> TargetMode {
    match backend {
        Backend::Kernel => TargetMode::Kernel,
        Backend::NativeWg => TargetMode::Native,
    }
}

fn backend_of(mode: TargetMode) -> &'static str {
    match mode {
        TargetMode::Kernel => "kernel",
        TargetMode::Native => "nativewg",
    }
}

/// Преобразует параметры обфускации ядра в доменные (для `targets.obfuscationSources`).
pub fn warp_awg_from_proto(p: &ProtoAwgParams) -> WarpAwgParams {
    let u16c = |v: u32| v.min(u16::MAX as u32) as u16;
    WarpAwgParams {
        signature_profile: "none".to_owned(),
        jc: u16c(p.jc),
        jmin: u16c(p.jmin),
        jmax: u16c(p.jmax),
        i1: p.i1.clone(),
        i2: p.i2.clone(),
        i3: p.i3.clone(),
        i4: p.i4.clone(),
        i5: p.i5.clone(),
        timing_jitter: !p.rekey_after_time.is_empty()
            || !p.rekey_timeout.is_empty()
            || !p.reject_after_time.is_empty()
            || !p.keepalive_timeout.is_empty()
            || !p.max_handshake_attempts.is_empty(),
        content_padding: p.content_padding_addition.clone(),
        random_trailers: p.random_trailers,
        disable_cookies: p.disable_cookies,
        ..WarpAwgParams::default()
    }
}

/// Преобразует доменные параметры маскировки в поле `awg` тела `POST`/`PUT /tunnels`.
pub fn proto_awg_from_warp(a: &WarpAwgParams, protocol: Option<Protocol>) -> ProtoAwgParams {
    if protocol == Some(Protocol::Wg) {
        return ProtoAwgParams::default();
    }
    ProtoAwgParams {
        qlen: 0,
        jc: u32::from(a.jc),
        jmin: u32::from(a.jmin),
        jmax: u32::from(a.jmax),
        s1: 0,
        s2: 0,
        s3: 0,
        s4: 0,
        h1: "1".to_owned(),
        h2: "2".to_owned(),
        h3: "3".to_owned(),
        h4: "4".to_owned(),
        i1: a.i1.clone(),
        i2: a.i2.clone(),
        i3: a.i3.clone(),
        i4: a.i4.clone(),
        i5: a.i5.clone(),
        header_protection_key: String::new(),
        content_padding_addition: a.content_padding.trim().to_owned(),
        rekey_after_time: if a.timing_jitter { WARP_REKEY_AFTER_TIME.to_owned() } else { String::new() },
        rekey_timeout: if a.timing_jitter { WARP_REKEY_TIMEOUT.to_owned() } else { String::new() },
        reject_after_time: if a.timing_jitter { WARP_REJECT_AFTER_TIME.to_owned() } else { String::new() },
        keepalive_timeout: if a.timing_jitter { WARP_KEEPALIVE_TIMEOUT.to_owned() } else { String::new() },
        max_handshake_attempts: if a.timing_jitter {
            WARP_MAX_HANDSHAKE_ATTEMPTS.to_owned()
        } else {
            String::new()
        },
        random_trailers: a.random_trailers,
        disable_cookies: a.disable_cookies,
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateInterface {
    private_key: String,
    addresses: Vec<String>,
    mtu: u16,
    dns: Vec<String>,
    awg: ProtoAwgParams,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreatePeer {
    public_key: String,
    endpoint: String,
    allowed_ips: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    persistent_keepalive: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateBody {
    name: String,
    backend: &'static str,
    default_route: bool,
    wan: &'static str,
    interface: CreateInterface,
    peer: CreatePeer,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct EditInterface {
    addresses: Vec<String>,
    mtu: u16,
    dns: Vec<String>,
    awg: ProtoAwgParams,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct EditPeer {
    public_key: String,
    endpoint: String,
    allowed_ips: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    persistent_keepalive: Option<String>,
}

/// Тело `PUT /tunnels/{id}` для смены эндпоинта/пира/маскировки.
#[derive(Debug, Serialize)]
pub struct EditSwapBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    interface: Option<EditInterface>,
    peer: EditPeer,
}

/// Разбирает сгенерированный `.conf` в тело `POST /tunnels` (MODULES.md §1).
///
/// Текст ошибки никогда не содержит значений `PrivateKey`/`PresharedKey`.
pub fn conf_to_create_body(name: &str, mode: TargetMode, conf: &str) -> Result<Value, FreeVpnError> {
    let mut section = String::new();
    let mut kv: BTreeMap<(String, String), String> = BTreeMap::new();
    for raw_line in conf.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        kv.insert((section.clone(), k.trim().to_ascii_lowercase()), v.trim().to_owned());
    }
    let get = |sec: &str, key: &str| kv.get(&(sec.to_owned(), key.to_owned())).cloned();
    let bad = |what: &str| FreeVpnError::InvalidInput(format!("конфигурация туннеля: некорректное поле {what}"));

    let private_key = get("interface", "privatekey").filter(|s| !s.is_empty()).ok_or_else(|| bad("PrivateKey"))?;
    let address = get("interface", "address").filter(|s| !s.is_empty()).ok_or_else(|| bad("Address"))?;
    let addresses = address
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if addresses.is_empty() {
        return Err(bad("Address"));
    }
    let mtu = match get("interface", "mtu") {
        Some(v) => v.parse::<u16>().map_err(|_| bad("MTU"))?,
        None => warp::DEFAULT_MTU,
    };
    let dns = get("interface", "dns")
        .map(|v| {
            v.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .filter_map(|s| s.parse::<std::net::IpAddr>().ok().map(|ip| ip.to_string()))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let p_u32 = |key: &str| -> Result<u32, FreeVpnError> {
        match get("interface", key) {
            Some(v) if !v.is_empty() => v.parse::<u32>().map_err(|_| bad(key)),
            _ => Ok(0),
        }
    };
    let on = |key: &str| -> bool {
        get("interface", key).is_some_and(|v| {
            let low = v.to_ascii_lowercase();
            matches!(low.as_str(), "on" | "true" | "yes" | "1")
        })
    };
    let text = |key: &str| get("interface", key).unwrap_or_default();
    let awg = ProtoAwgParams {
        qlen: 0,
        jc: p_u32("jc")?,
        jmin: p_u32("jmin")?,
        jmax: p_u32("jmax")?,
        s1: p_u32("s1")?,
        s2: p_u32("s2")?,
        s3: p_u32("s3")?,
        s4: p_u32("s4")?,
        h1: text("h1"),
        h2: text("h2"),
        h3: text("h3"),
        h4: text("h4"),
        i1: text("i1"),
        i2: text("i2"),
        i3: text("i3"),
        i4: text("i4"),
        i5: text("i5"),
        header_protection_key: text("headerprotectionkey"),
        content_padding_addition: text("contentpaddingaddition"),
        rekey_after_time: text("rekeyaftertime"),
        rekey_timeout: text("rekeytimeout"),
        reject_after_time: text("rejectaftertime"),
        keepalive_timeout: text("keepalivetimeout"),
        max_handshake_attempts: text("maxhandshakeattempts"),
        random_trailers: on("randomtrailers"),
        disable_cookies: on("disablecookies"),
    };
    let peer_public_key = get("peer", "publickey")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad("PublicKey"))?;
    let endpoint = get("peer", "endpoint")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad("Endpoint"))?;
    let allowed_ips = get("peer", "allowedips")
        .map(|v| {
            v.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| vec!["0.0.0.0/0".to_owned()]);
    let persistent_keepalive = get("peer", "persistentkeepalive").filter(|s| !s.is_empty());
    if let Some(k) = &persistent_keepalive
        && k != "25"
        && k != WARP_JITTER_KEEPALIVE
    {
        return Err(bad("PersistentKeepalive"));
    }
    let body = CreateBody {
        name: name.trim().to_owned(),
        backend: backend_of(mode),
        default_route: false,
        wan: "auto",
        interface: CreateInterface {
            private_key,
            addresses,
            mtu,
            dns,
            awg,
        },
        peer: CreatePeer {
            public_key: peer_public_key,
            endpoint,
            allowed_ips,
            persistent_keepalive,
        },
    };
    serde_json::to_value(&body).map_err(|e| FreeVpnError::InvalidInput(format!("сериализация тела туннеля: {e}")))
}

/// Собирает тело `PUT /tunnels/{id}` для смены эндпоинта/пира/маскировки без потери чужих полей.
pub fn build_swap_body(t: &Tunnel, endpoint: &str, opts: &SwapOptions) -> EditSwapBody {
    let clears_wg = opts.protocol == Some(Protocol::Wg);
    let interface = if clears_wg || opts.awg.is_some() {
        let awg = if clears_wg {
            ProtoAwgParams::default()
        } else {
            opts.awg
                .as_ref()
                .map(|a| proto_awg_from_warp(a, opts.protocol))
                .unwrap_or_default()
        };
        Some(EditInterface {
            addresses: t.interface.addresses.clone(),
            mtu: t.interface.mtu,
            dns: t.interface.dns.iter().map(|d| d.to_string()).collect(),
            awg,
        })
    } else {
        None
    };
    EditSwapBody {
        interface,
        peer: EditPeer {
            public_key: opts
                .peer_public_key
                .clone()
                .filter(|k| !k.trim().is_empty())
                .unwrap_or_else(|| t.peer.public_key.clone()),
            endpoint: endpoint.to_owned(),
            allowed_ips: t.peer.allowed_ips.clone(),
            persistent_keepalive: t.peer.persistent_keepalive.clone(),
        },
    }
}

/// Ошибка записи в ядро с различением точного отказа и неопределённого сбоя.
#[derive(Debug)]
pub enum CoreWriteError {
    Definite(FreeVpnError),
    Ambiguous(FreeVpnError),
}

impl CoreWriteError {
    pub fn into_error(self) -> FreeVpnError {
        match self {
            Self::Definite(e) | Self::Ambiguous(e) => e,
        }
    }
}

/// Ошибка чтения списка/карточки туннеля у ядра (B19, B44).
pub fn read_error(e: CoreError) -> FreeVpnError {
    FreeVpnError::TunnelsUnavailable(format!("туннели ядра недоступны: {e}"))
}

/// Классифицирует отказ `POST`/`PUT /tunnels`: 4xx — однозначный отказ, обрыв/5xx — неопределённый.
pub fn write_error(e: CoreError) -> CoreWriteError {
    match e {
        CoreError::Api { status, body } if (400..500).contains(&status) => {
            let msg = format!("{}: {}", body.code, body.message);
            let err = match status {
                403 if body.code == "not_owned" => FreeVpnError::NotOwned(msg),
                409 => FreeVpnError::Conflict(msg),
                _ => FreeVpnError::InvalidInput(msg),
            };
            CoreWriteError::Definite(err)
        }
        other => CoreWriteError::Ambiguous(FreeVpnError::TunnelsUnavailable(format!(
            "ядро не подтвердило изменение туннеля: {other}"
        ))),
    }
}

/// Свежий `GET /tunnels` и снимок для доменной логики.
pub async fn snapshot(core: &Core, data: &ModuleData) -> Result<SnapshotDir, FreeVpnError> {
    let raw = core.tunnels().await.map_err(read_error)?;
    Ok(SnapshotDir::from_core(raw, data))
}

/// Служебная ссылка на созданный ядром туннель (ядро возвращает только `id`).
pub fn created_tunnel_ref(mode: TargetMode, id: &str, name: &str) -> TunnelRef {
    TunnelRef {
        mode,
        id: id.to_owned(),
        name: name.to_owned(),
        iface: String::new(),
        endpoint: String::new(),
        address_v4: String::new(),
        local_public_key: String::new(),
        peer_public_key: String::new(),
        is_warp: false,
        is_proton: false,
        running: false,
        protected: false,
        protect_reason: String::new(),
    }
}

/// Разбирает строку id туннеля для `PUT /tunnels/{id}`.
pub fn tunnel_id(id: &str) -> Result<TunnelId, FreeVpnError> {
    id.parse::<TunnelId>()
        .map_err(|_| FreeVpnError::InvalidInput(format!("некорректный id туннеля {id:?}")))
}

/// Инвалидация ресурса; отказ публикации — только `W` (изменение уже произошло).
pub async fn publish_resource(core: &Core, resource: &str, reason: &str) {
    let p = Publish::Invalidate {
        resource: resource.to_owned(),
        reason: reason.to_owned(),
    };
    if let Err(e) = core.publish(&p).await {
        log::warn(format_args!("событие {resource} ({reason}) не опубликовано: {e}"));
    }
}

/// Поток данных события `freevpn.swap`; секретов не содержит.
pub async fn publish_swap(core: &Core, event: &warp::SwapEvent) {
    let data = serde_json::to_value(event).unwrap_or(Value::Null);
    let p = Publish::Stream {
        stream: "freevpn.swap".to_owned(),
        data,
    };
    if let Err(e) = core.publish(&p).await {
        log::warn(format_args!("событие freevpn.swap не опубликовано: {e}"));
    }
}

/// Безопасный предел полезной нагрузки одного потокового события (MODULES.md §2: <= 16 КиБ).
const MAX_STREAM_EVENT_BYTES: usize = 15 * 1024;

/// Публикует снимок сканирования в поток `freevpn.scan` с гарантией размера <= 16 КиБ.
pub async fn publish_scan_stream(core: &Core, status: &crate::scanner::ScanStatus) {
    let mut bounded = status.clone();
    let mut data = serde_json::to_value(&bounded).unwrap_or(Value::Null);
    if serde_json::to_vec(&data).map_or(true, |b| b.len() > MAX_STREAM_EVENT_BYTES) {
        for hit in &mut bounded.hits {
            hit.awg = None;
        }
        while !bounded.hits.is_empty() {
            data = serde_json::to_value(&bounded).unwrap_or(Value::Null);
            if serde_json::to_vec(&data).is_ok_and(|b| b.len() <= MAX_STREAM_EVENT_BYTES) {
                break;
            }
            let next_len = bounded.hits.len() / 2;
            bounded.hits.truncate(next_len);
        }
        data = serde_json::to_value(&bounded).unwrap_or(Value::Null);
    }
    let p = Publish::Stream {
        stream: crate::api::STREAM_SCAN.to_owned(),
        data,
    };
    if let Err(e) = core.publish(&p).await {
        log::warn(format_args!("событие freevpn.scan не опубликовано: {e}"));
    }
}

/// Публикует снимок `find-junk` в поток `freevpn.find_junk` с гарантией размера <= 16 КиБ.
pub async fn publish_find_junk_stream(core: &Core, status: &crate::scanner::FindJunkStatus) {
    let mut bounded = status.clone();
    let mut data = serde_json::to_value(&bounded).unwrap_or(Value::Null);
    if serde_json::to_vec(&data).map_or(true, |b| b.len() > MAX_STREAM_EVENT_BYTES) {
        let strip_i = |a: &mut crate::scanner::JunkAttempt| {
            a.awg.i1.clear();
            a.awg.i2.clear();
            a.awg.i3.clear();
            a.awg.i4.clear();
            a.awg.i5.clear();
        };
        for att in &mut bounded.attempts {
            strip_i(att);
        }
        if let Some(best) = &mut bounded.best {
            strip_i(best);
        }
        while !bounded.attempts.is_empty() {
            data = serde_json::to_value(&bounded).unwrap_or(Value::Null);
            if serde_json::to_vec(&data).is_ok_and(|b| b.len() <= MAX_STREAM_EVENT_BYTES) {
                break;
            }
            let keep = bounded.attempts.len() / 2;
            let drop_prefix = bounded.attempts.len().saturating_sub(keep);
            bounded.attempts.drain(..drop_prefix);
        }
        data = serde_json::to_value(&bounded).unwrap_or(Value::Null);
    }
    let p = Publish::Stream {
        stream: crate::api::STREAM_FIND_JUNK.to_owned(),
        data,
    };
    if let Err(e) = core.publish(&p).await {
        log::warn(format_args!("событие freevpn.find_junk не опубликовано: {e}"));
    }
}

/// Заглушка API Cloudflare для путей, где сетевой транспорт не вызывается (создание с
/// `reuse_account=true`). Любое обращение к сети честно завершается отказом, не имитацией.
pub struct UnavailableWarpApi;

impl WarpApiClient for UnavailableWarpApi {
    fn register_new(&mut self, _pub_key: &str, _priv_key: &str, _relay_base: &str) -> Result<WarpAccount, CloudflareApiError> {
        Err(unavailable())
    }

    fn rotate_key(&mut self, _existing: &WarpAccount, _new_pub_key: &str, _new_priv_key: &str) -> Result<WarpAccount, CloudflareApiError> {
        Err(unavailable())
    }

    fn put_license(&mut self, _account: &WarpAccount, _license: &str) -> Result<warp::AccountMeta, CloudflareApiError> {
        Err(unavailable())
    }

    fn get_account_meta(&mut self, _account: &WarpAccount) -> Result<warp::AccountMeta, CloudflareApiError> {
        Err(unavailable())
    }

    fn delete_registration(&mut self, _account: &WarpAccount) -> Result<(), CloudflareApiError> {
        Err(unavailable())
    }
}

fn unavailable() -> CloudflareApiError {
    CloudflareApiError {
        status: 503,
        body: "HTTPS-транспорт awgm-fetch недоступен".to_owned(),
        cf_code: 0,
        cf_message: String::new(),
        is_license_request: false,
    }
}
