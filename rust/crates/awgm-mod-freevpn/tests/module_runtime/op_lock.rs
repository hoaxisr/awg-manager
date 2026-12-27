//! Замок операций, незавершённые создания и остановка.

use super::*;

// Реальный рабочий путь сериализации `op_lock` и цикла `/events`:
// - во время реального POST /apply (reuseAccount=false), остановленного на PATCH warp_enabled
//   уже ПОСЛЕ записи pendingCreate на диск и держащего op_lock:
//   * POST /export отвечает 200 немедленно (не ждёт op_lock);
//   * цикл /events не блокируется ни на converge, ни на tunnel.deleted — доказано повторным
//     GET /events после drop_events() пока op_lock всё ещё захвачен;
//   * converge и tunnel.deleted реально ждут op_lock (нет GET /tunnels, нет событий,
//     pendingCreate и t-olddel не тронуты до освобождения op_lock), а после освобождения
//     корректно отрабатывают без ложного снятия живых регистраций.
#[tokio::test]
async fn freevpn_converge_waits_for_op_lock_without_blocking_events() {
    let mut h = H::new("fv-real-oplock").await;
    let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<String>();
    let (release_tx_init, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let reg_seq = Arc::new(AtomicUsize::new(0));
    let reg_seq_in = reg_seq.clone();
    let (del_old_tx, mut del_old_rx) = mpsc::unbounded_channel::<()>();

    let fs = FetchServer::install(&mut h, move |req| {
        let method = req["method"].as_str().unwrap_or("");
        match method {
            "POST" => {
                let n = reg_seq_in.fetch_add(1, Ordering::Relaxed) + 1;
                (
                    200,
                    reg_disabled_json(&format!("in-flight-{n}"), &format!("tok-flight-{n}")),
                )
            }
            "PATCH" => {
                let _ = entered_tx.send("PATCH".to_owned());
                let _ = release_rx.lock().unwrap().recv();
                (204, String::new())
            }
            "DELETE" => {
                if req["url"]
                    .as_str()
                    .is_some_and(|u| u.ends_with("/reg/old-del-acc"))
                {
                    let _ = del_old_tx.send(());
                }
                (204, String::new())
            }
            _ => (204, String::new()),
        }
    });
    // `release_tx` объявлен после `fs`, чтобы при панике канал закрывался раньше `FetchServer::drop`.
    let release_tx = release_tx_init;

    let tun_olddel = tunnel_json("t-olddel", "Old Del", "162.159.192.9:2408", Some("freevpn"));
    let tun_newaaa = tunnel_json("t-newaaa", "WARP 1", "162.159.192.1:2408", Some("freevpn"));
    let tun_newaab = tunnel_json("t-newaab", "WARP 2", "162.159.192.2:2408", Some("freevpn"));

    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            account: Some(sample_acct("prim-op", "tok-op", [71u8; 32])),
            owned: vec!["t-olddel".into()],
            tunnel_accounts: vec![TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-olddel".into(),
                account: sample_acct("old-del-acc", "tok-old-del", [72u8; 32]),
            }],
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    h.fake.rule("GET", "/tunnels", 200, json!([tun_olddel.clone()]));

    let post_step = Arc::new(AtomicUsize::new(0));
    let fake_after_create = h.fake.clone();
    let tun_old_hook = tun_olddel.clone();
    let tun_1_hook = tun_newaaa.clone();
    let tun_2_hook = tun_newaab.clone();
    h.fake.on("POST", "/tunnels", move |_| {
        let step = post_step.fetch_add(1, Ordering::SeqCst);
        if step == 0 {
            fake_after_create.rule(
                "GET",
                "/tunnels",
                200,
                json!([tun_old_hook.clone(), tun_1_hook.clone()]),
            );
        } else {
            fake_after_create.rule(
                "GET",
                "/tunnels",
                200,
                json!([tun_1_hook.clone(), tun_2_hook.clone()]),
            );
        }
    });
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-newaaa"}));

    let mut get_events_hits = h.hits("GET", "/events");
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;
    recv_timeout(&mut get_events_hits, "начальный GET /events").await;
    wait_event_reason(&mut events_rx, "ready").await;

    let spawn_apply_create = |sock_path: PathBuf, endpoint: &'static str| {
        tokio::spawn(async move {
            let body = json!({
                "action": "create",
                "endpoint": endpoint,
                "mode": "kernel",
                "reuseAccount": false
            })
            .to_string();
            call(sock_path, "POST", "/api/m/freevpn/apply", &body).await
        })
    };

    // Фаза 1: пауза на PATCH warp_enabled (pendingCreate уже на диске, op_lock занят).
    let create_task_1 = spawn_apply_create(h.sock(), "162.159.192.1:2408");
    assert_eq!(recv_timeout(&mut entered_rx, "PATCH фаза 1").await, "PATCH");

    let disk_mid1: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(
        disk_mid1.pending_create.as_ref().map(|p| p.account.id.as_str()),
        Some("in-flight-1"),
        "pendingCreate обязан быть записан на диск до паузы на PATCH"
    );

    // Пока op_lock занят, /export обязан ответить немедленно без ожидания op_lock.
    let (s_exp, exp) = h
        .post(
            "/api/m/freevpn/export",
            &json!({"endpoint": "162.159.192.1:2408", "colo": "HEL"}),
        )
        .await;
    assert_eq!(s_exp, 200);
    assert_eq!(exp["filename"], "warp-hel.conf");

    let tunnels_before = h
        .fake
        .requests()
        .iter()
        .filter(|r| r.method == "GET" && r.path == "/tunnels")
        .count();

    // Шлём TunnelChanged и рвём поток событий: цикл /events обязан переподключиться
    // новым GET /events пока op_lock всё ещё захвачен, а converge обязан ждать op_lock.
    h.fake.emit(CoreEvent::TunnelChanged {
        id: "t-newaaa".parse::<TunnelId>().unwrap(),
    });
    h.fake.drop_events();
    recv_timeout(
        &mut get_events_hits,
        "повторный GET /events при занятом op_lock (converge)",
    )
    .await;
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }

    assert!(
        events_rx.try_recv().is_err(),
        "converge не должен завершаться и публиковать события, пока op_lock занят"
    );
    let tunnels_during = h
        .fake
        .requests()
        .iter()
        .filter(|r| r.method == "GET" && r.path == "/tunnels")
        .count();
    // Одно чтение — сверка автоподмены при переподключении (B67): `op_lock` ей не нужен.
    assert!(
        tunnels_during <= tunnels_before + 1,
        "converge не должен вызывать GET /tunnels, пока op_lock занят"
    );
    let disk_still1: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(
        disk_still1.pending_create.as_ref().map(|p| p.account.id.as_str()),
        Some("in-flight-1"),
        "converge не должен трогать pendingCreate активного создания"
    );

    release_tx.send(()).unwrap();
    let (s_cr1, v_cr1) = tokio::time::timeout(TEST_WAIT_TIMEOUT, create_task_1)
        .await
        .expect("таймаут create_task_1")
        .unwrap();
    assert_eq!(s_cr1, 200);
    assert_eq!(v_cr1["tunnelId"], "t-newaaa");
    wait_event_reason(&mut events_rx, "connected").await;
    // Дренируем возможное событие apply_create, пришедшее после connected, до фазы 2.
    while events_rx.try_recv().is_ok() {}

    // Фаза 2: пауза на втором PATCH -> проверяем, что tunnel.deleted тоже ждёт op_lock
    // и не блокирует цикл /events.
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-newaab"}));
    let create_task_2 = spawn_apply_create(h.sock(), "162.159.192.2:2408");
    assert_eq!(recv_timeout(&mut entered_rx, "PATCH фаза 2").await, "PATCH");

    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-olddel".parse::<TunnelId>().unwrap(),
    });
    h.fake.drop_events();
    recv_timeout(
        &mut get_events_hits,
        "третий GET /events при занятом op_lock (tunnel.deleted)",
    )
    .await;
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }

    assert!(
        events_rx.try_recv().is_err(),
        "tunnel.deleted не должен публиковать событие, пока op_lock занят"
    );
    let disk_still2: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert!(
        disk_still2.owned.iter().any(|id| id == "t-olddel"),
        "tunnel.deleted не должен менять данные, пока op_lock занят"
    );

    release_tx.send(()).unwrap();
    let (s_cr2, v_cr2) = tokio::time::timeout(TEST_WAIT_TIMEOUT, create_task_2)
        .await
        .expect("таймаут create_task_2")
        .unwrap();
    assert_eq!(s_cr2, 200);
    assert_eq!(v_cr2["tunnelId"], "t-newaab");

    wait_event_reason(&mut events_rx, "tunnel_deleted").await;
    wait_event_reason(&mut events_rx, "connected").await;

    let (_s, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["owned"], json!(["t-newaaa", "t-newaab"]));
    assert_eq!(st["tunnelAccounts"].as_array().unwrap().len(), 2);

    recv_timeout(&mut del_old_rx, "DELETE /reg/old-del-acc").await;
    assert_eq!(m.stop().await, exit::OK);

    let calls = fs.calls();
    assert!(
        calls
            .iter()
            .any(|c| c["method"] == "DELETE" && c["url"].as_str().unwrap().ends_with("/reg/old-del-acc")),
        "регистрация удалённого туннеля t-olddel должна быть снята"
    );
    assert!(
        !calls.iter().any(|c| {
            c["method"] == "DELETE"
                && (c["url"].as_str().unwrap().ends_with("/reg/in-flight-1")
                    || c["url"].as_str().unwrap().ends_with("/reg/in-flight-2"))
        }),
        "живые созданные регистрации не должны сниматься"
    );
}

// Если после неопределённого сбоя POST /tunnels на диске остался хвост `pending_create`
// (reuseAccount=true) и туннель уже жив в ядре, `account/delete`, `account/register {force:true}`,
// `account/import` и `apply swap` обязаны свести `pending_create` под `op_lock` до проверок
// занятости ключа и владения, не уничтожая регистрацию живого туннеля.
#[tokio::test]
async fn freevpn_pending_create_reconciled_before_account_ops_and_swap() {
    async fn setup_pending_live(name: &str, seed: [u8; 32]) -> (H, FetchServer, Running) {
        let mut h = H::new(name).await;
        let fs = FetchServer::install(&mut h, |req| match req["method"].as_str().unwrap_or("") {
            "DELETE" | "PATCH" => (204, String::new()),
            "POST" => (200, reg_ok_json("unexpected-reg", "tok-unexp")),
            _ => (200, "{}".to_owned()),
        });
        let primary = sample_acct("prim-bl1", "tok-bl1", seed);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(primary),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.fake.rule(
            "POST",
            "/tunnels",
            500,
            json!({"code": "internal", "message": "ambiguous"}),
        );
        let fake_down = h.fake.clone();
        let break_once = Arc::new(AtomicBool::new(true));
        h.fake.on("POST", "/tunnels", move |_| {
            if break_once.swap(false, Ordering::SeqCst) {
                fake_down.rule(
                    "GET",
                    "/tunnels",
                    500,
                    json!({"code": "internal", "message": "core unreachable"}),
                );
            }
        });

        let m = h.started().await;
        let (s_fail, _) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "action": "create",
                    "endpoint": "162.159.192.1:2408",
                    "mode": "kernel",
                    "reuseAccount": true
                }),
            )
            .await;
        assert_eq!(s_fail, 502);
        let disk_mid: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk_mid.pending_create.is_some());
        assert!(disk_mid.owned.is_empty());
        assert!(disk_mid.tunnel_accounts.is_empty());

        // Ядро ожило с уже созданным туннелем t-liveaa, но событие TunnelChanged ещё не дошло.
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([tunnel_json(
                "t-liveaa",
                "WARP",
                "162.159.192.1:2408",
                Some("freevpn")
            )]),
        );
        (h, fs, m)
    }

    // 1. account/delete обязан вернуть 409 key_in_use и не слать DELETE /reg/prim-bl1.
    {
        let (h, fs, m) = setup_pending_live("fv-bl1-del", [73u8; 32]).await;
        let (s, v) = h.post("/api/m/freevpn/account/delete", &json!({})).await;
        assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.key_in_use")));
        assert!(
            fs.calls().is_empty(),
            "регистрация живого туннеля не должна удаляться: {:?}",
            fs.calls()
        );
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk.pending_create.is_none());
        assert_eq!(disk.owned, vec!["t-liveaa"]);
        assert_eq!(disk.tunnel_accounts.len(), 1);
        assert_eq!(disk.tunnel_accounts[0].tunnel_id, "t-liveaa");
        assert!(disk.account.is_some());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2. account/register {force:true} обязан вернуть 409 key_in_use и не слать PATCH /reg/prim-bl1.
    {
        let (h, fs, m) = setup_pending_live("fv-bl1-reg", [74u8; 32]).await;
        let (s, v) = h
            .post("/api/m/freevpn/account/register", &json!({"force": true}))
            .await;
        assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.key_in_use")));
        assert!(
            fs.calls().is_empty(),
            "ключ живого туннеля не должен перевыпускаться: {:?}",
            fs.calls()
        );
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk.pending_create.is_none());
        assert_eq!(disk.owned, vec!["t-liveaa"]);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3. account/import нового аккаунта не должен снимать регистрацию старого, занятого t-liveaa.
    {
        let (h, fs, m) = setup_pending_live("fv-bl1-imp", [75u8; 32]).await;
        let (new_priv, _) = awgm_mod_freevpn::warp::keypair_from_secret_bytes([76u8; 32]);
        let import_raw = json!({
            "id": "imp-bl1-new",
            "token": "tok-imp-new",
            "privateKey": new_priv
        })
        .to_string();
        let (s, v) = h
            .post("/api/m/freevpn/account/import", &json!({"raw": import_raw}))
            .await;
        assert_eq!(s, 200);
        assert_eq!(v["id"], "imp-bl1-new");
        assert!(
            fs.calls().is_empty(),
            "прежняя регистрация занята живым t-liveaa и не должна сниматься: {:?}",
            fs.calls()
        );
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk.pending_create.is_none());
        assert_eq!(disk.account.unwrap().id, "imp-bl1-new");
        assert_eq!(disk.tunnel_accounts.len(), 1);
        assert_eq!(disk.tunnel_accounts[0].account.id, "prim-bl1");
        assert_eq!(m.stop().await, exit::OK);
    }

    // 4. apply swap на t-liveaa до converge обязан свести pending_create и вернуть 200 (не 403).
    {
        let (h, _fs, m) = setup_pending_live("fv-bl1-swap", [77u8; 32]).await;
        h.fake.rule("PUT", "/tunnels/t-liveaa", 204, Value::Null);
        let (s, v) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-liveaa",
                    "endpoint": "162.159.192.9:2408"
                }),
            )
            .await;
        assert_eq!(s, 200, "swap не должен давать ложный 403 not_owned: {v}");
        assert_eq!(v["endpoint"], "162.159.192.9:2408");
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk.pending_create.is_none());
        assert_eq!(disk.owned, vec!["t-liveaa"]);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// Остановка модуля (`SIGTERM`) во время `force`-регистрации:
// 1. Реально дренирует отцепленный `spawn_op` до выхода `run()`: после отката `DELETE 204` на
//    первом хосте и паузы на втором хосте `pendingRegister` ещё лежит на диске до `SIGTERM`, а
//    после `m.stop()` обязан быть уже очищен на диске (без изменения `old-keep`).
// 2. При остановке до успешного `DELETE` (пауза на `PATCH`) рабочий аккаунт сохраняется, а
//    неснятый черновик `pendingRegister` с токеном остаётся на диске и снимается после перезапуска.
#[tokio::test]
async fn freevpn_sigterm_drains_detached_spawn_op_before_exit() {
    use tokio::io::AsyncWriteExt;

    // 1. Проверка реального дренажа диска при SIGTERM: до m.stop() на диске лежит pendingRegister,
    //    после m.stop() отцепленный spawn_op обязан успеть очистить его до возврата run().
    {
        let mut h = H::new("fv-sigterm-drain").await;
        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<String>();
        let (release_tx_init, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));

        let fs = FetchServer::install(&mut h, move |req| {
            let m = req["method"].as_str().unwrap_or("");
            let url = req["url"].as_str().unwrap_or("");
            match (m, url) {
                ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                    (200, reg_disabled_json("half-prim", "tok-half-prim"))
                }
                ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/half-prim") => {
                    (503, "primary patch fail".to_owned())
                }
                ("DELETE", u) if u == format!("{API_BASE_PRIMARY}/reg/half-prim") => {
                    (204, String::new())
                }
                ("POST", u) if u == format!("{API_BASE_ALT}/reg") => {
                    let _ = entered_tx.send("POST_ALT".to_owned());
                    let _ = release_rx.lock().unwrap().recv();
                    (200, reg_ok_json("alt-never", "tok-alt-never"))
                }
                _ => panic!("неожиданный запрос: {req}"),
            }
        });
        let release_tx = release_tx_init;

        let mut old = sample_acct("old-keep", "", [80u8; 32]);
        old.has_token = false;
        old.imported = true;
        old.token_origin = TokenOrigin::Unknown;
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(old),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));

        let m = h.started().await;
        let mut sock = h
            .send_and_hold("/api/m/freevpn/account/register", &json!({"force": true}))
            .await;
        assert_eq!(
            recv_timeout(&mut entered_rx, "POST alt /reg").await,
            "POST_ALT"
        );

        let disk_mid: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(
            disk_mid.pending_register.as_ref().map(|a| a.id.as_str()),
            Some("half-prim"),
            "до SIGTERM черновик half-prim всё ещё должен лежать на диске"
        );

        let _ = sock.shutdown().await;
        drop(sock);
        assert_eq!(m.stop().await, exit::OK);

        // К моменту возврата `run()` отцепленный `spawn_op` обязан довести `cleanup_failed_new_registration`
        // и очистить уже подтверждённо удалённый черновик `pending_register`.
        let disk_after: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(
            disk_after.account.as_ref().map(|a| a.id.as_str()),
            Some("old-keep"),
            "рабочий аккаунт обязан сохраниться"
        );
        assert!(
            disk_after.pending_register.is_none(),
            "run() обязан дождаться дренажа spawn_op и очистки pendingRegister до выхода"
        );
        drop(release_tx);
        drop(fs);
    }

    // 2. Остановка до успешного DELETE (пауза на PATCH): рабочий слот не затёрт, неснятый черновик
    //    остаётся на диске с токеном, а после перезапуска снимается через run_retire_worker.
    let mut h = H::new("fv-sigterm-unretired").await;
    let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<String>();
    let (release_tx_init, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));

    let fs = FetchServer::install(&mut h, move |req| {
        match req["method"].as_str().unwrap_or("") {
            "POST" => (200, reg_disabled_json("half-new", "tok-half")),
            "PATCH" => {
                let _ = entered_tx.send("PATCH".to_owned());
                let _ = release_rx.lock().unwrap().recv();
                (204, String::new())
            }
            _ => (204, String::new()),
        }
    });
    // `release_tx` объявлен после `fs`, чтобы при выходе/панике закрывался раньше `FetchServer::drop`.
    let release_tx = release_tx_init;

    let mut old = sample_acct("old-keep", "", [81u8; 32]);
    old.has_token = false;
    old.imported = true;
    old.token_origin = TokenOrigin::Unknown;
    let old_pub = old.public_key.clone();
    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            account: Some(old),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    h.fake.rule("GET", "/tunnels", 200, json!([]));

    let m = h.started().await;
    let mut sock = h
        .send_and_hold("/api/m/freevpn/account/register", &json!({"force": true}))
        .await;
    assert_eq!(
        recv_timeout(&mut entered_rx, "PATCH warp_enabled").await,
        "PATCH"
    );

    let disk_mid: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(
        disk_mid.account.as_ref().map(|a| a.id.as_str()),
        Some("old-keep"),
        "рабочий аккаунт не должен затираться во время force-регистрации"
    );
    assert_eq!(
        disk_mid.pending_register.as_ref().map(|a| a.id.as_str()),
        Some("half-new"),
        "черновик half-new обязан лежать в pendingRegister до PATCH"
    );

    let _ = sock.shutdown().await;
    drop(sock);
    assert_eq!(m.stop().await, exit::OK);

    let disk_after: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    let kept = disk_after
        .account
        .expect("прежний рабочий аккаунт обязан сохраниться на диске");
    assert_eq!(kept.id, "old-keep");
    assert_eq!(kept.public_key, old_pub);
    let draft_after = disk_after
        .pending_register
        .expect("черновик half-new обязан остаться на диске до подтверждённого DELETE");
    assert_eq!(draft_after.id, "half-new");
    assert_eq!(draft_after.token, "tok-half");
    drop(release_tx);
    drop(fs);

    // После перезапуска модуль переносит черновик `half-new` в `pendingRetire`, снимает его
    // через `DELETE /reg/half-new` после `/ready` и очищает диск, не трогая `old-keep`.
    let (del_tx, mut del_rx) = mpsc::unbounded_channel::<String>();
    let fs2 = FetchServer::install(&mut h, move |req| {
        if req["method"] == "DELETE" {
            let _ = del_tx.send(req["url"].as_str().unwrap_or("").to_owned());
            (204, String::new())
        } else {
            panic!("неожиданный запрос после перезапуска: {req}");
        }
    });
    let mut events_rx2 = h.hits("POST", "/events");
    let m2 = h.started().await;
    let del_url = recv_timeout(&mut del_rx, "DELETE /reg/half-new после перезапуска").await;
    assert!(del_url.ends_with("/reg/half-new"), "{del_url}");
    wait_event_reason(&mut events_rx2, "account_retired").await;
    assert_eq!(m2.stop().await, exit::OK);

    let disk_final: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(disk_final.account.unwrap().id, "old-keep");
    assert!(disk_final.pending_register.is_none());
    assert!(disk_final.pending_retire.is_empty());
    assert_eq!(fs2.calls().len(), 1);
}
