use awgm_proto::{DIAGNOSTICS_PATH, exit};
use awgm_net::wgnl::PeerStat;
use serde_json::{Value, json};

use crate::fixtures::{ours, owned, server};
use awgm_proto::clock::unix_now;
use awgm_proto::keys;
use crate::testrig::{Keenetic, SERVER, settings};

// B37: раздел целиком, после отказа с цитатой команды. Мутации: любое поле; `redact` не чистит имена, кавычки,
// слова с цифрами или длинные; отказ не запоминается; раздел читает роутер свежим или клиентов: красный.
#[tokio::test]
async fn diag_b37_holds_no_secrets() {
    let secrets = [
        "c2VydmVyLXByaXZhdGUta2V5LXNlZWRlZC1hYmNkZWY=",
        "cHNrLXNlZWRlZC1hbmQtdmVyeS1sb25nLXZhbHVlcw==",
        "cGVlci1wcml2YXRlLWtleS1zZWVkZWQtbG9uZy1hYmM=",
        "Бабушкин планшет",
        "vpn.example.org",
        "4242",
        "1111111111",
        "<b 0x8a1f>",
        "192.168.77.0",
        "10.8.0.2",
        "aGVhZGVyLXByb3RlY3Rpb24ta2V5LXNlZWRlZC1hYmM=",
    ];
    let mut record = server();
    record["privateKey"] = json!(secrets[0]);
    record["endpointHost"] = json!(secrets[4]);
    record["asc"]["jmax"] = json!(4242);
    record["asc"]["h1"] = json!(secrets[6]);
    record["asc"]["headerProtectionKey"] = json!(secrets[10]);
    let peer = &mut record["peers"][0];
    peer["name"] = json!(secrets[3]);
    peer["publicKey"] = json!(keys::base64(&[7; 32]));
    peer["presharedKey"] = json!(secrets[1]);
    peer["privateKey"] = json!(secrets[2]);
    peer["remoteSubnets"] = json!([format!("{}/24", secrets[8])]);
    peer["signature"] = json!({"profile": "custom", "i1": secrets[7], "i2": "", "i3": "", "i4": "", "i5": ""});
    let h = Keenetic::new("diag", vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1")]).await;
    let h = h.with(json!([record]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}));
    let m = h.started().await;
    let stat = PeerStat { public_key: [7; 32], endpoint: "203.0.113.14:5000".parse().ok(), last_handshake: Some(unix_now() - 30), rx: 1, tx: 1, allowed_ips: vec![] };
    h.wg.set("nwg3", vec![stat]);
    h.rig.call("GET", SERVER, "").await;
    // Отказ со всем, что прошивка могла процитировать.
    let quoted = format!("{} \"Ещё не записано\"", secrets.join(" "));
    h.answer_instead("POST", "/ndms/write", 502, json!({"code": "ndms_rejected", "message": format!("invalid argument {quoted}")}));
    assert_eq!(h.rig.call("POST", &format!("{SERVER}/stop"), "").await.0, 502);
    let (reads, asked) = (h.wg.reads(), h.rig.requests().len());

    let (status, report) = h.rig.call("GET", DIAGNOSTICS_PATH, "").await;
    assert_eq!(status, 200);
    assert_eq!(h.wg.reads(), reads);
    // Из памяти ядра: без `fresh`.
    let read: Vec<_> = h.rig.fake.requests().split_off(asked).into_iter().map(|r| (r.path, r.query)).collect();
    assert_eq!(read, [("/ndms/interfaces".to_owned(), String::new())]);
    let text = report.to_string();
    for secret in secrets.iter().chain(&["203.0.113.14", "SERVER-PUBLIC", "Ещё не записано"]) {
        assert!(!text.contains(secret), "в разделе {secret:?}: {text}");
    }
    let age = report["servers"][0]["handshakeAge"]["p-1"].as_u64().unwrap();
    assert!((30..40).contains(&age), "{age}");
    let mut section = report["servers"][0].clone();
    section.as_object_mut().unwrap().remove("handshakeAge");
    let refusal = section.as_object_mut().unwrap().remove("lastRefusal").unwrap();
    assert_eq!(refusal["step"], "up");
    assert!(refusal["text"].as_str().unwrap().starts_with("invalid argument"), "{refusal}");
    assert_eq!(
        section,
        json!({
            "id": "s-0a1b2c3d", "link": {"ndms": "Wireguard2", "kernel": "nwg3"}, "mode": "2.0", "port": 51820,
            "subnet": "10.8.0.0/24", "mtu": 1376, "nat": "internet-only", "exits": [], "lanSegments": ["Bridge0"], "clientsAccess": false,
            "policy": null, "state": "stopped", "endpoint": "set",
            "peers": {"total": 1, "enabled": 1, "withoutSecret": 0, "online": 1}, "remoteSubnets": 1,
        })
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B37: незаданный адрес — чем нашёлся в последний раз; чтения не было — «не определён», чтений клиентов тоже.
// Мутации: способ не запоминается; KeenDNS и WAN перепутаны; «на связи» без чтения: красный.
#[tokio::test]
async fn diag_b37_how_the_endpoint_was_found() {
    for (routes, ndns, want) in [
        (json!([{"destination": "0.0.0.0/0", "interface": "PPPoE0"}]), None, "wan"),
        (json!([]), Some(json!({"booked": "router", "domain": "keenetic.link", "access": "direct"})), "keendns"),
        (json!([]), None, "unknown"),
    ] {
        let mut wan = ours("PPPoE0", "", "", "93.184.216.34");
        wan.description = String::new();
        let h = Keenetic::new("how", vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1"), wan]).await;
        h.stand().rci.insert("show/ip/route", routes);
        if let Some(ndns) = ndns {
            h.stand().rci.insert("show/ndns", ndns);
        }
        let mut edit = settings(&server());
        edit.as_object_mut().unwrap().remove("endpointHost");
        let h = h.with(json!([server()]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}));
        let m = h.started().await;
        let section = async || h.rig.call("GET", DIAGNOSTICS_PATH, "").await.1["servers"][0].clone();
        let before: Value = section().await;
        assert_eq!((&before["endpoint"], &before["peers"]["online"], &before["lastRefusal"]), (&json!("unknown"), &Value::Null, &Value::Null));
        h.rig.call("GET", SERVER, "").await;
        assert_eq!(section().await["endpoint"], want);
        assert_eq!(m.stop().await, exit::OK);
    }
}
