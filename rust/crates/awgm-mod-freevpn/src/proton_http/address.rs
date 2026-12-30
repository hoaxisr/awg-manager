//! Свободен ли адрес, с которым Proton ждёт туннель.

use super::*;

/// Адрес у туннелей ProtonVPN один на всех, и второй такой же роутер не поднимет: чем он занят, говорится
/// до создания. Туннель ядра назван именем, остальные подключения — как в интерфейсе роутера.
pub(super) async fn check_address_free(st: &St, snapshot: &SnapshotDir) -> Result<(), FreeVpnError> {
    if warp::check_address_available(PROTON_TUNNEL_IPV4, snapshot.used_ipv4()).is_ok() {
        return Ok(());
    }
    let ours = |a: &str| a.split('/').next() == Some(PROTON_TUNNEL_IPV4);
    let mut names: Vec<String> = snapshot
        .raw_tunnels()
        .iter()
        .filter(|t| t.interface.addresses.iter().any(|a| ours(a)))
        .map(|t| t.name.clone())
        .collect();
    if names.is_empty() {
        let list = tokio::select! {
            biased;
            () = st.fetch.stopped() => return Err(FreeVpnError::TunnelsUnavailable("модуль останавливается".to_owned())),
            list = st.core.ndms_interfaces(true) => list,
        };
        // Имени не узнать — отказ остаётся, только без него.
        let list = list.inspect_err(|e| log::warn(format_args!("список интерфейсов NDMS недоступен: {e}")));
        names.extend(list.unwrap_or_default().into_iter().filter(|i| ours(i.address.trim())).map(|i| {
            match i.description.trim() {
                "" => i.id,
                name => format!("{name} ({})", i.id),
            }
        }));
    }
    let holder = if names.is_empty() { "подключением роутера".to_owned() } else { format!("«{}»", names.join("», «")) };
    Err(FreeVpnError::AddressInUse {
        message: format!(
            "адрес {PROTON_TUNNEL_IPV4}, нужный ProtonVPN, уже занят {holder} — удалите это подключение или смените ему адрес"
        ),
        tunnels: names,
    })
}
