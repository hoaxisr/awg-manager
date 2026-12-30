//! Снимок туннелей и интерфейсов роутера из ядра.

use super::*;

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
    pub(crate) wan_routes: Vec<RouteRef>,
    default_wan: String,
    ndms_to_kernel: BTreeMap<String, String>,
    ndms_to_wan_kernel: BTreeMap<String, String>,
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
            let is_wan = is_wan_ndms_iface(i, &kernel, &tunnel_kernels, &explicit_wan_refs);
            // B40: названный для поиска VLAN без адреса остаётся в списке неработающим.
            let chosen_only = !is_wan && i.r#type == "Vlan" && kernel == data.config.scan_interface;
            if kernel.is_empty() || !(is_wan || chosen_only) {
                continue;
            }
            if !seen_wan.insert(kernel.clone()) {
                continue;
            }
            let has_addr = !i.address.trim().is_empty();
            let is_def = !default_wan.is_empty() && kernel == default_wan;
            let up = !chosen_only && i.state == "up" && i.conf != "disabled" && (i.link_up || has_addr || is_def);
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

    /// `searching` — туннелю ищется сервер, и поиск показывают.
    pub(crate) fn into_targets_snapshot(self, searching: impl Fn(&str) -> bool) -> TargetsSnapshot {
        let of = |(t, tunnel): (&Tunnel, TunnelRef)| {
            let status = Status::of(t, searching(&tunnel.id));
            Target { tunnel, status }
        };
        let targets = self.raw.iter().zip(self.tunnels).map(of).collect();
        warp::list_targets(
            targets,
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

pub async fn snapshot(core: &Core, data: &ModuleData) -> Result<SnapshotDir, FreeVpnError> {
    let raw = core.tunnels().await.map_err(read_error)?;
    Ok(SnapshotDir::from_core(raw, data))
}

/// Свежий снимок туннелей, WAN-интерфейсов (`GET /ndms/interfaces`) и маршрута по умолчанию
/// (`GET /ndms/rci/show/ip/route`) на момент решения — без кэша и TTL.
pub async fn snapshot_with_routes(
    core: &Core,
    data: &ModuleData,
    fresh: bool,
) -> Result<SnapshotDir, FreeVpnError> {
    let raw = core.tunnels().await.map_err(read_error)?;
    let mut listed = core.ndms_interfaces(fresh).await;
    // Свежий список не вышел (NDMS занят) — известный ядру: пустой стёр бы подключения со страницы.
    if fresh && let Err(e) = &listed {
        log::warn(format_args!("свежий список интерфейсов NDMS не прочитан: {e}"));
        listed = core.ndms_interfaces(false).await;
    }
    let ndms_ifaces = match listed {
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
