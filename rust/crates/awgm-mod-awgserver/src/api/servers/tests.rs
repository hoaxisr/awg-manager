//! Карточка сервера.

use serde_json::{Value, json};

use crate::fixtures::{iface, ours, owned, server};
use crate::testrig::Keenetic;

// B7, B21, B25: всё из записи, кроме ключей; состояние, `link` и адрес для клиентов. Мутации: `Masking` отдаёт
// ключ защиты заголовков; `hasSecret` всегда `true`; KeenDNS не спрошен: красный.
#[tokio::test]
async fn servers_b7_card_has_no_secrets() {
    let mut record = server();
    record["asc"]["headerProtectionKey"] = json!("HPK-SECRET");
    let mut adopted = record["peers"][0].clone();
    adopted["id"] = json!("p-2");
    for field in ["privateKey", "presharedKey"] {
        adopted.as_object_mut().unwrap().remove(field);
    }
    record["peers"].as_array_mut().unwrap().push(adopted);
    let ifaces = vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1"), iface("PPPoE0", "PPPoE", "", "93.184.216.34", "255.255.255.255")];
    let h = Keenetic::new("card", ifaces).await.with(json!([record]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}));
    h.stand().rci.insert("show/ip/route", json!([{"destination": "0.0.0.0/0", "interface": "PPPoE0"}]));
    let m = h.started().await;
    let (status, card) = h.rig.call("GET", "/api/m/awgserver/servers/s-0a1b2c3d", "").await;
    assert_eq!(status, 200, "{card}");
    let text = card.to_string();
    for secret in ["SERVER-PRIVATE", "PEER-PRIVATE", "PEER-PSK", "HPK-SECRET"] {
        assert!(!text.contains(secret), "{secret}: {card}");
    }
    let mut asc = server()["asc"].clone();
    asc.as_object_mut().unwrap().remove("headerProtectionKey");
    let peer = |id: &str, has_secret: bool| {
        json!({"id": id, "name": "Ноутбук", "publicKey": "PEER-PUBLIC", "address": "10.8.0.2", "enabled": true, "hasSecret": has_secret,
               "dns": [], "allowedIps": ["0.0.0.0/0"], "remoteSubnets": [],
               "online": false, "rx": 0, "tx": 0})
    };
    assert_eq!(
        card,
        json!({"id": "s-0a1b2c3d", "name": "Дом", "mode": "2.0", "address": "10.8.0.1", "prefix": 24, "port": 51820, "mtu": 1376,
               "publicKey": "SERVER-PUBLIC", "asc": asc, "dns": [], "nat": "internet-only", "lanSegments": ["Bridge0"],
               "link": {"ndms": "Wireguard2", "kernel": "nwg3"}, "state": "running", "endpoint": "93.184.216.34:51820", "foreignAcl": [],
               "peers": [peer("p-1", true), peer("p-2", false)]})
    );
    h.stand().rci.insert("show/ndns", json!({"booked": "router", "domain": "keenetic.link", "access": "direct"}));
    let (_, card) = h.rig.call("GET", "/api/m/awgserver/servers/s-0a1b2c3d", "").await;
    assert_eq!(card["endpoint"], "router.keenetic.link:51820");
    for unknown in ["s-00000009", "Дом"] {
        let path = format!("/api/m/awgserver/servers/{}", unknown.replace("Дом", "%D0%94"));
        assert_eq!(h.rig.call("GET", &path, "").await.0, 404, "{unknown}");
    }
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B21: заданный адрес — без чтений роутера; не определился — поля нет, карточка есть.
// Мутации: `?` на отказе `find`; чтения при заданном адресе: красный.
#[tokio::test]
async fn servers_b21_endpoint_of_the_card() {
    for (stored, want) in [(json!("2001:db8::7"), json!("[2001:db8::7]:51820")), (Value::Null, Value::Null)] {
        let mut record = server();
        if !stored.is_null() {
            record["endpointHost"] = stored.clone();
        }
        let h = Keenetic::new("host", vec![]).await.with(json!([record]), json!({}));
        let m = h.started().await;
        let (status, card) = h.rig.call("GET", "/api/m/awgserver/servers/s-0a1b2c3d", "").await;
        assert_eq!((status, &card["endpoint"], &card["state"]), (200, &want, &json!("missing")));
        assert_eq!(h.rig.count("GET /ndms/rci/show/ndns"), usize::from(stored.is_null()));
        assert_eq!(m.stop().await, awgm_proto::exit::OK);
    }
}

// B25: список роутера не прочитан — записи всё равно отдаются, состояние неизвестно и причина названа; карточка
// новых чтений не ждёт. Мутации: `?` на отказе списка; `missing` вместо `unknown`; причина потеряна; адрес ищется
// у молчащего роутера; заданный адрес потерян: красный.
#[tokio::test]
async fn servers_b25_a_silent_router_does_not_hide_the_records() {
    for host in [None, Some("vpn.example.org")] {
        let mut record = server();
        if let Some(host) = host {
            record["endpointHost"] = json!(host);
        }
        let h = Keenetic::new("silent", vec![]).await.with(json!([record]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}));
        h.stand().refuse = vec![("GET /ndms/interfaces", 503)];
        let m = h.started().await;
        let (listed, rows) = h.rig.call("GET", "/api/m/awgserver/servers", "").await;
        let (opened, card) = h.rig.call("GET", "/api/m/awgserver/servers/s-0a1b2c3d", "").await;
        assert_eq!((listed, opened), (200, 200));
        for answer in [&rows[0], &card] {
            assert_eq!(json!([answer["name"], answer["state"], answer["reason"]["code"]]), json!(["Дом", "unknown", "ndms_rejected"]));
        }
        assert_eq!(card["endpoint"].as_str(), host.map(|h| format!("{h}:51820")).as_deref());
        assert!(h.rig.requests().iter().all(|r| !r.starts_with("GET /ndms/rci/")));
        assert_eq!(m.stop().await, awgm_proto::exit::OK);
    }
}

// B25: `?fresh=true` доходит до ядра, без него список — известный ядру. Мутации: всегда `false`; всегда `true`:
// красный.
#[tokio::test]
async fn servers_b25_fresh_on_the_page_opening() {
    let h = Keenetic::new("fresh", vec![]).await.with(json!([server()]), json!({}));
    let m = h.started().await;
    for path in ["/api/m/awgserver/servers", "/api/m/awgserver/servers/s-0a1b2c3d"] {
        for query in ["", "fresh=true"] {
            assert_eq!(h.rig.call("GET", &format!("{path}?{query}"), "").await.0, 200);
            let all = h.rig.fake.requests();
            assert_eq!(all.iter().rfind(|r| r.path == "/ndms/interfaces").unwrap().query, query, "{path}");
        }
    }
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}
