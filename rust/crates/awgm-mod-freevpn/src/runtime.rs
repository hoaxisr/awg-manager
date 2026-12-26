//! Адаптер рантайма к ядру (`MODULES.md` §1): чтение/создание/правка туннелей
//! через `awgm_proto::Core`, сборка тел `POST/PUT /tunnels` и публикация событий.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::Ipv4Addr;
use std::sync::Arc;

use awgm_proto::check::CheckMethod;
use awgm_proto::core::{Core, CoreError};
use awgm_proto::events::Publish;
use awgm_proto::ndms::IfaceOut;
use awgm_proto::tunnel::{
    AwgParams as ProtoAwgParams, Backend, Tunnel, TunnelId, TunnelState,
};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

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

/// Источник IPv4-адресов интерфейсов роутера; тест подставляет свой.
pub type IfaceIpv4 = Arc<dyn Fn() -> io::Result<Vec<String>> + Send + Sync>;

/// IPv4-адреса всех интерфейсов роутера, и опущенных тоже: адрес у них остаётся, и второй такой же
/// NDMS не примет.
pub fn iface_ipv4() -> io::Result<Vec<String>> {
    let mut list = std::ptr::null_mut();
    // SAFETY: `list` — место под указатель; при успехе там список, который ниже освобождается.
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut out = Vec::new();
    let mut cur = list;
    while !cur.is_null() {
        // SAFETY: `cur` — элемент ещё не освобождённого списка.
        let ifa = unsafe { &*cur };
        // SAFETY: непустой `ifa_addr` — sockaddr своего семейства, у AF_INET это sockaddr_in.
        if !ifa.ifa_addr.is_null()
            && i32::from(unsafe { (*ifa.ifa_addr).sa_family }) == libc::AF_INET
        {
            let sin = unsafe { ifa.ifa_addr.cast::<libc::sockaddr_in>().read_unaligned() };
            out.push(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)).to_string());
        }
        cur = ifa.ifa_next;
    }
    // SAFETY: список получен от `getifaddrs`, ссылок на него больше нет.
    unsafe { libc::freeifaddrs(list) };
    Ok(out)
}

/// Снимок туннелей ядра, собранный свежим `GET /tunnels` (и опционально NDMS-маршрутами).
#[derive(Debug, Clone)]
pub struct SnapshotDir {
    raw: Vec<Tunnel>,
    tunnels: Vec<TunnelRef>,
    sources: Vec<ObfuscationSource>,
    used_ipv4: Vec<String>,
    wan_routes: Vec<RouteRef>,
    default_wan: String,
    ndms_to_kernel: BTreeMap<String, String>,
    ndms_to_wan_kernel: BTreeMap<String, String>,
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

fn is_wan_ndms_iface(
    iface: &IfaceOut,
    kernel: &str,
    tunnel_kernels: &BTreeSet<String>,
    explicit_wan_refs: &BTreeSet<&str>,
) -> bool {
    if tunnel_kernels.contains(kernel) || is_vpn_or_local_kernel(kernel) {
        return false;
    }
    if iface.r#type == "Vlan" {
        // На Keenetic домашние/гостевые LAN-VLAN входят в Bridge0 без собственного IP-адреса.
        // Пропускаем VLAN как WAN только при наличии IP-адреса или явного упоминания в маршруте/activeWan.
        return !iface.address.trim().is_empty()
            || explicit_wan_refs.contains(iface.id.trim())
            || explicit_wan_refs.contains(kernel);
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
        let proton_keys: BTreeSet<String> = data.proton_keys().into_iter().collect();
        let mut tunnel_kernels = BTreeSet::new();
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
                && !local_public_key.is_empty()
                && proton_keys.contains(local_public_key.trim());
            let protected = !owned && (is_warp || is_proton);
            // Для маршрутизации awgm-fetch и awgm-warpscout нужно имя интерфейса ядра (link.kernel).
            let iface = t.link.as_ref().map(|l| l.kernel.clone()).unwrap_or_default();
            if let Some(link) = &t.link {
                let k = warp::sanitize_iface_name(&link.kernel);
                if !k.is_empty() {
                    tunnel_kernels.insert(k);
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
            let colo = data
                .colo_of(&id, &t.peer.endpoint)
                .unwrap_or_default()
                .to_owned();
            let running = t.state == TunnelState::Running;
            let awg = warp_awg_from_proto(&t.interface.awg);
            let generated = data.masks.get(&id).is_some_and(|m| *m == mask_print(&t.interface.awg));
            sources.push(ObfuscationSource {
                id: id.clone(),
                name: t.name.clone(),
                iface: iface.clone(),
                mode,
                running,
                is_warp,
                generated,
                awg,
            });
            tunnels.push(TunnelRef {
                mode,
                id,
                name: t.name.clone(),
                iface,
                endpoint: t.peer.endpoint.clone(),
                colo,
                address_v4,
                local_public_key,
                peer_public_key: t.peer.public_key.clone(),
                is_warp,
                is_proton,
                owned,
                running,
                state: t.state,
                reason: t.reason.clone(),
                stale: t.stale,
                default_route: t.default_route,
                protected,
                protect_reason: if protected {
                    "туннель создан не модулем freevpn".to_owned()
                } else {
                    String::new()
                },
            });
        }

        let mut explicit_wan_refs = BTreeSet::new();
        if let Some(route_iface) = default_route_ndms.map(str::trim).filter(|s| !s.is_empty()) {
            explicit_wan_refs.insert(route_iface);
        }
        for t in &raw {
            if t.state == TunnelState::Running
                && let Some(wan_id) = t.active_wan.as_deref().map(str::trim).filter(|s| !s.is_empty())
            {
                explicit_wan_refs.insert(wan_id);
            }
        }

        let mut ndms_to_kernel = BTreeMap::new();
        let mut ndms_to_wan_kernel = BTreeMap::new();
        for i in ndms_ifaces {
            if let Some(raw_k) = i.kernel.as_deref() {
                let k = warp::sanitize_iface_name(raw_k);
                let id = i.id.trim();
                if !k.is_empty() && !id.is_empty() {
                    ndms_to_kernel.insert(id.to_owned(), k.clone());
                    if is_wan_ndms_iface(i, &k, &tunnel_kernels, &explicit_wan_refs) {
                        ndms_to_wan_kernel.insert(id.to_owned(), k);
                    }
                }
            }
        }

        let mut default_wan = String::new();
        if let Some(route_iface) = default_route_ndms.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(k) = ndms_to_wan_kernel.get(route_iface) {
                default_wan = k.clone();
            } else if ndms_ifaces.iter().any(|i| {
                i.kernel.as_deref() == Some(route_iface)
                    && is_wan_ndms_iface(i, route_iface, &tunnel_kernels, &explicit_wan_refs)
            }) {
                default_wan = warp::sanitize_iface_name(route_iface);
            }
        }
        if default_wan.is_empty() {
            for t in &raw {
                if t.state == TunnelState::Running
                    && let Some(wan_id) = t.active_wan.as_deref()
                    && let Some(k) = ndms_to_wan_kernel.get(wan_id.trim())
                {
                    default_wan = k.clone();
                    break;
                }
            }
        }

        let mut wan_routes = Vec::new();
        let mut wan_has_addr = Vec::new();
        let mut seen_wan = BTreeSet::new();
        for i in ndms_ifaces {
            let Some(raw_k) = i.kernel.as_deref() else {
                continue;
            };
            let kernel = warp::sanitize_iface_name(raw_k);
            if kernel.is_empty()
                || !is_wan_ndms_iface(i, &kernel, &tunnel_kernels, &explicit_wan_refs)
            {
                continue;
            }
            if !seen_wan.insert(kernel.clone()) {
                continue;
            }
            let has_addr = !i.address.trim().is_empty();
            let is_def = !default_wan.is_empty() && kernel == default_wan;
            let up = i.state == "up" && i.conf != "disabled" && (i.link_up || has_addr || is_def);
            let label = if !i.description.trim().is_empty() {
                i.description.trim().to_owned()
            } else if !i.id.trim().is_empty() {
                i.id.trim().to_owned()
            } else {
                kernel.clone()
            };
            wan_has_addr.push(has_addr);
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
        if default_wan.is_empty() {
            let picked = wan_routes
                .iter()
                .enumerate()
                .find(|(idx, w)| w.up && wan_has_addr[*idx])
                .or_else(|| wan_routes.iter().enumerate().find(|(_, w)| w.up))
                .map(|(idx, _)| idx);
            if let Some(idx) = picked {
                wan_routes[idx].default_route = true;
                default_wan = wan_routes[idx].name.clone();
            }
        }

        Self {
            raw,
            tunnels,
            sources,
            used_ipv4,
            wan_routes,
            default_wan,
            ndms_to_kernel,
            ndms_to_wan_kernel,
        }
    }

    /// Проверяет, соответствует ли интерфейс события `iface_id` (NDMS ID или имя ядра)
    /// выбранному маршруту `route_ifname` (имени ядра из `config.warpApiRoute`).
    pub fn matches_route_iface(&self, iface_id: &str, route_ifname: &str) -> bool {
        let iface = iface_id.trim();
        let route = route_ifname.trim();
        if iface.is_empty() || route.is_empty() {
            return false;
        }
        if iface == route {
            return true;
        }
        if self.ndms_to_kernel.get(iface).is_some_and(|k| k == route) {
            return true;
        }
        self.raw.iter().any(|raw| {
            raw.link
                .as_ref()
                .is_some_and(|l| l.kernel == route && l.ndms == iface)
        })
    }

    /// Проверяет, относится ли `iface_id` (NDMS ID или имя ядра) к WAN-интерфейсам.
    /// Использует явные ссылки туннелей и метаданные NDMS (LAN-VLAN без IP отсеиваются);
    /// без списка NDMS имена интерфейсов не угадываются.
    pub fn is_wan_iface(&self, iface_id: &str) -> bool {
        let iface = iface_id.trim();
        if iface.is_empty() {
            return false;
        }
        if self.raw.iter().any(|raw| {
            raw.link
                .as_ref()
                .is_some_and(|l| l.ndms == iface || l.kernel == iface)
        }) {
            return false;
        }
        if self.raw.iter().any(|raw| {
            raw.active_wan.as_deref() == Some(iface)
                || matches!(&raw.wan, awgm_proto::tunnel::WanRef::Iface(w) if w == iface)
        }) {
            return true;
        }
        if !self.ndms_to_kernel.is_empty() {
            return self.ndms_to_wan_kernel.contains_key(iface)
                || self.wan_routes.iter().any(|w| w.name == iface);
        }
        false
    }

    pub fn tunnels(&self) -> &[TunnelRef] {
        &self.tunnels
    }

    pub fn raw_tunnels(&self) -> &[Tunnel] {
        &self.raw
    }

    /// Занятые адреса вне туннелей ядра.
    pub(crate) fn add_used_ipv4(&mut self, ips: Vec<String>) {
        self.used_ipv4.extend(ips);
    }

    /// Адреса туннелей ядра и интерфейсов роутера.
    pub fn used_ipv4(&self) -> &[String] {
        &self.used_ipv4
    }

    pub fn default_wan(&self) -> &str {
        &self.default_wan
    }

    pub(crate) fn wan_routes(&self) -> &[RouteRef] {
        &self.wan_routes
    }

    pub fn get_tunnel(&self, mode: TargetMode, id: &str) -> Result<TunnelRef, FreeVpnError> {
        let tun = self
            .tunnels
            .iter()
            .find(|t| t.id == id)
            .ok_or_else(|| FreeVpnError::TunnelGone(format!("туннель {id} не найден")))?;
        if tun.mode != mode {
            return Err(FreeVpnError::InvalidInput(format!(
                "mode не совпадает с видом туннеля {id}"
            )));
        }
        Ok(tun.clone())
    }

    /// Свои туннели WARP — те, что ведёт автоподмена.
    pub(crate) fn own_warp(&self) -> impl Iterator<Item = &Tunnel> {
        self.raw
            .iter()
            .zip(&self.tunnels)
            .filter(|(_, t)| t.owned && t.is_warp)
            .map(|(raw, _)| raw)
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

    /// Ищет незавершённое создание туннеля WARP по `createdBy == "freevpn"`, отсутствию в
    /// `exclude_ids` и принадлежности к WARP (`!is_proton`, `is_warp` или совпадение
    /// `peer.publicKey` с ожидаемым пиром WARP), чтобы не захватить конкурирующий туннель ProtonVPN.
    pub fn find_created_tunnel(
        &self,
        exclude_ids: &BTreeSet<String>,
        expected_peer_pub: &str,
    ) -> Option<TunnelRef> {
        let peer_pub = expected_peer_pub.trim();
        self.raw.iter().find_map(|raw| {
            let id = raw.id.to_string();
            let is_creator = raw
                .created_by
                .as_ref()
                .is_some_and(|m| m.as_str() == crate::api::NAME);
            if !is_creator || exclude_ids.contains(&id) {
                return None;
            }
            let tun = self.tunnels.iter().find(|t| t.id == id)?;
            if tun.is_proton {
                return None;
            }
            let peer_matches = tun.is_warp
                || (!peer_pub.is_empty() && raw.peer.public_key.trim() == peer_pub);
            peer_matches.then(|| tun.clone())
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

/// Отпечаток всего, что смена сервера перезаписывает; `qlen` она сохраняет.
pub(crate) fn mask_print(awg: &ProtoAwgParams) -> String {
    let awg = ProtoAwgParams {
        qlen: 0,
        ..awg.clone()
    };
    warp::hex_encode(&Sha256::digest(serde_json::to_vec(&awg).unwrap_or_default()))
}

/// Отпечаток маскировки, с которой туннель уходит в ядро. `None` — её дал пользователь.
pub(crate) fn generated_mask_print(
    awg: &WarpAwgParams,
    protocol: Option<Protocol>,
) -> Option<String> {
    (awg.signature_profile != "custom").then(|| mask_print(&proto_awg_from_warp(awg, protocol)))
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

/// Проверка туннеля, как её ставит модуль. Дальше он ведёт только `excludeColos`: остальное —
/// настройка пользователя, а ядро правит `check` по полям.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateCheck {
    method: CheckMethod,
    interval_sec: u32,
    exclude_colos: Vec<String>,
}

/// Провал — три пробы подряд: сервер меняется минуты через полторы после обрыва.
const CHECK_INTERVAL_SEC: u32 = 30;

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
    #[serde(skip_serializing_if = "Option::is_none")]
    check: Option<CreateCheck>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EditInterface {
    #[serde(skip_serializing_if = "Option::is_none")]
    private_key: Option<String>,
    addresses: Vec<String>,
    mtu: u16,
    dns: Vec<String>,
    awg: ProtoAwgParams,
}

impl EditInterface {
    /// Интерфейс туннеля `t`, каким был, с маскировкой `awg`.
    fn with_awg(t: &Tunnel, awg: ProtoAwgParams) -> Self {
        Self {
            private_key: None,
            addresses: t.interface.addresses.clone(),
            mtu: t.interface.mtu,
            dns: t.interface.dns.iter().map(ToString::to_string).collect(),
            awg,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EditPeer {
    public_key: String,
    endpoint: String,
    allowed_ips: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    persistent_keepalive: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EditCheck {
    exclude_colos: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditSwapBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    interface: Option<EditInterface>,
    peer: EditPeer,
    #[serde(skip_serializing_if = "Option::is_none")]
    check: Option<EditCheck>,
}

/// Общие параметры сборки тела `POST /tunnels` для туннелей WARP и ProtonVPN.
pub struct TunnelCreateSpec<'a> {
    pub mode: TargetMode,
    pub name: &'a str,
    pub private_key: &'a str,
    pub address_v4: &'a str,
    pub peer_public_key: &'a str,
    pub endpoint: &'a str,
    pub protocol: Protocol,
    pub awg: &'a WarpAwgParams,
    /// Города, которые проверка WARP считает провалом. `None` — проверку ведёт умолчание ядра.
    pub exclude_colos: Option<Vec<String>>,
}

/// Собирает тело `POST /tunnels` напрямую (без промежуточного `.conf`), сразу включая туннель.
pub fn build_tunnel_create_body(spec: TunnelCreateSpec<'_>) -> Result<Value, FreeVpnError> {
    let mut addr = spec.address_v4.trim().to_owned();
    if addr.is_empty() {
        addr = DEFAULT_TUNNEL_IPV4.to_owned();
    }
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
        // Туннель создаёт пользователь кнопкой — он ждёт его работающим.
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
        check: spec.exclude_colos.map(|exclude_colos| CreateCheck {
            method: CheckMethod::Warp,
            interval_sec: CHECK_INTERVAL_SEC,
            exclude_colos,
        }),
    };
    serde_json::to_value(&body)
        .map_err(|e| FreeVpnError::InvalidInput(format!("сериализация тела туннеля: {e}")))
}

/// Собирает тело `POST /tunnels` напрямую из плана создания WARP.
pub fn build_create_body(plan: &WarpCreatePlan, exclude_colos: Vec<String>) -> Result<Value, FreeVpnError> {
    let acct = plan.tunnel_account();
    let peer_public_key = if acct.peer_public_key.is_empty() {
        WARP_PEER_PUBLIC_KEY
    } else {
        acct.peer_public_key.as_str()
    };
    build_tunnel_create_body(TunnelCreateSpec {
        mode: plan.mode(),
        name: plan.name(),
        private_key: &acct.private_key,
        address_v4: plan.address_v4(),
        peer_public_key,
        endpoint: plan.endpoint(),
        protocol: plan.protocol(),
        awg: plan.awg(),
        exclude_colos: Some(exclude_colos),
    })
}

/// Собирает тело `PUT /tunnels/{id}` без потери посторонних полей туннеля, включая `qlen` и `name`.
/// `exclude_colos` уходит, если в ядре стоят другие.
pub fn build_swap_body(
    t: &Tunnel,
    endpoint: &str,
    new_name: Option<&str>,
    opts: &SwapOptions,
    exclude_colos: Vec<String>,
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
        Some(EditInterface::with_awg(t, awg))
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
        check: (t.check.settings.exclude_colos != exclude_colos).then_some(EditCheck { exclude_colos }),
    }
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
    let body = EditSwapBody {
        name: None,
        interface: private_key.map(|pk| EditInterface {
            private_key: Some(pk.to_owned()),
            ..EditInterface::with_awg(t, t.interface.awg.clone())
        }),
        peer: EditPeer {
            public_key: peer_public_key.to_owned(),
            endpoint: endpoint.to_owned(),
            allowed_ips: t.peer.allowed_ips.clone(),
            persistent_keepalive: t.peer.persistent_keepalive.clone(),
        },
        check: None,
    };
    serde_json::to_value(&body)
        .map_err(|e| FreeVpnError::InvalidInput(format!("тело PUT туннеля ProtonVPN: {e}")))
}

/// Тело `PUT`, которое возвращает туннелю `now` сервер и города проверки, какими они были у `before`, а
/// при `own_mask` — и маскировку.
pub fn build_return_body(now: &Tunnel, before: &Tunnel, own_mask: bool) -> EditSwapBody {
    let colos = before.check.settings.exclude_colos.clone();
    let mut body = build_swap_body(now, &before.peer.endpoint, None, &SwapOptions::default(), colos);
    let awg = &before.interface.awg;
    body.interface = (own_mask && now.interface.awg != *awg).then(|| EditInterface::with_awg(now, awg.clone()));
    body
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
            let msg = if body.message.trim().is_empty() {
                format!("ядро отклонило запрос (HTTP {status})")
            } else {
                body.message
            };
            let err = match status {
                403 if body.code == "not_owned" => FreeVpnError::NotOwned(msg),
                404 => FreeVpnError::TunnelGone(msg),
                409 => FreeVpnError::Conflict(msg),
                _ => FreeVpnError::RouterRefused(msg),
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
        colo: String::new(),
        address_v4: String::new(),
        local_public_key: String::new(),
        peer_public_key: String::new(),
        is_warp: true,
        is_proton: false,
        owned: true,
        running: false,
        state: TunnelState::Stopped,
        reason: None,
        stale: false,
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

fn try_stream_event<T: Serialize>(stream: &str, payload: &T) -> Option<Publish> {
    let data = serde_json::to_value(payload).ok()?;
    let p = Publish::Stream {
        stream: stream.to_owned(),
        data,
    };
    serde_json::to_vec(&p)
        .ok()
        .filter(|v| v.len() <= MAX_EVENT_BODY_BYTES)
        .map(|_| p)
}

/// Единый построитель событий потоков с гарантированным укладыванием в 16 КиБ (`MODULES.md` §2).
///
/// Если исходный снимок не помещается, двоичным поиском подбирает максимальное число элементов
/// `0..item_count`, помечает `truncated = true` через `apply_len`, а при переполнении даже с 0
/// элементов применяет запасное усечение `fallback_shrink` (текст ошибки / `awg`).
fn bounded_stream_event<T: Serialize + Clone>(
    stream: &str,
    status: &T,
    item_count: usize,
    apply_len: impl Fn(&T, usize) -> T,
    fallback_shrink: impl Fn(&mut T) -> bool,
) -> Option<Publish> {
    if let Some(p) = try_stream_event(stream, status) {
        return Some(p);
    }
    if item_count > 0 {
        let mut lo = 0usize;
        let mut hi = item_count - 1;
        let mut best: Option<Publish> = None;
        while lo <= hi {
            let mid = lo + (hi - lo) / 2;
            let cand = apply_len(status, mid);
            if let Some(p) = try_stream_event(stream, &cand) {
                best = Some(p);
                lo = mid + 1;
            } else if mid == 0 {
                break;
            } else {
                hi = mid - 1;
            }
        }
        if best.is_some() {
            return best;
        }
    }
    let mut trimmed = apply_len(status, 0);
    while fallback_shrink(&mut trimmed) {
        if let Some(p) = try_stream_event(stream, &trimmed) {
            return Some(p);
        }
    }
    try_stream_event(stream, &trimmed)
}

/// Собирает событие потока `freevpn.scan` с гарантированным укладыванием в 16 КиБ (`MODULES.md` §2).
pub fn bounded_scan_stream_event(status: &ScanStatus) -> Option<Publish> {
    bounded_stream_event(
        crate::api::STREAM_SCAN,
        status,
        status.hits.len(),
        |base, keep| {
            let mut s = base.clone();
            s.hits.truncate(keep);
            s.truncated = true;
            s
        },
        |s| {
            s.truncated = true;
            if s.error.len() > 256 {
                truncate_utf8_bytes(&mut s.error, 256);
                true
            } else {
                s.awg.take().is_some()
            }
        },
    )
}

/// Собирает событие потока `freevpn.find_junk` с гарантированным укладыванием в 16 КиБ (`MODULES.md` §2).
pub fn bounded_find_junk_stream_event(status: &FindJunkStatus) -> Option<Publish> {
    bounded_stream_event(
        crate::api::STREAM_FIND_JUNK,
        status,
        status.attempts.len(),
        |base, keep| {
            let mut s = base.clone();
            let drop_prefix = s.attempts.len().saturating_sub(keep);
            s.attempts.drain(..drop_prefix);
            s.truncated = true;
            s
        },
        |s| {
            s.truncated = true;
            if s.error.len() > 256 {
                truncate_utf8_bytes(&mut s.error, 256);
                true
            } else {
                false
            }
        },
    )
}

/// Собирает событие потока `freevpn.get_warp` с гарантированным укладыванием в 16 КиБ (`MODULES.md` §2).
pub fn bounded_get_warp_stream_event(status: &GetWarpStatus) -> Option<Publish> {
    bounded_stream_event(
        crate::api::STREAM_GET_WARP,
        status,
        status.hits.len(),
        |base, keep| {
            let mut s = base.clone();
            s.hits.truncate(keep);
            s.truncated = true;
            s
        },
        |s| {
            s.truncated = true;
            if s.error.len() > 256 {
                truncate_utf8_bytes(&mut s.error, 256);
                true
            } else {
                s.selected_awg.take().is_some()
            }
        },
    )
}

async fn publish_stream_event(core: &Core, stream: &str, event: Option<Publish>) {
    let Some(p) = event else {
        log::warn(format_args!(
            "событие потока {stream} превышает 16 КиБ и пропущено"
        ));
        return;
    };
    if let Err(e) = core.publish(&p).await {
        log::warn(format_args!("поток {stream} не опубликован: {e}"));
    }
}

pub async fn publish_scan_stream(core: &Core, status: &ScanStatus) {
    publish_stream_event(core, crate::api::STREAM_SCAN, bounded_scan_stream_event(status)).await;
}

pub async fn publish_find_junk_stream(core: &Core, status: &FindJunkStatus) {
    publish_stream_event(
        core,
        crate::api::STREAM_FIND_JUNK,
        bounded_find_junk_stream_event(status),
    )
    .await;
}

pub async fn publish_get_warp_stream(core: &Core, status: &GetWarpStatus) {
    publish_stream_event(
        core,
        crate::api::STREAM_GET_WARP,
        bounded_get_warp_stream_event(status),
    )
    .await;
}
