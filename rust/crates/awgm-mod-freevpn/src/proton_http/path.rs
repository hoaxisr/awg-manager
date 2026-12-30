//! Через что идёт туннель ProtonVPN.

use awgm_proto::tunnel::Backend;

use super::*;

/// Годен ли путь `wan` новому туннелю. Родитель — только свой nativewg: чужой ядро модулю не даёт, а
/// туннель через kernel роутер не удерживает.
pub(super) fn check_wan(snapshot: &SnapshotDir, wan: &WanRef) -> Result<(), FreeVpnError> {
    let WanRef::Tunnel(id) = wan else { return Ok(()) };
    let Some(parent) = snapshot.raw_tunnels().iter().find(|t| t.id == *id) else {
        return Err(FreeVpnError::TunnelGone(format!(
            "туннеля {id}, через который должен идти ProtonVPN, нет — выберите другой"
        )));
    };
    let name = &parent.name;
    if parent.backend != Backend::NativeWg {
        return Err(FreeVpnError::InvalidInput(format!(
            "ProtonVPN может идти только через туннель Native WG, а «{name}» — kernel"
        )));
    }
    if parent.created_by.as_ref().is_none_or(|m| m.as_str() != crate::api::NAME) {
        return Err(FreeVpnError::NotOwned(format!(
            "ProtonVPN может идти только через туннель, созданный «Бесплатными VPN», а «{name}» создан не здесь"
        )));
    }
    Ok(())
}
