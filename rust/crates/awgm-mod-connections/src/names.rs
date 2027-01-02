//! Имена клиентов сервера AmneziaWG по адресу. Устройства домашней сети — `awgm_proto::hotspot`.

use std::collections::HashMap;
use std::net::IpAddr;

use awgm_proto::core::{Core, CoreError};
use serde::Deserialize;

pub const PEERS: &str = "awgserver.clients";

#[derive(Deserialize)]
struct Peers {
    clients: Vec<Peer>,
}

#[derive(Deserialize)]
struct Peer {
    name: String,
    address: IpAddr,
}

pub async fn peers(core: &Core) -> Result<HashMap<IpAddr, String>, CoreError> {
    let all = core.shared::<Peers>(PEERS).await?.clients;
    Ok(all.into_iter().filter(|c| !c.name.is_empty()).map(|c| (c.address, c.name)).collect())
}
