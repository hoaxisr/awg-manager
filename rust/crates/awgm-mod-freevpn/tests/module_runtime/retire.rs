//! Снятие оставленных регистраций.

use super::*;

// B62: стартовое сведение снимает устаревшие регистрации строго ПОСЛЕ POST /ready
// с использованием актуального `config.warpApiRoute`, событие tunnel.deleted снимает
// регистрацию выделенного туннеля и НЕ трогает основной слот.
#[tokio::test]
async fn freevpn_items_1_2_retire_after_ready_and_on_tunnel_deleted() {
    let mut h = H::new("fv-retire").await;
    let fifo_path = h.d.join("fetch.fifo");
    let mut tap = FifoTap::new(&fifo_path);
    let ready_seen = Arc::new(AtomicBool::new(false));
    let ready_flag = ready_seen.clone();
    h.fake.on("POST", "/ready", move |_| {
        ready_flag.store(true, Ordering::SeqCst);
    });

    h.install_fake_fetch(&format!(
        "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" > '{}'\nprintf '{{\"status\":204,\"headers\":{{}}}}\\n'\n",
        fifo_path.display()
    ));

    let primary = sample_acct("primary-keep", "tok-keep", [31u8; 32]);
    let stale = sample_acct("stale-gone", "tok-stale", [32u8; 32]);
    let dedicated = sample_acct("ded-del", "tok-ded", [33u8; 32]);

    let mut initial = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary.clone()),
        tunnel_accounts: vec![
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-stalea".into(),
                account: stale,
            },
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-aaaaaa".into(),
                account: dedicated,
            },
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-aaaaab".into(),
                account: primary,
            },
        ],
        owned: vec!["t-stalea".into(), "t-aaaaaa".into(), "t-aaaaab".into()],
        ..ModuleData::default()
    };
    initial.config.warp_api_route =
        Some(FetchRoute::new("opkgtun3", &["1.1.1.1".to_owned()]).unwrap());
    std::fs::write(h.data(), serde_json::to_vec_pretty(&initial).unwrap()).unwrap();

    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([
            tunnel_json("t-aaaaaa", "WARP 1", "162.159.192.1:2408", Some("freevpn")),
            tunnel_json("t-aaaaab", "WARP 2", "162.159.192.2:2408", Some("freevpn")),
        ]),
    );

    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;

    let req1 = tap.next_request().await;
    assert!(
        ready_seen.load(Ordering::SeqCst),
        "запрос к Cloudflare не должен уходить до POST /ready"
    );
    assert_eq!(req1["method"], "DELETE");
    assert_eq!(
        req1["url"],
        "https://api.devices.cloudflare.com/v0a4005/reg/stale-gone"
    );
    assert_eq!(
        req1["interface"], "opkgtun3",
        "фоновая очередь снятия обязана использовать config.warpApiRoute"
    );
    assert_eq!(req1["dns"], json!(["1.1.1.1"]));
    assert_eq!(WARP_API_TIMEOUT_SEC, 15);
    assert_eq!(req1["timeoutSec"], 15);
    wait_event_reason(&mut events_rx, "account_retired").await;

    // Меняем config.warpApiRoute на лету: следующее снятие в очереди обязано взять новый маршрут.
    let (s_cfg, _) = h
        .post(
            "/api/m/freevpn/config",
            &json!({"warpApiRoute": {"ifname": "wg9", "dns": ["9.9.9.9"]}}),
        )
        .await;
    assert_eq!(s_cfg, 200);

    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-aaaaaa".parse::<TunnelId>().unwrap(),
    });
    let req2 = tap.next_request().await;
    assert_eq!(req2["method"], "DELETE");
    assert_eq!(
        req2["url"],
        "https://api.devices.cloudflare.com/v0a4005/reg/ded-del"
    );
    assert_eq!(
        req2["interface"], "wg9",
        "фоновая очередь снятия обязана брать обновлённый config.warpApiRoute"
    );
    assert_eq!(req2["dns"], json!(["9.9.9.9"]));
    wait_event_reason(&mut events_rx, "account_retired").await;

    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-aaaaab".parse::<TunnelId>().unwrap(),
    });
    loop {
        wait_event_reason(&mut events_rx, "tunnel_deleted").await;
        let (_s, st) = h.get("/api/m/freevpn/state").await;
        if st["owned"].as_array().unwrap().is_empty() {
            break;
        }
    }

    let (status, state) = h.get("/api/m/freevpn/state").await;
    assert_eq!(status, 200);
    assert_eq!(state["account"]["id"], "primary-keep");
    assert_eq!(state["owned"], json!([]));
    assert_eq!(state["tunnelAccounts"], json!([]));
    let disk_done: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert!(
        disk_done.pending_retire.is_empty(),
        "после подтверждённого DELETE очередь pendingRetire на диске должна быть пуста"
    );
    assert_eq!(m.stop().await, exit::OK);
    assert!(
        tap.rx.try_recv().is_err(),
        "основной слот не должен сниматься"
    );
}

// B18: туннель создан не модулем, но работает на ключе аккаунта — перевыпуск, удаление, повторное
// использование и импорт того же ключа отвечают 409 с именами туннелей, Cloudflare не тронут.
#[tokio::test]
async fn freevpn_b18_key_used_by_foreign_tunnels() {
    let mut h = H::new("fv-foreign-key").await;
    let fs = FetchServer::install(&mut h, |req| {
        assert_eq!(req["method"], "PATCH");
        (204, String::new())
    });
    let acct = sample_acct("prim-fk", "tok-fk", [63u8; 32]);
    let init = ModuleData {
        account: Some(acct.clone()),
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    let foreign = |id, name, by| {
        let mut t = tunnel_json(id, name, "198.51.100.1:51820", by);
        t["publicKey"] = json!(acct.public_key);
        t
    };
    // Ключ третьего туннеля другой: в отказе его быть не должно.
    let other = tunnel_json("t-other2", "Other", "198.51.100.2:51820", None);
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([
            foreign("t-manua2", "Manual", None),
            foreign("t-hello2", "Hello", Some("hello")),
            other.clone(),
        ]),
    );
    let m = h.started().await;

    let raw = json!({"id": "imp", "token": "tok-imp", "privateKey": acct.private_key}).to_string();
    for (path, body) in [
        ("account/register", json!({"force": true})),
        ("account/delete", json!({})),
        ("account/import", json!({"raw": raw})),
        (
            "apply",
            json!({"action": "create", "endpoint": "162.159.192.1:2408", "reuseAccount": true}),
        ),
    ] {
        let (status, v) = h.post(&format!("/api/m/freevpn/{path}"), &body).await;
        assert_eq!((status, v["code"].as_str()), (409, Some("freevpn.key_in_use")), "{path}: {v}");
        assert_eq!(v["details"], json!({"tunnels": ["Manual", "Hello"]}), "{path}");
    }
    assert!(fs.calls().is_empty());

    // Мешающих туннелей не стало — перевыпуск проходит.
    h.fake.rule("GET", "/tunnels", 200, json!([other]));
    let (status, v) = h
        .post("/api/m/freevpn/account/register", &json!({"force": true}))
        .await;
    assert_eq!(status, 200, "{v}");
    assert_ne!(v["publicKey"], json!(acct.public_key));
    assert_eq!(m.stop().await, exit::OK);
}

// B62: `tunnel.changed` приходит на каждый хук интерфейса — неудавшийся `DELETE` он не повторяет.
#[tokio::test]
async fn freevpn_tunnel_changed_does_not_repeat_failed_delete() {
    let mut h = H::new("fv-no-repeat").await;
    let fs = FetchServer::install(&mut h, |req| {
        assert_eq!(req["method"], "DELETE");
        if req["url"].as_str().unwrap().ends_with("/reg/stuck") {
            (503, "cf down".to_owned())
        } else {
            (204, String::new())
        }
    });
    let init = ModuleData {
        pending_retire: vec![
            sample_acct("stuck", "tok-stuck", [61u8; 32]),
            sample_acct("last", "tok-last", [60u8; 32]),
        ],
        owned: vec!["t-fresh2".into()],
        tunnel_accounts: vec![TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: "t-fresh2".into(),
            account: sample_acct("fresh", "tok-fresh", [62u8; 32]),
        }],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([tunnel_json("t-fresh2", "WARP", "162.159.192.1:2408", Some("freevpn"))]),
    );
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;
    // Стартовый проход закончен: снят последний аккаунт списка.
    wait_event_reason(&mut events_rx, "account_retired").await;
    let id = "t-fresh2".parse::<TunnelId>().unwrap();
    for _ in 0..5 {
        h.fake.emit(CoreEvent::TunnelChanged { id: id.clone() });
        wait_event_reason(&mut events_rx, "tunnel_changed").await;
    }

    // Новое снятие: проход идёт по порядку, `fresh` — после `stuck`.
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.emit(CoreEvent::TunnelDeleted { id });
    wait_event_reason(&mut events_rx, "account_retired").await;
    let stuck = fs
        .calls()
        .iter()
        .filter(|c| c["url"].as_str().unwrap().ends_with("/reg/stuck"))
        .count();
    // Старт модуля и удалённый туннель — по запросу на основной и запасной хосты.
    assert_eq!(stuck, 4);
    assert_eq!(m.stop().await, exit::OK);
    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(disk.pending_retire.len(), 1);
    assert_eq!(disk.pending_retire[0].id, "stuck");
}

// B8, B62: импорт и создание сами замечают исчезнувший туннель и снимают его регистрацию, не
// дожидаясь `tunnel.deleted`; импорт снимает и прежний аккаунт.
#[tokio::test]
async fn freevpn_import_and_create_retire_stale_registrations() {
    let (new_priv, _) = awgm_mod_freevpn::warp::keypair_from_secret_bytes([57u8; 32]);
    let raw = json!({"id": "imp-new", "token": "tok-imp", "privateKey": new_priv}).to_string();
    let create =
        json!({"action": "create", "endpoint": "162.159.192.1:2408", "reuseAccount": true});
    for (n, path, body, gone) in [
        (0, "account/import", json!({"raw": raw}), vec!["ded", "prim"]),
        (1, "apply", create, vec!["ded"]),
    ] {
        let mut h = H::new(&format!("fv-stale-{n}")).await;
        let fs = FetchServer::install(&mut h, |req| {
            assert_eq!(req["method"], "DELETE");
            (204, String::new())
        });
        let init = ModuleData {
            account: Some(sample_acct("prim", "tok-prim", [58u8; 32])),
            owned: vec!["t-stale2".into()],
            tunnel_accounts: vec![TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-stale2".into(),
                account: sample_acct("ded", "tok-ded", [59u8; 32]),
            }],
            ..ModuleData::default()
        };
        std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
        let live = tunnel_json("t-stale2", "WARP", "162.159.192.1:2408", Some("freevpn"));
        h.fake.rule("GET", "/tunnels", 200, json!([live]));
        h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-newaa2"}));
        let mut events_rx = h.hits("POST", "/events");
        let m = h.started().await;

        h.fake.rule("GET", "/tunnels", 200, json!([]));
        let (status, v) = h.post(&format!("/api/m/freevpn/{path}"), &body).await;
        assert_eq!(status, 200, "{path}: {v}");
        for _ in &gone {
            wait_event_reason(&mut events_rx, "account_retired").await;
        }
        assert_eq!(m.stop().await, exit::OK);
        let deleted: Vec<String> = fs
            .calls()
            .iter()
            .map(|c| c["url"].as_str().unwrap().rsplit('/').next().unwrap().to_owned())
            .collect();
        assert_eq!(deleted, gone, "{path}");
    }
}

// B60: остановка отменяет запрос к Cloudflare раньше, чем ждёт закрытия сокета, — операция, которая
// его начала, модуль не держит.
#[tokio::test]
async fn freevpn_stop_cancels_cloudflare_request_of_open_operation() {
    let mut h = H::new("fv-stop-cancel").await;
    let (entered_tx, mut entered) = mpsc::unbounded_channel();
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let _fs = FetchServer::install(&mut h, move |_| {
        entered_tx.send(()).unwrap();
        // Дольше срока остановки в тесте: ответ модулю помочь не должен.
        let _ = gate.lock().unwrap().recv_timeout(3 * TEST_WAIT_TIMEOUT);
        (503, String::new())
    });
    let m = h.started().await;
    let client = h
        .send_and_hold("/api/m/freevpn/account/register", &json!({}))
        .await;
    recv_timeout(&mut entered, "POST /reg").await;
    assert_eq!(m.stop().await, exit::OK);
    drop(client);
    release.send(()).unwrap();
}

// B63: `tunnel.deleted`, пришедший следом за `tunnel.changed`, не теряется при склейке событий.
#[tokio::test]
async fn freevpn_deleted_right_after_changed_is_not_lost() {
    let mut h = H::new("fv-changed-deleted").await;
    let fs = FetchServer::install(&mut h, |_| (204, String::new()));
    let held = sample_acct("held", "tok-h", [90u8; 32]);
    let init = ModuleData {
        pending_retire: vec![held.clone()],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    let mut manual = tunnel_json("t-manua2", "Manual", "198.51.100.1:51820", None);
    manual["publicKey"] = json!(held.public_key);
    h.fake.rule("GET", "/tunnels", 200, json!([manual]));
    let mut reads = h.hits("GET", "/tunnels");
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;
    // Сведение на старте и первый проход: запись удержана.
    for _ in 0..2 {
        recv_timeout(&mut reads, "GET /tunnels на старте").await;
    }
    wait_event_reason(&mut events_rx, "ready").await;

    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let id: TunnelId = "t-manua2".parse().unwrap();
    h.fake.emit(CoreEvent::TunnelChanged { id: id.clone() });
    h.fake.emit(CoreEvent::TunnelChanged { id: id.clone() });
    h.fake.emit(CoreEvent::TunnelDeleted { id });
    wait_event_reason(&mut events_rx, "account_retired").await;
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(fs.calls().len(), 1);
}

// B62: создание и правка туннеля будят снятие своим маршрутом.
#[tokio::test]
async fn freevpn_apply_retires_via_request_route() {
    for action in ["create", "swap"] {
        apply_retires_via_request_route(action).await;
    }
}

async fn apply_retires_via_request_route(action: &str) {
    let mut h = H::new(&format!("fv-{action}-route")).await;
    // Cloudflare доступен только через wg0.
    let fs = FetchServer::install(&mut h, |req| {
        if req["interface"] == "wg0" {
            (204, String::new())
        } else {
            (503, String::new())
        }
    });
    let init = ModuleData {
        account: Some(sample_acct("prim", "tok-prim", [91u8; 32])),
        pending_retire: vec![sample_acct("stuck", "tok-s", [92u8; 32])],
        owned: vec!["t-ownaa2".into()],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    let own = tunnel_json("t-ownaa2", "WARP", "162.159.192.9:2408", Some("freevpn"));
    h.fake.rule("GET", "/tunnels", 200, json!([own]));
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-newaa2"}));
    h.fake.rule("PUT", "/tunnels/t-ownaa2", 204, Value::Null);
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;
    let body = json!({
        "action": action, "endpoint": "162.159.192.1:2408", "reuseAccount": true,
        "targetId": "t-ownaa2", "ifname": "wg0", "dns": ["1.1.1.1"],
    });
    let (status, v) = h.post("/api/m/freevpn/apply", &body).await;
    assert_eq!(status, 200, "{action}: {v}");
    wait_event_reason(&mut events_rx, "account_retired").await;
    assert_eq!(m.stop().await, exit::OK);
    assert!(fs.calls().last().unwrap()["url"].as_str().unwrap().ends_with("/reg/stuck"));
}

// B62: снятие идёт маршрутом запроса, даже если запрос пришёл между готовностью модуля и ответом
// ядра на `/ready` — раньше запуска снятия.
#[tokio::test]
async fn freevpn_request_route_survives_ready_window() {
    let mut h = H::new("fv-ready-route").await;
    let fs = FetchServer::install(&mut h, |_| (204, String::new()));
    let mut core = SilentCore::install(&mut h);
    core.hold("POST /ready");
    let init = ModuleData {
        account: Some(sample_acct("prim", "tok-prim", [84u8; 32])),
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    let mut events_rx = h.hits("POST", "/events");
    let m = h.spawn();
    recv_timeout(&mut core.held, "POST /ready").await;

    let route = json!({"ifname": "wg0", "dns": ["1.1.1.1"]});
    let (status, v) = h.post("/api/m/freevpn/account/delete", &route).await;
    assert_eq!(status, 200, "{v}");
    assert!(fs.calls().is_empty(), "снятие раньше ответа на /ready");
    core.release.notify_one();
    wait_event_reason(&mut events_rx, "account_retired").await;
    assert_eq!(m.stop().await, exit::OK);
    let calls = fs.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0]["interface"], "wg0");
}

// B62: остаток неудачной регистрации снимается маршрутом той операции, что его нашла; отклонённый
// импорт снятие ждущих не будит, но найденный им остаток — будит.
#[tokio::test]
async fn freevpn_leftover_registration_retired_via_request_route() {
    let route = json!({"ifname": "wg0", "dns": ["1.1.1.1"]});
    for (n, (path, body, want, iface)) in [
        ("register", route.clone(), 200, json!("wg0")),
        ("delete", route, 200, json!("wg0")),
        ("import", json!({"raw": "мусор"}), 400, Value::Null),
    ]
    .into_iter()
    .enumerate()
    {
        let mut h = H::new(&format!("fv-leftover-{n}")).await;
        let broken = Arc::new(AtomicBool::new(true));
        let broken_in = broken.clone();
        let fs = FetchServer::install(&mut h, move |req| {
            let broken = broken_in.load(Ordering::SeqCst);
            match (req["method"].as_str().unwrap(), broken) {
                ("POST", true) => (200, reg_disabled_json("left", "tok-left")),
                ("POST", false) => (200, reg_ok_json("good", "tok-good")),
                ("PATCH", _) => (400, String::new()),
                (_, true) => (503, String::new()),
                (_, false) => (204, String::new()),
            }
        });
        let mut events_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let (status, _) = h.post("/api/m/freevpn/account/register", &json!({})).await;
        assert_ne!(status, 200);
        let disk: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk.pending_register.as_ref().unwrap().id, "left");

        broken.store(false, Ordering::SeqCst);
        let before = fs.calls().len();
        let (status, v) = h.post(&format!("/api/m/freevpn/account/{path}"), &body).await;
        assert_eq!(status, want, "{path}: {v}");
        wait_event_reason(&mut events_rx, "account_retired").await;
        assert_eq!(m.stop().await, exit::OK);
        let deletes: Vec<Value> = fs.calls()[before..]
            .iter()
            .filter(|c| c["method"] == "DELETE")
            .map(|c| c["interface"].clone())
            .collect();
        assert_eq!(deletes, [iface], "{path}");
    }
}

// Остановка не ждёт ответа ядра: оно молчит на запрос снятия, сведения, HTTP-операции или события.
#[tokio::test]
async fn freevpn_stop_does_not_wait_for_silent_core() {
    for (n, (request, trigger)) in [
        ("GET /tunnels", "tunnel.deleted"),
        ("GET /tunnels", "tunnel.changed"),
        ("GET /tunnels", "account/delete"),
        ("POST /events", "tunnel.deleted"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut h = H::new(&format!("fv-silent-{n}")).await;
        let _fs = FetchServer::install(&mut h, |req| panic!("запрос к Cloudflare: {req}"));
        let mut core = SilentCore::install(&mut h);
        let id: TunnelId = "t-silent".parse().unwrap();
        let init = ModuleData {
            owned: vec![id.to_string()],
            tunnel_accounts: vec![TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: id.to_string(),
                account: sample_acct("ded", "tok-ded", [85u8; 32]),
            }],
            ..ModuleData::default()
        };
        std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
        let live = tunnel_json("t-silent", "WARP", "162.159.192.1:2408", Some("freevpn"));
        h.fake.rule("GET", "/tunnels", 200, json!([live]));
        let mut events_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut events_rx, "ready").await;

        core.hold(request);
        let mut client = None;
        match trigger {
            "tunnel.deleted" => h.fake.emit(CoreEvent::TunnelDeleted { id }),
            "tunnel.changed" => h.fake.emit(CoreEvent::TunnelChanged { id }),
            path => {
                let path = format!("/api/m/freevpn/{path}");
                client = Some(h.send_and_hold(&path, &json!({})).await);
            }
        }
        recv_timeout(&mut core.held, request).await;
        assert_eq!(m.stop().await, exit::OK, "{request} по {trigger}");
        drop(client);
        // Неснятая регистрация — на диске: снимет следующий запуск.
        let disk = std::fs::read_to_string(h.data()).unwrap();
        assert!(disk.contains("tok-ded"), "{request} по {trigger}");
    }
}

// B62: пачка `tunnel.deleted` при недоступном Cloudflare — не больше двух проходов снятия, а не
// по проходу на событие.
#[tokio::test]
async fn freevpn_burst_of_deleted_does_not_multiply_deletes() {
    let mut h = H::new("fv-burst").await;
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let gate = Mutex::new(Some(gate));
    let fs = FetchServer::install(&mut h, move |req| {
        // Первый `DELETE` держит проход, пока модуль не обработает все события.
        if let Some(gate) = gate.lock().unwrap().take() {
            let _ = gate.recv_timeout(TEST_WAIT_TIMEOUT);
        }
        // Удаётся только `last` и только последним сигналом — запросом с маршрутом.
        if req["url"].as_str().unwrap().ends_with("/reg/last") && req["interface"] == "wg0" {
            (204, String::new())
        } else {
            (503, "cf down".to_owned())
        }
    });
    let own = [("t-burst2", "r0"), ("t-burst3", "r1"), ("t-burst4", "r2"), ("t-burst5", "last")];
    let init = ModuleData {
        owned: own.iter().map(|(t, _)| (*t).into()).collect(),
        tunnel_accounts: (0u8..)
            .zip(own)
            .map(|(i, (t, reg))| TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: t.into(),
                account: sample_acct(reg, "tok-burst", [80 + i; 32]),
            })
            .collect(),
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    let live = own.map(|(t, _)| tunnel_json(t, t, "162.159.192.1:2408", Some("freevpn")));
    h.fake.rule("GET", "/tunnels", 200, json!(live));
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;

    h.fake.rule("GET", "/tunnels", 200, json!([]));
    for (t, _) in own {
        h.fake.emit(CoreEvent::TunnelDeleted { id: t.parse().unwrap() });
    }
    for _ in own {
        wait_event_reason(&mut events_rx, "tunnel_deleted").await;
    }
    let route = json!({"ifname": "wg0", "dns": ["1.1.1.1"]});
    let (status, v) = h.post("/api/m/freevpn/account/delete", &route).await;
    assert_eq!(status, 200, "{v}");
    release.send(()).unwrap();
    wait_event_reason(&mut events_rx, "account_retired").await;
    assert_eq!(m.stop().await, exit::OK);
    let calls = fs.calls();
    for reg in ["r0", "r1", "r2"] {
        let n = calls
            .iter()
            .filter(|c| c["url"].as_str().unwrap().ends_with(&format!("/reg/{reg}")))
            .count();
        // Проход — запрос на основной и запасной хосты.
        assert!((1..=4).contains(&n), "{reg}: {n}");
    }
}

// B63: регистрация ждёт в `pendingRetire`, пока её ключом пользуется туннель ядра, и снимается,
// когда его удалили: по `tunnel.deleted` чужого туннеля и по `connected` после обрыва событий.
#[tokio::test]
async fn freevpn_foreign_tunnel_holds_retire_until_deleted() {
    let mut h = H::new("fv-held").await;
    let fs = FetchServer::install(&mut h, |req| {
        assert_eq!(req["method"], "DELETE");
        (204, String::new())
    });
    let deleted = || -> Vec<String> {
        fs.calls()
            .iter()
            .map(|c| c["url"].as_str().unwrap().rsplit('/').next().unwrap().to_owned())
            .collect()
    };
    let pending = |h: &H| -> Vec<String> {
        let d: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        d.pending_retire.iter().map(|a| a.id.clone()).collect()
    };
    let by_office = sample_acct("by-office", "tok-b", [71u8; 32]);
    let by_manual = sample_acct("by-manual", "tok-m", [72u8; 32]);
    let old = sample_acct("old", "tok-old", [73u8; 32]);
    let gone = |id: &str, account: &WarpAccount| TunnelAccount {
        tunnel_mode: TargetMode::Kernel,
        tunnel_id: id.into(),
        account: account.clone(),
    };
    // Свои туннели t-gone22 и t-gone33 удалены, пока модуль не работал; ключ первого живёт в чужом.
    let init = ModuleData {
        account: Some(old.clone()),
        pending_retire: vec![by_office.clone()],
        owned: vec!["t-gone22".into(), "t-gone33".into()],
        tunnel_accounts: vec![
            gone("t-gone22", &by_manual),
            gone("t-gone33", &sample_acct("free", "tok-f", [74u8; 32])),
        ],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    let foreign = |id, name, by, key: &str| {
        let mut t = tunnel_json(id, name, "198.51.100.1:51820", by);
        t["publicKey"] = json!(key);
        t
    };
    let office = foreign("t-office", "Office", Some("hello"), &by_office.public_key);
    let spare = foreign("t-spare2", "Spare", None, &old.public_key);
    let manual = foreign("t-manua2", "Manual", None, &by_manual.public_key);
    h.fake.rule("GET", "/tunnels", 200, json!([office, spare, manual]));
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;

    // `free` — последний в списке: до него проход пропустил удержанные.
    wait_event_reason(&mut events_rx, "account_retired").await;
    assert_eq!(deleted(), ["free"]);
    assert_eq!(pending(&h), ["by-office", "by-manual"]);

    // Импорт на место аккаунта, чей ключ занят: прежняя регистрация тоже ждёт.
    let (new_priv, _) = awgm_mod_freevpn::warp::keypair_from_secret_bytes([75u8; 32]);
    let raw = json!({"id": "imp", "token": "tok-imp", "privateKey": new_priv}).to_string();
    let mut reads = h.hits("GET", "/tunnels");
    let (status, v) = h
        .post("/api/m/freevpn/account/import", &json!({"raw": raw}))
        .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(pending(&h), ["by-office", "by-manual", "old"]);
    // Ответы ядра меняем между проходами: чтение самого импорта и по одному на запись.
    for _ in 0..4 {
        recv_timeout(&mut reads, "GET /tunnels после импорта").await;
    }

    h.fake.rule("GET", "/tunnels", 200, json!([office, spare]));
    h.fake.emit(CoreEvent::TunnelDeleted { id: "t-manua2".parse().unwrap() });
    wait_event_reason(&mut events_rx, "account_retired").await;
    assert_eq!(deleted(), ["free", "by-manual"]);
    for _ in 0..3 {
        recv_timeout(&mut reads, "GET /tunnels после tunnel.deleted").await;
    }


    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.drop_events();
    for _ in 0..2 {
        wait_event_reason(&mut events_rx, "account_retired").await;
    }
    assert_eq!(deleted(), ["free", "by-manual", "by-office", "old"]);
    assert_eq!(m.stop().await, exit::OK);
    assert!(pending(&h).is_empty());
}

// B10: `.conf` с ключом регистрации, ждущей снятия, возвращает её в работу вместе с токеном и
// лицензией; пока её `DELETE` выполняется — 409.
#[tokio::test]
async fn freevpn_conf_import_revives_registration_waiting_for_retire() {
    let mut h = H::new("fv-revive").await;
    let (entered_tx, mut entered) = mpsc::unbounded_channel();
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let gate = Mutex::new(Some(gate));
    let fs = FetchServer::install(&mut h, move |req| {
        assert_eq!(req["method"], "DELETE");
        if req["url"].as_str().unwrap().ends_with("/reg/last") {
            return (204, String::new());
        }
        if let Some(gate) = gate.lock().unwrap().take() {
            entered_tx.send(()).unwrap();
            let _ = gate.recv_timeout(TEST_WAIT_TIMEOUT);
        }
        (503, "cf down".to_owned())
    });
    let mut waiting = sample_acct("waiting", "tok-w", [95u8; 32]);
    waiting.license = "LIC-W".into();
    waiting.account_type = "unlimited".into();
    waiting.warp_plus = true;
    let init = ModuleData {
        pending_retire: vec![waiting.clone(), sample_acct("last", "tok-l", [96u8; 32])],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;
    recv_timeout(&mut entered, "DELETE /reg/waiting").await;

    let conf = format!(
        "[Interface]\nPrivateKey = {}\nAddress = 172.16.0.7/32\n[Peer]\nPublicKey = {WARP_PEER_PUBLIC_KEY}\n",
        waiting.private_key
    );
    let body = json!({"raw": conf});
    let (status, v) = h.post("/api/m/freevpn/account/import", &body).await;
    assert_eq!(status, 409, "{v}");
    release.send(()).unwrap();
    // `last` снимается после `waiting`: его `DELETE` уже закончился отказом.
    wait_event_reason(&mut events_rx, "account_retired").await;

    let (status, v) = h.post("/api/m/freevpn/account/import", &body).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(m.stop().await, exit::OK);
    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    let got = disk.account.as_ref().unwrap();
    assert_eq!((got.id.as_str(), got.token.as_str()), ("waiting", "tok-w"));
    assert_eq!((got.license.as_str(), got.account_type.as_str()), ("LIC-W", "unlimited"));
    assert!(got.warp_plus && got.has_token);
    assert_eq!(got.token_origin, TokenOrigin::Official);
    assert_eq!(got.address_v4, "172.16.0.7");
    assert!(disk.pending_retire.is_empty());
    // Два хоста на `waiting` и один `last`: ставшую рабочей регистрацию больше не снимают.
    assert_eq!(fs.calls().len(), 3);
}

// B63: занятость ключа читается перед каждым `DELETE` — чужой туннель появился, пока снималась
// предыдущая запись. О пропущенном — одна строка журнала на проход, с именами всех туннелей.
#[tokio::test]
async fn freevpn_key_is_checked_before_each_delete() {
    let mut h = H::new("fv-key-each").await;
    let by_office = sample_acct("by-office", "tok-o", [86u8; 32]);
    let second = sample_acct("second", "tok-2", [87u8; 32]);
    let foreign = |id, name, acct: &WarpAccount| {
        let mut t = tunnel_json(id, name, "198.51.100.1:51820", None);
        t["publicKey"] = json!(acct.public_key);
        t
    };
    let office = foreign("t-office", "Office", &by_office);
    let manual = foreign("t-manua2", "Manual", &second);
    h.fake.rule("GET", "/tunnels", 200, json!([office]));
    let fake = h.fake.clone();
    let fs = FetchServer::install(&mut h, move |req| {
        if req["url"].as_str().unwrap().ends_with("/reg/first") {
            fake.rule("GET", "/tunnels", 200, json!([office, manual]));
        }
        (204, String::new())
    });
    let init = ModuleData {
        pending_retire: vec![
            by_office,
            sample_acct("first", "tok-1", [88u8; 32]),
            second,
            sample_acct("last", "tok-l", [89u8; 32]),
        ],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    awgm_proto::log::take_lines();
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;
    for _ in 0..2 {
        wait_event_reason(&mut events_rx, "account_retired").await;
    }
    assert_eq!(m.stop().await, exit::OK);

    let calls = fs.calls();
    let deleted: Vec<&str> = calls
        .iter()
        .map(|c| c["url"].as_str().unwrap().rsplit('/').next().unwrap())
        .collect();
    assert_eq!(deleted, ["first", "last"]);
    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    let left: Vec<&str> = disk.pending_retire.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(left, ["by-office", "second"]);
    let lines = awgm_proto::log::take_lines();
    let held: Vec<&String> = lines.iter().filter(|l| l.contains("ключами")).collect();
    assert_eq!(
        held,
        ["I регистрации WARP не сняты: их ключами пользуются туннели: Manual, Office"]
    );
}

// B63: ядро не ответило на `GET /tunnels` — проход пропущен, запись цела и снова сверяется с
// туннелями на следующем проходе.
#[tokio::test]
async fn freevpn_core_failure_skips_retire_and_keeps_records() {
    let mut h = H::new("fv-core-fail").await;
    let fs = FetchServer::install(&mut h, |req| {
        assert_eq!(req["method"], "DELETE");
        (204, String::new())
    });
    let first = sample_acct("first", "tok-1", [76u8; 32]);
    let own = |id: &str, account: &WarpAccount| TunnelAccount {
        tunnel_mode: TargetMode::Kernel,
        tunnel_id: id.into(),
        account: account.clone(),
    };
    let init = ModuleData {
        owned: vec!["t-first2".into(), "t-second".into()],
        tunnel_accounts: vec![
            own("t-first2", &first),
            own("t-second", &sample_acct("second", "tok-2", [77u8; 32])),
        ],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    let live = |id| tunnel_json(id, "WARP", "162.159.192.1:2408", Some("freevpn"));
    h.fake.rule("GET", "/tunnels", 200, json!([live("t-first2"), live("t-second")]));
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;

    let mut reads = h.hits("GET", "/tunnels");
    h.fake.rule(
        "GET",
        "/tunnels",
        500,
        json!({"code": "internal", "message": "core busy"}),
    );
    awgm_proto::log::take_lines();
    h.fake.emit(CoreEvent::TunnelDeleted { id: "t-first2".parse().unwrap() });
    recv_timeout(&mut reads, "GET /tunnels перед снятием").await;

    // Ядро отвечает снова: ключ `first` теперь у чужого туннеля, снимается только `second`.
    let mut manual = tunnel_json("t-manua2", "Manual", "198.51.100.1:51820", None);
    manual["publicKey"] = json!(first.public_key);
    h.fake.rule("GET", "/tunnels", 200, json!([manual]));
    h.fake.emit(CoreEvent::TunnelDeleted { id: "t-second".parse().unwrap() });
    wait_event_reason(&mut events_rx, "account_retired").await;
    let urls: Vec<Value> = fs.calls().iter().map(|c| c["url"].clone()).collect();
    assert_eq!(urls.len(), 1, "{urls:?}");
    assert!(urls[0].as_str().unwrap().ends_with("/reg/second"), "{urls:?}");
    let lines = awgm_proto::log::take_lines();
    assert!(
        lines.iter().any(|l| l.starts_with("W ") && l.contains("core busy")),
        "{lines:?}"
    );
    assert_eq!(m.stop().await, exit::OK);
    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(disk.pending_retire.len(), 1);
    assert_eq!(disk.pending_retire[0].id, "first");
}
