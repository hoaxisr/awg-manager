//! Адаптер рантайма к ядру (`MODULES.md` §1): чтение/создание/правка туннелей
//! через `awgm_proto::Core`, сборка тел `POST/PUT /tunnels` и публикация событий.

use std::collections::{BTreeMap, BTreeSet};

use awgm_proto::core::{Core, CoreError};
use awgm_proto::events::Publish;
use awgm_proto::tunnel::{
    AwgParams as ProtoAwgParams, Backend, Tunnel, TunnelId, TunnelState,
};
use serde::Serialize;
use serde_json::Value;

use crate::data::ModuleData;
use crate::error::FreeVpnError;
use crate::log;
use crate::warp::{
    self, AwgParams as WarpAwgParams, ObfuscationSource, Protocol, SwapOptions, TargetMode,
    TunnelDirectory, TunnelKeyRef, TunnelRef, WARP_JITTER_KEEPALIVE, WARP_KEEPALIVE_TIMEOUT,
    WARP_MAX_HANDSHAKE_ATTEMPTS, WARP_PEER_PUBLIC_KEY, WARP_REJECT_AFTER_TIME,
    WARP_REKEY_AFTER_TIME, WARP_REKEY_TIMEOUT,
};

/// Снимок туннелей ядра, собранный свежим `GET /tunnels` в момент операции.
///
/// Ядро пока не отдаёт открытый ключ интерфейса туннеля, поэтому `local_public_key`
/// известен только для собственных WARP-туннелей из данных модуля.
#[derive(Debug, Clone)]
pub struct SnapshotDir {
    raw: Vec<Tunnel>,
    tunnels: Vec<TunnelRef>,
    sources: Vec<ObfuscationSource>,
    used_ipv4: Vec<String>,
}

impl SnapshotDir {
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
            let local_public_key = if let Some(ta) = account {
                ta.account.public_key.clone()
            } else if is_warp && owned {
                data.account
                    .as_ref()
                    .map(|a| a.public_key.clone())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let protected = !owned && is_warp;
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
                owned,
                running,
                protected,
                protect_reason: if protected {
                    "туннель создан не модулем freevpn".to_owned()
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

    pub fn raw_tunnel(&self, mode: TargetMode, id: &str) -> Option<Tunnel> {
        self.raw
            .iter()
            .find(|t| t.id.to_string() == id && mode_of(t.backend) == mode)
            .cloned()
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

    pub fn find_created_tunnel(
        &self,
        mode: TargetMode,
        name: &str,
        endpoint: &str,
        peer_public_key: &str,
        exclude_ids: &BTreeSet<String>,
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
            if mode_of(raw.backend) != mode || raw.name != name || raw.peer.endpoint != endpoint {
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
pub struct EditSwapBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    interface: Option<EditInterface>,
    peer: EditPeer,
}

/// Разбирает сгенерированный `.conf` в тело `POST /tunnels` (MODULES.md §1).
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
        kv.insert(
            (section.clone(), k.trim().to_ascii_lowercase()),
            v.trim().to_owned(),
        );
    }
    let get = |sec: &str, key: &str| kv.get(&(sec.to_owned(), key.to_owned())).cloned();
    let bad = |what: &str| {
        FreeVpnError::InvalidInput(format!("конфигурация туннеля: некорректное поле {what}"))
    };

    let private_key = get("interface", "privatekey")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad("PrivateKey"))?;
    let address = get("interface", "address")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad("Address"))?;
    let addresses: Vec<String> = address
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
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
    serde_json::to_value(&body)
        .map_err(|e| FreeVpnError::InvalidInput(format!("сериализация тела туннеля: {e}")))
}

/// Собирает тело `PUT /tunnels/{id}` без потери посторонних полей туннеля.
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
            dns: t.interface.dns.iter().map(ToString::to_string).collect(),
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
