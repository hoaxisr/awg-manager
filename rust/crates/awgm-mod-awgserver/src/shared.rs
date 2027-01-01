//! Открытое соседям (B47, MODULES.md §1): имена клиентов по их адресам. Только названные здесь поля: рядом в записи
//! лежат ключи.

use axum::extract::State;
use axum::response::Json;
use serde::Serialize;

use crate::ops::St;

#[derive(Serialize)]
pub struct Clients {
    clients: Vec<Client>,
}

#[derive(Serialize)]
struct Client {
    name: String,
    address: String,
}

/// Клиенты всех серверов, и выключенные; роутер не спрашивается.
pub async fn clients(State(st): State<St>) -> Json<Clients> {
    let data = st.store.get();
    let all = data.servers.iter().flat_map(|s| &s.peers);
    Json(Clients { clients: all.map(|p| Client { name: p.name.clone(), address: p.address.to_string() }).collect() })
}

#[cfg(test)]
mod tests {
    use crate::testrig::Keenetic;
    use serde_json::json;

    // Мутации: лишнее поле в типе; только первый сервер; чтение роутера → красный.
    #[tokio::test]
    async fn neighbours_see_only_names_and_addresses() {
        let h = Keenetic::two("shared").await;
        let _m = h.started().await;
        let before = h.rig.requests().len();
        let (status, got) = h.rig.call("GET", "/shared/awgserver.clients", "").await;
        let client = json!({"name": "Ноутбук", "address": "10.8.0.2"});
        assert_eq!((status, got), (200, json!({"clients": [client, client]})));
        assert_eq!(h.rig.requests().len(), before);
    }
}
