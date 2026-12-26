//! Подключение, через которое ищется сервер (B40).

use crate::error::FreeVpnError;
use crate::runtime::SnapshotDir;
use crate::scanner::{ResolvedScanRoute, resolve_scan_route};

/// `resolve_scan_route` по снимку. Выбранное подключение, которого нет или которое не работает, —
/// отказ: на другое поиск не уходит. Без списка интерфейсов NDMS о «нет» судить нечем.
pub(crate) fn resolve(
    snapshot: &SnapshotDir,
    override_iface: &str,
    config_iface: &str,
) -> Result<ResolvedScanRoute, FreeVpnError> {
    let route = resolve_scan_route(override_iface, config_iface, snapshot.tunnels(), snapshot.default_wan())?;
    if override_iface.trim().is_empty() && config_iface.trim().is_empty() {
        return Ok(route);
    }
    let found = match &route.outer_tunnel {
        Some(t) => Some((t.name.as_str(), t.running)),
        None => snapshot
            .wan_routes()
            .iter()
            .find(|w| w.name == route.ifname)
            .map(|w| (w.label.as_str(), w.up)),
    };
    match found {
        Some((_, true)) => Ok(route),
        Some((name, false)) => Err(FreeVpnError::ScanRouteUnavailable(format!(
            "подключение «{name}», выбранное для поиска сервера, не работает"
        ))),
        None if snapshot.wan_routes().is_empty() => Ok(route),
        None => Err(FreeVpnError::ScanRouteUnavailable(
            "подключения, выбранного для поиска сервера, больше нет".to_owned(),
        )),
    }
}
