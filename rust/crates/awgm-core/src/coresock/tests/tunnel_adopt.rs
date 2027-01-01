//! `POST` и `DELETE /tunnels/{id}/adopt`: чей туннель правит модуль и что остаётся от принятия.

use super::tunnels::{MINE, THEIRS, USERS, changed_ids, cx_owned, endpoint_edit};
use super::*;

fn adopt_path(id: &str) -> String {
    format!("/tunnels/{id}/adopt")
}

/// Правка сервера модулем `hello`: статус, код отказа.
async fn put(c: &Cx, id: &str) -> (u16, String) {
    let (s, v) = c.call("PUT", &format!("/tunnels/{id}"), "hello", endpoint_edit("198.51.100.7:443")).await;
    (s, err(&v).to_owned())
}

// Мутации: правка сверяет только `created_by`; `edited` теряет `adopted_by`; поля нет в ответе → красный.
#[tokio::test]
async fn adopted_tunnel_is_editable_by_its_module() {
    let c = cx_owned().await;
    let before = c.disk_json();
    assert_eq!(put(&c, USERS).await, (403, "not_owned".to_owned()));
    assert_eq!(c.disk_json(), before);
    let mut want = c.disk_json()["tunnels"][USERS].clone();
    let _told = crate::tunnel::events::spawn(c.w.store.subscribe(), c.w.bus.clone());
    c.t.sync().await;
    let mut tap = c.w.bus.tap();
    c.core("hello").adopt_tunnel(&USERS.parse().unwrap()).await.unwrap();
    want["adoptedBy"] = json!("hello");
    assert_eq!(c.disk_json()["tunnels"][USERS], want);
    assert!(matches!(&*within(tap.recv()).await.unwrap(), Event::Core(CoreEvent::TunnelChanged { id }) if id.to_string() == USERS));
    let once = c.disk_json();
    assert_eq!(c.call("POST", &adopt_path(USERS), "hello", Value::Null).await, (204, Value::Null));
    assert_eq!(c.disk_json(), once);

    assert_eq!(put(&c, USERS).await, (204, String::new()));
    want["peer"]["endpoint"] = json!("198.51.100.7:443");
    assert_eq!(c.disk_json()["tunnels"][USERS], want);
    let (_, public) = c.panel("GET", "/api/tunnels").await;
    let by = |id: &str| public.as_array().unwrap().iter().find(|t| t["id"] == id).unwrap().get("adoptedBy").cloned();
    assert_eq!((by(USERS), by(MINE)), (Some(json!("hello")), None), "{public}");
}

// Мутации: `adopt` не смотрит `created_by`; не смотрит `adopted_by`; отказ без `holder` → красный.
#[tokio::test]
async fn adopt_refuses_module_tunnel_and_other_holder() {
    let c = cx_owned().await;
    c.core("other").adopt_tunnel(&USERS.parse().unwrap()).await.unwrap();
    let before = c.disk_json();
    for (id, holder) in [(MINE, "hello"), (THEIRS, "other"), (USERS, "other")] {
        let (s, v) = c.call("POST", &adopt_path(id), "hello", Value::Null).await;
        assert_eq!((s, err(&v), &v["details"]), (409, "conflict", &json!({"holder": holder})), "{id}: {v}");
    }
    for (method, id, want) in [("POST", "t-zzzzzz", 404), ("POST", "x", 404), ("DELETE", "x", 404), ("DELETE", "t-zzzzzz", 204)] {
        assert_eq!(c.call(method, &adopt_path(id), "hello", Value::Null).await.0, want, "{method} {id}");
    }
    for method in ["POST", "DELETE"] {
        let (s, v) = c.call(method, &adopt_path(USERS), "ro", Value::Null).await;
        assert_eq!((s, err(&v)), (403, "capability_missing"), "{method}: {v}");
    }
    assert_eq!(c.disk_json(), before);
}

// О стороннем человеку обещано «создаёт и меняет свои туннели». Мутация: `adopt` не смотрит, чей модуль → красный.
#[tokio::test]
async fn third_party_cannot_adopt() {
    let c = cx_owned().await;
    let before = c.disk_json();
    let (s, v) = c.call("POST", &adopt_path(USERS), "x-vpn", Value::Null).await;
    assert_eq!((s, err(&v)), (403, "forbidden"), "{v}");
    let (s, v) = c.call("PUT", &format!("/tunnels/{USERS}"), "x-vpn", endpoint_edit("198.51.100.7:443")).await;
    assert_eq!((s, err(&v)), (403, "not_owned"), "{v}");
    assert_eq!(c.disk_json(), before);
}

// Мутации: `forget` без сверки держателя; ничего не снимает → красный.
#[tokio::test]
async fn release_returns_tunnel_to_user() {
    let c = cx_owned().await;
    let id = USERS.parse().unwrap();
    let before = c.disk_json();
    c.core("hello").adopt_tunnel(&id).await.unwrap();
    let held = c.disk_json();
    let (s, v) = c.call("DELETE", &adopt_path(USERS), "other", Value::Null).await;
    assert_eq!((s, err(&v)), (403, "not_owned"), "{v}");
    assert_eq!(c.disk_json(), held);
    let _told = crate::tunnel::events::spawn(c.w.store.subscribe(), c.w.bus.clone());
    c.t.sync().await;
    let mut tap = c.w.bus.tap();
    c.core("hello").release_tunnel(&id).await.unwrap();
    assert_eq!(c.disk_json(), before);
    assert!(matches!(&*within(tap.recv()).await.unwrap(), Event::Core(CoreEvent::TunnelChanged { id }) if id.to_string() == USERS));
    assert_eq!(put(&c, USERS).await, (403, "not_owned".to_owned()));
    // Не принят — и свой, и возвращённый.
    for id in [USERS, MINE] {
        assert_eq!(c.call("DELETE", &adopt_path(id), "hello", Value::Null).await, (204, Value::Null));
    }
    assert_eq!((c.disk_json(), changed_ids(&mut tap)), (before, vec![]));
}

// Принятый родителем для туннелей модуля не становится, а сам через туннель модуля пойти может. Мутация:
// `check_parent_owner` сверяет и `adopted_by` → красный.
#[tokio::test]
async fn adopted_parent_is_not_own() {
    let c = cx_owned().await;
    c.core("hello").adopt_tunnel(&USERS.parse().unwrap()).await.unwrap();
    let before = c.disk_json();
    let via = json!({"wan": {"tunnel": USERS}});
    let mut new = create_body("via");
    new["wan"] = via["wan"].clone();
    for (method, path, body) in [("PUT", format!("/tunnels/{MINE}"), via), ("POST", "/tunnels".to_owned(), new)] {
        let (s, v) = c.call(method, &path, "hello", body).await;
        assert_eq!((s, err(&v)), (403, "not_owned"), "{method}: {v}");
    }
    assert_eq!(c.disk_json(), before);
    let (s, v) = c.call("PUT", &format!("/tunnels/{USERS}"), "hello", json!({"wan": {"tunnel": MINE}})).await;
    assert_eq!(s, 204, "{v}");
}
