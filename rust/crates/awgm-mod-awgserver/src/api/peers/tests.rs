//! `.conf` и строка списка.

use awgm_devkit::rig::raw;
use awgm_proto::{HEADER_CORE_VERSION, VERSION, exit};
use serde_json::{Value, json};

use crate::api::SERVERS_PATH;
use crate::fixtures::{iface, ours, owned, server};
use crate::testrig::Keenetic;

const CONF: &str = "/api/m/awgserver/servers/s-0a1b2c3d/peers/p-1/conf";

// B20, B28: текст с ключом клиента, `no-store`; без секрета — 409. Мутации: заголовка нет; DNS не из
// `Bridge0`; проверка секрета снята: красный.
#[tokio::test]
async fn peers_b20_conf() {
    let ifaces = vec![
        ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1"),
        iface("Bridge1", "Bridge", "", "192.168.2.1", "255.255.255.0"),
        iface("Bridge0", "Bridge", "", "192.168.1.1", "255.255.255.0"),
        iface("PPPoE0", "PPPoE", "", "93.184.216.34", "255.255.255.255"),
    ];
    let mut adopted = server();
    adopted["peers"].as_array_mut().unwrap().push(json!({"id": "p-2", "name": "Чужой", "publicKey": "K2", "address": "10.8.0.5",
        "enabled": true, "dns": [], "allowedIps": [], "remoteSubnets": []}));
    let h = Keenetic::new("conf", ifaces).await.with(json!([adopted]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}));
    h.stand().rci.insert("show/ip/route", json!([{"destination": "0.0.0.0/0", "interface": "PPPoE0"}]));
    let m = h.started().await;
    let version = [(HEADER_CORE_VERSION, VERSION)];
    let (status, headers, text) = raw(h.rig.sock(), "GET", CONF, &version, "").await.unwrap();
    assert_eq!((status, headers["cache-control"].to_str().unwrap()), (200, "no-store"));
    let text = String::from_utf8(text.to_vec()).unwrap();
    for line in ["PrivateKey = PEER-PRIVATE", "DNS = 192.168.1.1", "PresharedKey = PEER-PSK", "Endpoint = 93.184.216.34:51820"] {
        assert!(text.contains(line), "{line}: {text}");
    }
    let (status, answer) = h.rig.call("GET", &CONF.replace("p-1", "p-2"), "").await;
    assert_eq!((status, answer["code"].as_str()), (409, Some("awgserver.no_secret")));
    assert_eq!(m.stop().await, exit::OK);
}

// B21, B44: в строке списка — режим и адрес с портом; не определился — поля нет; заданный — без чтений.
// Мутации: `mode` или `endpoint` не отдаются; заданный адрес заменён найденным; чтения без нужды: красный.
#[tokio::test]
async fn servers_b44_row_has_mode_and_endpoint() {
    for (stored, want, reads) in [(json!("vpn.example.org"), json!("vpn.example.org:51820"), 0), (Value::Null, Value::Null, 1)] {
        let mut record = server();
        if !stored.is_null() {
            record["endpointHost"] = stored.clone();
        }
        let h = Keenetic::new("row", vec![]).await.with(json!([record]), json!({}));
        let m = h.started().await;
        let (status, rows) = h.rig.call("GET", SERVERS_PATH, "").await;
        assert_eq!((status, &rows[0]["mode"], &rows[0]["endpoint"]), (200, &json!("2.0"), &want));
        assert_eq!(h.rig.count("GET /ndms/rci/show/ndns"), reads);
        assert_eq!(m.stop().await, exit::OK);
    }
}
