//! Защита ключей и учётные записи прогонов.

use super::*;

// Защита ключей при сетевой подготовке ручных `start_scan` / `start_find_junk` без удержания
// `op_lock` поверх сети: мутации аккаунта получают 409 `freevpn.key_in_use`, а `POST /config`
// (берущий `op_lock`) и `/export` не блокируются.
#[tokio::test]
async fn scanner_start_preparation_protects_keys_without_holding_op_lock() {
    let d = TmpDir::new("fv-sc-prep-lock");
    std::fs::create_dir(d.join("data")).unwrap();
    let (core_srv, _ev_rx) = PausedCore::start(&d.join("c.sock")).await;

    engine(
        &d,
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"start\",\"total\":1}\\n'\nprintf '{\"type\":\"done\",\"scanned\":1,\"hits\":0,\"elapsed_ms\":5}\\n'\n",
    );
    let primary = sample_account("prep-prim", [96u8; 32]);
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary.clone()),
        ..ModuleData::default()
    };
    save(&d, &init);

    let st = state_in(&d, None, KILL_GRACE);

    let mod_sock = d.join("m.sock");
    let listener = tokio::net::UnixListener::bind(&mod_sock).unwrap();
    let app = awgm_mod_freevpn::api::router(st.clone());
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // 1. Ручной start_scan зависает на сетевом GET /tunnels.
    let (get_in_1, get_go_1) = core_srv.pause_next_get_tunnels();
    let st_s = st.clone();
    let scan_task = tokio::spawn(async move {
        st_s.scanner()
            .start_scan(
                st_s.clone(),
                ScanRequest {
                    endpoints: vec!["162.159.192.5:2408".into()],
                    ..ScanRequest::default()
                },
                61,
                10_000,
            )
            .await
    });
    get_in_1.await.unwrap();

    // Во время подготовки `/state` уже показывает `running: true, stage: "preparing"`.
    let (s_st1, st_body1) = call(&mod_sock, "GET", "/api/m/freevpn/state", "").await;
    assert_eq!(s_st1, 200);
    assert_eq!(st_body1["scanner"]["running"], true);
    assert_eq!(st_body1["scanner"]["stage"], "preparing");

    // `op_lock` НЕ удерживается поверх сети: `POST /config` (берущий op_lock) и `/export` отвечают сразу 200.
    let (s_cfg, _) = call(
        &mod_sock,
        "POST",
        "/api/m/freevpn/config",
        r#"{"scanInterface": ""}"#,
    )
    .await;
    assert_eq!(s_cfg, 200, "op_lock не должен удерживаться во время сетевой подготовки скана");
    let (s_exp, _) = call(
        &mod_sock,
        "POST",
        "/api/m/freevpn/export",
        r#"{"endpoint": "162.159.192.5:2408", "protocol": "awg"}"#,
    )
    .await;
    assert_eq!(s_exp, 200);

    // Все мутации аккаунта и создание с reuseAccount=true отклоняются 409 key_in_use.
    for (path, body) in [
        ("/api/m/freevpn/account/register", json!({"force": true})),
        (
            "/api/m/freevpn/account/import",
            json!({"raw": format!("[Interface]\nPrivateKey = {}\nAddress = 172.16.0.2/32\n[Peer]\nPublicKey = {WARP_PEER_PUBLIC_KEY}\nEndpoint = 162.159.192.1:2408\n", primary.private_key)}),
        ),
        ("/api/m/freevpn/account/license", json!({"license": "XXXX-YYYY-ZZZZ"})),
        ("/api/m/freevpn/account/address", json!({"address": "172.16.0.9"})),
        ("/api/m/freevpn/account/delete", json!({})),
        (
            "/api/m/freevpn/apply",
            json!({"action": "create", "mode": "kernel", "endpoint": "162.159.192.5:2408", "protocol": "awg", "reuseAccount": true}),
        ),
    ] {
        let (code, resp) = call(&mod_sock, "POST", path, &body.to_string()).await;
        assert_eq!(
            code, 409,
            "ожидался 409 на {path} во время подготовки скана, получено {code}: {resp}"
        );
        assert_eq!(resp["code"], "freevpn.key_in_use", "{path}: {resp}");
    }

    get_go_1.send(()).unwrap();
    let started = scan_task.await.unwrap().unwrap();
    assert!(started.running);
    let _ = st.scanner().stop_scan().await;

    // 2. Аналогичная защита ключа во время сетевой подготовки `start_find_junk`.
    let (get_in_2, get_go_2) = core_srv.pause_next_get_tunnels();
    let st_f = st.clone();
    let fj_task = tokio::spawn(async move {
        st_f.scanner()
            .start_find_junk(
                st_f.clone(),
                FindJunkRequest {
                    i1_profile: "none".to_owned(),
                    max_attempts: 1,
                    per_subnet: 1,
                    ..FindJunkRequest::default()
                },
                62,
                10_100,
            )
            .await
    });
    get_in_2.await.unwrap();
    let (s_st2, st_body2) = call(&mod_sock, "GET", "/api/m/freevpn/state", "").await;
    assert_eq!(s_st2, 200);
    assert_eq!(st_body2["findJunk"]["running"], true);
    assert_eq!(st_body2["findJunk"]["stage"], "preparing");

    let (s_del, del_body) =
        call(&mod_sock, "POST", "/api/m/freevpn/account/delete", "{}").await;
    assert_eq!(s_del, 409);
    assert_eq!(del_body["code"], "freevpn.key_in_use");

    get_go_2.send(()).unwrap();
    let fj_started = fj_task.await.unwrap().unwrap();
    assert!(fj_started.running);
    let _ = st.scanner().stop_find_junk().await;

    st.scanner().shutdown().await;
    server.abort();
}

// Регрессия п. 1: второй запуск успевает прочитать устаревший `st.data()` до записи на диск,
// затем задерживается на `GET /tunnels`, пока первый запуск завершает регистрацию и освобождает
// in-flight слот. Под замком `start_or_join_registration` повторно проверяет диск и не шлёт
// лишние `POST /reg` и `DELETE` — проверяем и для `scanAccount`, и для основного `account`.
#[tokio::test]
async fn get_warp_near_simultaneous_rechecks_disk_under_lock_primary_and_scan() {
    // 1. Слот `scanAccount`.
    {
        let d = TmpDir::new("fv-race-scan");
        std::fs::create_dir(d.join("data")).unwrap();
        let (core_srv, mut ev_rx) = PausedCore::start(&d.join("c.sock")).await;
        let primary = sample_account("race-p1", [97u8; 32]);
        let primary_pub = primary.public_key.clone();
        let own_tun = own_tunnel("t-raceaa", &primary_pub);
        core_srv.set_tunnels(json!([own_tun]));
        core_srv.set_post_tunnels(201, json!({"id": "t-raceab"}));

        let reg = GatedReg::new(&d, ("scan-race", "tok-sr"), ("tun-race", "tok-tr"));
        engine(&d, &one_hit("162.159.192.7:2408", 10, 18));

        let init = with_tunnel("t-raceaa", primary);
        save(&d, &init);
        let st = state_in(&d, Some(reg.script.clone()), KILL_GRACE);

        start_get_warp(&st, "162.159.192.7:2408", None, 1, 11_000).await;
        reg.entered().await;
        let _ = st.scanner().stop_get_warp().await;

        // Второй запуск читает `data.scan_account == None` и останавливается на `GET /tunnels`.
        let (get_in, get_go) = core_srv.pause_next_get_tunnels();
        start_get_warp(&st, "162.159.192.7:2408", None, 2, 11_001).await;
        get_in.await.unwrap();

        // Пока второй запуск ждёт на `GET /tunnels`, первый завершает запись `scan_account` и освобождает слот!
        reg.go();
        while st.data().scan_account.is_none() || st.scanner().is_reg_in_flight() {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            st.data().scan_account.as_ref().map(|a| a.id.as_str()),
            Some("scan-race-1")
        );

        // Отпускаем второй запуск: он приходит в `start_or_join_registration` с устаревшим `data`
        // и свободным слотом, но под замком перечитывает диск -> ровно 2 POST /reg, 0 DELETE.
        get_go.send(()).unwrap();
        second_run_finished(&st, &mut ev_rx).await;
        assert_eq!(st.scanner().get_warp_status().stage, GetWarpStage::Done);
        assert_eq!(reg.count(), 2, "ожидался 1 POST /reg для scanAccount + 1 для туннеля");
        let log_txt = std::fs::read_to_string(&reg.log).unwrap();
        assert!(
            !log_txt.contains("\"method\":\"DELETE\""),
            "лишних DELETE быть не должно: {log_txt}"
        );
        st.scanner().shutdown().await;
    }

    // 2. Основной слот `account`.
    {
        let d = TmpDir::new("fv-race-prim");
        std::fs::create_dir(d.join("data")).unwrap();
        let (core_srv, mut ev_rx) = PausedCore::start(&d.join("c.sock")).await;
        core_srv.set_tunnels(json!([]));
        core_srv.set_post_tunnels(201, json!({"id": "t-racepa"}));

        let reg = GatedReg::new(&d, ("prim-race", "tok-pr"), ("prim-race", "tok-pr"));
        engine(&d, &one_hit("162.159.192.7:2408", 10, 18));

        save(&d, &ModuleData::default());
        let st = state_in(&d, Some(reg.script.clone()), KILL_GRACE);

        start_get_warp(&st, "162.159.192.7:2408", None, 3, 11_100).await;
        reg.entered().await;
        let _ = st.scanner().stop_get_warp().await;

        // Второй запуск читает `data.account == None` и останавливается на `GET /tunnels`.
        let (get_in, get_go) = core_srv.pause_next_get_tunnels();
        start_get_warp(&st, "162.159.192.7:2408", None, 4, 11_101).await;
        get_in.await.unwrap();

        reg.go();
        while st.data().account.is_none() || st.scanner().is_reg_in_flight() {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            st.data().account.as_ref().map(|a| a.id.as_str()),
            Some("prim-race-1")
        );

        get_go.send(()).unwrap();
        second_run_finished(&st, &mut ev_rx).await;
        assert_eq!(st.scanner().get_warp_status().stage, GetWarpStage::Done);
        assert_eq!(reg.count(), 1, "ожидался ровно 1 POST /reg для основного аккаунта (и reuse для туннеля)");
        let log_txt = std::fs::read_to_string(&reg.log).unwrap();
        assert!(
            !log_txt.contains("\"method\":\"DELETE\""),
            "лишних DELETE для основного аккаунта быть не должно: {log_txt}"
        );
        st.scanner().shutdown().await;
    }
}

// Регрессия п. 2 и п. 6:
// - в «Получить WARP» `pendingCreate` пишется на диск сразу после `POST /reg` (ДО `PUT /account`);
// - при регистрации `scanAccount` `pendingRegister` пишется на диск сразу после `POST /reg` (ДО `PATCH`);
// - при отказе `POST /tunnels` + неудачном `DELETE` токен временного аккаунта попадает в `pendingRetire` на диске.
#[tokio::test]
async fn get_warp_and_scan_account_persist_immediately_and_failed_delete_queues_retire() {
    // 1. `get-warp`: проверяем `pendingCreate` на диске во время паузы на `PUT /account`,
    //    затем `POST /tunnels` 400 + `DELETE` 503 -> токен переносится в `pendingRetire` на диске.
    {
        let d = TmpDir::new("fv-persist-gw");
        std::fs::create_dir(d.join("data")).unwrap();
        let fake = FakeCore::start(&d.join("c.sock")).await;
        fake.rule("GET", "/tunnels", 200, json!([]));
        fake.rule(
            "POST",
            "/tunnels",
            400,
            json!({"code": "invalid_body", "message": "create rejected"}),
        );

        let (put_in, put_in_rw) = d.pipe("put-in.fifo");
        let (put_go, mut put_go_rw) = d.pipe("put-go.fifo");

        let fake_fetch = d.join("fetch.sh");
        executable(
            &fake_fetch,
            &format!(
                "#!/bin/sh\nread -r line\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-disk-1\",\"token\":\"tok-disk-1\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    ;;\n  *'\"method\":\"PUT\"'*)\n    printf 'IN_PUT\\n' > '{}'\n    read -r _go < '{}'\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"account_type\":\"unlimited\",\"warp_plus\":true}}\\n'\n    ;;\n  *'\"method\":\"GET\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"account_type\":\"unlimited\",\"warp_plus\":true}}\\n'\n    ;;\n  *'\"method\":\"DELETE\"'*)\n    printf '{{\"status\":503,\"headers\":{{}}}}\\n'\n    ;;\nesac\n",
                put_in.display(),
                put_go.display(),
            ),
        );
        engine(&d, &one_hit("162.159.192.6:2408", 12, 20));

        save(&d, &licensed("disk-prim", 98, "LIC-DISK-CHECK"));

        let st = state_in(&d, Some(fake_fetch), KILL_GRACE);
        let mut ev_rx = events(&fake);

        start_get_warp(&st, "162.159.192.6:2408", Some(false), 5, 12_000).await;

        assert_eq!(pipe_line(put_in_rw).await, "IN_PUT");

        // На момент `PUT /account` регистрация УЖЕ записана на диск в `pendingCreate`.
        let on_disk_mid = saved(&d);
        let pc = on_disk_mid
            .pending_create
            .expect("pendingCreate обязан быть на диске сразу после POST /reg, до переноса лицензии");
        assert_eq!(pc.account.id, "gw-disk-1");
        assert_eq!(pc.account.token, "tok-disk-1");

        put_go_rw.write_all(b"GO\n").unwrap();
        put_go_rw.flush().unwrap();
        wait_get_warp_finished(&mut ev_rx).await;
        st.scanner().shutdown().await;

        // После 400 от `POST /tunnels` и 503 от `DELETE` токен обязан оказаться в `pendingRetire`.
        let on_disk_end = saved(&d);
        assert!(on_disk_end.pending_create.is_none());
        assert!(
            on_disk_end
                .pending_retire
                .iter()
                .any(|a| a.id == "gw-disk-1" && a.token == "tok-disk-1"),
            "при сбое DELETE временный аккаунт обязан попасть в pendingRetire: {:?}",
            on_disk_end.pending_retire
        );
    }

    // 2. `scanAccount`: `pendingRegister` записывается на диск сразу после `POST /reg`, ДО `PATCH`.
    {
        let d = TmpDir::new("fv-persist-scan");
        std::fs::create_dir(d.join("data")).unwrap();
        let fake = FakeCore::start(&d.join("c.sock")).await;
        let primary = sample_account("sc-disk-p", [99u8; 32]);
        let own_tun = own_tunnel("t-scdisk", &primary.public_key);
        fake.rule("GET", "/tunnels", 200, json!([own_tun]));

        let (patch_in, patch_in_rw) = d.pipe("patch-in.fifo");
        let (patch_go, mut patch_go_rw) = d.pipe("patch-go.fifo");

        let fake_fetch = d.join("fetch.sh");
        executable(
            &fake_fetch,
            &format!(
                "#!/bin/sh\nread -r line\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"scan-disk-1\",\"token\":\"tok-sd-1\",\"warp_enabled\":false,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    ;;\n  *'\"method\":\"PATCH\"'*)\n    printf 'IN_PATCH\\n' > '{}'\n    read -r _go < '{}'\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"scan-disk-1\",\"token\":\"tok-sd-1\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    ;;\nesac\n",
                patch_in.display(),
                patch_go.display(),
            ),
        );
        engine(
            &d,
            "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"done\",\"scanned\":0,\"hits\":0}\\n'\n",
        );

        let init = with_tunnel("t-scdisk", primary);
        save(&d, &init);

        let st = state_in(&d, Some(fake_fetch), KILL_GRACE);

        let st_run = st.clone();
        let scan_task = tokio::spawn(async move {
            st_run
                .scanner()
                .start_scan(
                    st_run.clone(),
                    ScanRequest {
                        endpoints: vec!["162.159.192.6:2408".into()],
                        ..ScanRequest::default()
                    },
                    6,
                    12_100,
                )
                .await
        });
        assert_eq!(pipe_line(patch_in_rw).await, "IN_PATCH");

        let on_disk_mid = saved(&d);
        let pr = on_disk_mid
            .pending_register
            .expect("pendingRegister обязан быть на диске сразу после POST /reg, до PATCH");
        assert_eq!(pr.id, "scan-disk-1");
        assert_eq!(pr.token, "tok-sd-1");

        patch_go_rw.write_all(b"GO\n").unwrap();
        patch_go_rw.flush().unwrap();
        let started = scan_task.await.unwrap().unwrap();
        assert!(started.running);
        st.scanner().shutdown().await;
        assert_eq!(
            st.data().scan_account.as_ref().map(|a| a.id.as_str()),
            Some("scan-disk-1")
        );
        assert!(st.data().pending_register.is_none());
    }
}

// Регрессия F3B и F7:
// - `pendingCreate` на диске сразу после `POST /reg` хранит подобранный неконфликтующий `addressV4` (`172.16.0.3`);
// - отмена `get-warp` во время `PUT /account` при `DELETE 503` (путь `rollback_and_clear_pending_create`)
//   переносит временный токен в `pendingRetire` на диске и очищает `pendingCreate`.
#[tokio::test]
async fn get_warp_cancel_during_license_carry_failed_delete_queues_retire_and_persists_ipv4() {
    let d = TmpDir::new("fv-rollback-put-503");
    std::fs::create_dir(d.join("data")).unwrap();
    let fake = FakeCore::start(&d.join("c.sock")).await;
    let mut occupied: Value = core_tunnel();
    occupied["id"] = json!("t-occaaa");
    occupied["interface"]["addresses"] = json!(["172.16.0.2/32"]);
    occupied["createdBy"] = json!("freevpn");
    occupied["defaultRoute"] = json!(false);
    fake.rule("GET", "/tunnels", 200, json!([occupied]));

    let (put_in, put_in_rw) = d.pipe("put-in.fifo");
    let (put_go, mut put_go_rw) = d.pipe("put-go.fifo");

    let fake_fetch = d.join("fetch.sh");
    executable(
        &fake_fetch,
        &format!(
            "#!/bin/sh\nread -r line\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-put-503\",\"token\":\"tok-put-503\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{WARP_PEER_PUBLIC_KEY}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    ;;\n  *'\"method\":\"PUT\"'*)\n    printf 'IN_PUT\\n' > '{}'\n    read -r _go < '{}'\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"account_type\":\"unlimited\",\"warp_plus\":true}}\\n'\n    ;;\n  *'\"method\":\"DELETE\"'*)\n    printf '{{\"status\":503,\"headers\":{{}}}}\\n'\n    ;;\nesac\n",
            put_in.display(),
            put_go.display(),
        ),
    );
    engine(&d, &one_hit("162.159.192.6:2408", 12, 20));

    save(&d, &licensed("rb-prim", 102, "LIC-ROLLBACK-503"));

    let st = state_in(&d, Some(fake_fetch), KILL_GRACE);

    start_get_warp(&st, "162.159.192.6:2408", Some(false), 11, 14_000).await;

    assert_eq!(pipe_line(put_in_rw).await, "IN_PUT");

    // F3B: pendingCreate на диске уже содержит подобранный свободный addressV4 = 172.16.0.3.
    let mid = saved(&d);
    let pc = mid.pending_create.expect("pendingCreate обязан быть на диске");
    assert_eq!(pc.account.id, "gw-put-503");
    assert_eq!(
        pc.account.address_v4, "172.16.0.3",
        "pendingCreate обязан сразу фиксировать подобранный свободный IPv4"
    );

    // Отменяем get-warp во время паузы на PUT /account, затем отпускаем PUT -> DELETE 503.
    let stopped = st.scanner().stop_get_warp().await;
    assert_eq!(stopped.stage, GetWarpStage::Cancelled);
    put_go_rw.write_all(b"GO\n").unwrap();
    put_go_rw.flush().unwrap();
    st.scanner().shutdown().await;

    let end = saved(&d);
    assert!(end.pending_create.is_none());
    assert!(
        end.pending_retire
            .iter()
            .any(|a| a.id == "gw-put-503" && a.token == "tok-put-503"),
        "при отмене в PUT /account и сбое DELETE 503 токен обязан попасть в pendingRetire: {:?}",
        end.pending_retire
    );
}

// Регрессия F5:
// - `stop_scan` во время медленного `snapshot_with_routes` в стадии `preparing` прерывает подготовку
//   немедленно (без ожидания ответа ядра) и переводит статус в `cancelled` с публикацией `scan_finished`;
// - обрыв/отмена задачи `start_scan` (HTTP disconnect) во время `preparing` также публикует `scan_finished`.
#[tokio::test]
async fn scanner_cancel_and_disconnect_during_preparing_stage() {
    let d = TmpDir::new("fv-prep-cancel");
    std::fs::create_dir(d.join("data")).unwrap();
    let (core_srv, mut ev_rx) = PausedCore::start(&d.join("c.sock")).await;
    core_srv.set_tunnels(json!([]));

    engine(
        &d,
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"done\",\"scanned\":0,\"hits\":0}\\n'\n",
    );
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(sample_account("prep-p1", [103u8; 32])),
        ..ModuleData::default()
    };
    save(&d, &init);

    let st = state_in(&d, None, KILL_GRACE);

    // 1. Отмена через `stop_scan` прямо на паузе `GET /tunnels` (без отпускания `get_go`).
    let (get_in_1, _get_go_1) = core_srv.pause_next_get_tunnels();
    let st1 = st.clone();
    let start_h1 = tokio::spawn(async move {
        st1.scanner()
            .start_scan(
                st1.clone(),
                ScanRequest {
                    endpoints: vec!["162.159.192.6:2408".into()],
                    ..ScanRequest::default()
                },
                12,
                14_100,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), get_in_1)
        .await
        .expect("таймаут входа в GET /tunnels")
        .unwrap();
    assert_eq!(st.scanner().scan_status().stage, ScanStage::Preparing);

    let stopped = tokio::time::timeout(Duration::from_secs(3), st.scanner().stop_scan())
        .await
        .expect("stop_scan обязан немедленно прервать snapshot_with_routes на стадии preparing");
    assert!(!stopped.running);
    assert_eq!(stopped.stage, ScanStage::Cancelled);
    assert!(stopped.aborted);
    let res1 = tokio::time::timeout(Duration::from_secs(3), start_h1)
        .await
        .expect("start_scan обязан завершиться после отмены")
        .unwrap()
        .unwrap();
    assert!(!res1.running);
    assert_eq!(res1.stage, ScanStage::Cancelled);
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(3), ev_rx.recv())
            .await
            .expect("ожидалась публикация scan_finished после отмены preparing")
            .unwrap();
        if ev.get("resource").is_some() && ev["reason"] == "scan_finished" {
            break;
        }
    }

    // 2. Обрыв HTTP-клиента (drop/abort задачи `start_scan`) во время `preparing` обязан
    //    снять статус `preparing` и опубликовать `scan_finished`.
    let (get_in_2, _get_go_2) = core_srv.pause_next_get_tunnels();
    let st2 = st.clone();
    let start_h2 = tokio::spawn(async move {
        let _ = st2
            .scanner()
            .start_scan(
                st2.clone(),
                ScanRequest {
                    endpoints: vec!["162.159.192.6:2408".into()],
                    ..ScanRequest::default()
                },
                13,
                14_200,
            )
            .await;
    });
    tokio::time::timeout(Duration::from_secs(5), get_in_2)
        .await
        .expect("таймаут входа во второй GET /tunnels")
        .unwrap();
    assert_eq!(st.scanner().scan_status().stage, ScanStage::Preparing);
    start_h2.abort();
    let _ = start_h2.await;

    loop {
        let ev = tokio::time::timeout(Duration::from_secs(3), ev_rx.recv())
            .await
            .expect("StartingGuard::drop обязан опубликовать scan_finished при обрыве клиента")
            .unwrap();
        if ev.get("resource").is_some() && ev["reason"] == "scan_finished" {
            break;
        }
    }
    let after_drop = st.scanner().scan_status();
    assert!(!after_drop.running);
    assert_eq!(after_drop.stage, ScanStage::Cancelled);
    assert!(after_drop.aborted);

    st.scanner().shutdown().await;
}
