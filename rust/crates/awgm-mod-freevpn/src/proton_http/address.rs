//! Свободен ли адрес, с которым Proton ждёт туннель.

use super::*;
use crate::address_holder::{AddressHolder, address_holders};

/// Адрес у туннелей ProtonVPN один на всех, и второй такой же роутер не поднимет: чем он занят, говорится
/// до создания. Туннель ядра назван именем, остальные подключения — как в интерфейсе роутера.
pub(super) async fn check_address_free(st: &St, snapshot: &SnapshotDir) -> Result<(), FreeVpnError> {
    if warp::check_address_available(PROTON_TUNNEL_IPV4, snapshot.used_ipv4()).is_ok() {
        return Ok(());
    }
    let named = |holders: Vec<AddressHolder>| -> Vec<String> {
        holders.iter().filter(|h| h.address == PROTON_TUNNEL_IPV4).map(AddressHolder::label).collect()
    };
    let mut names = named(address_holders(snapshot.raw_tunnels(), &[]));
    if names.is_empty() {
        let list = tokio::select! {
            biased;
            () = st.fetch.stopped() => return Err(FreeVpnError::TunnelsUnavailable("модуль останавливается".to_owned())),
            list = st.core.ndms_interfaces(true) => list,
        };
        // Имени не узнать — отказ остаётся, только без него.
        let list = list.inspect_err(|e| log::warn(format_args!("список интерфейсов NDMS недоступен: {e}")));
        names = named(address_holders(snapshot.raw_tunnels(), &list.unwrap_or_default()));
    }
    let holder = if names.is_empty() { "подключением роутера".to_owned() } else { format!("«{}»", names.join("», «")) };
    Err(FreeVpnError::AddressInUse {
        message: format!(
            "адрес {PROTON_TUNNEL_IPV4}, нужный ProtonVPN, уже занят {holder} — удалите это подключение или смените ему адрес"
        ),
        tunnels: names,
    })
}
