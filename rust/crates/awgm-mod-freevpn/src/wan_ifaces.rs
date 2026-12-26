//! Какие интерфейсы NDMS — подключения в интернет (B40).

use std::collections::BTreeSet;

use awgm_proto::ndms::IfaceOut;
use serde_json::Value;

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

pub(crate) fn is_wan_ndms_iface(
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
