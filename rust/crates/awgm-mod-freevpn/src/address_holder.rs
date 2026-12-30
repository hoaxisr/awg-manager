//! Кем занят IPv4-адрес: туннелем панели либо подключением роутера.

use awgm_proto::ndms::IfaceOut;
use awgm_proto::tunnel::Tunnel;
use serde::Serialize;

use crate::warp::bare_ip_host;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressHolder {
    pub address: String,
    pub name: String,
    #[serde(flatten)]
    pub id: HolderId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum HolderId {
    #[serde(rename = "tunnelId")]
    Tunnel(String),
    /// Id подключения в NDMS.
    #[serde(rename = "interface")]
    Interface(String),
}

impl AddressHolder {
    /// Имя для текста: у подключения роутера — с id, по нему его находят в роутере.
    pub(crate) fn label(&self) -> String {
        match &self.id {
            HolderId::Interface(id) if *id != self.name => format!("{} ({id})", self.name),
            _ => self.name.clone(),
        }
    }
}

/// Интерфейс туннеля ядра сам себя вторым не занимает: туннель уже назван.
pub(crate) fn address_holders(tunnels: &[Tunnel], ifaces: &[IfaceOut]) -> Vec<AddressHolder> {
    let of_tunnels = tunnels.iter().flat_map(|t| {
        let addresses = t.interface.addresses.iter().filter_map(|a| bare_ip_host(a));
        addresses.map(|address| AddressHolder {
            address,
            name: t.name.clone(),
            id: HolderId::Tunnel(t.id.to_string()),
        })
    });
    let is_tunnel = |i: &IfaceOut| tunnels.iter().any(|t| t.link.as_ref().is_some_and(|l| l.ndms == i.id));
    let of_router = ifaces.iter().filter(|i| !is_tunnel(i)).filter_map(|i| {
        let name = match i.description.trim() {
            "" => &i.id,
            named => named,
        };
        Some(AddressHolder {
            address: bare_ip_host(&i.address)?,
            name: name.to_owned(),
            id: HolderId::Interface(i.id.clone()),
        })
    });
    of_tunnels.chain(of_router).collect()
}
