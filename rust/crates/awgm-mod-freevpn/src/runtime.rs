//! Адаптер рантайма к ядру (`MODULES.md` §1): чтение/создание/правка туннелей
//! через `awgm_proto::Core`, сборка тел `POST/PUT /tunnels` и публикация событий.

use std::collections::{BTreeMap, BTreeSet};

use awgm_proto::core::{Core, CoreError};
use awgm_proto::events::Publish;
use awgm_proto::ndms::IfaceOut;
use awgm_proto::tunnel::{
    AwgParams as ProtoAwgParams, Backend, Tunnel, TunnelId, TunnelState,
};
use serde::Serialize;
use serde_json::Value;

use crate::data::ModuleData;
use crate::error::FreeVpnError;
use crate::get_warp::GetWarpStatus;
use crate::log;
use crate::scanner::{FindJunkStatus, ScanStatus};
use crate::warp::{
    self, AwgParams as WarpAwgParams, DEFAULT_MTU, DEFAULT_TUNNEL_IPV4, ObfuscationSource,
    Protocol, RouteRef, SwapOptions, TargetMode, TargetsSnapshot, TunnelRef, WARP_JITTER_KEEPALIVE,
    WARP_KEEPALIVE_TIMEOUT, WARP_MAX_HANDSHAKE_ATTEMPTS, WARP_PEER_PUBLIC_KEY,
    WARP_REJECT_AFTER_TIME, WARP_REKEY_AFTER_TIME, WARP_REKEY_TIMEOUT, WarpCreatePlan,
};

/// Снимок туннелей ядра, собранный свежим `GET /tunnels` (и опционально NDMS-маршрутами).
#[derive(Debug, Clone)]
pub struct SnapshotDir {
    raw: Vec<Tunnel>,
    tunnels: Vec<TunnelRef>,
    sources: Vec<ObfuscationSource>,
    used_ipv4: Vec<String>,
    wan_routes: Vec<RouteRef>,
    default_wan: String,
}

fn is_vpn_or_local_kernel(name: &str) -> bool {
    name == "lo"
        || name.starts_with("br")
        || name.starts_with("opkgtun")
        || name.starts_with("awg")
        || name.starts_with("nwg")
        || name.starts_with("wg")
        || name.starts_with("wireguard")
        || name.starts_with("ipsec")
        || name.starts_with("sstp")
        || name.starts_with("openvpn")
        || name.starts_with("proxy")
        || name.starts_with("t2s")
}

fn is_wan_ndms_iface(iface: &IfaceOut, kernel: &str, tunnel_kernels: &BTreeSet<String>) -> bool {
    if tunnel_kernels.contains(kernel) || is_vpn_or_local_kernel(kernel) {
        return false;
    }
    !matches!(
        iface.r#type.as_str(),
        "Wireguard"
            | "OpkgTun"
            | "Proxy"
            | "Bridge"
            | "Port"
            | "AccessPoint"
            | "WifiMaster"
            | "Vlan"
            | "Loopback"
            | "Null"
    )
}

/// Извлекает имя интерфейса маршрута по умолчанию (`0.0.0.0/0` или `default`) из ответа
/// `GET /ndms/rci/show/ip/route`.
pub fn parse_default_route_iface(val: &Value) -> Option<String> {
    let entries = val
        .as_array()
        .or_else(|| val.get("route").and_then(Value::as_array))?;
    for entry in entries {
        let dest = entry
            .get("destination")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if dest != "0.0.0.0/0" && dest != "default" {
            continue;
        }
        if entry.get("reject").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let iface = entry
            .get("interface")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if !iface.is_empty() {
            return Some(iface.to_owned());
        }
    }
    None
}

impl SnapshotDir {
    pub fn from_core(raw: Vec<Tunnel>, data: &ModuleData) -> Self {
        Self::from_core_with_ndms(raw, data, &[], None)
    }

    pub fn from_core_with_ndms(
        raw: Vec<Tunnel>,
        data: &ModuleData,
        ndms_ifaces: &[IfaceOut],
        default_route_ndms: Option<&str>,
    ) -> Self {
        let mut tunnels = Vec::with_capacity(raw.len());
        let mut sources = Vec::with_capacity(raw.len());
        let mut used_ipv4 = Vec::new();
        let mut tunnel_kernels = BTreeSet::new();
        let mut tunnel_ndms_to_kernel = BTreeMap::new();
        for t in &raw {
            let id = t.id.to_string();
            let mode = mode_of(t.backend);
            let account = data
                .tunnel_accounts
                .iter()
                .find(|ta| ta.tunnel_id == id && ta.tunnel_mode == mode);
            let owned = data.is_owned(&id)
                || t.created_by
                    .as_ref()
                    .is_some_and(|m| m.as_str() == crate::api::NAME);
            let is_warp = account.is_some()
                || t.peer.public_key == WARP_PEER_PUBLIC_KEY
                || (owned
                    && data
                        .account
                        .as_ref()
                        .is_some_and(|a| a.peer_public_key == t.peer.public_key));
            let protected = !owned && is_warp;
            // Для маршрутизации awgm-fetch и awgm-warpscout нужно имя интерфейса ядра (link.kernel).
            let iface = t.link.as_ref().map(|l| l.kernel.clone()).unwrap_or_default();
            if let Some(link) = &t.link {
                let k = warp::sanitize_iface_name(&link.kernel);
                if !k.is_empty() {
                    tunnel_kernels.insert(k.clone());
                    if !link.ndms.trim().is_empty() {
                        tunnel_ndms_to_kernel.insert(link.ndms.trim().to_owned(), k);
                    }
                }
            }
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
                local_public_key: t.public_key.clone().unwrap_or_default(),
                peer_public_key: t.peer.public_key.clone(),
                is_warp,
                owned,
                running,
                default_route: t.default_route,
                protected,
                protect_reason: if protected {
                    "туннель создан не модулем freevpn".to_owned()
                } else {
                    String::new()
                },
            });
        }

        let mut ndms_to_kernel = BTreeMap::new();
        for i in ndms_ifaces {
            if let Some(raw_k) = i.kernel.as_deref() {
                let k = warp::sanitize_iface_name(raw_k);
                if !k.is_empty() && !i.id.trim().is_empty() {
                    ndms_to_kernel.insert(i.id.trim().to_owned(), k);
                }
            }
        }

        let mut default_wan = String::new();
        if let Some(route_iface) = default_route_ndms.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(k) = ndms_to_kernel
                .get(route_iface)
                .or_else(|| tunnel_ndms_to_kernel.get(route_iface))
            {
                default_wan = k.clone();
            } else if tunnel_kernels.contains(route_iface)
                || ndms_ifaces
                    .iter()
                    .any(|i| i.kernel.as_deref() == Some(route_iface))
            {
                default_wan = warp::sanitize_iface_name(route_iface);
            }
        }
        if default_wan.is_empty() {
            for t in &raw {
                if t.state == TunnelState::Running
                    && let Some(wan_id) = t.active_wan.as_deref()
                    && let Some(k) = ndms_to_kernel.get(wan_id.trim())
                {
                    default_wan = k.clone();
                    break;
                }
            }
        }

        let mut wan_routes = Vec::new();
        let mut seen_wan = BTreeSet::new();
        for i in ndms_ifaces {
            let Some(raw_k) = i.kernel.as_deref() else {
                continue;
            };
            let kernel = warp::sanitize_iface_name(raw_k);
            if kernel.is_empty() || !is_wan_ndms_iface(i, &kernel, &tunnel_kernels) {
                continue;
            }
            if !seen_wan.insert(kernel.clone()) {
                continue;
            }
            let is_def = !default_wan.is_empty() && kernel == default_wan;
            let up = i.state == "up"
                && i.conf != "disabled"
                && (i.link_up || !i.address.trim().is_empty() || is_def);
            let label = if !i.description.trim().is_empty() {
                i.description.trim().to_owned()
            } else if !i.id.trim().is_empty() {
                i.id.trim().to_owned()
            } else {
                kernel.clone()
            };
            wan_routes.push(RouteRef {
                name: kernel,
                label,
                kind: "wan".to_owned(),
                up,
                default_route: is_def,
                tunnel_id: String::new(),
                tunnel_mode: TargetMode::Kernel,
            });
        }
        if default_wan.is_empty()
            && let Some(first_up) = wan_routes.iter_mut().find(|w| w.up)
        {
            first_up.default_route = true;
            default_wan = first_up.name.clone();
        }

        Self {
            raw,
            tunnels,
            sources,
            used_ipv4,
            wan_routes,
            default_wan,
        }
    }

    pub fn tunnels(&self) -> &[TunnelRef] {
        &self.tunnels
    }

    pub fn used_ipv4(&self) -> &[String] {
        &self.used_ipv4
    }

    pub fn default_wan(&self) -> &str {
        &self.default_wan
    }

    pub fn get_tunnel(&self, mode: TargetMode, id: &str) -> Result<TunnelRef, FreeVpnError> {
        self.tunnels
            .iter()
            .find(|t| t.id == id && t.mode == mode)
            .cloned()
            .ok_or_else(|| FreeVpnError::InvalidInput(format!("туннель {id} не найден")))
    }

    pub fn raw_tunnel(&self, mode: TargetMode, id: &str) -> Option<Tunnel> {
        self.raw
            .iter()
            .find(|t| t.id.to_string() == id && mode_of(t.backend) == mode)
            .cloned()
    }

    pub fn into_targets_snapshot(self) -> TargetsSnapshot {
        warp::list_targets(
            self.tunnels,
            self.sources,
            &self.used_ipv4,
            self.wan_routes,
            &self.default_wan,
        )
    }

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

    /// Ищет незавершённое создание только по `createdBy == "freevpn"` и отсутствию в `exclude_ids`
    /// (незавершённое создание всегда одно, туннель могли переименовать или изменить).
    pub fn find_created_tunnel(&self, exclude_ids: &BTreeSet<String>) -> Option<TunnelRef> {
        self.raw.iter().find_map(|raw| {
            let id = raw.id.to_string();
            let is_creator = raw
                .created_by
                .as_ref()
                .is_some_and(|m| m.as_str() == crate::api::NAME);
            if !is_creator || exclude_ids.contains(&id) {
                return None;
            }
            self.tunnels.iter().find(|t| t.id == id).cloned()
        })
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

/// Преобразует параметры обфускации ядра в доменные (`targets.obfuscationSources`).
pub fn warp_awg_from_proto(p: &ProtoAwgParams) -> WarpAwgParams {
    let u16c = |v: u32| v.min(u32::from(u16::MAX)) as u16;
    let has_sig = !p.i1.is_empty()
        || !p.i2.is_empty()
        || !p.i3.is_empty()
        || !p.i4.is_empty()
        || !p.i5.is_empty();
    WarpAwgParams {
        signature_profile: if has_sig {
            "custom".to_owned()
        } else {
            "none".to_owned()
        },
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
    }
}

/// Преобразует доменные параметры маскировки в поле `awg` тела `POST`/`PUT /tunnels`.
pub fn proto_awg_from_warp(a: &WarpAwgParams, protocol: Option<Protocol>) -> ProtoAwgParams {
    if protocol == Some(Protocol::Wg) {
        return ProtoAwgParams::default();
    }
    let (jc, jmin, jmax) = if a.jc > 0 {
        (u32::from(a.jc), u32::from(a.jmin), u32::from(a.jmax))
    } else {
        (0, 0, 0)
    };
    ProtoAwgParams {
        qlen: 0,
        jc,
        jmin,
        jmax,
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
        rekey_after_time: if a.timing_jitter {
            WARP_REKEY_AFTER_TIME.to_owned()
        } else {
            String::new()
        },
        rekey_timeout: if a.timing_jitter {
            WARP_REKEY_TIMEOUT.to_owned()
        } else {
            String::new()
        },
        reject_after_time: if a.timing_jitter {
            WARP_REJECT_AFTER_TIME.to_owned()
        } else {
            String::new()
        },
        keepalive_timeout: if a.timing_jitter {
            WARP_KEEPALIVE_TIMEOUT.to_owned()
        } else {
            String::new()
        },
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
    enabled: bool,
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

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditSwapBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    interface: Option<EditInterface>,
    peer: EditPeer,
}

/// Собирает тело `POST /tunnels` напрямую из плана создания (без промежуточного `.conf`).
pub fn build_create_body(plan: &WarpCreatePlan) -> Result<Value, FreeVpnError> {
    let acct = plan.tunnel_account();
    let mut addr = plan.address_v4().trim().to_owned();
    if addr.is_empty() {
        addr = DEFAULT_TUNNEL_IPV4.to_owned();
    }
    if !addr.contains('/') {
        addr.push_str("/32");
    }
    let peer_public_key = if acct.peer_public_key.is_empty() {
        WARP_PEER_PUBLIC_KEY.to_owned()
    } else {
        acct.peer_public_key.clone()
    };
    let persistent_keepalive = Some(
        if plan.protocol() != Protocol::Wg
            && plan.mode() == TargetMode::Kernel
            && plan.awg().timing_jitter
        {
            WARP_JITTER_KEEPALIVE.to_owned()
        } else {
            "25".to_owned()
        },
    );
    let body = CreateBody {
        name: plan.name().trim().to_owned(),
        // Туннель создаёт пользователь кнопкой — он ждёт его работающим.
        enabled: true,
        backend: backend_of(plan.mode()),
        default_route: false,
        wan: "auto",
        interface: CreateInterface {
            private_key: acct.private_key.clone(),
            addresses: vec![addr],
            mtu: DEFAULT_MTU,
            dns: vec!["1.1.1.1".to_owned(), "1.0.0.1".to_owned()],
            awg: proto_awg_from_warp(plan.awg(), Some(plan.protocol())),
        },
        peer: CreatePeer {
            public_key: peer_public_key,
            endpoint: plan.endpoint().to_owned(),
            allowed_ips: vec!["0.0.0.0/0".to_owned()],
            persistent_keepalive,
        },
    };
    serde_json::to_value(&body)
        .map_err(|e| FreeVpnError::InvalidInput(format!("сериализация тела туннеля: {e}")))
}

/// Собирает тело `PUT /tunnels/{id}` без потери посторонних полей туннеля, включая `qlen` и `name`.
pub fn build_swap_body(
    t: &Tunnel,
    endpoint: &str,
    new_name: Option<&str>,
    opts: &SwapOptions,
) -> EditSwapBody {
    let clears_wg = opts.protocol == Some(Protocol::Wg);
    let interface = if clears_wg || opts.awg.is_some() {
        let awg = if clears_wg {
            ProtoAwgParams {
                qlen: t.interface.awg.qlen,
                ..ProtoAwgParams::default()
            }
        } else {
            opts.awg
                .as_ref()
                .map(|a| {
                    let mut p = proto_awg_from_warp(a, opts.protocol);
                    p.qlen = t.interface.awg.qlen;
                    p
                })
                .unwrap_or_else(|| t.interface.awg.clone())
        };
        Some(EditInterface {
            addresses: t.interface.addresses.clone(),
            mtu: t.interface.mtu,
            dns: t.interface.dns.iter().map(ToString::to_string).collect(),
            awg,
        })
    } else {
        None
    };
    EditSwapBody {
        name: new_name.map(str::to_owned),
        interface,
        peer: EditPeer {
            public_key: t.peer.public_key.clone(),
            endpoint: endpoint.to_owned(),
            allowed_ips: t.peer.allowed_ips.clone(),
            persistent_keepalive: t.peer.persistent_keepalive.clone(),
        },
    }
}

#[derive(Debug)]
pub enum CoreWriteError {
    Definite(FreeVpnError),
    Ambiguous(FreeVpnError),
}

pub fn read_error(e: CoreError) -> FreeVpnError {
    FreeVpnError::TunnelsUnavailable(format!("туннели ядра недоступны: {e}"))
}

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

pub async fn snapshot(core: &Core, data: &ModuleData) -> Result<SnapshotDir, FreeVpnError> {
    let raw = core.tunnels().await.map_err(read_error)?;
    Ok(SnapshotDir::from_core(raw, data))
}

/// Свежий снимок туннелей, WAN-интерфейсов (`GET /ndms/interfaces`) и маршрута по умолчанию
/// (`GET /ndms/rci/show/ip/route`) на момент решения — без кэша и TTL.
pub async fn snapshot_with_routes(
    core: &Core,
    data: &ModuleData,
) -> Result<SnapshotDir, FreeVpnError> {
    let raw = core.tunnels().await.map_err(read_error)?;
    let ndms_ifaces = match core.ndms_interfaces().await {
        Ok(list) => list,
        Err(CoreError::Api { status: 404, .. }) => Vec::new(),
        Err(e) => {
            log::warn(format_args!("список интерфейсов NDMS недоступен: {e}"));
            Vec::new()
        }
    };
    let default_route_ndms = match core.ndms_rci("show/ip/route").await {
        Ok(val) => parse_default_route_iface(&val),
        Err(CoreError::Api { status: 404, .. }) => None,
        Err(e) => {
            log::warn(format_args!(
                "маршрут по умолчанию NDMS недоступен: {e}"
            ));
            None
        }
    };
    Ok(SnapshotDir::from_core_with_ndms(
        raw,
        data,
        &ndms_ifaces,
        default_route_ndms.as_deref(),
    ))
}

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
        is_warp: true,
        owned: true,
        running: false,
        default_route: false,
        protected: false,
        protect_reason: String::new(),
    }
}

pub fn tunnel_id(id: &str) -> Result<TunnelId, FreeVpnError> {
    id.parse::<TunnelId>()
        .map_err(|_| FreeVpnError::InvalidInput(format!("некорректный id туннеля {id:?}")))
}

pub async fn publish_resource(core: &Core, resource: &str, reason: &str) {
    let p = Publish::Invalidate {
        resource: resource.to_owned(),
        reason: reason.to_owned(),
    };
    if let Err(e) = core.publish(&p).await {
        log::warn(format_args!(
            "событие {resource} ({reason}) не опубликовано: {e}"
        ));
    }
}

/// Потолок тела события `POST /events` в ядре (`MODULES.md` §2).
pub const MAX_EVENT_BODY_BYTES: usize = 16 * 1024;

fn truncate_utf8_bytes(s: &mut String, max_bytes: usize) {
    if s.len() <= max_bytes {
        return;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
}

/// Собирает событие потока `freevpn.scan` с гарантированным укладыванием в 16 КиБ (`MODULES.md` §2).
pub fn bounded_scan_stream_event(status: &ScanStatus) -> Option<Publish> {
    let mut trimmed = status.clone();
    loop {
        let data = serde_json::to_value(&trimmed).ok()?;
        let p = Publish::Stream {
            stream: crate::api::STREAM_SCAN.to_owned(),
            data,
        };
        if serde_json::to_vec(&p).is_ok_and(|v| v.len() <= MAX_EVENT_BODY_BYTES) {
            return Some(p);
        }
        if trimmed.hits.is_empty() {
            truncate_utf8_bytes(&mut trimmed.error, 256);
            let data = serde_json::to_value(&trimmed).ok()?;
            let p = Publish::Stream {
                stream: crate::api::STREAM_SCAN.to_owned(),
                data,
            };
            return serde_json::to_vec(&p)
                .ok()
                .filter(|v| v.len() <= MAX_EVENT_BODY_BYTES)
                .map(|_| p);
        }
        let next_len = trimmed.hits.len() / 2;
        trimmed.hits.truncate(next_len);
    }
}

/// Собирает событие потока `freevpn.find_junk` с гарантированным укладыванием в 16 КиБ (`MODULES.md` §2).
pub fn bounded_find_junk_stream_event(status: &FindJunkStatus) -> Option<Publish> {
    let mut trimmed = status.clone();
    loop {
        let data = serde_json::to_value(&trimmed).ok()?;
        let p = Publish::Stream {
            stream: crate::api::STREAM_FIND_JUNK.to_owned(),
            data,
        };
        if serde_json::to_vec(&p).is_ok_and(|v| v.len() <= MAX_EVENT_BODY_BYTES) {
            return Some(p);
        }
        if trimmed.attempts.is_empty() {
            truncate_utf8_bytes(&mut trimmed.error, 256);
            let data = serde_json::to_value(&trimmed).ok()?;
            let p = Publish::Stream {
                stream: crate::api::STREAM_FIND_JUNK.to_owned(),
                data,
            };
            return serde_json::to_vec(&p)
                .ok()
                .filter(|v| v.len() <= MAX_EVENT_BODY_BYTES)
                .map(|_| p);
        }
        let keep = trimmed.attempts.len() / 2;
        let drop_prefix = trimmed.attempts.len() - keep;
        trimmed.attempts.drain(..drop_prefix);
    }
}

pub async fn publish_scan_stream(core: &Core, status: &ScanStatus) {
    let Some(p) = bounded_scan_stream_event(status) else {
        log::warn("событие потока freevpn.scan превышает 16 КиБ и пропущено");
        return;
    };
    if let Err(e) = core.publish(&p).await {
        log::warn(format_args!(
            "поток {} не опубликован: {e}",
            crate::api::STREAM_SCAN
        ));
    }
}

pub async fn publish_find_junk_stream(core: &Core, status: &FindJunkStatus) {
    let Some(p) = bounded_find_junk_stream_event(status) else {
        log::warn("событие потока freevpn.find_junk превышает 16 КиБ и пропущено");
        return;
    };
    if let Err(e) = core.publish(&p).await {
        log::warn(format_args!(
            "поток {} не опубликован: {e}",
            crate::api::STREAM_FIND_JUNK
        ));
    }
}

/// Собирает событие потока `freevpn.get_warp` с гарантированным укладыванием в 16 КиБ (`MODULES.md` §2).
pub fn bounded_get_warp_stream_event(status: &GetWarpStatus) -> Option<Publish> {
    let mut trimmed = status.clone();
    let check = |st: &GetWarpStatus| -> Option<Publish> {
        let data = serde_json::to_value(st).ok()?;
        let p = Publish::Stream {
            stream: crate::api::STREAM_GET_WARP.to_owned(),
            data,
        };
        serde_json::to_vec(&p)
            .ok()
            .filter(|v| v.len() <= MAX_EVENT_BODY_BYTES)
            .map(|_| p)
    };
    if let Some(p) = check(&trimmed) {
        return Some(p);
    }
    truncate_utf8_bytes(&mut trimmed.error, 256);
    if let Some(p) = check(&trimmed) {
        return Some(p);
    }
    trimmed.selected_awg = None;
    if let Some(hit) = trimmed.selected_hit.as_mut() {
        hit.awg = None;
    }
    check(&trimmed)
}

pub async fn publish_get_warp_stream(core: &Core, status: &GetWarpStatus) {
    let Some(p) = bounded_get_warp_stream_event(status) else {
        log::warn("событие потока freevpn.get_warp превышает 16 КиБ и пропущено");
        return;
    };
    if let Err(e) = core.publish(&p).await {
        log::warn(format_args!(
            "поток {} не опубликован: {e}",
            crate::api::STREAM_GET_WARP
        ));
    }
}
