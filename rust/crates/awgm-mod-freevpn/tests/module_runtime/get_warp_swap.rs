//! Смена сервера туннеля операцией «Получить WARP».

use super::*;

// B46: в запросе `excludeColos` нет — помощник получает сохранённый список.
#[tokio::test]
async fn get_warp_uses_saved_exclusions_when_request_omits_them() {
    let h = gw_module("fv-gw-excl-saved", json!([])).await;
    let log = install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
    let m = h.started().await;
    let (s, _) = h
        .post("/api/m/freevpn/config", &json!({"excludeColos": ["KJA"]}))
        .await;
    assert_eq!(s, 200);
    let gw = run_get_warp(&h, json!({})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    assert_eq!(scout_runs(&log)[0]["exclude_colos"], json!(["KJA"]));
    assert_eq!(m.stop().await, exit::OK);
}

// B46: список в запросе сильнее сохранённого, пустой — «не пропускать ничего».
#[tokio::test]
async fn get_warp_request_overrides_saved_exclusions() {
    let h = gw_module("fv-gw-excl-req", json!([])).await;
    let log = install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({"excludeColos": []})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    assert_eq!(scout_runs(&log)[0]["exclude_colos"], json!([]));
    assert_eq!(m.stop().await, exit::OK);
}

// B47: смена сервера одной операцией — account, search, swap; туннель правится одним `PUT`,
// новый не создаётся, место — от найденного сервера.
#[tokio::test]
async fn get_warp_swap_end_to_end() {
    let tun = own_warp_tunnel("162.159.192.1:2408");
    let h = gw_module("fv-gw-swap", json!([tun])).await;
    let log = install_scout_lines(
        &h,
        &[
            scout_hit("162.159.193.8:2408", 42, "ARN", "SE"),
            scout_hit("162.159.193.7:2408", 20, "FRA", "DE"),
        ],
    );
    let m = h.started().await;
    // Поиск идёт с маскировкой из настроек: с ней сервер найден, её туннель и получает.
    let (s, v) = h.post("/api/m/freevpn/config", &json!({"awg": {"jc": 7}})).await;
    assert_eq!(s, 200, "{v}");
    let mut events = h.hits("POST", "/events");
    h.fake.emit(CoreEvent::Viewers { present: true });
    h.fake.emit(CoreEvent::Connected {
        core_version: VERSION.to_owned(),
        instance_id: "swap-sync".to_owned(),
    });
    wait_event_reason(&mut events, "connected").await;

    let (s, started) = h
        .post("/api/m/freevpn/get-warp/start", &json!({"targetId": SWAP_ID}))
        .await;
    assert_eq!(s, 200, "{started}");
    assert_eq!(started["targetId"], SWAP_ID);
    let mut stages: Vec<String> = Vec::new();
    while stages.last().is_none_or(|s| !["done", "failed"].contains(&s.as_str())) {
        let ev = recv_timeout(&mut events, "поток операции").await;
        if ev.body["stream"] == STREAM_GET_WARP {
            let stage = ev.body["data"]["stage"].as_str().unwrap().to_owned();
            if stages.last() != Some(&stage) {
                stages.push(stage);
            }
        }
    }
    assert_eq!(stages, ["account", "search", "swap", "done"]);

    // Ключ основного аккаунта занят самим туннелем — поиск идёт отдельным слотом (B42).
    assert_eq!(
        scout_runs(&log)[0]["private_key"],
        sample_acct("gw-scan", "tok-gw-scan", [82u8; 32]).private_key.as_str()
    );
    assert_eq!(count(&h, "POST", "/tunnels"), 0);
    let puts: Vec<Recorded> = h
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "PUT")
        .collect();
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].path, format!("/tunnels/{SWAP_ID}"));
    assert_eq!(puts[0].body["peer"]["endpoint"], "162.159.193.7:2408");
    assert_eq!(puts[0].body["name"], Value::Null);
    assert_eq!(puts[0].body["interface"]["awg"]["jc"], 7);

    let gw = get_warp_state(&h).await;
    assert_eq!((&gw["stage"], &gw["step"]), (&json!("done"), &json!(4)));
    assert_eq!(gw["targetId"], SWAP_ID);
    assert_eq!(gw["result"]["tunnelId"], SWAP_ID);
    assert_eq!(gw["result"]["name"], "WARP HEL", "смена сервера имени не меняет");
    assert_eq!(gw["result"]["endpoint"], "162.159.193.7:2408");
    let t = target_of(&h, SWAP_ID).await;
    assert_eq!(t["colo"], "FRA");
    assert_eq!(m.stop().await, exit::OK);
}

// B47: туннель находится по id — тип в запросе смены не нужен.
#[tokio::test]
async fn get_warp_swap_works_for_native_tunnel() {
    let mut tun = own_warp_tunnel("162.159.192.1:2408");
    tun["backend"] = json!("nativewg");
    let h = gw_module("fv-gw-swap-native", json!([tun])).await;
    install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    assert_eq!(count(&h, "PUT", "/tunnels/"), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B47: нынешний сервер туннеля поиск пропускает на всех проходах, и с подбором маскировки тоже.
// Адрес-имя помощник не разбирает и отказал бы целиком — вместо него идёт адрес из ядра; у
// выключенного туннеля действующего адреса нет — остаётся адрес карточки.
#[tokio::test]
async fn get_warp_swap_excludes_current_server() {
    for (name, endpoint, actual, want) in [
        ("ip", "162.159.192.1:2408", json!("162.159.192.1:2408"), "162.159.192.1:2408"),
        ("off", "162.159.192.1:2408", Value::Null, "162.159.192.1:2408"),
        (
            "dns",
            "engage.cloudflareclient.com:2408",
            json!("162.159.192.5:2408"),
            "162.159.192.5:2408",
        ),
    ] {
        let mut tun = own_warp_tunnel("162.159.192.1:2408");
        tun["peer"]["endpoint"] = json!(endpoint);
        tun["endpoint"] = actual;
        let h = gw_module(&format!("fv-gw-swap-excl-{name}"), json!([tun])).await;
        let log = install_scout_lines(&h, &[json!({"type": "done", "scanned": 1})]);
        let m = h.started().await;
        let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
        assert_eq!(gw["failedStage"], "masking", "{gw}");
        let runs = scout_runs(&log);
        assert!(runs.len() > 1, "подбора маскировки не было");
        for run in runs {
            assert_eq!(run["exclude_endpoints"], json!([want]), "{name}");
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B47, B48: до стадии `swap` туннель не трогается — ни неудачным поиском, ни отменой.
#[tokio::test]
async fn get_warp_swap_failure_leaves_tunnel_untouched() {
    let tun = own_warp_tunnel("162.159.192.1:2408");
    let h = gw_module("fv-gw-swap-fail", json!([tun])).await;
    install_scout_lines(&h, &[json!({"type": "done", "scanned": 1})]);
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
    assert_eq!(gw["stage"], "failed", "{gw}");
    assert_eq!(gw["errorCode"], "freevpn.no_working_attempt");
    assert_eq!(gw["targetId"], SWAP_ID);
    assert_eq!(count(&h, "PUT", "/tunnels"), 0);

    let run_id = start_stuck_search(&h, json!({"targetId": SWAP_ID})).await;
    let (s, _) = h
        .post("/api/m/freevpn/get-warp/stop", &json!({"runId": run_id}))
        .await;
    assert_eq!(s, 200);
    let gw = get_warp_state(&h).await;
    assert_eq!((&gw["stage"], &gw["aborted"]), (&json!("cancelled"), &json!(true)));
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(count(&h, "PUT", "/tunnels"), 0);
    assert_eq!(count(&h, "POST", "/tunnels"), 0);
}

// B48: отмена при уже отправленном `PUT` не врёт — ядро применило, итог `done` с новым местом.
#[tokio::test]
async fn get_warp_swap_cancel_during_put_ends_done() {
    let tun = own_warp_tunnel("162.159.192.1:2408");
    let mut h = gw_module("fv-gw-swap-late", json!([tun])).await;
    install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
    let mut core = SilentCore::install(&mut h);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    core.hold("PUT /tunnels");
    let (s, v) = h
        .post("/api/m/freevpn/get-warp/start", &json!({"targetId": SWAP_ID}))
        .await;
    assert_eq!(s, 200, "{v}");
    recv_timeout(&mut core.held, "PUT /tunnels").await;
    let (s, _) = h.post("/api/m/freevpn/get-warp/stop", &json!({})).await;
    assert_eq!(s, 200);
    assert_eq!(get_warp_state(&h).await["stage"], "cancelled");
    wait_event_reason(&mut events, "get_warp_finished").await;

    // Пока ядро не ответило, новая работа отклоняется сразу, а не ждёт его.
    for (path, body) in [
        ("get-warp/start", json!({})),
        ("apply", json!({"action": "swap", "targetId": SWAP_ID, "endpoint": "162.159.192.3:2408"})),
        ("account/address", json!({"address": "172.16.0.9"})),
    ] {
        let path = format!("/api/m/freevpn/{path}");
        let (s, v) = tokio::time::timeout(TEST_WAIT_TIMEOUT, h.post(&path, &body))
            .await
            .unwrap_or_else(|_| panic!("{path} ждёт ответа ядра"));
        assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.scanner_busy")), "{path}: {v}");
    }

    core.release.notify_one();
    wait_event_reason(&mut events, "get_warp_finished").await;
    let gw = get_warp_state(&h).await;
    assert_eq!((&gw["stage"], &gw["aborted"]), (&json!("done"), &json!(false)));
    assert_eq!(gw["result"]["tunnelId"], SWAP_ID);
    assert_eq!(target_of(&h, SWAP_ID).await["colo"], "FRA");
    assert_eq!(m.stop().await, exit::OK);
}

// B48: исход отправленного `PUT` неизвестен — итог операции по факту в ядре; узнать не удалось —
// итог `unknown`, а не отказ. Отмена во время ожидания ничего из этого не меняет.
#[tokio::test]
async fn get_warp_swap_unknown_put_outcome_is_reported_as_fact() {
    for (outcome, cancel, want) in [
        ("applied", false, "done"),
        ("refused", false, "failed"),
        ("silent", false, "unknown"),
        ("applied", true, "done"),
        ("silent", true, "unknown"),
    ] {
        let name = format!("{outcome}-{cancel}");
        let mut h = gw_module(
            &format!("fv-gw-swap-{name}"),
            json!([own_warp_tunnel("162.159.192.1:2408")]),
        )
        .await;
        put_answers_5xx(&h, outcome);
        install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
        let mut core = SilentCore::install(&mut h);
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        core.hold("PUT /tunnels");
        let (s, v) = h
            .post("/api/m/freevpn/get-warp/start", &json!({"targetId": SWAP_ID}))
            .await;
        assert_eq!(s, 200, "{v}");
        recv_timeout(&mut core.held, "PUT /tunnels").await;
        if cancel {
            let (s, _) = h.post("/api/m/freevpn/get-warp/stop", &json!({})).await;
            assert_eq!(s, 200);
            wait_event_reason(&mut events, "get_warp_finished").await;
        }
        core.release.notify_one();
        wait_event_reason(&mut events, "get_warp_finished").await;

        let gw = get_warp_state(&h).await;
        assert_eq!((&gw["stage"], &gw["running"]), (&json!(want), &json!(false)), "{name}: {gw}");
        assert_eq!(gw["aborted"], false, "{name}");
        let colo = h.disk::<Value>()["places"][SWAP_ID]["colo"].clone();
        match want {
            "done" => {
                assert_eq!(gw["result"]["endpoint"], "162.159.193.7:2408", "{name}");
                assert_eq!(colo, "FRA", "{name}");
            }
            "unknown" => {
                assert_eq!(gw["errorCode"], "freevpn.outcome_unknown", "{name}");
                assert_eq!(gw["error"], SWAP_UNKNOWN, "{name}");
                assert_eq!(gw["failedStage"], "swap", "{name}");
                assert_eq!(colo, "", "{name}");
            }
            _ => assert_eq!(gw["failedStage"], "swap", "{name}"),
        }
        assert_eq!(count(&h, "PUT", "/tunnels"), 1, "{name}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

/// Ядро отвечает на `POST /tunnels` 502, а следующий `GET /tunnels` не удаётся.
fn post_outcome_unknown(h: &H) {
    let err = json!({"code": "internal", "message": "сбой"});
    h.fake.rule("POST", "/tunnels", 502, err.clone());
    let fake = h.fake.clone();
    h.fake.on("POST", "/tunnels", move |_| fake.rule("GET", "/tunnels", 500, err.clone()));
}

// B16: туннель мог появиться — ответ об этом и говорит, черновик ждёт сведения с ядром.
#[tokio::test]
async fn freevpn_apply_create_unknown_outcome_is_not_a_refusal() {
    let h = gw_module("fv-create-unknown", json!([])).await;
    post_outcome_unknown(&h);
    let m = h.started().await;
    let (s, v) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({"action": "create", "endpoint": "162.159.192.3:2408", "reuseAccount": true}),
        )
        .await;
    assert_eq!((s, v["code"].as_str()), (502, Some("freevpn.outcome_unknown")), "{v}");
    assert_eq!(v["message"], CREATE_UNKNOWN);
    assert_eq!(count(&h, "POST", "/tunnels"), 1);
    assert!(h.disk::<Value>()["pendingCreate"].is_object());
    assert_eq!(m.stop().await, exit::OK);
}

// B48: то же у «Получить WARP» — итог `unknown`, а не отказ и не отмена.
#[tokio::test]
async fn get_warp_create_unknown_outcome_is_not_a_refusal() {
    for cancel in [false, true] {
        let mut h = gw_module(&format!("fv-gw-create-unknown-{cancel}"), json!([])).await;
        post_outcome_unknown(&h);
        install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
        let mut core = SilentCore::install(&mut h);
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        core.hold("POST /tunnels");
        let (s, v) = h.post("/api/m/freevpn/get-warp/start", &json!({})).await;
        assert_eq!(s, 200, "{v}");
        recv_timeout(&mut core.held, "POST /tunnels").await;
        if cancel {
            let (s, _) = h.post("/api/m/freevpn/get-warp/stop", &json!({})).await;
            assert_eq!(s, 200);
            wait_event_reason(&mut events, "get_warp_finished").await;
        }
        core.release.notify_one();
        wait_event_reason(&mut events, "get_warp_finished").await;

        let gw = get_warp_state(&h).await;
        assert_eq!(
            (&gw["stage"], &gw["failedStage"], &gw["errorCode"]),
            (&json!("unknown"), &json!("create"), &json!("freevpn.outcome_unknown")),
            "{cancel}: {gw}"
        );
        assert_eq!(gw["error"], CREATE_UNKNOWN);
        assert_eq!((&gw["running"], &gw["aborted"]), (&json!(false), &json!(false)));
        assert!(h.disk::<Value>()["pendingCreate"].is_object());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// Туннель удалён, пока ядро отвечало на `PUT`: места без туннеля не остаётся.
#[tokio::test]
async fn get_warp_swap_tunnel_deleted_during_put_leaves_no_place() {
    let mut h = gw_module("fv-gw-swap-del", json!([own_warp_tunnel("162.159.192.1:2408")])).await;
    install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
    let mut core = SilentCore::install(&mut h);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    core.hold("PUT /tunnels");
    let (s, v) = h
        .post("/api/m/freevpn/get-warp/start", &json!({"targetId": SWAP_ID}))
        .await;
    assert_eq!(s, 200, "{v}");
    recv_timeout(&mut core.held, "PUT /tunnels").await;
    h.fake.emit(CoreEvent::TunnelDeleted {
        id: SWAP_ID.parse().unwrap(),
    });
    wait_event_reason(&mut events, "tunnel_deleted").await;
    core.release.notify_one();
    wait_event_reason(&mut events, "get_warp_finished").await;
    assert!(h.disk::<Value>().get("places").is_none(), "{}", h.disk::<Value>());
    assert_eq!(m.stop().await, exit::OK);
}

// B48: отмена на стадии смены, пока `PUT` ещё не отправлен, оставляет туннель как был.
#[tokio::test]
async fn get_warp_swap_cancel_before_put_leaves_tunnel_untouched() {
    let tun = own_warp_tunnel("162.159.192.1:2408");
    let mut h = gw_module("fv-gw-swap-early", json!([tun])).await;
    let mut core = SilentCore::install(&mut h);
    let gate = h.d.join("scout-go");
    fifo(&gate);
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\ncat >/dev/null\nread -r _ < '{}'\nprintf '%s\\n' '{}'\n",
        gate.display(),
        scout_hit("162.159.193.7:2408", 20, "FRA", "DE")
    ));
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    let (s, v) = h
        .post("/api/m/freevpn/get-warp/start", &json!({"targetId": SWAP_ID}))
        .await;
    assert_eq!(s, 200, "{v}");
    wait_event_reason(&mut events, "get_warp_stage").await;
    // Снимок аккаунта уже взят: следующий `GET /tunnels` — стадия смены.
    core.hold("GET /tunnels");
    // Открытие FIFO на запись ждёт читателя — помощника.
    tokio::task::spawn_blocking(move || std::fs::write(&gate, "\n"))
        .await
        .unwrap()
        .unwrap();
    recv_timeout(&mut core.held, "GET /tunnels").await;
    let (s, _) = h.post("/api/m/freevpn/get-warp/stop", &json!({})).await;
    assert_eq!(s, 200);
    assert_eq!(get_warp_state(&h).await["stage"], "cancelled");
    core.hold("-");
    core.release.notify_one();
    // Ручная смена ждёт `op_lock`, отпущенный уже после решения, слать ли `PUT`; остановка модуля
    // дожидается ответа на отправленный.
    let (s, v) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({"action": "swap", "targetId": "t-nqne22", "endpoint": "162.159.192.3:2408"}),
        )
        .await;
    assert!(s >= 400, "{v}");
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(count(&h, "PUT", "/tunnels"), 0);
}

const NATIVE_REFUSED: &str =
    "nativewg — только на KeeneticOS 5.02.A.11 и новее (ASC 3.x); выберите kernel";

// B16, B41, B47: отказ ядра принять запись — свой код и текст ядра, при создании и при смене.
#[tokio::test]
async fn freevpn_core_refusal_has_its_own_code() {
    for swap in [false, true] {
        let h = gw_module(
            &format!("fv-refused-{swap}"),
            json!([own_warp_tunnel("162.159.192.1:2408")]),
        )
        .await;
        let (method, path) = if swap { ("PUT", "/tunnels/") } else { ("POST", "/tunnels") };
        h.fake.rule(method, path, 400, json!({"code": "invalid_body", "message": NATIVE_REFUSED}));
        *h.core_mode.lock().unwrap() = CoreMode::Refuses;
        install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
        let m = h.started().await;

        let (body, apply) = if swap {
            (
                json!({"targetId": SWAP_ID}),
                json!({"action": "swap", "targetId": SWAP_ID, "endpoint": "162.159.192.3:2408"}),
            )
        } else {
            // `reuseAccount` требует свободный ключ: туннелей с ним нет.
            h.fake.rule("GET", "/tunnels", 200, json!([]));
            (
                json!({}),
                json!({"action": "create", "endpoint": "162.159.192.3:2408", "reuseAccount": true}),
            )
        };
        let gw = run_get_warp(&h, body).await;
        assert_eq!(
            (&gw["stage"], &gw["failedStage"], &gw["errorCode"], &gw["error"]),
            (
                &json!("failed"),
                &json!(if swap { "swap" } else { "create" }),
                &json!("freevpn.router_refused"),
                &json!(NATIVE_REFUSED)
            ),
            "{gw}"
        );
        let (s, v) = h.post("/api/m/freevpn/apply", &apply).await;
        assert_eq!(
            (s, &v["code"], &v["message"]),
            (400, &json!("freevpn.router_refused"), &json!(NATIVE_REFUSED)),
            "{v}"
        );
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B41, B47: туннеля нет — до поиска, при `PUT` и при проверке неизвестного исхода; код один.
#[tokio::test]
async fn freevpn_swap_of_missing_tunnel_has_its_own_code() {
    let gone = json!({"code": "not_found", "message": "нет такого туннеля"});
    for name in ["before", "put", "recheck"] {
        let list = if name == "before" { json!([]) } else { json!([own_warp_tunnel("162.159.192.1:2408")]) };
        let h = gw_module(&format!("fv-gone-{name}"), list.clone()).await;
        *h.core_mode.lock().unwrap() = CoreMode::Refuses;
        match name {
            "put" => h.fake.rule("PUT", "/tunnels/", 404, gone.clone()),
            "recheck" => {
                h.fake.rule("PUT", "/tunnels/", 502, json!({"code": "internal", "message": "сбой"}));
                let fake = h.fake.clone();
                h.fake.on("PUT", "/tunnels/", move |_| fake.rule("GET", "/tunnels", 200, json!([])));
            }
            _ => {}
        }
        let log = install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
        let m = h.started().await;
        let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
        assert_eq!(
            (&gw["stage"], &gw["failedStage"], &gw["errorCode"]),
            (
                &json!("failed"),
                &json!(if name == "before" { "account" } else { "swap" }),
                &json!("freevpn.tunnel_gone")
            ),
            "{name}: {gw}"
        );
        assert_eq!(log.exists(), name != "before", "{name}: поиск");

        h.fake.rule("GET", "/tunnels", 200, list);
        let (s, v) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({"action": "swap", "targetId": SWAP_ID, "endpoint": "162.159.192.3:2408"}),
            )
            .await;
        assert_eq!((s, &v["code"]), (404, &json!("freevpn.tunnel_gone")), "{name}: {v}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B51: туннель жив, но другого вида (`mode` по умолчанию — `kernel`): негодный запрос, а не «нет».
#[tokio::test]
async fn freevpn_apply_swap_wrong_mode_is_not_a_missing_tunnel() {
    let mut tun = own_warp_tunnel("162.159.192.1:2408");
    tun["backend"] = json!("nativewg");
    let h = gw_module("fv-swap-mode", json!([tun])).await;
    let m = h.started().await;
    let mut body = json!({"action": "swap", "targetId": SWAP_ID, "endpoint": "162.159.192.3:2408"});
    let (s, v) = h.post("/api/m/freevpn/apply", &body).await;
    assert_eq!((s, &v["code"]), (400, &json!("freevpn.invalid_input")), "{v}");
    assert_eq!(count(&h, "PUT", "/tunnels"), 0);
    body["mode"] = json!("native");
    let (s, v) = h.post("/api/m/freevpn/apply", &body).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(m.stop().await, exit::OK);
}
