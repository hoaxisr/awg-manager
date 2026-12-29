//! API за прокси ядра. Типы ответов секретных полей не имеют (B7).

use std::net::Ipv4Addr;

use awgm_proto::name::OwnId;
use awgm_proto::routes::{refusals, same_version};
use awgm_store::StoreHandle;
use axum::Router;
use axum::extract::State;
use axum::response::Json;
use axum::routing::get;
use serde::Serialize;

use crate::data::Data;

pub const SERVERS_PATH: &str = "/api/m/awgserver/servers";

pub fn router(store: StoreHandle<Data>) -> Router {
    let app = Router::new().route(SERVERS_PATH, get(servers));
    same_version(refusals(app)).with_state(store)
}

/// Строка списка (B44): без пиров.
#[derive(Serialize)]
struct ServerRow {
    id: OwnId,
    name: String,
    port: u16,
    address: Ipv4Addr,
    prefix: u8,
    peers: usize,
}

async fn servers(State(store): State<StoreHandle<Data>>) -> Json<Vec<ServerRow>> {
    let data = store.get();
    Json(
        data.servers
            .iter()
            .map(|s| ServerRow { id: s.id.clone(), name: s.name.clone(), port: s.port, address: s.address, prefix: s.prefix, peers: s.peers.len() })
            .collect(),
    )
}
