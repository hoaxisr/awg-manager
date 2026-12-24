//! Адаптер рантайма к ядру (`MODULES.md` §1): чтение/создание/правка туннелей
//! через `awgm_proto::Core`, сборка тел `POST/PUT /tunnels` и публикация событий.

use std::collections::BTreeSet;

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
    self, AwgParams as WarpAwgParams, DEFAULT_MTU, DEFAULT_TUNNEL_IPV4, ObfuscationSource,
    Protocol, SwapOptions, TargetMode, TargetsSnapshot, TunnelRef, WARP_JITTER_KEEPALIVE,
    WARP_KEEPALIVE_TIMEOUT, WARP_MAX_HANDSHAKE_ATTEMPTS, WARP_PEER_PUBLIC_KEY,
    WARP_REJECT_AFTER_TIME, WARP_REKEY_AFTER_TIME, WARP_REKEY_TIMEOUT, WarpCreatePlan,
};

/// Снимок туннелей ядра, собранный свежим `GET /tunnels` в момент операции.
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
        let proton_keys: BTreeSet<String> = data.proton_keys().into_iter().collect();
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
            let local_public_key = t.public_key.clone().unwrap_or_default();
            let is_warp = account.is_some()
                || t.peer.public_key == WARP_PEER_PUBLIC_KEY
                || (owned
                    && data
                        .account
                        .as_ref()
                        .is_some_and(|a| a.peer_public_key == t.peer.public_key));
            let is_proton = !is_warp
                && (data.is_proton_tunnel(mode, &id)
                    || (!local_public_key.is_empty()
                        && proton_keys.contains(local_public_key.trim())));
            let protected = !owned && (is_warp || is_proton);
            // Для маршрутизации awgm-fetch нужно имя интерфейса ядра (link.kernel).
            let iface = t.link.as_ref().map(|l| l.kernel.clone()).unwrap_or_default();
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

    pub fn used_ipv4(&self) -> &[String] {
        &self.used_ipv4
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
        warp::list_targets(self.tunnels, self.sources, &self.used_ipv4)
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
        is_proton: false,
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

/// Параметры сборки тела `POST /tunnels` для нового туннеля ProtonVPN.
pub struct ProtonCreateSpec<'a> {
    pub mode: TargetMode,
    pub name: &'a str,
    pub private_key: &'a str,
    pub address_v4: &'a str,
    pub peer_public_key: &'a str,
    pub endpoint: &'a str,
    pub protocol: Protocol,
    pub awg: &'a WarpAwgParams,
}

/// Собирает тело `POST /tunnels` напрямую для ProtonVPN (без промежуточного `.conf`),
/// сразу включая туннель (`"enabled": true`), как при создании по кнопке пользователя.
pub fn build_proton_create_body(spec: &ProtonCreateSpec<'_>) -> Result<Value, FreeVpnError> {
    let mut addr = spec.address_v4.trim().to_owned();
    if !addr.contains('/') {
        addr.push_str("/32");
    }
    let persistent_keepalive = Some(
        if spec.protocol != Protocol::Wg
            && spec.mode == TargetMode::Kernel
            && spec.awg.timing_jitter
        {
            WARP_JITTER_KEEPALIVE.to_owned()
        } else {
            "25".to_owned()
        },
    );
    let body = CreateBody {
        name: spec.name.trim().to_owned(),
        enabled: true,
        backend: backend_of(spec.mode),
        default_route: false,
        wan: "auto",
        interface: CreateInterface {
            private_key: spec.private_key.to_owned(),
            addresses: vec![addr],
            mtu: DEFAULT_MTU,
            dns: vec!["1.1.1.1".to_owned(), "1.0.0.1".to_owned()],
            awg: proto_awg_from_warp(spec.awg, Some(spec.protocol)),
        },
        peer: CreatePeer {
            public_key: spec.peer_public_key.to_owned(),
            endpoint: spec.endpoint.to_owned(),
            allowed_ips: vec!["0.0.0.0/0".to_owned()],
            persistent_keepalive,
        },
    };
    serde_json::to_value(&body)
        .map_err(|e| FreeVpnError::InvalidInput(format!("сериализация тела туннеля: {e}")))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProtonEditInterface {
    #[serde(skip_serializing_if = "Option::is_none")]
    private_key: Option<String>,
    addresses: Vec<String>,
    mtu: u16,
    dns: Vec<String>,
    awg: ProtoAwgParams,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProtonEditBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    interface: Option<ProtonEditInterface>,
    peer: EditPeer,
}

/// Собирает тело `PUT /tunnels/{id}` для смены сервера и/или ключа ProtonVPN, сохраняя
/// все посторонние поля туннеля (`addresses`, `mtu`, `dns`, `awg` с `qlen`, `allowedIps`,
/// `persistentKeepalive`).
pub fn build_proton_edit_body(
    t: &Tunnel,
    endpoint: &str,
    peer_public_key: &str,
    private_key: Option<&str>,
) -> Result<Value, FreeVpnError> {
    let interface = private_key.map(|pk| ProtonEditInterface {
        private_key: Some(pk.to_owned()),
        addresses: t.interface.addresses.clone(),
        mtu: t.interface.mtu,
        dns: t.interface.dns.iter().map(ToString::to_string).collect(),
        awg: t.interface.awg.clone(),
    });
    let body = ProtonEditBody {
        interface,
        peer: EditPeer {
            public_key: peer_public_key.to_owned(),
            endpoint: endpoint.to_owned(),
            allowed_ips: t.peer.allowed_ips.clone(),
            persistent_keepalive: t.peer.persistent_keepalive.clone(),
        },
    };
    serde_json::to_value(&body)
        .map_err(|e| FreeVpnError::InvalidInput(format!("тело PUT туннеля ProtonVPN: {e}")))
}
