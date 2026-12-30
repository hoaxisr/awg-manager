//! Тесты ручек интерфейсов и чтения NDMS.

use super::*;

// Мутация: `Rejected` → 500 / без `details.errors` → красный.
#[tokio::test]
async fn coresock_ndms_error_codes() {
    let c = cx().await;
    c.f.set_iface("Wireguard5", json!({"description": "srv [awgm:hello/srv-1]"}));
    c.f.set_iface("Wireguard6", json!({"description": "[awgm:hello/x]"}));
    c.f.rule("Wireguard5", Reply::Status("Boom"));
    c.f.rule("Wireguard6", Reply::Transport);
    let w = |id: &str| json!({"cmds": [{"interface": {id: {"up": true}}}]});
    let (s, v) = c.call("POST", "/ndms/write", "hello", w("Wireguard5")).await;
    assert_eq!((s, err(&v)), (502, "ndms_rejected"), "{v}");
    assert_eq!((v["details"]["errors"][0]["index"].as_u64(), v["details"]["errors"][0]["message"].as_str()), (Some(0), Some("Boom")), "{v}");
    let (s, v) = c.call("POST", "/ndms/write", "hello", w("Wireguard6")).await;
    assert_eq!((s, err(&v)), (504, "ndms_timeout"), "{v}");
    c.f.clear();
    let (s, v) = c.call("POST", "/ndms/write", "hello", json!({"cmds": [{"interface": {"Wireguard6": {"no": true}}}]})).await;
    assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
    let (s, v) = c.call("DELETE", "/ndms/interfaces/OpkgTun10", "hello", Value::Null).await;
    assert_eq!((s, err(&v)), (403, "not_owned"), "{v}");
    assert_eq!(cmds(&c.f), Vec::<Value>::new());
    let (s, v) = c.call("DELETE", "/ndms/interfaces/Wireguard9", "hello", Value::Null).await;
    assert_eq!(s, 204, "{v}");
    // Свой — снимается; ответ ndms_write — `replies`.
    c.f.clear_rules();
    let replies = c.core("hello").ndms_write(&WriteReq { cmds: vec![json!({"interface": {"Wireguard5": {"up": true}}})], tolerate: vec![] }).await.unwrap();
    assert_eq!(replies.replies.len(), 1);
    c.core("hello").ndms_delete_iface("Wireguard6").await.unwrap();
    assert!(cmds(&c.f).contains(&forms::remove("Wireguard6")), "{:?}", cmds(&c.f));
}

// В3. Мутация: `taken` всегда `false` → POST создания OpkgTun0, красный.
#[tokio::test]
async fn coresock_create_skips_tunnel_reserved_id() {
    let mut d = CoreData::default();
    let id: TunnelId = "t-aaaaaa".parse().unwrap();
    record::create(&mut d, id.clone(), serde_json::from_value::<TunnelCreate>(create_body("tun")).unwrap(), None, 1).unwrap();
    let mut seed = serde_json::to_value(&d).unwrap();
    seed["tunnels"]["t-aaaaaa"]["owned"] = json!({"creating": "OpkgTun0"});
    let c = cx_on(FakeNdms::start(KN1810).await, Some(seed), mods()).await;
    assert_eq!(c.w.store.get().tunnels.get(&id).unwrap().creating(), Some("OpkgTun0"));
    c.f.rule(&forms::create("OpkgTun1").to_string(), Reply::Status("boom"));
    let (s, v) = c.call("POST", "/ndms/interfaces", "hello", json!({"class": "OpkgTun", "ownId": "srv-1", "description": ""})).await;
    assert_eq!((s, err(&v)), (502, "ndms_rejected"), "{v}");
    assert_eq!(cmds(&c.f), vec![forms::create("OpkgTun1")]);
}

// C2, Review Focus 5. Мутация: звать `create_guest`/`remove_guest`/`write_guest` прямо в
// обработчике → обрыв бросает операцию (нет метки, сноса, записи), красный.
#[tokio::test(start_paused = true)]
async fn coresock_create_survives_client_drop() {
    let c = cx().await;
    c.f.rule(&forms::create("Wireguard1").to_string(), Reply::Delay(Duration::from_secs(1), Box::new(Reply::Created("Wireguard1"))));
    c.f.rule(r#""name":"Wireguard1""#, Reply::Raw(r#"{"show":{"interface":{"system-name":"nwg1"}}}"#));
    c.sysfs("nwg1");
    let body = json!({"class": "Wireguard", "ownId": "srv-1", "description": "srv"}).to_string();
    let mut s = tokio::net::UnixStream::connect(&c.sock).await.unwrap();
    let req = format!("POST /ndms/interfaces HTTP/1.1\r\nhost: x\r\nawgm-module: hello\r\ncontent-length: {}\r\n\r\n{body}", body.len());
    s.write_all(req.as_bytes()).await.unwrap();
    let f = &c.f;
    within(f.wait_post(&forms::create("Wireguard1"))).await;
    drop(s);
    let label = forms::describe("Wireguard1", "srv [awgm:hello/srv-1]");
    within(f.wait_post(&label)).await;
    // Снятие: обрыв во время свежего списка, до удержания и POST `no`.
    f.list_delay(Duration::from_secs(1));
    let gets = f.gets("/rci/show/interface");
    let mut s = tokio::net::UnixStream::connect(&c.sock).await.unwrap();
    s.write_all(b"DELETE /ndms/interfaces/Wireguard1 HTTP/1.1\r\nhost: x\r\nawgm-module: hello\r\n\r\n").await.unwrap();
    lists_over(f, gets).await;
    drop(s);
    within(f.wait_post(&forms::remove("Wireguard1"))).await;
    // Запись: обрыв во время свежего списка (метки нет в карте — own-only идёт в список).
    f.set_iface("Wireguard7", json!({"description": "[awgm:hello/w]"}));
    let up = json!({"interface": {"Wireguard7": {"up": true}}});
    let body = json!({"cmds": [up]}).to_string();
    let gets = f.gets("/rci/show/interface");
    let mut s = tokio::net::UnixStream::connect(&c.sock).await.unwrap();
    let req = format!("POST /ndms/write HTTP/1.1\r\nhost: x\r\nawgm-module: hello\r\ncontent-length: {}\r\n\r\n{body}", body.len());
    s.write_all(req.as_bytes()).await.unwrap();
    lists_over(f, gets).await;
    drop(s);
    within(f.wait_post(&up)).await;
}

// Одно создание на модуль: второе параллельное — 409, без POST; после конца первого —
// снова можно. Мутация: без отметки «создание в полёте» → второй POST создания, красный.
#[tokio::test(start_paused = true)]
async fn coresock_create_one_per_module() {
    let c = cx().await;
    c.f.rule(&forms::create("Wireguard1").to_string(), Reply::Delay(Duration::from_secs(1), Box::new(Reply::Status("boom"))));
    let core = c.core("hello");
    let req = CreateIface { class: IfaceClass::Wireguard, own_id: "srv-1".parse().unwrap(), description: String::new() };
    let first = tokio::spawn({
        let (core, req) = (core.clone(), req.clone());
        async move { core.ndms_create_iface(&req).await }
    });
    let f = &c.f;
    within(f.wait_post(&forms::create("Wireguard1"))).await;
    match core.ndms_create_iface(&req).await {
        Err(CoreError::Api { status: 409, body }) => assert_eq!(body.code, "conflict"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(first.await.unwrap(), Err(CoreError::Api { status: 502, .. })));
    assert_eq!(cmds(f), vec![forms::create("Wireguard1")]);
    c.f.clear_rules();
    c.f.rule(&forms::create("Wireguard1").to_string(), Reply::Status("boom"));
    assert!(matches!(core.ndms_create_iface(&req).await, Err(CoreError::Api { status: 502, .. })));
}

// Повтор создания после обрыва: интерфейс с меткой модуля и тем же `ownId` уже есть —
// 409 с его id, POST нет; тот же `ownId` у другого модуля не мешает. Мутация: без
// проверки метки в свежем списке → POST создания, красный.
#[tokio::test]
async fn coresock_create_retry_same_own_id_conflict() {
    let c = cx().await;
    c.f.set_iface("Wireguard3", json!({"description": "srv [awgm:hello/srv-1]"}));
    c.f.set_iface("Wireguard4", json!({"description": "[awgm:other/srv-2]"}));
    let (s, v) = c.call("POST", "/ndms/interfaces", "hello", json!({"class": "Wireguard", "ownId": "srv-1", "description": "srv"})).await;
    assert_eq!((s, err(&v), v["details"]["id"].as_str()), (409, "conflict", Some("Wireguard3")), "{v}");
    assert_eq!(cmds(&c.f), Vec::<Value>::new());
    c.f.rule(&forms::create("Wireguard1").to_string(), Reply::Status("boom"));
    let (s, v) = c.call("POST", "/ndms/interfaces", "hello", json!({"class": "Wireguard", "ownId": "srv-2", "description": ""})).await;
    assert_eq!((s, err(&v)), (502, "ndms_rejected"), "{v}");
    assert_eq!(cmds(&c.f), vec![forms::create("Wireguard1")]);
}

// Мутация: `Created` без метки / 200 вместо 201 → красный.
#[tokio::test(start_paused = true)]
async fn coresock_create_iface_201() {
    let c = cx().await;
    c.f.rule(&forms::create("Wireguard1").to_string(), Reply::Created("Wireguard1"));
    c.f.rule(r#""name":"Wireguard1""#, Reply::Raw(r#"{"show":{"interface":{"system-name":"nwg1"}}}"#));
    c.sysfs("nwg1");
    let (s, v) = c.call("POST", "/ndms/interfaces", "hello", json!({"class": "Wireguard", "ownId": "srv-1", "description": "srv"})).await;
    assert_eq!((s, v), (201, json!({"id": "Wireguard1", "kernel": "nwg1"})));
    assert!(cmds(&c.f).contains(&forms::describe("Wireguard1", "srv [awgm:hello/srv-1]")));
    c.f.clear();
    for b in [json!({"class": "Bridge", "ownId": "srv-1", "description": ""}), json!({"class": "Wireguard", "ownId": "SRV", "description": ""})] {
        let (s, v) = c.call("POST", "/ndms/interfaces", "hello", b.clone()).await;
        assert_eq!((s, err(&v)), (400, "invalid_body"), "{b}: {v}");
    }
    assert_eq!(cmds(&c.f), Vec::<Value>::new());
    c.f.rule(&forms::create("Wireguard2").to_string(), Reply::Status("Network::Interface::Repository: index 2 is too large."));
    let (s, v) = c.call("POST", "/ndms/interfaces", "hello", json!({"class": "Wireguard", "ownId": "srv-2", "description": ""})).await;
    assert_eq!((s, err(&v)), (503, "unavailable"), "{v}");
    assert!(v["message"].as_str().unwrap().contains("нет свободного номера"), "{v}");
}

// Мутация: `Internal` → 502 → красный.
#[tokio::test]
async fn coresock_ndms_internal_500() {
    let c = cx().await;
    c.f.set_iface("Wireguard5", json!({"description": "[awgm:hello/x]"}));
    c.f.rule("Wireguard5", Reply::Body("not json"));
    let (s, v) = c.call("POST", "/ndms/write", "hello", json!({"cmds": [{"interface": {"Wireguard5": {"up": true}}}]})).await;
    assert_eq!((s, err(&v)), (500, "internal"), "{v}");
}

#[tokio::test]
async fn coresock_ndms_reads() {
    let c = cx().await;
    let list = c.core("hello").ndms_interfaces(false).await.unwrap();
    let wg = list.iter().find(|i| i.id == "Wireguard0").expect("Wireguard0 в карте");
    assert_eq!(wg.r#type, "Wireguard");
    c.f.get_rule("/rci/show/version", Reply::Raw(r#"{"release":"5.02"}"#));
    assert_eq!(c.core("hello").ndms_rci("show/version").await.unwrap(), json!({"release": "5.02"}));
    let (s, v) = c.call("GET", "/ndms/rci/show/interface", "hello", Value::Null).await;
    assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
}

// Выход в интернет (`ip global`) и маска адреса — из карты. Мутации: поле всегда `false`; маска пустая → красный.
#[tokio::test]
async fn coresock_ifaces_report_global() {
    let f = FakeNdms::start(KN1810).await;
    f.set_iface("Wireguard5", json!({"global": true, "address": "10.77.0.1", "mask": "255.255.255.0"}));
    f.set_iface("Wireguard6", json!({"global": false}));
    let c = cx_on(f, None, mods()).await;
    let list = c.core("hello").ndms_interfaces(false).await.unwrap();
    let global = |id: &str| list.iter().find(|i| i.id == id).unwrap().global;
    assert_eq!((global("Wireguard5"), global("Wireguard6")), (true, false));
    assert_eq!(list.iter().find(|i| i.id == "Wireguard5").unwrap().mask, "255.255.255.0");
}

// `global` и описание хуки не несут: без `fresh` — карта как есть, с ним — новый список, и карта дальше уже с ним
// (R124); роутер не ответил — известная карта. Мутации: `fresh` не читать; читать список и без него; отдать отказ → красный.
#[tokio::test]
async fn coresock_ifaces_fresh_reads_the_router_anew() {
    let f = FakeNdms::start(KN1810).await;
    f.set_iface("Wireguard6", json!({"global": false, "description": "старое"}));
    let c = cx_on(f, None, mods()).await;
    let core = c.core("hello");
    let seen = |fresh: bool| {
        let core = core.clone();
        async move {
            let list = core.ndms_interfaces(fresh).await.unwrap();
            let i = list.into_iter().find(|i| i.id == "Wireguard6").unwrap();
            (i.global, i.description)
        }
    };
    let old = (false, "старое".to_owned());
    let new = (true, "новое".to_owned());
    assert_eq!(seen(false).await, old);
    c.f.set_iface("Wireguard6", json!({"global": true, "description": "новое"}));
    assert_eq!(seen(false).await, old);
    assert_eq!(seen(true).await, new);
    assert_eq!(seen(false).await, new);
    c.f.get_rule("/rci/show/interface/", Reply::Http { status: 500, detail: "" });
    assert_eq!(seen(true).await, new);
}

// Чей интерфейс: туннеля (по метке и по записи, когда метки ещё нет), модуля, FIRC, остальные — человека.
// Мутации: `own` всегда `false`; без сверки с записями туннелей; без FIRC; FIRC у любого типа → красный.
#[tokio::test]
async fn coresock_ifaces_tell_ours_from_the_routers() {
    let mut d = CoreData::default();
    let id: TunnelId = "t-aaaaaa".parse().unwrap();
    record::create(&mut d, id, serde_json::from_value::<TunnelCreate>(create_body("tun")).unwrap(), None, 1).unwrap();
    let mut seed = serde_json::to_value(&d).unwrap();
    seed["tunnels"]["t-aaaaaa"]["owned"] = json!({"creating": "OpkgTun7"});
    let f = FakeNdms::start(KN1810).await;
    let ifaces = [
        ("OpkgTun7", "OpkgTun", "", true),
        ("OpkgTun8", "OpkgTun", "nl [awgm:t-bbbbbb]", true),
        ("OpkgTun9", "OpkgTun", "firc:nl_1 Дом", true),
        ("Wireguard5", "Wireguard", "srv [awgm:hello/srv-1]", true),
        ("OpkgTun10", "OpkgTun", "firc: дом", false),
        ("Wireguard6", "Wireguard", "firc:nl", false),
        ("Wireguard7", "Wireguard", "Офис", false),
        ("SSTP0", "SSTP", "", false),
    ];
    for (id, kind, description, _) in ifaces {
        f.set_iface(id, json!({"type": kind, "description": description}));
    }
    let c = cx_on(f, Some(seed), mods()).await;
    let list = c.core("hello").ndms_interfaces(false).await.unwrap();
    for (id, _, _, own) in ifaces {
        assert_eq!(list.iter().find(|i| i.id == id).unwrap().own, own, "{id}");
    }
}

// Описание своего интерфейса: один POST с новым текстом и прежней меткой; чужой, отсутствующий
// и негодный текст — без POST. Мутации: метка с другим `ownId`; не сверять владельца;
// отсутствующий — писать; не проверять текст — красный.
#[tokio::test]
async fn coresock_describe_keeps_label() {
    let f = FakeNdms::start(KN1810).await;
    f.set_iface("Wireguard5", json!({"description": "старое [awgm:hello/srv-1]"}));
    f.set_iface("Wireguard6", json!({"description": "чужое [awgm:other/srv-1]"}));
    let c = cx_on(f, None, mods()).await;
    let long = "x".repeat(DESCRIPTION_MAX);
    for (id, text, want) in [
        ("Wireguard6", "новое", (403, "not_owned")),
        ("Wireguard9", "новое", (404, "not_found")),
        ("Wireguard5", long.as_str(), (400, "invalid_body")),
        ("Wireguard5", "a [awgm:other/x]", (400, "invalid_body")),
        ("Wireguard5", "a\nb", (400, "invalid_body")),
    ] {
        let (s, v) = c.call("PUT", &format!("/ndms/interfaces/{id}/description"), "hello", json!({"description": text})).await;
        assert_eq!((s, err(&v)), want, "{id} {text:?}: {v}");
    }
    assert_eq!(cmds(&c.f), Vec::<Value>::new());
    c.core("hello").ndms_describe_iface("Wireguard5", "Дом").await.unwrap();
    assert_eq!(cmds(&c.f), vec![forms::describe("Wireguard5", "Дом [awgm:hello/srv-1]")]);
}

// Фикстуры — с роутера (5.2.2), по одной чужой строке добавлено: в ответе только свои. Строк нет —
// пусто; чужой и отсутствующий интерфейс — ни одного чтения настроек; отказ одного из трёх чтений —
// отказ целиком. Мутации: не отбирать по интерфейсу; читать до сверки владельца; отказ чтения
// принять за пустую ветвь — красный.
#[tokio::test]
async fn coresock_egress_only_own_rows() {
    const RC: &str = "/rci/show/rc/ip/";
    let f = FakeNdms::start(KN1810).await;
    f.set_iface("Wireguard5", json!({"description": "[awgm:hello/srv-1]"}));
    f.set_iface("Wireguard6", json!({"description": "[awgm:hello/srv-2]"}));
    f.set_iface("Wireguard7", json!({"description": "[awgm:other/srv-1]"}));
    let rows = [
        ("nat", include_str!("../../ndms/testdata/rc_ip_nat.json")),
        ("static", include_str!("../../ndms/testdata/rc_ip_static.json")),
        ("hotspot", include_str!("../../ndms/testdata/rc_ip_hotspot.json")),
    ];
    for (branch, body) in rows {
        f.get_rule(&format!("{RC}{branch}"), Reply::Raw(body));
    }
    let c = cx_on(f, None, mods()).await;
    for (id, want) in [("Wireguard7", (403, "not_owned")), ("Wireguard9", (404, "not_found"))] {
        let (s, v) = c.call("GET", &format!("/ndms/interfaces/{id}/egress"), "hello", Value::Null).await;
        assert_eq!((s, err(&v)), want, "{v}");
    }
    assert_eq!(c.f.gets(RC), 0);
    let core = c.core("hello");
    let own = core.ndms_egress("Wireguard5").await.unwrap();
    assert_eq!(serde_json::to_value(own).unwrap(), json!({"nat": true, "static": ["PPPoE0"], "policy": "Policy0"}));
    let none = core.ndms_egress("Wireguard6").await.unwrap();
    assert_eq!(serde_json::to_value(none).unwrap(), json!({"nat": false, "static": []}));
    for branch in ["nat", "static", "hotspot"] {
        c.f.clear_rules();
        for (other, body) in rows {
            c.f.get_rule(&format!("{RC}{other}"), if other == branch { Reply::Body("not json") } else { Reply::Raw(body) });
        }
        let (s, v) = c.call("GET", "/ndms/interfaces/Wireguard5/egress", "hello", Value::Null).await;
        assert_eq!((s, err(&v)), (500, "internal"), "{branch}: {v}");
    }
}
