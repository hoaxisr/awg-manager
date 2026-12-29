//! Какие интерфейсы NDMS — подключения в интернет (B40).

use std::collections::BTreeSet;

use awgm_proto::ndms::{IfaceOut, vpn_by_kernel_name};

fn is_vpn_or_local_kernel(name: &str) -> bool {
    name == "lo" || name.starts_with("br") || vpn_by_kernel_name(name)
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

pub use awgm_proto::ndms::route::default_iface as parse_default_route_iface;
