//! Тесты портов и публикаций через core.sock и панель.

use super::*;

/// `hello` и `other` с правом `ports`.
async fn cx_ports() -> Cx {
    let mods = ["hello", "other"].map(|n| (installed(n, &["ports"], &[], &[]), me()));
    cx_on(FakeNdms::start(KN1810).await, None, mods.into()).await
}

// MODULES.md §9. Мутации: чужой `DELETE` снимает или 404; негодный порт — 404; `holder` не в `details`;
// список — всех модулей; отказ NDMS — 500 → красный.
#[tokio::test]
async fn coresock_ports() {
    let c = cx_ports().await;
    assert_eq!(c.call("PUT", "/ports/tcp/2053", "hello", Value::Null).await, (200, json!({"state": "applied"})));
    let (hello, other) = (c.core("hello"), c.core("other"));
    assert_eq!(serde_json::to_value(hello.ports().await.unwrap()).unwrap(), json!([{"proto": "tcp", "port": 2053, "state": "applied"}]));
    assert_eq!(other.ports().await.unwrap(), []);
    let (s, v) = c.call("PUT", "/ports/tcp/2053", "other", Value::Null).await;
    assert_eq!((s, err(&v), &v["details"]), (409, "conflict", &json!({"holder": "hello"})), "{v}");
    let sent = cmds(&c.f).len();
    for port in ["2053", "2054"] {
        assert_eq!(c.call("DELETE", &format!("/ports/tcp/{port}"), "other", Value::Null).await, (204, Value::Null));
    }
    for bad in ["tcp/0", "tcp/65536", "tcp/02053", "tcp/x", "icmp/1", "TCP/1"] {
        for method in ["PUT", "DELETE"] {
            let (s, v) = c.call(method, &format!("/ports/{bad}"), "hello", Value::Null).await;
            assert_eq!((s, err(&v)), (400, "invalid_body"), "{method} {bad}: {v}");
        }
    }
    assert_eq!((cmds(&c.f).len(), hello.ports().await.unwrap().len()), (sent, 1));
    crate::sys::listen::tests::socket(&c.w.proc, "udp", 443, "07", 200);
    crate::sys::listen::tests::process(&c.w.proc, 50, 50, &[200]);
    let (s, v) = c.call("PUT", "/ports/udp/443", "hello", Value::Null).await;
    assert_eq!((s, err(&v), v.get("details")), (409, "conflict", None), "{v}");
    c.f.rule("access-list", Reply::Status("boom"));
    let (s, v) = c.call("DELETE", "/ports/tcp/2053", "hello", Value::Null).await;
    assert_eq!((s, err(&v), v["message"].as_str()), (502, "ndms_rejected", Some("boom")), "{v}");
    let (s, v) = c.call("PUT", "/ports/tcp/2054", "hello", Value::Null).await;
    assert_eq!((s, &v["state"]), (200, &json!("not_applied")), "{v}");
    assert!(v["reason"].as_str().is_some_and(|r| r.contains("boom")), "{v}");
    c.f.clear_rules();
    for port in ["2053", "2054"] {
        assert_eq!(c.call("DELETE", &format!("/ports/tcp/{port}"), "hello", Value::Null).await, (204, Value::Null));
    }
    assert_eq!((hello.ports().await.unwrap(), c.f.acl(|l, _| l.len())), (vec![], 0));
}

// Занятый порт и событие — дело владельца. Мутации: без сверки `to`; событие модулю не отдаётся (срок) →
// красный.
#[tokio::test]
async fn coresock_port_event_only_to_owner() {
    let c = cx_ports().await;
    let (mut mine, mut theirs) = (c.core("hello").events().await.unwrap(), c.core("other").events().await.unwrap());
    for ev in [&mut mine, &mut theirs] {
        assert!(matches!(next(ev).await, CoreEvent::Connected { .. }));
        assert!(matches!(next(ev).await, CoreEvent::Viewers { .. }));
    }
    c.core("hello").put_port(awgm_proto::ports::Proto::Tcp, 2053.try_into().unwrap()).await.unwrap();
    c.w.bus.publish(changed(1));
    let port = CoreEvent::PortChanged { proto: awgm_proto::ports::Proto::Tcp, port: 2053.try_into().unwrap(), state: PortState::Applied };
    assert_eq!((next(&mut mine).await, Event::Core(next(&mut mine).await)), (port, changed(1)));
    assert_eq!(Event::Core(next(&mut theirs).await), changed(1));
}

// Человек закрыл порт в панели, модуль попросил снова. Мутации: заявка стёрта; `title` — имя модуля; без
// `module`; негодный порт — 404 → красный.
#[tokio::test]
async fn panel_ports_list_and_close() {
    let c = cx_ports().await;
    let api = async |method: &str, path: &str| {
        let (s, b) = c.api(method, path, Value::Null).await;
        (s, if b.is_empty() { Value::Null } else { serde_json::from_str::<Value>(&b).unwrap() })
    };
    let row = |state: &str| json!({"proto": "tcp", "port": 2053, "state": state, "module": "hello", "title": {"ru": "П", "en": "H"}});
    assert_eq!(api("GET", "/api/ports").await, (200, json!([])));
    let mut ev = c.core("hello").events().await.unwrap();
    assert_eq!(c.call("PUT", "/ports/tcp/2053", "hello", Value::Null).await.0, 200);
    assert_eq!(api("GET", "/api/ports").await, (200, json!([row("applied")])));
    assert_eq!(api("DELETE", "/api/ports/tcp/2053").await, (204, Value::Null));
    assert_eq!(c.f.acl(|l, _| l.len()), 0);
    let mut closed = row("removed");
    closed["reason"] = "порт закрыли в панели".into();
    assert_eq!(api("GET", "/api/ports").await, (200, json!([closed])));
    let mut states = Vec::new();
    while states.len() < 2 {
        if let CoreEvent::PortChanged { state, .. } = next(&mut ev).await {
            states.push(state);
        }
    }
    assert_eq!(states, [PortState::Applied, PortState::Removed]);
    assert_eq!(c.call("PUT", "/ports/tcp/2053", "hello", Value::Null).await, (200, json!({"state": "applied"})));
    for bad in ["tcp/0", "tcp/65536", "icmp/1"] {
        let (s, v) = api("DELETE", &format!("/api/ports/{bad}")).await;
        assert_eq!((s, err(&v)), (400, "invalid_body"), "{bad}");
    }
    assert_eq!(api("DELETE", "/api/ports/tcp/1").await.0, 204);
    c.f.rule("access-list", Reply::Status("boom"));
    let (s, v) = api("DELETE", "/api/ports/tcp/2053").await;
    assert_eq!((s, err(&v)), (502, "ndms_rejected"), "{v}");
}

/// `hello` и `other` с правом `publications`, `ro` — без; имя KeenDNS — `h.keenetic.pro`.
async fn cx_publications() -> Cx {
    let f = FakeNdms::start(KN1810).await;
    f.ndns(Some(("h", "keenetic.pro")));
    let mods = [("hello", &["publications"][..]), ("other", &["publications"]), ("ro", &[])].map(|(n, c)| (installed(n, c, &[], &[]), me()));
    cx_on(f, None, mods.into()).await
}

fn route_body(path: &str) -> Value {
    json!({"routes": [{"pathPrefix": path, "target": {"port": 8080}}]})
}

// MODULES.md §9. Мутации: право не проверяется; негодное имя — 404; чужой `DELETE` снимает или 404; список —
// всех модулей; `holder` не в `details`; событие всем модулям или никому → красный.
#[tokio::test]
async fn coresock_publications() {
    let c = cx_publications().await;
    for (m, p, b) in [("GET", "/publications", Value::Null), ("PUT", "/publications/cloud", route_body("/a")), ("DELETE", "/publications/cloud", Value::Null)] {
        let (s, v) = c.call(m, p, "ro", b).await;
        assert_eq!((s, err(&v), v["details"]["capability"].as_str()), (403, "capability_missing", Some("publications")), "{m} {p}: {v}");
    }
    let (hello, other) = (c.core("hello"), c.core("other"));
    let (mut mine, mut theirs) = (hello.events().await.unwrap(), other.events().await.unwrap());
    for ev in [&mut mine, &mut theirs] {
        assert!(matches!(next(ev).await, CoreEvent::Connected { .. }));
        assert!(matches!(next(ev).await, CoreEvent::Viewers { .. }));
    }
    let name: Label = "cloud".parse().unwrap();
    let routes: Vec<Route> = serde_json::from_value(route_body("/a")["routes"].clone()).unwrap();
    let v = hello.put_publication(&name, &routes).await.unwrap();
    assert_eq!((v.state, v.fqdn.as_deref(), &v.routes), (PublicationState::Applied, Some("cloud.h.keenetic.pro"), &routes));
    c.w.bus.publish(changed(1));
    let told = CoreEvent::PublicationChanged { name: name.clone(), state: PublicationState::Applied };
    assert_eq!((next(&mut mine).await, Event::Core(next(&mut mine).await)), (told, changed(1)));
    assert_eq!(Event::Core(next(&mut theirs).await), changed(1));

    let sent = cmds(&c.f).len();
    let (s, v) = c.call("PUT", "/publications/cloud", "other", route_body("/a/b")).await;
    assert_eq!((s, err(&v), &v["details"]), (409, "conflict", &json!({"holder": "hello"})), "{v}");
    for bad in ["Admin", "no", "a.b"] {
        for (method, body) in [("PUT", route_body("/")), ("DELETE", Value::Null)] {
            let (s, v) = c.call(method, &format!("/publications/{bad}"), "hello", body).await;
            assert_eq!((s, err(&v)), (400, "invalid_body"), "{method} {bad}: {v}");
        }
    }
    for target in [json!({"port": 0}), json!({"host": "1.2.3.4"}), json!({"unix": "../x"})] {
        let (s, v) = c.call("PUT", "/publications/nas", "hello", json!({"routes": [{"pathPrefix": "/", "target": target}]})).await;
        assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
    }
    other.delete_publication(&name).await.unwrap();
    assert_eq!(c.call("DELETE", "/publications/none", "hello", Value::Null).await, (204, Value::Null));
    assert_eq!((cmds(&c.f).len(), hello.publications().await.unwrap().len(), other.publications().await.unwrap()), (sent, 1, vec![]));
    hello.delete_publication(&name).await.unwrap();
    assert_eq!((hello.publications().await.unwrap(), c.f.proxies(|p| p.len())), (vec![], 0));
}

// B24, решения контроллера. Мутации: «Снять» ищет среди всех записей роутера; чужая не в `foreign` или своя в
// нём; «Применить» — только показ; отказ роутера — 500 или заявка стёрта; `apply` не снять → красный.
#[tokio::test]
async fn panel_publications_list_apply_unpublish() {
    let c = cx_publications().await;
    let nas = json!({"upstream": {"proto": "http", "upstream": "192.168.0.1", "port": "2222"}});
    c.f.proxies(|p| drop(p.insert("nas".into(), nas.clone())));
    let api = async |method: &str, path: &str| {
        let (s, b) = c.api(method, path, Value::Null).await;
        (s, if b.is_empty() { Value::Null } else { serde_json::from_str::<Value>(&b).unwrap() })
    };
    assert_eq!(c.call("PUT", "/publications/cloud", "hello", route_body("/a")).await.0, 200);
    let route = json!({"pathPrefix": "/a", "module": "hello", "title": {"ru": "П", "en": "H"}, "running": false});
    let page = json!({
        "keendns": {"configured": true, "name": "h.keenetic.pro", "mode": "cloud", "ssl": false},
        "items": [{"name": "cloud", "fqdn": "cloud.h.keenetic.pro", "state": "applied", "routes": [route]}],
        "foreign": [{"name": "nas", "upstream": "http://192.168.0.1:2222"}],
    });
    assert_eq!(api("GET", "/api/publications").await, (200, page.clone()));
    c.f.proxies(|p| drop(p.remove("cloud")));
    assert_eq!(api("GET", "/api/publications").await.1["items"][0]["state"], "not_applied");
    assert_eq!(api("POST", "/api/publications/apply").await, (200, page));

    let sent = cmds(&c.f).len();
    let (s, v) = api("DELETE", "/api/publications/nas").await;
    assert_eq!((s, err(&v)), (404, "not_found"), "{v}");
    let (s, v) = api("DELETE", "/api/publications/Admin").await;
    assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
    assert_eq!((cmds(&c.f).len(), c.f.proxies(|p| p["nas"].clone())), (sent, nas));
    for (reply, status, code) in [(Reply::Status("boom"), 502, "ndms_rejected"), (Reply::Transport, 504, "ndms_timeout")] {
        c.f.rule("proxy", reply);
        let (s, v) = api("DELETE", "/api/publications/cloud").await;
        assert_eq!((s, err(&v)), (status, code), "{v}");
        assert_eq!(c.core("hello").publications().await.unwrap().len(), 1);
        c.f.clear_rules();
    }
    assert_eq!(api("DELETE", "/api/publications/cloud").await, (204, Value::Null));
    assert_eq!(c.core("hello").publications().await.unwrap(), []);
    assert_eq!(c.call("PUT", "/publications/apply", "hello", route_body("/")).await.0, 200);
    assert_eq!(api("DELETE", "/api/publications/apply").await, (204, Value::Null));
    assert_eq!(c.f.proxies(|p| p.keys().cloned().collect::<Vec<_>>()), ["nas"]);
}
