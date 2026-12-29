//! Жизнь модуля (MODULES.md §4). Приводить на старте пока нечего: серверу модуль ничего не
//! досылает (B3).

use std::future::Future;

use awgm_proto::env::Env;
use awgm_proto::{log, module, start};

use crate::{api, data};

pub const NAME: &str = "awgserver";

/// Модуль от чтения окружения до выхода; результат — код выхода.
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    let load = |env: &Env| awgm_store::load(env.data_file.clone(), data::SCHEMA, |w| log::warn(w));
    module::run(NAME, get, stop, load, |core, store| (api::router(store), start::hold(core))).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_devkit::rig::Rig;
    use awgm_devkit::wired::{foreign_core, refuses_bad_data, wired};
    use awgm_proto::VERSION;
    use awgm_proto::manifest::{Capability, Manifest, stamp};
    use serde_json::{Value, json};

    async fn rig(name: &str) -> Rig {
        Rig::new(name, NAME).await
    }

    fn server() -> Value {
        json!({
            "id": "s-0a1b2c3d", "name": "Дом", "mode": "2.0", "address": "10.8.0.1", "prefix": 24,
            "port": 51820, "mtu": 1376, "privateKey": "SERVER-PRIVATE", "publicKey": "SERVER-PUBLIC",
            "asc": {"qlen": 1000, "jc": 4, "jmin": 70, "jmax": 300, "s1": 20, "s2": 25, "s3": 10, "s4": 8,
                    "h1": "1", "h2": "2", "h3": "3", "h4": "4"},
            "dns": [], "nat": "internet-only", "lanSegments": ["Bridge0"],
            "peers": [{"id": "p-1", "name": "Ноутбук", "publicKey": "PEER-PUBLIC", "privateKey": "PEER-PRIVATE",
                       "presharedKey": "PEER-PSK", "address": "10.8.0.2", "enabled": true, "dns": [],
                       "allowedIps": ["0.0.0.0/0"], "remoteSubnets": []}]
        })
    }

    fn file(server: Value) -> String {
        json!({"schema": 1, "servers": [server], "owned": {"s-0a1b2c3d": {"link": {"ndms": "Wireguard2", "kernel": "nwg2"}, "staticNat": []}}}).to_string()
    }

    // Каркас подключён. Мутация: `start::hold` заменить на `std::future::pending` → нет `ready`.
    #[tokio::test]
    async fn awgserver_is_wired() {
        wired(async || rig("wired").await, run, api::SERVERS_PATH).await;
    }

    // Мутация: `api::router` без `routes::same_version` → красный.
    #[tokio::test]
    async fn awgserver_refuses_a_foreign_core() {
        let h = rig("version").await;
        // Пишущих ручек пока нет.
        foreign_core(&h, h.started(run).await, api::SERVERS_PATH, &[]).await;
    }

    // Нет файла — список пуст. B44, B7: есть запись — строка без пиров и ключей.
    // Мутации: отдавать `Server` вместо `ServerRow`; `peers` считать от нуля — красный.
    #[tokio::test]
    async fn awgserver_b44_lists_servers_without_secrets() {
        let h = rig("list").await;
        let m = h.started(run).await;
        assert_eq!(h.call("GET", api::SERVERS_PATH, "").await, (200, json!([])));
        assert_eq!(m.stop().await, awgm_proto::exit::OK);

        std::fs::write(h.data(), file(server())).unwrap();
        let m = h.started(run).await;
        let row = json!({"id": "s-0a1b2c3d", "name": "Дом", "port": 51820, "address": "10.8.0.1", "prefix": 24, "peers": 1});
        assert_eq!(h.call("GET", api::SERVERS_PATH, "").await, (200, json!([row])));
        assert_eq!(m.stop().await, awgm_proto::exit::OK);
    }

    // B1: неизвестное поле на любой глубине и чужая схема — код 78, файл не тронут.
    // Мутации: снять `deny_unknown_fields` у `Data`, `Server` или `Peer` → старт, красный.
    #[tokio::test]
    async fn awgserver_b1_refuses_bad_data() {
        let mut server_extra = server();
        server_extra["colour"] = json!(1);
        let mut peer_extra = server();
        peer_extra["peers"][0]["flavour"] = json!(1);
        let (server_extra, peer_extra) = (file(server_extra), file(peer_extra));
        let cases = [
            (r#"{"schema":1,"servers":[],"owned":{},"extra":1}"#, "extra"),
            (server_extra.as_str(), "colour"),
            (peer_extra.as_str(), "flavour"),
            (r#"{"schema":2,"servers":[],"owned":{}}"#, "schema 2"),
        ];
        refuses_bad_data(&rig("bad").await, run, &cases).await;
    }

    // Мутации: другой ключ в манифесте, лишнее право, другая схема — красный.
    #[test]
    fn awgserver_manifest_is_valid_and_matches_code() {
        let src = include_bytes!("../manifest.json");
        let m = Manifest::parse(&stamp(src, VERSION).unwrap()).unwrap();
        assert_eq!(m.name.as_str(), NAME);
        assert_eq!(m.bin, env!("CARGO_PKG_NAME"));
        assert_eq!(m.capabilities, [Capability::NdmsRead, Capability::NdmsWrite]);
        assert_eq!(m.resources, ["awgserver.servers", "awgserver.card"]);
        assert_eq!(m.streams, ["awgserver.peers"]);
        assert_eq!(m.schema, data::SCHEMA);
    }
}
