//! Занятость ключей и владение туннелями ProtonVPN.

use super::*;

// ── Проверки занятости ключей и владения туннелями ProtonVPN ───────────────

/// Все живые туннели ядра (свои и чужие), работающие на любом из ключей `keys`:
/// по `publicKey` из `GET /tunnels` и по WARP `tunnel_accounts`.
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
                .scan_account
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
