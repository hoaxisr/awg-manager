//! Тесты ручек туннелей.

use super::*;

#[tokio::test]
async fn http_tunnels_crud_roundtrip() {
    let x = hx().await;
    let id = x.create("tun", json!("auto")).await;
    let path = format!("/api/tunnels/{id}");
    let (s, v) = x.call("GET", &path, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["id"].as_str(), v["state"].as_str(), v["enabled"].as_bool()), (Some(&*id), Some("stopped"), Some(false)));
    assert_eq!(v["link"], Value::Null);
    let (s, list) = x.call("GET", "/api/tunnels", None).await;
    assert_eq!((s, list.as_array().map(Vec::len)), (StatusCode::OK, Some(1)));
    let (s, _) = x.call("PUT", &path, Some(json!({"name": "renamed"}))).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(x.call("GET", &path, None).await.1["name"], "renamed");
    let (s, _) = x.call("DELETE", &path, None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, v) = x.call("GET", &path, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(v["code"], "not_found");
    assert!(v["message"].as_str().is_some_and(|m| !m.is_empty()), "{v}");
}

// pingcheck B6, B19: блок задаётся при создании, правится по полям, виден в ответе. Мутация: в ответе —
// умолчания вместо записи → красный.
#[tokio::test]
async fn http_tunnel_check_settings_roundtrip() {
    let x = hx().await;
    let mut c = create_body("tun", json!("auto"));
    c["check"] = json!({"method": "warp", "excludeColos": ["DME"]});
    let (s, v) = x.call("POST", "/api/tunnels", Some(c)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let path = format!("/api/tunnels/{}", v["id"].as_str().unwrap());
    let (s, v) = x.call("PUT", &path, Some(json!({"check": {"intervalSec": 30}}))).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let want = json!({
        "settings": {"enabled": true, "method": "warp", "target": "", "intervalSec": 30, "failThreshold": 3, "excludeColos": ["DME"]},
        "state": "paused",
        "fails": 0,
        "target": "http://cp.cloudflare.com/cdn-cgi/trace",
    });
    assert_eq!(x.call("GET", &path, None).await.1["check"], want);
    let (s, v) = x.call("PUT", &path, Some(json!({"check": {"target": "https://example.com/"}}))).await;
    assert_eq!((s, v["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_body")), "{v}");
    x.call("PUT", &path, Some(json!({"check": {"enabled": false}}))).await;
    assert_eq!(x.call("GET", &path, None).await.1["check"]["state"], "off");
}

// Р2. Мутация: поле `privateKey` в `proto::TunnelInterface` (или `presharedKey` в `TunnelPeer`) →
// ключ в теле, красный.
#[tokio::test]
async fn http_tunnels_secrets_never_returned() {
    let x = hx().await;
    let id = x.create("tun", json!("auto")).await;
    for path in ["/api/tunnels".to_owned(), format!("/api/tunnels/{id}")] {
        let (s, text) = x.raw("GET", &path, "").await;
        assert_eq!(s, StatusCode::OK);
        assert!(text.contains(KEY), "публичный ключ должен быть в ответе: {text}");
        // Признак есть, самого ключа нет. Мутация: `has_preshared_key: false` → красный.
        assert!(text.contains(r#""hasPresharedKey":true"#), "{path}: {text}");
        for secret in [PRIV, PSK, "privateKey", "presharedKey"] {
            assert!(!text.contains(secret), "{secret} в ответе {path}: {text}");
        }
    }
}

// Р21. Мутация: `private_key` правки без поля → пустая строка (а не `None`) — отказ
// проверки или пустой ключ в старте; `preshared_key` без поля → снятие. Красный.
#[tokio::test]
async fn http_r21_put_without_secrets_accepted() {
    let x = hx().await;
    let id = x.create("tun", json!("auto")).await;
    let path = format!("/api/tunnels/{id}");
    let v = x.call("GET", &path, None).await.1;
    let mut put = json!({});
    for k in ["name", "defaultRoute", "wan", "interface", "peer"] {
        put[k] = v[k].clone();
    }
    put["interface"]["mtu"] = json!(1380);
    let (s, e) = x.call("PUT", &path, Some(put)).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{e}");
    let tid: TunnelId = id.parse().unwrap();
    let t = x.w.store.get().tunnels.get(&tid).unwrap().clone();
    assert_eq!(t.interface().mtu, 1380);
    assert_eq!(t.peer().preshared_key.as_deref(), Some(PSK));
    // Следующий запуск шлёт в ядро ровно этот текст (`awg setconf`, задача 10).
    let sent = conf::setconf(&t, None);
    assert!(sent.contains(&format!("PrivateKey = {PRIV}")), "{sent}");
    assert!(sent.contains(&format!("PresharedKey = {PSK}")), "{sent}");
}

#[tokio::test]
async fn http_tunnels_error_shape_and_status() {
    let x = hx().await;
    let (s, v) = x.raw("POST", "/api/tunnels", "{oops").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v: Value = serde_json::from_str(&v).unwrap();
    assert_eq!(v["code"], "invalid_body");
    let mut bad = create_body("tun", json!("auto"));
    bad["color"] = json!("red");
    let (s, v) = x.call("POST", "/api/tunnels", Some(bad)).await;
    assert_eq!((s, v["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_body")));
    assert!(v["message"].as_str().unwrap().contains("color"), "{v}");
    // Значение негодно (mtu) — тот же код.
    let mut bad = create_body("tun", json!("auto"));
    bad["interface"]["mtu"] = json!(100);
    let (s, v) = x.call("POST", "/api/tunnels", Some(bad)).await;
    assert_eq!((s, v["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_body")), "{v}");
    // Неизвестное поле правки — тоже с именем.
    let parent = x.create("parent", json!("auto")).await;
    let (s, v) = x.call("PUT", &format!("/api/tunnels/{parent}"), Some(json!({"nmae": "x"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["message"].as_str().unwrap().contains("nmae"), "{v}");
    x.create("child", json!({"tunnel": parent})).await;
    let (s, v) = x.call("DELETE", &format!("/api/tunnels/{parent}"), None).await;
    assert_eq!((s, v["code"].as_str()), (StatusCode::CONFLICT, Some("conflict")), "{v}");
    // Негодный id — 404, как отсутствующий.
    let (s, v) = x.call("POST", "/api/tunnels/../start", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    let (s, v) = x.call("POST", "/api/tunnels/t-zzzzzz/start", None).await;
    assert_eq!((s, v["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")));
}

// Задача 8а: пользователь правит и удаляет и модульный туннель; правка создателя не
// трогает. Мутация: правка пересобирает запись без `created_by` → красный.
#[tokio::test]
async fn http_user_edit_keeps_creator() {
    let x = hx().await;
    let c: TunnelCreate = serde_json::from_value(create_body("mod", json!("auto"))).unwrap();
    let hello = "hello".parse().unwrap();
    let id = x.t.create_by(&crate::grant::granted(), &hello, c).await.unwrap().to_string();
    let path = format!("/api/tunnels/{id}");
    let (s, v) = x.call("PUT", &path, Some(json!({"name": "renamed"}))).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let disk = x.disk();
    assert_eq!(disk["tunnels"][&id]["name"], "renamed");
    assert_eq!(disk["tunnels"][&id]["createdBy"], "hello");
    let (s, v) = x.call("DELETE", &path, None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    assert!(x.disk()["tunnels"].get(&id).is_none());
}

#[tokio::test]
async fn http_tunnels_start_writes_intent() {
    let x = hx().await;
    let id = x.create("tun", json!("auto")).await;
    assert_eq!(x.disk()["tunnels"][&id]["enabled"], false);
    let (s, _) = x.call("POST", &format!("/api/tunnels/{id}/start"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(x.disk()["tunnels"][&id]["enabled"], true);
    let (s, _) = x.call("POST", &format!("/api/tunnels/{id}/stop"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(x.disk()["tunnels"][&id]["enabled"], false);
}

#[tokio::test]
async fn http_state_external_serialized() {
    let x = hx().await;
    let id: TunnelId = x.create("tun", json!("auto")).await.parse().unwrap();
    let tunnel = x.w.store.get().tunnels.get(&id).unwrap().clone();
    let observed =
        Observed { state: St::External, active_wan: None, endpoint: None, handshake: None, up_since: None, rx: 0, tx: 0, stale: true, router_mtu: None };
    let check = x.t.view(&id).await.unwrap().check;
    let v = serde_json::to_value(out(&TunnelView { id, tunnel, observed, check })).unwrap();
    assert_eq!((v["state"].as_str(), v["stale"].as_bool()), (Some("external"), Some(true)));
    assert!(v.get("reason").is_none(), "{v}");
}

#[tokio::test]
async fn http_kmod_status() {
    let x = hx().await;
    let (s, v) = x.call("GET", "/api/kmod", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["loaded"], true, "{v}");
    assert_eq!(v["restartNeeded"], false, "{v}");
}

const CONF: &str = "[Interface]\nPrivateKey = BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=\nAddress = 10.0.0.7/32\n\
        [Peer]\nPublicKey = AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\nPresharedKey = CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCA=\n\
        Endpoint = 192.0.2.7:51820\n";

fn conf_body(name: &str, conf: Value) -> Value {
    json!({"name": name, "backend": "kernel", "defaultRoute": false, "wan": "auto", "conf": conf})
}

/// Ни приватного, ни общего ключа (открытый ключ пира в ответах есть).
fn no_key(text: &str) {
    for k in [PRIV, PSK] {
        assert!(!text.contains(&k[..20]), "{text}");
    }
}

// Мутация: `label` из id при непустом описании / пустой список; название из карты, как она есть (R124: хуков о нём нет).
#[tokio::test]
async fn http_wan_lists_router_exits() {
    let x = hx_prep(None, |f, w| {
        f.rule("\"name\":\"PPPoE0\"", crate::testutil::Reply::Raw(r#"{"show":{"interface":{"system-name":"ppp0"}}}"#));
        std::fs::create_dir_all(w.sysfs.join("ppp0")).unwrap();
        w.ndms.ifaces().apply(Hook {
            kind: crate::ndms::hooks::HookKind::IfLayerChanged,
            id: "PPPoE0".into(),
            system_name: "ppp0".into(),
            layer: "ipv4".into(),
            level: "running".into(),
            address: String::new(),
        });
    })
    .await;
    x.t.sync().await;
    let (s, v) = x.call("GET", "/api/wan", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let desc = serde_json::from_str::<Value>(KN1810).unwrap()["PPPoE0"]["description"].as_str().unwrap_or_default().to_owned();
    assert!(!desc.is_empty());
    assert_eq!(v, json!([{"id": "PPPoE0", "label": desc, "up": true}]));
    x._f.set_iface("PPPoE0", json!({ "description": "новое" }));
    assert_eq!(x.call("GET", "/api/wan", None).await.1[0]["label"], "новое");
}

// Мутация: `conf` не подставляется вместо `interface`/`peer`; правка оставляет прежний PSK.
#[tokio::test]
async fn create_and_edit_from_conf() {
    let x = hx().await;
    let (s, text) = x.raw("POST", "/api/tunnels", &conf_body("c", json!(CONF)).to_string()).await;
    assert_eq!(s, StatusCode::CREATED, "{text}");
    no_key(&text);
    let id = serde_json::from_str::<Value>(&text).unwrap()["id"].as_str().unwrap().to_owned();
    let t = x.disk()["tunnels"][&id].clone();
    assert_eq!((&t["interface"]["privateKey"], &t["interface"]["addresses"], &t["peer"]["presharedKey"]), (&json!(PRIV), &json!(["10.0.0.7/32"]), &json!(PSK)), "{t}");
    no_key(&x.raw("GET", &format!("/api/tunnels/{id}"), "").await.1);

    let next = CONF.replace("10.0.0.7", "10.0.0.8").replace(&format!("PresharedKey = {PSK}\n"), "");
    let (s, text) = x.raw("PUT", &format!("/api/tunnels/{id}"), &json!({ "conf": next }).to_string()).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{text}");
    let t = x.disk()["tunnels"][&id].clone();
    assert_eq!((&t["name"], &t["interface"]["addresses"]), (&json!("c"), &json!(["10.0.0.8/32"])), "{t}");
    assert!(t["peer"].get("presharedKey").is_none(), "{t}");
    // Мутация: `has_preshared_key: true` → красный.
    assert_eq!(x.call("GET", &format!("/api/tunnels/{id}"), None).await.1["hasPresharedKey"], false);
}

// Мутация: при обоих берётся одно из двух.
#[tokio::test]
async fn create_refuses_conf_with_interface() {
    let x = hx().await;
    for extra in ["interface", "peer"] {
        let mut b = conf_body("c", json!(CONF));
        b[extra] = create_body("c", json!("auto"))[extra].clone();
        let (s, text) = x.raw("POST", "/api/tunnels", &b.to_string()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{extra}: {text}");
        assert!(text.contains("conf"), "{text}");
        no_key(&text);
    }
    assert_eq!(x.call("GET", "/api/tunnels", None).await.1, json!([]));
}

// Мутация: значение поля или сам `conf` в тексте отказа.
#[tokio::test]
async fn http_conf_refusal_carries_no_key() {
    let x = hx().await;
    let interface = |line: String| json!(CONF.replace("[Peer]", &format!("{line}\n[Peer]")));
    let bad = [
        (json!(CONF.replace("192.0.2.7:51820", PSK)), "conf"),
        (json!(CONF.replace(PRIV, &PRIV[..40])), "conf"),
        (json!([CONF]), "conf"),
        (json!({ CONF: 1 }), "conf"),
        (interface(format!("H1 = {PRIV}")), "H1"),
        (interface(format!("RekeyAfterTime = {PSK}")), "RekeyAfterTime"),
        (interface(format!("I1 = <r {PRIV}>")), "I1"),
    ];
    for (conf, word) in bad {
        let (s, text) = x.raw("POST", "/api/tunnels", &conf_body("c", conf).to_string()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{text}");
        assert!(text.contains(word), "{text}");
        no_key(&text);
    }
}

// Отказ на тело туннеля называет поле или место, но не значение; длинное имя поля тоже.
#[tokio::test]
async fn http_body_refusal_carries_no_value() {
    let x = hx().await;
    let id = x.create("t", json!("auto")).await;
    let with = |k: &str, v: Value| {
        let mut b = create_body("c", json!("auto"));
        b[k] = v;
        b.to_string()
    };
    let bad = [
        with("interface", json!(CONF)),
        with("wan", json!({ "tunnel": PRIV })),
        with("backend", json!(PRIV)),
        with(PRIV, json!(1)),
        json!(CONF).to_string(),
    ];
    for b in &bad {
        for (m, path) in [("POST", "/api/tunnels".to_owned()), ("PUT", format!("/api/tunnels/{id}"))] {
            let (s, text) = x.raw(m, &path, b).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{b}: {text}");
            no_key(&text);
        }
    }
    // С `conf` разбирается уже не присланный текст: места в отказе нет.
    for (b, placed) in [(with("backend", json!(1)), true), ({ let mut b = conf_body("c", json!(CONF)); b["backend"] = json!(1); b.to_string() }, false)] {
        let (s, text) = x.raw("POST", "/api/tunnels", &b).await;
        assert_eq!((s, text.contains("неверное значение в теле"), text.contains("столбец")), (StatusCode::BAD_REQUEST, true, placed), "{text}");
    }
    // Короткое незнакомое имя поля остаётся в тексте.
    let (_, text) = x.raw("POST", "/api/tunnels", &with("colour", json!(1))).await;
    assert!(text.contains("colour"), "{text}");
}

// Мутации: `GET` вместо `POST`; без `no-store`; 200 на чужой id → красный.
#[tokio::test]
async fn http_tunnel_conf_only_by_post() {
    let x = hx().await;
    let id = x.create("tun", json!("auto")).await;
    let path = format!("/api/tunnels/{id}/conf");
    let req = Request::builder().method("POST").uri(&path).extension(Entry::Public).body(Body::empty()).unwrap();
    let r = x.app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.headers()["cache-control"], "no-store");
    let (s, text) = status_text(r).await;
    assert_eq!(s, StatusCode::OK);
    let text = serde_json::from_str::<Value>(&text).unwrap()["conf"].as_str().unwrap().to_owned();
    assert!(text.contains(&format!("PrivateKey = {PRIV}")) && text.contains(&format!("PresharedKey = {PSK}")), "{text}");
    assert_eq!(x.raw("GET", &path, "").await.0, StatusCode::METHOD_NOT_ALLOWED);
    let (s, v) = x.call("POST", "/api/tunnels/t-zzzzzz/conf", None).await;
    assert_eq!((s, v["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")));
}

// Мутация: без проверки намерения → 204 у выключенного, красный.
#[tokio::test]
async fn http_tunnel_restart_needs_enabled() {
    let x = hx().await;
    let path = format!("/api/tunnels/{}/restart", x.create("tun", json!("auto")).await);
    let (s, v) = x.call("POST", &path, None).await;
    assert_eq!((s, v["code"].as_str()), (StatusCode::CONFLICT, Some("tunnel_not_running")), "{v}");
    let on = path.replace("/restart", "/start");
    assert_eq!(x.call("POST", &on, None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(x.call("POST", &path, None).await.0, StatusCode::NO_CONTENT);
    let (s, _) = x.call("POST", "/api/tunnels/t-zzzzzz/restart", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

// Перевод (tunnels B52): план, сам перевод, повтор, чужой ID. Мутации: 200 вместо 204; отказ — не 409 → красный.
#[tokio::test(start_paused = true)]
async fn http_tunnel_convert() {
    let x = hx_prep(None, |f, w| {
        w.release = Some(Release::kn1810());
        f.rule("\"import\"", crate::testutil::Reply::Imported { created: "Wireguard2", intersects: "" });
        f.rule("\"name\":\"Wireguard2\"", crate::testutil::Reply::Raw(r#"{"show":{"interface":{"system-name":"nwg2"}}}"#));
        std::fs::create_dir_all(w.sysfs.join("nwg2")).unwrap();
    })
    .await;
    let id = x.create("tun", json!("auto")).await;
    let path = format!("/api/tunnels/{id}/convert");
    let (s, v) = x.call("GET", &path, None).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"possible": true, "policies": [], "hiddenFromExits": true, "children": [], "moved": []})));
    assert_eq!(x.call("POST", &path, None).await, (StatusCode::NO_CONTENT, Value::Null));
    assert_eq!(x.call("GET", &format!("/api/tunnels/{id}"), None).await.1["backend"], "nativewg");
    let already = "туннель уже работает средствами Keenetic";
    assert_eq!(x.call("GET", &path, None).await.1["refusal"], already);
    assert_eq!(x.call("POST", &path, None).await, (StatusCode::CONFLICT, json!({"code": "conflict", "message": already})));
    for m in ["GET", "POST"] {
        assert_eq!(x.call(m, "/api/tunnels/t-zzzzzz/convert", None).await.0, StatusCode::NOT_FOUND, "{m}");
    }
}

// B55: MTU из Keenetic — в ответе, «вернуть своё» доходит до роутера. Мутации: поле не отдавать; ручка ничего не шлёт.
#[tokio::test(start_paused = true)]
async fn http_tunnel_router_mtu_and_restore() {
    let x = hx_with(Some(&Arc::new(FakeProbe::default()))).await;
    x.t.sync().await;
    let path = format!("/api/tunnels/{UP}");
    assert!(x.call("GET", &path, None).await.1.get("routerMtu").is_none());
    x._f.set_iface("Wireguard2", json!({"mtu": 1300}));
    x.w.ndms.ifaces().confirm_all().await.unwrap();
    let v = x.call("GET", &path, None).await.1;
    assert_eq!((&v["routerMtu"], &v["interface"]["mtu"]), (&json!(1300), &json!(1420)), "{v}");
    x._f.clear();
    let (s, v) = x.call("POST", &format!("{path}/restore-mtu"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    x.t.sync().await;
    assert!(format!("{:?}", x._f.posts()).contains(r#""mtu": Number(1420)"#), "{:?}", x._f.posts());
    assert_eq!(x.call("POST", "/api/tunnels/t-zzzzzz/restore-mtu", None).await.0, StatusCode::NOT_FOUND);
}
