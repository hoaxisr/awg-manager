//! `POST` и `DELETE /ndms/interfaces/{id}/adopt`, владелец в `GET /ndms/interfaces` и списки панели.

use super::*;
use crate::testutil::{WgRow, wireguard_rows};

async fn cx_rows(rows: &[WgRow], seed: Option<Value>) -> Cx {
    let f = FakeNdms::start(KN1810).await;
    let names = wireguard_rows(&f, rows);
    let mut all = mods();
    all.push((installed("second", &["ndms.read", "ndms.write"], &[], &[]), me()));
    let c = cx_on(f, seed, all).await;
    for name in names {
        c.sysfs(&name);
    }
    c
}

// Мутации: право не проверяется; `Taken` — не 409; `owner` виден и чужому модулю; `owner` по метке, а не по владельцу
// → красный.
#[tokio::test]
async fn adopt_handles_and_owner() {
    let c = cx_rows(&[("Wireguard1", "дача", KEY, ""), ("Wireguard2", "VPN", KEY, "192.0.2.1")], None).await;
    let path = |id: &str| format!("/ndms/interfaces/{id}/adopt");
    let own = json!({"ownId": "s-1"});
    for method in ["POST", "DELETE"] {
        let (s, v) = c.call(method, &path("Wireguard1"), "other", own.clone()).await;
        assert_eq!((s, err(&v)), (403, "capability_missing"), "{v}");
    }
    assert_eq!(c.call("POST", &path("Wireguard1"), "hello", own.clone()).await, (200, json!({"id": "Wireguard1", "kernel": "nwg1"})));
    let (s, v) = c.call("POST", &path("Wireguard2"), "hello", json!({"ownId": "s-2"})).await;
    assert_eq!((s, err(&v)), (409, "conflict"), "{v}");
    let (s, v) = c.call("POST", &path("Wireguard1"), "second", own.clone()).await;
    assert_eq!((s, err(&v)), (409, "conflict"), "{v}");
    let (s, v) = c.call("POST", &path("Wireguard9"), "hello", json!({"ownId": "s-2"})).await;
    assert_eq!((s, err(&v)), (404, "not_found"), "{v}");
    let (s, v) = c.call("POST", &path("Wireguard1"), "hello", json!({"ownId": "S 1"})).await;
    assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");

    let seen = async |module: &str| {
        let list = c.core(module).ndms_interfaces(true).await.unwrap();
        let i = list.into_iter().find(|i| i.id == "Wireguard1").unwrap();
        (i.own, i.owner.map(|o| o.to_string()))
    };
    assert_eq!((seen("hello").await, seen("second").await), ((true, Some("s-1".to_owned())), (true, None)));
    let (s, v) = c.call("DELETE", &path("Wireguard1"), "second", Value::Null).await;
    assert_eq!((s, err(&v)), (403, "not_owned"), "{v}");
    c.core("hello").ndms_forget_iface("Wireguard1").await.unwrap();
    assert_eq!(seen("hello").await, (false, None));
    assert_eq!(c.core("hello").ndms_adopt_iface("Wireguard1", &"s-1".parse().unwrap()).await.unwrap().kernel, "nwg1");
    assert_eq!(cmds(&c.f), Vec::<Value>::new());
}

// R150 п.2: общий набор записей — каждая не больше чем в одном списке панели, и принятый, ставший в Keenetic клиентом.
// Мутация: `owned` без принятых → в двух списках, красный.
#[tokio::test]
async fn adopt_every_record_is_in_one_list() {
    let mut d = CoreData::default();
    let t: TunnelId = "t-aaaaaa".parse().unwrap();
    record::create(&mut d, t.clone(), serde_json::from_value::<TunnelCreate>(create_body("tun")).unwrap(), None, 1).unwrap();
    let mut seed = serde_json::to_value(&d).unwrap();
    // Метку туннеля стёрли: он узнаётся по записи.
    seed["tunnels"]["t-aaaaaa"]["owned"] = json!({"link": {"backend": "nativewg", "ndms": "Wireguard1", "kernel": "nwg1"}});
    seed["adopted"] = json!({
        "Wireguard2": {"module": "hello", "ownId": "s-2", "publicKey": KEY},
        "Wireguard3": {"module": "hello", "ownId": "s-3", "publicKey": KEY},
        "Wireguard4": {"module": "hello", "ownId": "s-4", "publicKey": PRIV},
    });
    let rows = [
        ("Wireguard0", awgm_proto::ndms::BUILTIN_SERVER, KEY, ""),
        ("Wireguard1", "tun", KEY, "192.0.2.1"),
        ("Wireguard2", "принят", KEY, ""),
        ("Wireguard3", "принят и стал клиентом", KEY, "192.0.2.1"),
        ("Wireguard4", "сменил ключ", KEY, ""),
        ("Wireguard5", "x [awgm:hello/s-5]", KEY, ""),
        ("Wireguard6", "VPN", KEY, "192.0.2.1"),
    ];
    let c = cx_rows(&rows, Some(seed)).await;
    let core = c.core("hello");
    let tunnels = vec!["Wireguard1".to_owned()];
    let router: Vec<String> = crate::tunnel::router::list(&c.w).await.unwrap_or_else(|_| panic!("туннели роутера")).iter().map(|v| serde_json::to_value(v).unwrap()["id"].as_str().unwrap().to_owned()).collect();
    let servers: Vec<String> = core.ndms_interfaces(true).await.unwrap().into_iter().filter(|i| i.owner.is_some()).map(|i| i.id).collect();
    let foreign: Vec<String> = core.ndms_wireguard().await.unwrap().into_iter().filter(|w| w.server && !w.own).map(|w| w.id).collect();
    assert_eq!((router.join(" "), servers.join(" "), foreign.join(" ")), ("Wireguard6".into(), "Wireguard2 Wireguard3 Wireguard5".into(), "Wireguard0 Wireguard4".into()));
    let mut all = [tunnels, router, servers, foreign].concat();
    all.sort();
    assert_eq!(all, rows.map(|r| r.0.to_owned()));
}
