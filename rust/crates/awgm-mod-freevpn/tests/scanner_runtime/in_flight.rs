//! Отмена и остановка посреди регистрации и создания.

use super::*;

// B48: отмена временной регистрации туннеля на границе переноса лицензии гарантированно
// отзывает аккаунт в Cloudflare (`DELETE /reg/{id}`), а `shutdown()` дожидается
// незавершённой фоновой первичной регистрации до устойчивой записи на диск.
#[tokio::test]
async fn get_warp_temp_reg_cancel_boundary_and_shutdown_drains_in_flight() {
    let d = TmpDir::new("fv-gw-temp-shut");
    std::fs::create_dir(d.join("data")).unwrap();
    let fake = FakeCore::start(&d.join("c.sock")).await;
    fake.rule("GET", "/tunnels", 200, json!([]));
    fake.rule("POST", "/tunnels", 201, json!({"id": "t-gwtmp2"}));

    let (entered_fifo, entered_rw) = d.pipe("temp-in.fifo");
    let (release_fifo, mut release_rw) = d.pipe("temp-go.fifo");

    let fetch_log = d.join("temp-fetch.jsonl");
    let fake_fetch = d.join("fake-fetch-temp.sh");
    executable(
        &fake_fetch,
        &format!(
            "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" >> '{}'\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-temp-b1\",\"token\":\"tok-temp-b1\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    ;;\n  *'\"method\":\"PUT\"'*)\n    printf 'IN_PUT\\n' > '{}'\n    read -r _go < '{}'\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"account_type\":\"unlimited\",\"warp_plus\":true}}\\n'\n    ;;\n  *'\"method\":\"GET\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"account_type\":\"unlimited\",\"warp_plus\":true}}\\n'\n    ;;\n  *'\"method\":\"DELETE\"'*)\n    printf '{{\"status\":204,\"headers\":{{}}}}\\n'\n    ;;\nesac\n",
            fetch_log.display(),
            entered_fifo.display(),
            release_fifo.display(),
        ),
    );
    engine(&d, &one_hit("162.159.192.6:2408", 12, 20));

    save(&d, &licensed("gw-temp-prim", 92, "LIC-TEMP-BOUNDARY-1"));

    let st = state_in(&d, Some(fake_fetch), KILL_GRACE);

    // 1. Запускаем get-warp с reuse_account=false: POST /reg проходит, PUT /account ждёт FIFO.
    start_get_warp(&st, "162.159.192.6:2408", Some(false), 31, 8000).await;

    assert_eq!(pipe_line(entered_rw).await, "IN_PUT");

    // Отменяем на границе переноса лицензии: stop возвращается сразу, затем отпускаем PUT.
    let stopped = st.scanner().stop_get_warp().await;
    assert_eq!(stopped.stage, GetWarpStage::Cancelled);
    assert!(stopped.aborted);

    release_rw.write_all(b"GO\n").unwrap();
    release_rw.flush().unwrap();

    // shutdown() обязан дождаться фонового отзыва временной регистрации.
    st.scanner().shutdown().await;

    let logged = std::fs::read_to_string(&fetch_log).unwrap();
    assert!(
        logged.contains("\"method\":\"DELETE\"") && logged.contains("/reg/gw-temp-b1"),
        "временный аккаунт должен быть отозван после отмены на границе завершения: {logged}"
    );
    assert!(
        !fake
            .requests()
            .iter()
            .any(|r| r.method == "POST" && r.path == "/tunnels"),
        "POST /tunnels не должен вызываться после отмены"
    );

    // 2. shutdown() с in-flight первичной регистрацией ждёт её завершения и сохранения на диск.
    let d2 = TmpDir::new("fv-gw-shut-drain");
    std::fs::create_dir(d2.join("data")).unwrap();
    let fake2 = FakeCore::start(&d2.join("c.sock")).await;
    fake2.rule("GET", "/tunnels", 200, json!([]));
    let (in2, in2_rw) = d2.pipe("p-in.fifo");
    let (go2, mut go2_rw) = d2.pipe("p-go.fifo");
    let fake_fetch2 = d2.join("fake-fetch-prim.sh");
    executable(
        &fake_fetch2,
        &format!(
            "#!/bin/sh\nread -r _line\nprintf 'IN_PRIM\\n' > '{}'\nread -r _go < '{}'\nprintf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-shut-prim\",\"token\":\"tok-shut-prim\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n",
            in2.display(),
            go2.display(),
        ),
    );
    engine(
        &d2,
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"done\",\"scanned\":0,\"hits\":0}\\n'\n",
    );
    let st2 = state_in(&d2, Some(fake_fetch2), KILL_GRACE);

    st2.scanner()
        .start_get_warp(st2.clone(), GetWarpRequest::default(), 32, 8100)
        .await
        .unwrap();
    assert_eq!(pipe_line(in2_rw).await, "IN_PRIM");

    let rt_shut = st2.scanner().clone();
    let shut_task = tokio::spawn(async move {
        rt_shut.shutdown().await;
    });
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert!(
        !shut_task.is_finished(),
        "shutdown() обязан ждать завершения in-flight регистрации до выхода"
    );

    go2_rw.write_all(b"GO\n").unwrap();
    go2_rw.flush().unwrap();
    shut_task.await.unwrap();
    assert_eq!(
        st2.data().account.as_ref().map(|a| a.id.as_str()),
        Some("gw-shut-prim"),
        "in-flight первичная регистрация должна сохраниться на диск до возврата shutdown()"
    );
    assert!(st2.data().pending_register.is_none());
}

// B48: отмена во время регистрации `scan_account` и немедленный новый запуск координируют
// одну фоновую задачу без дублирования POST /reg; при уже занятом слоте дубль отзывается.
#[tokio::test]
async fn get_warp_scan_slot_in_flight_coordination_no_duplicate_or_overwrite() {
    let d = TmpDir::new("fv-gw-scan-coord");
    std::fs::create_dir(d.join("data")).unwrap();
    let fake = FakeCore::start(&d.join("c.sock")).await;
    let primary = sample_account("coord-prim", [93u8; 32]);
    let primary_pub = primary.public_key.clone();
    let own_tun = own_tunnel("t-own333", &primary_pub);
    fake.rule("GET", "/tunnels", 200, json!([own_tun]));
    fake.rule("POST", "/tunnels", 201, json!({"id": "t-gwcrd2"}));
    let (fake_c, own_c) = (fake.clone(), own_tun.clone());
    fake.on("POST", "/tunnels", move |r| {
        fake_c.rule("GET", "/tunnels", 200, json!([own_c, connected_tunnel("t-gwcrd2", &r.body)]));
    });

    let reg = GatedReg::new(&d, ("scan-coord", "tok-coord"), ("tun-coord", "tok-tun"));
    engine(&d, &one_hit("162.159.192.7:2408", 10, 18));

    let init = with_tunnel("t-own333", primary);
    save(&d, &init);

    let st = state_in(&d, Some(reg.script.clone()), KILL_GRACE);
    let mut ev_rx = events(&fake);

    // 1. Первый запуск доходит до регистрации scan_account, отменяется; сразу стартует второй запуск.
    start_get_warp(&st, "162.159.192.7:2408", None, 41, 9000).await;
    reg.entered().await;

    let c1 = st.scanner().stop_get_warp().await;
    assert_eq!(c1.stage, GetWarpStage::Cancelled);
    assert!(
        st.scanner().is_operation_busy_for_account(),
        "пока фоновая регистрация scan_account не завершена, мутации аккаунта должны блокироваться"
    );

    // Немедленно запускаем вторую операцию ДО освобождения FIFO — она присоединяется к первой регистрации.
    // Точка синхронизации: ждём, пока второй запуск пройдёт `snapshot_with_routes`
    // (`GET /ndms/rci/show/ip/route`) и дойдёт до `start_or_join_registration`, до отпускания FIFO.
    let (route_tx, mut route_rx) = mpsc::unbounded_channel::<()>();
    fake.on("GET", "/ndms/rci/show/ip/route", move |_| {
        let _ = route_tx.send(());
    });
    start_get_warp(&st, "162.159.192.7:2408", None, 42, 9001).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), route_rx.recv())
        .await
        .expect("второй запуск должен дойти до запроса маршрутов до отпускания FIFO");
    // Даём второму запуску завершить разбор ответа и войти в `start_or_join_registration`
    // (ветка после освобождения слота отдельно и детерминированно проверяется в
    // `get_warp_near_simultaneous_rechecks_disk_under_lock_primary_and_scan`).
    tokio::time::sleep(Duration::from_millis(30)).await;

    reg.go();
    // Ждём завершения второго запуска (пропуская get_warp_finished от первого отменённого запуска).
    second_run_finished(&st, &mut ev_rx).await;
    let s2 = st.scanner().get_warp_status();
    assert_eq!(s2.stage, GetWarpStage::Done);
    assert_eq!(
        st.data().scan_account.as_ref().map(|a| a.id.as_str()),
        Some("scan-coord-1")
    );
    // Всего ровно 2 POST /reg: 1 для scan_account (общий на оба запуска) + 1 для temp-аккаунта туннеля.
    assert_eq!(
        reg.count(), 2,
        "ожидалась ровно одна регистрация scan_account + одна регистрация туннеля, без дубля"
    );

    // 2. Защита мутатора: если слот scan_account заполнился до записи, дубль не перезаписывает слот и отзывается.
    let d2 = TmpDir::new("fv-gw-scan-guard");
    std::fs::create_dir(d2.join("data")).unwrap();
    let fake2 = FakeCore::start(&d2.join("c.sock")).await;
    fake2.rule("GET", "/tunnels", 200, json!([own_tun]));
    let (in2, in2_rw) = d2.pipe("sg-in.fifo");
    let (go2, mut go2_rw) = d2.pipe("sg-go.fifo");
    let log2 = d2.join("guard-fetch.jsonl");
    let fetch2 = d2.join("fake-fetch-guard.sh");
    executable(
        &fetch2,
        &format!(
            "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" >> '{}'\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    printf 'IN_GUARD\\n' > '{}'\n    read -r _go < '{}'\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"scan-loser\",\"token\":\"tok-loser\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    ;;\n  *'\"method\":\"DELETE\"'*)\n    printf '{{\"status\":204,\"headers\":{{}}}}\\n'\n    ;;\nesac\n",
            log2.display(),
            in2.display(),
            go2.display(),
        ),
    );
    engine(
        &d2,
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"done\",\"scanned\":0,\"hits\":0}\\n'\n",
    );
    save(&d2, &init);
    let st2 = state_in(&d2, Some(fetch2), KILL_GRACE);
    st2.scanner()
        .start_get_warp(st2.clone(), GetWarpRequest::default(), 43, 9100)
        .await
        .unwrap();
    assert_eq!(pipe_line(in2_rw).await, "IN_GUARD");
    let _ = st2.scanner().stop_get_warp().await;

    // Заполняем слот scan_account до завершения фоновой задачи.
    let winner = sample_account("scan-winner", [94u8; 32]);
    st2.update(move |data| {
        data.scan_account = Some(winner);
        Ok(())
    })
    .await
    .unwrap();

    go2_rw.write_all(b"GO\n").unwrap();
    go2_rw.flush().unwrap();
    st2.scanner().shutdown().await;

    assert_eq!(
        st2.data().scan_account.as_ref().map(|a| a.id.as_str()),
        Some("scan-winner"),
        "уже заполненный слот scan_account не должен перезаписываться"
    );
    let calls2 = std::fs::read_to_string(&log2).unwrap();
    assert!(
        calls2.contains("\"method\":\"DELETE\"") && calls2.contains("/reg/scan-loser"),
        "проигравшая регистрация scan_account должна быть отозвана в Cloudflare: {calls2}"
    );
    st.scanner().shutdown().await;
}

// B47, B48: отмена во время отправленного `POST /tunnels` (с `"enabled": true`) не блокирует
// `stop_get_warp`, сохраняет созданный (в т.ч. при неопределённом 502) объект без потери,
// а при точном отказе ядра очищает `pendingCreate` и отзывает временную регистрацию.
#[tokio::test]
async fn get_warp_cancel_during_in_flight_core_create_preserves_object_and_reconciles() {
    let d = TmpDir::new("fv-gw-create-cancel");
    std::fs::create_dir(d.join("data")).unwrap();
    let (core_srv, mut ev_rx) = PausedCore::start(&d.join("c.sock")).await;

    let fetch_log = d.join("create-cancel-fetch.jsonl");
    let fake_fetch = d.join("fake-fetch-cc.sh");
    executable(
        &fake_fetch,
        &format!(
            "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" >> '{}'\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-cc-temp\",\"token\":\"tok-cc-temp\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    ;;\n  *'\"method\":\"DELETE\"'*)\n    printf '{{\"status\":204,\"headers\":{{}}}}\\n'\n    ;;\nesac\n",
            fetch_log.display(),
        ),
    );
    engine(&d, &one_hit("162.159.192.6:2408", 12, 20));

    let primary = sample_account("cc-prim", [95u8; 32]);
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary),
        ..ModuleData::default()
    };
    save(&d, &init);

    let st = state_in(&d, Some(fake_fetch), KILL_GRACE);

    // 1. Отмена во время зависшего POST /tunnels -> stop возвращается сразу; затем ядро даёт 201.
    core_srv.set_post_tunnels(201, json!({"id": "t-gwlate"}));
    let (post_in_1, post_go_1) = core_srv.pause_next_post_tunnels();
    start_get_warp(&st, "162.159.192.6:2408", Some(true), 51, 9500).await;
    post_in_1.await.unwrap();
    assert_eq!(core_srv.last_post_body().unwrap()["enabled"], true);

    let stopped1 = st.scanner().stop_get_warp().await;
    assert_eq!(stopped1.stage, GetWarpStage::Cancelled);
    assert!(stopped1.aborted);
    assert!(
        st.scanner().is_operation_busy_for_account(),
        "пока POST /tunnels в полёте, новые операции должны блокироваться"
    );
    assert_eq!(
        st.scanner()
            .start_get_warp(st.clone(), GetWarpRequest::default(), 52, 9501)
            .await
            .unwrap_err()
            .code(),
        "freevpn.scanner_busy"
    );

    post_go_1.send(()).unwrap();
    loop {
        let ev = ev_rx.recv().await.unwrap();
        if ev["reason"] == "apply_create" {
            break;
        }
    }
    // Ждём завершения late_result обновления: созданный туннель переводит итог в `done` без `aborted`.
    loop {
        let st_gw = st.scanner().get_warp_status();
        if st_gw.result.as_ref().map(|r| r.tunnel_id.as_str()) == Some("t-gwlate")
            && !st.scanner().is_operation_busy_for_account()
        {
            assert_eq!(
                st_gw.stage,
                GetWarpStage::Done,
                "если POST /tunnels успел создать туннель, итог обязан стать done"
            );
            assert!(!st_gw.aborted);
            assert!(!st_gw.running);
            assert_eq!(st_gw.step, 4);
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(st.data().owned.contains(&"t-gwlate".to_owned()));
    assert!(st.data().pending_create.is_none());

    // 2. Отмена во время POST /tunnels, затем ядро отвечает 502 (неопределённо), но туннель создан
    //    (с переименованным именем и createdBy="freevpn") — фоновая задача усыновляет его без потери.
    let mut amb_tun: Value = core_tunnel();
    amb_tun["id"] = json!("t-gwamb2");
    amb_tun["name"] = json!("Renamed In Core");
    amb_tun["backend"] = json!("kernel");
    amb_tun["createdBy"] = json!("freevpn");
    amb_tun["peer"]["publicKey"] = json!(WARP_PEER_PUBLIC_KEY);
    amb_tun["peer"]["endpoint"] = json!("162.159.192.6:2408");

    core_srv.set_tunnels(json!([]));
    core_srv.set_post_tunnels(502, json!({"code": "unavailable", "message": "timeout"}));
    let (post_in_2, post_go_2) = core_srv.pause_next_post_tunnels();
    start_get_warp(&st, "162.159.192.6:2408", Some(false), 53, 9600).await;
    post_in_2.await.unwrap();
    let stopped2 = st.scanner().stop_get_warp().await;
    assert_eq!(stopped2.stage, GetWarpStage::Cancelled);

    core_srv.set_tunnels(json!([amb_tun]));
    post_go_2.send(()).unwrap();
    loop {
        let ev = ev_rx.recv().await.unwrap();
        if ev["reason"] == "apply_create" {
            break;
        }
    }
    loop {
        let st_gw = st.scanner().get_warp_status();
        if st_gw.result.as_ref().map(|r| r.tunnel_id.as_str()) == Some("t-gwamb2")
            && !st.scanner().is_operation_busy_for_account()
        {
            assert_eq!(
                st_gw.stage,
                GetWarpStage::Done,
                "усыновлённый после 502 туннель обязан перевести итог в done"
            );
            assert!(!st_gw.aborted);
            assert!(!st_gw.running);
            assert_eq!(st_gw.step, 4);
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(st.data().owned.contains(&"t-gwamb2".to_owned()));
    assert!(st.data().pending_create.is_none());

    // 3. Отмена во время POST /tunnels при точном отказе 400 -> pendingCreate очищается, temp-аккаунт отзывается.
    core_srv.set_tunnels(json!([]));
    core_srv.set_post_tunnels(400, json!({"code": "invalid_body", "message": "bad"}));
    let (post_in_3, post_go_3) = core_srv.pause_next_post_tunnels();
    start_get_warp(&st, "162.159.192.6:2408", Some(false), 54, 9700).await;
    post_in_3.await.unwrap();
    let stopped3 = st.scanner().stop_get_warp().await;
    assert_eq!(stopped3.stage, GetWarpStage::Cancelled);

    post_go_3.send(()).unwrap();
    st.scanner().shutdown().await;
    let st3 = st.scanner().get_warp_status();
    assert_eq!(st3.stage, GetWarpStage::Cancelled);
    assert!(st3.aborted);
    assert!(st3.result.is_none());
    assert!(st.data().pending_create.is_none());
    assert!(st.data().pending_retire.is_empty());
    let calls = std::fs::read_to_string(&fetch_log).unwrap();
    assert!(
        calls.contains("\"method\":\"DELETE\"") && calls.contains("/reg/gw-cc-temp"),
        "при отказе POST /tunnels после отмены временная регистрация должна отзываться: {calls}"
    );
}
