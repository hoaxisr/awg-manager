//! Кто занимает ключ и адрес, чей туннель.

use super::*;

/// Все туннели ядра, работающие на ключе `pub_key`: по `publicKey` из `GET /tunnels` — чьи бы они
/// ни были, и по записям `tunnel_accounts` живых своих туннелей.
pub(crate) fn key_owners_in_list(
    tunnels: &[TunnelRef],
    tunnel_accounts: &[TunnelAccount],
    pub_key: &str,
) -> Vec<TunnelRef> {
    owners_of_keys(tunnels, tunnel_accounts, [pub_key])
}

/// То же по любому из ключей `keys`; пустые ключи не в счёт.
pub(crate) fn owners_of_keys<'a>(
    tunnels: &[TunnelRef],
    tunnel_accounts: &[TunnelAccount],
    keys: impl IntoIterator<Item = &'a str>,
) -> Vec<TunnelRef> {
    let key_set: BTreeSet<&str> = keys
        .into_iter()
        .map(str::trim)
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
    for ta in tunnel_accounts {
        let k = (ta.tunnel_mode, ta.tunnel_id.clone());
        if !key_set.contains(ta.account.public_key.trim()) || seen.contains(&k) {
            continue;
        }
        if let Some(alive) = by_key.get(&k) {
            seen.insert(k);
            owners.push(alive.clone());
        }
    }
    owners
}

/// Отказ `409 freevpn.key_in_use` с именами туннелей, если ключ `pub_key` занят (B18).
/// `what` — чей это ключ, `advice` — чем грозит действие и что делать.
pub(crate) fn check_key_free(
    tunnels: &[TunnelRef],
    tunnel_accounts: &[TunnelAccount],
    pub_key: &str,
    what: &str,
    advice: &str,
) -> Result<(), FreeVpnError> {
    let names: Vec<String> = key_owners_in_list(tunnels, tunnel_accounts, pub_key)
        .into_iter()
        .map(|t| t.name)
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    Err(FreeVpnError::KeyInUse {
        message: format!("{what} занят туннелями: {} — {advice}", names.join(", ")),
        tunnels: names,
    })
}

/// Допустим ли узкий фолбэк сканирования ключом владельцев: ключ ничей или у ровно одного
/// незащищённого собственного WARP-туннеля (чужие, защищённые и туннели ProtonVPN не прерываются).
pub fn may_interrupt_owners(owners: &[TunnelRef]) -> bool {
    owners.is_empty()
        || (owners.len() == 1
            && owners[0].owned
            && !owners[0].protected
            && owners[0].is_warp
            && !owners[0].is_proton)
}

/// Выбирает свободный локальный IPv4 из `172.16.0.2..=254` / `172.16.1.2..=254` для отдельного
/// аккаунта сканера или нового туннеля без коллизии с туннелями ядра и интерфейсами роутера.
pub fn pick_non_colliding_ipv4(preferred: &str, used_ipv4: &[String], avoid: &[&str]) -> String {
    let mut occupied = BTreeSet::new();
    for ip in used_ipv4 {
        if let Some(host) = bare_ip_host(ip) {
            occupied.insert(host);
        }
    }
    for ip in avoid {
        if let Some(host) = bare_ip_host(ip) {
            occupied.insert(host);
        }
    }
    if let Some(host) = bare_ip_host(preferred)
        && !occupied.contains(&host)
    {
        return host;
    }
    for sub in 0u8..=1 {
        for last in 2u8..=254 {
            let cand = format!("172.16.{sub}.{last}");
            if !occupied.contains(&cand) {
                return cand;
            }
        }
    }
    "172.16.0.3".to_owned()
}

/// Проверяет, что IPv4-адрес не занят ни туннелем ядра, ни интерфейсом роутера (B14).
pub fn check_address_available(candidate: &str, used_ipv4: &[String]) -> Result<(), FreeVpnError> {
    let Some(cand_host) = bare_ip_host(candidate) else {
        return Ok(());
    };
    if used_ipv4
        .iter()
        .filter_map(|u| bare_ip_host(u))
        .any(|h| h == cand_host)
    {
        return Err(FreeVpnError::AddressInUse {
            message: format!("IPv4-адрес {cand_host} уже занят туннелем или интерфейсом роутера"),
            tunnels: Vec::new(),
        });
    }
    Ok(())
}

/// Общая часть проверок цели: тот самый туннель, не защищён и создан модулем.
pub(crate) fn check_target_is_ours(
    ref_tun: &TunnelRef,
    expected_mode: TargetMode,
    expected_id: &str,
    owned: bool,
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
    if !owned {
        return Err(FreeVpnError::NotOwned(format!(
            "туннель {:?} не создан модулем freevpn",
            ref_tun.id
        )));
    }
    Ok(())
}

pub fn check_owned_warp_target_exact(
    ref_tun: &TunnelRef,
    expected_mode: TargetMode,
    expected_id: &str,
    owned: &[String],
) -> Result<(), FreeVpnError> {
    let is_ours = owned.iter().any(|id| id == &ref_tun.id);
    check_target_is_ours(ref_tun, expected_mode, expected_id, is_ours)?;
    if ref_tun.is_proton || !ref_tun.is_warp {
        return Err(FreeVpnError::NotOwned(
            "выбранный туннель не относится к WARP".to_owned(),
        ));
    }
    Ok(())
}

pub fn list_targets(
    mut targets: Vec<Target>,
    mut obfuscation_sources: Vec<ObfuscationSource>,
    used_ipv4: &[String],
    used_ipv4_by: Vec<AddressHolder>,
    wan_routes: Vec<RouteRef>,
    default_wan_iface: &str,
) -> TargetsSnapshot {
    targets.sort_by(|a, b| a.mode.cmp(&b.mode).then_with(|| a.name.cmp(&b.name)));
    obfuscation_sources.sort_by(|a, b| {
        b.running
            .cmp(&a.running)
            .then_with(|| a.is_warp.cmp(&b.is_warp))
            .then_with(|| a.name.cmp(&b.name))
    });
    let mut used_set = BTreeSet::new();
    for ip in used_ipv4 {
        if let Some(host) = bare_ip_host(ip) {
            used_set.insert(host);
        }
    }
    let default_route_tunnel_id = targets
        .iter()
        .find(|t| t.default_route && t.running)
        .map(|t| t.id.clone());
    let default_wan = default_wan_iface.trim();
    let mut seen_routes = BTreeSet::new();
    let mut routes: Vec<RouteRef> = Vec::new();
    for mut wan in wan_routes {
        let name = wan.name.trim().to_owned();
        if name.is_empty() || !seen_routes.insert(name.clone()) {
            continue;
        }
        wan.name = name;
        wan.default_route =
            default_route_tunnel_id.is_none() && !default_wan.is_empty() && wan.name == default_wan;
        routes.push(wan);
    }
    for t in &targets {
        if t.protected || t.iface.trim().is_empty() || !seen_routes.insert(t.iface.clone()) {
            continue;
        }
        let is_default = (t.default_route && t.running)
            || (default_route_tunnel_id.is_none()
                && !default_wan.is_empty()
                && t.iface == default_wan);
        routes.push(RouteRef {
            name: t.iface.clone(),
            label: if t.name.trim().is_empty() {
                t.iface.clone()
            } else {
                t.name.clone()
            },
            kind: if t.is_warp {
                "warp".to_owned()
            } else {
                "tunnel".to_owned()
            },
            up: t.running,
            default_route: is_default,
            tunnel_id: t.id.clone(),
            tunnel_mode: t.mode,
        });
    }
    routes.sort_by(|a, b| {
        b.up.cmp(&a.up)
            .then_with(|| b.default_route.cmp(&a.default_route))
            .then_with(|| a.name.cmp(&b.name))
    });
    TargetsSnapshot {
        targets,
        obfuscation_sources,
        used_ipv4: used_set.into_iter().collect(),
        used_ipv4_by,
        routes,
        default_route_tunnel_id,
    }
}
