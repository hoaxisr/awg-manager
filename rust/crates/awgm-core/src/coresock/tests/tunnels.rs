//! Тесты туннелей, заведённых модулем.

use super::*;

pub(super) const MINE: &str = "t-aaaaaa";
pub(super) const THEIRS: &str = "t-bbbbbb";
pub(super) const USERS: &str = "t-cccccc";

/// `core.json` до старта: туннель `hello`, туннель `other`, туннель пользователя — все
/// выключены.
pub(super) async fn cx_owned() -> Cx {
    let mut d = CoreData::default();
    for (i, by) in [(MINE, Some("hello")), (THEIRS, Some("other")), (USERS, None)] {
        let c = serde_json::from_value::<TunnelCreate>(create_body(i)).unwrap();
        record::create(&mut d, i.parse().unwrap(), c, by.map(|m| m.parse().unwrap()), 1).unwrap();
    }
    cx_on(FakeNdms::start(KN1810).await, Some(serde_json::to_value(&d).unwrap()), mods()).await
}

pub(super) fn endpoint_edit(ep: &str) -> Value {
    json!({"peer": {"publicKey": KEY, "endpoint": ep, "allowedIps": ["0.0.0.0/0"]}})
}

/// id из `tunnel.changed`, уже лежащих на шине.
pub(super) fn changed_ids(tap: &mut mpsc::UnboundedReceiver<Arc<Event>>) -> Vec<String> {
    std::iter::from_fn(|| tap.try_recv().ok())
        .filter_map(|e| match &*e {
            Event::Core(CoreEvent::TunnelChanged { id }) => Some(id.to_string()),
            _ => None,
        })
        .collect()
}

// Мутация: писать создателя всегда (`Some` и для панели) → контроль красный; не писать
// → первый случай красный.
#[tokio::test]
async fn coresock_tunnel_create_records_creator() {
    let c = cx().await;
    let (s, v) = c.call("POST", "/tunnels", "hello", create_body("mod")).await;
    assert_eq!(s, 201, "{v}");
    let id = v["id"].as_str().unwrap().to_owned();
    let (s, u) = c.api("POST", "/api/tunnels", create_body("usr")).await;
    assert_eq!(s, 201, "{u}");
    let uid = serde_json::from_str::<Value>(&u).unwrap()["id"].as_str().unwrap().to_owned();
    let disk = c.disk_json();
    assert_eq!((&disk["tunnels"][&id]["createdBy"], &disk["tunnels"][&id]["enabled"]), (&json!("hello"), &json!(false)), "{disk}");
    assert!(disk["tunnels"][&uid].get("createdBy").is_none(), "{disk}");
    // Ответ один и тот же у `core.sock` и публичного API.
    let (_, list) = c.call("GET", "/tunnels", "ro", Value::Null).await;
    let (_, public) = c.api("GET", "/api/tunnels", Value::Null).await;
    assert_eq!(list, serde_json::from_str::<Value>(&public).unwrap());
    let by = |i: &str| list.as_array().unwrap().iter().find(|t| t["id"] == i).unwrap().get("createdBy").cloned();
    assert_eq!((by(&id), by(&uid)), (Some(json!("hello")), None), "{list}");
    let key = "fE/wdxzl0klVp/IR8UcaoGUMjqaWi3jAd7KzHKFS6Ds=";
    assert!(list.as_array().unwrap().iter().all(|t| t["publicKey"] == key), "{list}");
    // R038: включить можно только при создании — в правке поля нет.
    let mut on = create_body("on");
    on["enabled"] = json!(true);
    let (s, v) = c.call("POST", "/tunnels", "hello", on).await;
    assert_eq!(s, 201, "{v}");
    let on = v["id"].as_str().unwrap();
    assert_eq!(c.disk_json()["tunnels"][on]["enabled"], true);
    let (s, v) = c.call("PUT", &format!("/tunnels/{on}"), "hello", json!({"enabled": false})).await;
    assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
    // Клиент модуля — тот же путь.
    let tid = c.core("other").create_tunnel(&create_body("via-client")).await.unwrap();
    assert_eq!(c.core("ro").tunnel(&tid).await.unwrap().created_by.map(|m| m.to_string()).as_deref(), Some("other"));
}

// Мутация: не слать задаче `Edited` → после разбора очередей `tunnel.changed` нет, красный.
#[tokio::test]
async fn coresock_tunnel_edit_own_204() {
    let c = cx_owned().await;
    // Старт задач разобран и опубликован: дальше на шине — только от правки.
    c.t.sync().await;
    let mut tap = c.w.bus.tap();
    let (s, v) = c.call("PUT", &format!("/tunnels/{MINE}"), "hello", endpoint_edit("198.51.100.7:443")).await;
    assert_eq!(s, 204, "{v}");
    let disk = c.disk_json();
    assert_eq!(disk["tunnels"][MINE]["peer"]["endpoint"], "198.51.100.7:443");
    assert_eq!(disk["tunnels"][MINE]["createdBy"], "hello");
    c.t.sync().await;
    let ids = changed_ids(&mut tap);
    assert!(!ids.is_empty() && ids.iter().all(|i| i == MINE), "{ids:?}");
    c.core("hello").edit_tunnel(&MINE.parse().unwrap(), &json!({"name": "via-client"})).await.unwrap();
    assert_eq!(c.disk_json()["tunnels"][MINE]["name"], "via-client");
}

// Мутация: снять проверку владения в `record::edit` → 204, красный. Проверка вне
// мутатора невозможна без `by` у `record::edit` — держит сигнатура (F12).
#[tokio::test]
async fn coresock_tunnel_edit_foreign_403() {
    let c = cx_owned().await;
    c.t.sync().await;
    let mut tap = c.w.bus.tap();
    let before = c.disk();
    for foreign in [USERS, THEIRS] {
        let (s, v) = c.call("PUT", &format!("/tunnels/{foreign}"), "hello", endpoint_edit("198.51.100.7:443")).await;
        assert_eq!((s, err(&v)), (403, "not_owned"), "{foreign}: {v}");
        assert_eq!(c.disk(), before, "{foreign}");
    }
    let (s, v) = c.call("PUT", "/tunnels/t-zzzzzz", "hello", endpoint_edit("198.51.100.7:443")).await;
    assert_eq!((s, err(&v)), (404, "not_found"), "{v}");
    // Через чужой туннель — ни создать, ни перевесить свой.
    let mut via = create_body("via");
    via["wan"] = json!({"tunnel": THEIRS});
    let (s, v) = c.call("POST", "/tunnels", "hello", via).await;
    assert_eq!((s, err(&v)), (403, "not_owned"), "{v}");
    let (s, v) = c.call("PUT", &format!("/tunnels/{MINE}"), "hello", json!({"wan": {"tunnel": USERS}})).await;
    assert_eq!((s, err(&v)), (403, "not_owned"), "{v}");
    assert_eq!(c.disk(), before);
    // Задачам событий не было: после разбора очередей `tunnel.changed` нет.
    c.t.sync().await;
    assert_eq!(changed_ids(&mut tap), Vec::<String>::new());
}

// Мутация: `from_manifest` всегда `Some` → 201/204, красный.
#[tokio::test]
async fn coresock_tunnel_write_needs_capability() {
    let c = cx_owned().await;
    let before = c.disk();
    for (m, p, b) in [("POST", "/tunnels".to_owned(), create_body("ro")), ("PUT", format!("/tunnels/{MINE}"), json!({"name": "x"}))] {
        let (s, v) = c.call(m, &p, "ro", b).await;
        assert_eq!((s, err(&v), v["details"]["capability"].as_str()), (403, "capability_missing", Some("tunnels.write")), "{m} {p}: {v}");
    }
    assert_eq!(c.disk(), before);
}

// Мутация: снять `deny_unknown_fields` у `TunnelCreate` → 201, красный.
#[tokio::test]
async fn coresock_tunnel_creator_not_from_body() {
    let c = cx_owned().await;
    let before = c.disk();
    let mut b = create_body("x");
    b["createdBy"] = json!("other");
    let (s, v) = c.call("POST", "/tunnels", "hello", b).await;
    assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
    assert!(v["message"].as_str().unwrap().contains("createdBy"), "{v}");
    let (s, v) = c.call("PUT", &format!("/tunnels/{MINE}"), "hello", json!({"createdBy": "other"})).await;
    assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
    assert!(v["message"].as_str().unwrap().contains("createdBy"), "{v}");
    assert_eq!(c.disk(), before);
    assert_eq!(c.w.store.get().tunnels.len(), 3);
}

// Мутация: смонтировать публичный роутер туннелей на `core.sock` → 204, красный.
#[tokio::test]
async fn coresock_tunnel_no_delete_no_toggle() {
    let c = cx_owned().await;
    for (m, p, want) in [
        ("DELETE", format!("/tunnels/{MINE}"), 405),
        ("POST", format!("/tunnels/{MINE}/start"), 404),
        ("POST", format!("/tunnels/{MINE}/stop"), 404),
    ] {
        let (s, v) = c.call(m, &p, "hello", Value::Null).await;
        assert_eq!(s, want, "{m} {p}: {v}");
    }
    let disk = c.disk_json();
    assert_eq!(disk["tunnels"][MINE]["enabled"], false, "{disk}");
}

const CONF: &str = "[Interface]\nPrivateKey = BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=\nAddress = 10.0.0.7/32\n\
        [Peer]\nPublicKey = AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\nPresharedKey = CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCA=\n\
        Endpoint = 192.0.2.7:4500\n";

fn relay_body(port: u16) -> Value {
    json!({"name": "ph", "backend": "nativewg", "defaultRoute": false, "wan": "auto", "relayPort": port, "conf": CONF})
}

// Модуль заводит туннель за реле одним `conf` и правит его им же (tunnels B40, B50); порт — у одного туннеля (B39).
// Мутация: `core.sock` не разбирает `conf` / порта нет в ответе / прежний PSK остался → красный.
#[tokio::test]
async fn coresock_tunnel_relay_and_conf() {
    let c = cx().await;
    let (s, v) = c.call("POST", "/tunnels", "hello", relay_body(13255)).await;
    assert_eq!(s, 201, "{v}");
    let path = format!("/tunnels/{}", v["id"].as_str().unwrap());
    let (_, t) = c.call("GET", &path, "hello", Value::Null).await;
    assert_eq!((&t["relayPort"], &t["peer"]["endpoint"], &t["hasPresharedKey"]), (&json!(13255), &json!("192.0.2.7:4500"), &json!(true)), "{t}");
    assert!(t.get("endpoint").is_none() && t.get("activeWan").is_none(), "маршрута ещё нет: {t}");
    let (s, v) = c.call("POST", "/tunnels", "hello", relay_body(13255)).await;
    assert_eq!((s, err(&v)), (409, "conflict"), "{v}");
    let (s, v) = c.call("POST", "/tunnels", "hello", relay_body(13256)).await;
    assert_eq!(s, 201, "{v}");
    let (s, v) = c.call("PUT", &format!("/tunnels/{}", v["id"].as_str().unwrap()), "hello", json!({"relayPort": 13255})).await;
    assert_eq!((s, err(&v)), (409, "conflict"), "{v}");
    // Правка с `conf` заменяет пира целиком; порт — прежний.
    let conf = CONF.replace(":4500", ":4600").replace("PresharedKey = CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCA=\n", "");
    let (s, v) = c.call("PUT", &path, "hello", json!({ "conf": conf })).await;
    assert_eq!(s, 204, "{v}");
    let (_, t) = c.call("GET", &path, "hello", Value::Null).await;
    assert_eq!((&t["relayPort"], &t["peer"]["endpoint"], &t["hasPresharedKey"]), (&json!(13255), &json!("192.0.2.7:4600"), &json!(false)), "{t}");
    let before = c.disk();
    for (m, p, b) in [
        ("POST", "/tunnels", { let mut b = relay_body(13300); b["peer"] = create_body("x")["peer"].clone(); b }),
        ("POST", "/tunnels", { let mut b = relay_body(13300); b["backend"] = json!("kernel"); b }),
        // В `.conf` для реле часто стоит адрес самого реле.
        ("POST", "/tunnels", { let mut b = relay_body(13300); b["conf"] = json!(CONF.replace("192.0.2.7", "127.0.0.1")); b }),
        ("PUT", &path, json!({ "conf": CONF.replace("192.0.2.7", "127.0.0.1") })),
    ] {
        let (s, v) = c.call(m, p, "hello", b).await;
        assert_eq!((s, err(&v)), (400, "invalid_body"), "{m}: {v}");
    }
    assert_eq!(c.disk(), before);
}

// Публичный API порт только показывает (B40), а `.conf` такого туннеля не отдаёт (B48). Мутация: снять проверку у
// создания или у правки / отдавать `.conf` → красный.
#[tokio::test]
async fn coresock_tunnel_relay_public_api() {
    let c = cx().await;
    let (s, text) = c.api("POST", "/api/tunnels", relay_body(13255)).await;
    assert!(s == 400 && text.contains("invalid_body") && text.contains("relayPort"), "{s} {text}");
    let (_, v) = c.call("POST", "/tunnels", "hello", relay_body(13255)).await;
    let path = format!("/api/tunnels/{}", v["id"].as_str().unwrap());
    let (s, text) = c.api("PUT", &path, json!({"relayPort": 13256})).await;
    assert!(s == 400 && text.contains("invalid_body"), "{s} {text}");
    let (s, text) = c.api("PUT", &path, json!({"name": "ph2"})).await;
    assert_eq!(s, 204, "{text}");
    let (_, text) = c.api("GET", &path, Value::Null).await;
    assert!(text.contains(r#""relayPort":13255"#) && text.contains("ph2"), "{text}");
    let (s, text) = c.api("POST", &format!("{path}/conf"), Value::Null).await;
    assert!(s == 409 && text.contains("conflict") && text.contains("у компонента"), "{s} {text}");
}

// Мутации: не сверять модуль в id; строки и без `tunnels` в манифесте; ответ не тот, что в списке панели → красный.
#[tokio::test]
async fn coresock_check_of_own_guest_tunnel() {
    let mut m = mods();
    for (i, _) in &mut m[..2] {
        Arc::make_mut(&mut i.manifest).tunnels = true;
    }
    let guest = json!({"name": "Берлин", "kind": "WDTT", "check": {"intervalSec": 90}});
    let ids = ["hello:de-1", "other:de-1", "ro:de-1"];
    let records: serde_json::Map<_, _> = ids.iter().map(|i| ((*i).to_owned(), guest.clone())).collect();
    let mut seed = serde_json::to_value(CoreData::default()).unwrap();
    seed["guestTunnels"] = records.into();
    let c = cx_on(FakeNdms::start(KN1810).await, Some(seed), m).await;
    let (s, v) = c.call("GET", "/tunnels/hello:de-1/check", "hello", Value::Null).await;
    let (_, list) = c.panel("GET", "/api/module-tunnels").await;
    assert_eq!((s, &v["settings"]["intervalSec"], &v), (200, &json!(90), &list[0]["check"]));
    for (id, by) in [("hello:de-1", "other"), ("hello:nl", "hello"), ("ro:de-1", "ro"), (MINE, "hello"), ("-", "hello")] {
        let (s, v) = c.call("GET", &format!("/tunnels/{id}/check"), by, Value::Null).await;
        assert_eq!((s, err(&v)), (404, "not_found"), "{id} {by}: {v}");
    }
}
