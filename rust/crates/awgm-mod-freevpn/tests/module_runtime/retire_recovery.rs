//! Неудавшееся снятие и гонки с повторным импортом.

use super::*;

// Сквозная проверка надёжности:
// 1. Неудачный `DELETE` при откате `warp_create` оставляет `pendingCreate` с токеном на диске,
//    а последующее сведение снимает регистрацию через `run_retire_worker` с `config.warpApiRoute`.
// 2. Брошенные `abandoned`-регистрации после отката+fallback на запасной хост ставятся в `run_retire_worker`
//    и снимаются с `config.warpApiRoute` (для `/account/register` и для `/apply create`).
// 3. `converge` до `/ready` сохраняет токены в `pendingRetire` на диске при отказе `/ready` и при
//    неудачном `DELETE` в `run_retire_worker`, убирая запись только после подтверждённого `DELETE`.
// 4. Остановка модуля во время `PATCH` ротации сохраняет рабочий аккаунт и `pendingKey`, а после
//    перезапуска рабочий ключ доступен и следующий `force: true` переиспользует тот же `pendingKey`.
#[tokio::test]
async fn freevpn_failed_delete_abandoned_retire_route_and_stop_recovery() {
    // 1. Неудачный DELETE при откате warp_create (POST /tunnels 400 + DELETE 503) оставляет
    //    pendingCreate на диске до успешного DELETE через reconcile_pending_create + run_retire_worker.
    {
        let mut h = H::new("fv-faildel-http").await;
        let allow_delete = Arc::new(AtomicBool::new(false));
        let allow_delete_in = allow_delete.clone();
        let (del_ok_tx, mut del_ok_rx) = mpsc::unbounded_channel::<Value>();
        let _fs = FetchServer::install(&mut h, move |req| {
            let m = req["method"].as_str().unwrap_or("");
            let url = req["url"].as_str().unwrap_or("");
            match m {
                "POST" if url.ends_with("/reg") => {
                    (200, reg_ok_json("faildel-1", "tok-faildel-1"))
                }
                "DELETE" if url.ends_with("/reg/faildel-1") => {
                    if allow_delete_in.load(Ordering::SeqCst) {
                        let _ = del_ok_tx.send(req.clone());
                        (204, String::new())
                    } else {
                        (503, "delete unavailable".to_owned())
                    }
                }
                _ => (200, "{}".to_owned()),
            }
        });
        let mut init = ModuleData {
            account: Some(sample_acct("prim-fd", "tok-pfd", [82u8; 32])),
            ..ModuleData::default()
        };
        init.config.warp_api_route =
            Some(FetchRoute::new("opkgtun3", &["1.1.1.1".to_owned()]).unwrap());
        std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.fake.rule(
            "POST",
            "/tunnels",
            400,
            json!({"code": "invalid_body", "message": "bad"}),
        );

        let mut events_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut events_rx, "ready").await;

        let (s_err, v_err) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "action": "create",
                    "endpoint": "162.159.192.1:2408",
                    "mode": "kernel",
                    "reuseAccount": false
                }),
            )
            .await;
        assert_eq!((s_err, v_err["code"].as_str()), (400, Some("freevpn.router_refused")));

        let disk_after_fail: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        let kept = disk_after_fail
            .pending_create
            .expect("при неудачном DELETE запись pendingCreate с токеном обязана остаться на диске");
        assert_eq!(kept.account.id, "faildel-1");
        assert_eq!(kept.account.token, "tok-faildel-1");

        // Сеть восстановилась: событие TunnelChanged запускает converge -> reconcile_pending_create -> run_retire_worker.
        allow_delete.store(true, Ordering::SeqCst);
        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-aaaaaa".parse::<TunnelId>().unwrap(),
        });
        let del_req = recv_timeout(&mut del_ok_rx, "повторный DELETE /reg/faildel-1").await;
        assert_eq!(del_req["interface"], "opkgtun3");
        assert_eq!(del_req["dns"], json!(["1.1.1.1"]));
        wait_event_reason(&mut events_rx, "account_retired").await;

        let disk_clean: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk_clean.pending_create.is_none());
        assert!(disk_clean.pending_retire.is_empty());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2. `abandoned` после сбоя PATCH + DELETE на основном хосте и успеха на запасном хосте
    //    ставится в run_retire_worker и снимается с `config.warpApiRoute` (для register и для apply create).
    {
        let mut h = H::new("fv-abandoned-q").await;
        let reg_n = AtomicUsize::new(0);
        let (abn_del_tx, mut abn_del_rx) = mpsc::unbounded_channel::<Value>();
        let _fs = FetchServer::install(&mut h, move |req| {
            let m = req["method"].as_str().unwrap_or("");
            let url = req["url"].as_str().unwrap_or("");
            match (m, url) {
                ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                    let n = reg_n.fetch_add(1, Ordering::Relaxed) + 1;
                    (
                        200,
                        reg_disabled_json(&format!("abn-{n}"), &format!("tok-abn-{n}")),
                    )
                }
                ("PATCH", u) if u.starts_with(API_BASE_PRIMARY) => {
                    (503, "primary patch down".to_owned())
                }
                ("DELETE", u) if u.starts_with(API_BASE_PRIMARY) => {
                    (503, "primary delete down".to_owned())
                }
                ("POST", u) if u == format!("{API_BASE_ALT}/reg") => {
                    let n = reg_n.load(Ordering::Relaxed);
                    (
                        200,
                        reg_ok_json(&format!("alt-ok-{n}"), &format!("tok-alt-{n}")),
                    )
                }
                ("DELETE", u) if u.starts_with(API_BASE_ALT) => {
                    let _ = abn_del_tx.send(req.clone());
                    (204, String::new())
                }
                _ => panic!("неожиданный вызов: {req}"),
            }
        });
        let mut init = ModuleData::default();
        init.config.warp_api_route =
            Some(FetchRoute::new("opkgtun3", &["1.1.1.1".to_owned()]).unwrap());
        std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-abnaaa"}));

        let mut events_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut events_rx, "ready").await;

        // 2a. POST /account/register -> primary PATCH/DELETE 503 -> alt OK -> abn-1 уходит в run_retire_worker.
        let (s_reg, v_reg) = h.post("/api/m/freevpn/account/register", &json!({})).await;
        assert_eq!(s_reg, 200);
        assert_eq!(v_reg["id"], "alt-ok-1");
        let del_abn1 = recv_timeout(&mut abn_del_rx, "DELETE /reg/abn-1 из run_retire_worker").await;
        assert_eq!(del_abn1["url"], format!("{API_BASE_ALT}/reg/abn-1"));
        assert_eq!(del_abn1["interface"], "opkgtun3");
        assert_eq!(del_abn1["dns"], json!(["1.1.1.1"]));
        wait_event_reason(&mut events_rx, "account_retired").await;

        // 2b. POST /apply create (reuseAccount=false) -> primary PATCH/DELETE 503 -> alt OK -> abn-2 в run_retire_worker.
        let (s_cr, v_cr) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "action": "create",
                    "endpoint": "162.159.192.1:2408",
                    "mode": "kernel",
                    "reuseAccount": false
                }),
            )
            .await;
        assert_eq!(s_cr, 200);
        assert_eq!(v_cr["tunnelId"], "t-abnaaa");
        let del_abn2 = recv_timeout(&mut abn_del_rx, "DELETE /reg/abn-2 из run_retire_worker").await;
        assert_eq!(del_abn2["url"], format!("{API_BASE_ALT}/reg/abn-2"));
        assert_eq!(del_abn2["interface"], "opkgtun3");
        assert_eq!(del_abn2["dns"], json!(["1.1.1.1"]));
        wait_event_reason(&mut events_rx, "account_retired").await;

        let disk_done: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk_done.pending_retire.is_empty());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3. `converge` до `/ready` сохраняет устаревшие аккаунты в `pendingRetire` на диске:
    //    при отказе `/ready` (500) и при отказе `DELETE` (503) токен не теряется,
    //    а снимается и стирается только после подтверждённого `DELETE` (204).
    {
        let mut h = H::new("fv-preready-retire").await;
        let stale = sample_acct("pre-ready-stale", "tok-pre-ready", [83u8; 32]);
        let sentinel = sample_acct("pre-ready-sentinel", "tok-pre-sent", [85u8; 32]);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-dead22".into(), "t-sent22".into()],
                tunnel_accounts: vec![
                    TunnelAccount {
                        tunnel_mode: TargetMode::Kernel,
                        tunnel_id: "t-dead22".into(),
                        account: stale,
                    },
                    TunnelAccount {
                        tunnel_mode: TargetMode::Kernel,
                        tunnel_id: "t-sent22".into(),
                        account: sentinel,
                    },
                ],
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.fake.rule(
            "POST",
            "/ready",
            500,
            json!({"code": "internal", "message": "ready failed"}),
        );

        let fs_none = FetchServer::install(&mut h, |req| {
            panic!("до /ready запросов к Cloudflare быть не должно: {req}")
        });
        let m1 = h.spawn();
        assert_eq!(
            tokio::time::timeout(TEST_WAIT_TIMEOUT, m1.task)
                .await
                .expect("таймаут выхода при ready 500")
                .unwrap(),
            exit::CORE_GONE
        );
        assert!(fs_none.calls().is_empty());
        drop(fs_none);

        let disk_after_500: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk_after_500.tunnel_accounts.is_empty());
        assert_eq!(disk_after_500.pending_retire.len(), 2);
        assert_eq!(disk_after_500.pending_retire[0].id, "pre-ready-stale");
        assert_eq!(disk_after_500.pending_retire[0].token, "tok-pre-ready");

        // Второй запуск: /ready = 204, DELETE для pre-ready-stale возвращает 503 на обоих хостах,
        // а следующий за ним в FIFO-очереди sentinel получает 204 и публикует `account_retired`,
        // гарантируя завершение обоих HTTP 503 до `m2.stop()`.
        h.fake.rule("POST", "/ready", 204, Value::Null);
        let (tried_tx, mut tried_rx) = mpsc::unbounded_channel::<String>();
        let fs_503 = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if req["method"] == "DELETE" && url.ends_with("/reg/pre-ready-stale") {
                let _ = tried_tx.send(url.to_owned());
                (503, "cf down".to_owned())
            } else if req["method"] == "DELETE" && url.ends_with("/reg/pre-ready-sentinel") {
                (204, String::new())
            } else {
                panic!("неожиданный вызов: {req}");
            }
        });
        let mut events_rx2 = h.hits("POST", "/events");
        let m2 = h.started().await;
        let u1 = recv_timeout(&mut tried_rx, "попытка DELETE 1 (primary)").await;
        let u2 = recv_timeout(&mut tried_rx, "попытка DELETE 2 (alt)").await;
        assert_eq!(u1, format!("{API_BASE_PRIMARY}/reg/pre-ready-stale"));
        assert_eq!(u2, format!("{API_BASE_ALT}/reg/pre-ready-stale"));
        wait_event_reason(&mut events_rx2, "account_retired").await;
        assert_eq!(m2.stop().await, exit::OK);
        drop(fs_503);

        let disk_after_del_503: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk_after_del_503.pending_retire.len(), 1);
        assert_eq!(disk_after_del_503.pending_retire[0].id, "pre-ready-stale");

        // Третий запуск: DELETE возвращает 204 -> запись убирается с диска.
        let (ok_tx, mut ok_rx) = mpsc::unbounded_channel::<String>();
        let _fs_204 = FetchServer::install(&mut h, move |req| {
            if req["method"] == "DELETE" {
                let _ = ok_tx.send(req["url"].as_str().unwrap_or("").to_owned());
                (204, String::new())
            } else {
                panic!("неожиданный вызов: {req}");
            }
        });
        let mut events_rx = h.hits("POST", "/events");
        let m3 = h.started().await;
        let u_ok = recv_timeout(&mut ok_rx, "успешный DELETE /reg/pre-ready-stale").await;
        assert!(u_ok.ends_with("/reg/pre-ready-stale"));
        wait_event_reason(&mut events_rx, "account_retired").await;
        assert_eq!(m3.stop().await, exit::OK);

        let disk_clean: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk_clean.pending_retire.is_empty());
    }

    // 4. Остановка модуля во время PATCH ротации: рабочий ключ не потерян, pendingKey сохранён,
    //    после перезапуска экспорт использует рабочий ключ, а повторный force=true шлёт тот же pendingKey.
    {
        let mut h = H::new("fv-stop-patch-pk").await;
        let old = sample_acct("rot-stop-1", "tok-rot-stop", [84u8; 32]);
        let old_priv = old.private_key.clone();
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

        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<String>();
        let (release_tx_init, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let fs1 = FetchServer::install(&mut h, move |req| {
            assert_eq!(req["method"], "PATCH");
            let body: Value = serde_json::from_str(req["body"].as_str().unwrap()).unwrap();
            let _ = entered_tx.send(body["key"].as_str().unwrap().to_owned());
            let _ = release_rx.lock().unwrap().recv();
            (204, String::new())
        });
        let release_tx = release_tx_init;

        let m1 = h.started().await;
        let sock = h
            .send_and_hold("/api/m/freevpn/account/register", &json!({"force": true}))
            .await;
        let key1 = recv_timeout(&mut entered_rx, "PATCH key1").await;
        assert_ne!(key1, old_pub);
        drop(sock);
        assert_eq!(m1.stop().await, exit::OK);
        drop(release_tx);
        drop(fs1);

        let disk_mid: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(
            disk_mid.account.as_ref().unwrap().public_key,
            old_pub,
            "после остановки на PATCH основной слот обязан сохранить рабочий ключ"
        );
        assert_eq!(
            disk_mid.pending_key.as_ref().map(|pk| pk.public_key.as_str()),
            Some(key1.as_str()),
            "после остановки на PATCH новый ключ обязан остаться в pendingKey"
        );

        // Перезапуск: экспорт всё ещё отдаёт рабочий старый ключ, а повторный force=true шлёт key1.
        let key1_in = key1.clone();
        let fs2 = FetchServer::install(&mut h, move |req| {
            assert_eq!(req["method"], "PATCH");
            let body: Value = serde_json::from_str(req["body"].as_str().unwrap()).unwrap();
            assert_eq!(
                body["key"], key1_in,
                "повторный перевыпуск после остановки обязан отправить прежний pendingKey"
            );
            (204, String::new())
        });
        let m2 = h.started().await;
        let (s_exp, exp) = h
            .post(
                "/api/m/freevpn/export",
                &json!({"endpoint": "162.159.192.1:2408"}),
            )
            .await;
        assert_eq!(s_exp, 200);
        assert!(
            exp["content"].as_str().unwrap().contains(&old_priv),
            "до подтверждения PATCH рабочий ключ остаётся действующим"
        );

        let (s_rot, rot) = h
            .post("/api/m/freevpn/account/register", &json!({"force": true}))
            .await;
        assert_eq!(s_rot, 200);
        assert_eq!(rot["publicKey"], key1);
        assert_eq!(fs2.calls().len(), 1);
        let disk_done: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk_done.account.unwrap().public_key, key1);
        assert!(disk_done.pending_key.is_none());
        assert_eq!(m2.stop().await, exit::OK);
    }
}

// Сквозные регрессии B4 и B5:
// 1. Повторный импорт того же аккаунта во время уже летящего `DELETE /reg/{id}` отклоняется `409`,
//    не позволяя импортировать уничтожаемую на сервере регистрацию.
// 2. Повторный импорт аккаунта из `pendingRetire` до начала его `DELETE` в `run_retire_worker`
//    полностью отменяет снятие (запрос `DELETE` для повторно импортированного аккаунта не уходит).
// 3. Остановка модуля (`SIGTERM`) во время `PUT /account` при `POST /apply create` с платной
//    лицензией не создаёт бесплатный туннель в ядре (`0` вызовов `POST /tunnels`), сохраняет
//    `pendingCreate` на диске, а после перезапуска снимает неиспользованную регистрацию.
#[tokio::test]
async fn freevpn_b4_b5_retire_reimport_race_and_cancel_no_unlicensed_tunnel() {
    // 1. Повторный импорт во время летящего DELETE -> 409 freevpn.conflict.
    {
        let mut h = H::new("fv-b4-inflight").await;
        let acct = sample_acct("race-1", "tok-race-1", [86u8; 32]);
        let reimport_raw = json!({
            "id": acct.id,
            "token": acct.token,
            "privateKey": acct.private_key,
        })
        .to_string();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));

        let (del_entered_tx, mut del_entered_rx) = mpsc::unbounded_channel::<()>();
        let (release_tx_init, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let _fs = FetchServer::install(&mut h, move |req| {
            assert_eq!(req["method"], "DELETE");
            assert!(req["url"].as_str().unwrap().ends_with("/reg/race-1"));
            // Маршрут запроса на удаление действует и на снятие регистрации.
            assert_eq!((&req["interface"], &req["dns"]), (&json!("wg7"), &json!(["9.9.9.9"])));
            let _ = del_entered_tx.send(());
            let _ = release_rx.lock().unwrap().recv();
            (204, String::new())
        });
        let release_tx = release_tx_init;

        let mut events_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let sock_path = h.sock();
        let del_task = tokio::spawn(async move {
            let body = r#"{"ifname":"wg7","dns":["9.9.9.9"]}"#;
            call(sock_path, "POST", "/api/m/freevpn/account/delete", body).await.0
        });

        recv_timeout(&mut del_entered_rx, "вход DELETE /reg/race-1").await;
        let (s_imp, v_imp) = h
            .post("/api/m/freevpn/account/import", &json!({"raw": reimport_raw}))
            .await;
        assert_eq!(
            (s_imp, v_imp["code"].as_str()),
            (409, Some("freevpn.conflict")),
            "повторный импорт аккаунта во время летящего DELETE обязан вернуть 409: {v_imp}"
        );
        let (_s_st, st_mid) = h.get("/api/m/freevpn/state").await;
        assert!(st_mid["account"].is_null());

        release_tx.send(()).unwrap();
        let del_status = tokio::time::timeout(TEST_WAIT_TIMEOUT, del_task)
            .await
            .expect("таймаут account/delete")
            .unwrap();
        assert_eq!(del_status, 200);
        wait_event_reason(&mut events_rx, "account_retired").await;
        assert_eq!(m.stop().await, exit::OK);
        let disk_done: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk_done.account.is_none());
        assert!(disk_done.pending_retire.is_empty());
    }

    // 2. Повторный импорт ДО запуска DELETE в run_retire_worker отменяет DELETE полностью.
    //    Третий сторожевой элемент `tail-1` в FIFO-очереди гарантирует, что run_retire_worker
    //    детерминированно прошёл мимо `reimp-1` до вызова `m.stop()`.
    {
        let mut h = H::new("fv-b4-reimport-skip").await;
        let blk = sample_acct("blk-1", "tok-blk-1", [87u8; 32]);
        let reimp = sample_acct("reimp-1", "tok-reimp-1", [88u8; 32]);
        let tail = sample_acct("tail-1", "tok-tail-1", [90u8; 32]);
        let reimport_raw = json!({
            "id": reimp.id,
            "token": reimp.token,
            "privateKey": reimp.private_key,
        })
        .to_string();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-blka22".into(), "t-reim22".into(), "t-tail22".into()],
                tunnel_accounts: vec![
                    TunnelAccount {
                        tunnel_mode: TargetMode::Kernel,
                        tunnel_id: "t-blka22".into(),
                        account: blk,
                    },
                    TunnelAccount {
                        tunnel_mode: TargetMode::Kernel,
                        tunnel_id: "t-reim22".into(),
                        account: reimp,
                    },
                    TunnelAccount {
                        tunnel_mode: TargetMode::Kernel,
                        tunnel_id: "t-tail22".into(),
                        account: tail,
                    },
                ],
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));

        let (blk_entered_tx, mut blk_entered_rx) = mpsc::unbounded_channel::<()>();
        let (tail_del_tx, mut tail_del_rx) = mpsc::unbounded_channel::<()>();
        let (release_tx_init, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if req["method"] == "DELETE" && url.ends_with("/reg/blk-1") {
                let _ = blk_entered_tx.send(());
                let _ = release_rx.lock().unwrap().recv();
                (204, String::new())
            } else if req["method"] == "DELETE" && url.ends_with("/reg/tail-1") {
                let _ = tail_del_tx.send(());
                (204, String::new())
            } else {
                panic!("DELETE для повторно импортированного reimp-1 не должен отправляться: {req}");
            }
        });
        let release_tx = release_tx_init;

        let mut events_rx = h.hits("POST", "/events");
        let m = h.started().await;
        recv_timeout(&mut blk_entered_rx, "пауза run_retire_worker на DELETE /reg/blk-1").await;

        let (s_imp, v_imp) = h
            .post("/api/m/freevpn/account/import", &json!({"raw": reimport_raw}))
            .await;
        assert_eq!(s_imp, 200, "повторный импорт ожидающего в очереди аккаунта: {v_imp}");
        assert_eq!(v_imp["id"], "reimp-1");

        release_tx.send(()).unwrap();
        wait_event_reason(&mut events_rx, "account_retired").await;
        recv_timeout(&mut tail_del_rx, "сторожевой DELETE /reg/tail-1 после пропуска reimp-1").await;
        wait_event_reason(&mut events_rx, "account_retired").await;
        assert_eq!(m.stop().await, exit::OK);

        let calls = fs.calls();
        assert_eq!(
            calls.len(),
            2,
            "должны уйти только DELETE /reg/blk-1 и сторожевой /reg/tail-1 без reimp-1: {calls:?}"
        );
        assert!(calls[0]["url"].as_str().unwrap().ends_with("/reg/blk-1"));
        assert!(calls[1]["url"].as_str().unwrap().ends_with("/reg/tail-1"));
        let disk_done: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk_done.account.unwrap().id, "reimp-1");
        assert!(disk_done.pending_retire.is_empty());
    }

    // 3. B5: SIGTERM во время PUT /account в POST /apply create не создаёт бесплатный туннель.
    {
        let mut h = H::new("fv-b5-cancel-create").await;
        let mut paid = sample_acct("paid-b5-http", "tok-pb5-http", [89u8; 32]);
        paid.warp_plus = true;
        paid.account_type = "unlimited".to_owned();
        paid.license = "PAID-B5-HTTP".to_owned();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(paid),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-bfiv22"}));

        let (put_entered_tx, mut put_entered_rx) = mpsc::unbounded_channel::<()>();
        let (release_tx_init, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let fs1 = FetchServer::install(&mut h, move |req| {
            let m = req["method"].as_str().unwrap_or("");
            let url = req["url"].as_str().unwrap_or("");
            match m {
                "POST" if url.ends_with("/reg") => (200, reg_ok_json("b5-tun", "tok-b5-tun")),
                "PUT" if url.ends_with("/reg/b5-tun/account") => {
                    let _ = put_entered_tx.send(());
                    let _ = release_rx.lock().unwrap().recv();
                    (200, "{}".to_owned())
                }
                _ => panic!("неожиданный вызов: {req}"),
            }
        });
        let release_tx = release_tx_init;

        let m1 = h.started().await;
        let sock = h
            .send_and_hold(
                "/api/m/freevpn/apply",
                &json!({
                    "action": "create",
                    "endpoint": "162.159.192.1:2408",
                    "mode": "kernel",
                    "reuseAccount": false
                }),
            )
            .await;
        recv_timeout(&mut put_entered_rx, "PUT /reg/b5-tun/account").await;
        drop(sock);
        assert_eq!(m1.stop().await, exit::OK);
        drop(release_tx);
        drop(fs1);

        let created_posts = h
            .fake
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == "/tunnels")
            .count();
        assert_eq!(
            created_posts, 0,
            "при остановке во время переноса лицензии туннель в ядре не должен создаваться"
        );
        let disk_mid: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        let kept = disk_mid
            .pending_create
            .expect("pendingCreate обязан остаться на диске для снятия при перезапуске");
        assert_eq!(kept.account.id, "b5-tun");
        assert_eq!(kept.account.token, "tok-b5-tun");

        // После перезапуска неиспользованная регистрация b5-tun снимается через run_retire_worker.
        let (del_tx, mut del_rx) = mpsc::unbounded_channel::<String>();
        let _fs2 = FetchServer::install(&mut h, move |req| {
            if req["method"] == "DELETE" {
                let _ = del_tx.send(req["url"].as_str().unwrap_or("").to_owned());
                (204, String::new())
            } else {
                panic!("неожиданный вызов после перезапуска: {req}");
            }
        });
        let mut events_rx2 = h.hits("POST", "/events");
        let m2 = h.started().await;
        let del_url = recv_timeout(&mut del_rx, "DELETE /reg/b5-tun после перезапуска").await;
        assert!(del_url.ends_with("/reg/b5-tun"), "{del_url}");
        wait_event_reason(&mut events_rx2, "account_retired").await;
        assert_eq!(m2.stop().await, exit::OK);

        let disk_clean: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk_clean.pending_create.is_none());
        assert!(disk_clean.pending_retire.is_empty());
    }
}

// Сквозная регрессия C1 / B5: `POST /account/register` с `force: true` и `relayUrl` при
// устаревшем туннеле `reuseAccount = true` в `tunnel_accounts` не отправляет `DELETE`
// для сохранённой платной регистрации WARP+, тогда как сторонний устаревший выделенный
// аккаунт штатно снимается через `run_retire_worker`.
#[tokio::test]
async fn freevpn_c1_b5_paid_register_with_stale_tunnel_skips_old_delete() {
    let mut h = H::new("fv-c1-b5-stale").await;
    let mut old_paid = sample_acct("old-paid", "tok-old-paid", [91u8; 32]);
    old_paid.warp_plus = true;
    old_paid.account_type = "unlimited".to_owned();
    old_paid.license = "LIC-C1-HTTP".to_owned();
    let ded_stale = sample_acct("ded-stale", "tok-ded-stale", [92u8; 32]);

    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            account: Some(old_paid.clone()),
            owned: vec!["t-dead22".into(), "t-ded222".into()],
            tunnel_accounts: vec![
                TunnelAccount {
                    tunnel_mode: TargetMode::Kernel,
                    tunnel_id: "t-dead22".into(),
                    account: old_paid,
                },
                TunnelAccount {
                    tunnel_mode: TargetMode::Kernel,
                    tunnel_id: "t-ded222".into(),
                    account: ded_stale,
                },
            ],
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();

    // На старте оба туннеля ещё живы, поэтому `converge` сохраняет обе записи в `tunnel_accounts`.
    let t_reuse = tunnel_json("t-dead22", "WARP Reuse", "162.159.192.1:2408", Some("freevpn"));
    let t_ded = tunnel_json("t-ded222", "WARP Ded", "162.159.192.2:2408", Some("freevpn"));
    h.fake.rule("GET", "/tunnels", 200, json!([t_reuse, t_ded]));

    let (ded_del_tx, mut ded_del_rx) = mpsc::unbounded_channel::<()>();
    let fs = FetchServer::install(&mut h, move |req| {
        let method = req["method"].as_str().unwrap_or("");
        let url = req["url"].as_str().unwrap_or("");
        match method {
            "POST" if url == "https://relay.example/v0a4005/reg" => {
                (200, reg_ok_json("fresh-c1", "tok-fresh-c1"))
            }
            "DELETE" if url.ends_with("/reg/ded-stale") => {
                let _ = ded_del_tx.send(());
                (204, String::new())
            }
            _ => panic!("DELETE для платной old-paid (или лишний запрос) запрещён: {req}"),
        }
    });

    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;
    // Дожидаемся публикации `ready`, чтобы `run_retire_worker` гарантированно уже стартовала.
    wait_event_reason(&mut events_rx, "ready").await;

    // Оба туннеля удалены в ядре, но `tunnel.deleted` / `converge` ещё не очистили `tunnel_accounts`.
    h.fake.rule("GET", "/tunnels", 200, json!([]));

    let (s_reg, v_reg) = h
        .post(
            "/api/m/freevpn/account/register",
            &json!({"force": true, "relayUrl": "https://relay.example"}),
        )
        .await;
    assert_eq!(s_reg, 200, "перевыпуск через relay обязан завершиться 200: {v_reg}");
    assert_eq!(v_reg["id"], "fresh-c1");

    recv_timeout(&mut ded_del_rx, "сторожевой DELETE /reg/ded-stale из run_retire_worker").await;
    wait_event_reason(&mut events_rx, "account_retired").await;
    assert_eq!(m.stop().await, exit::OK);

    let calls = fs.calls();
    assert_eq!(
        calls.len(),
        2,
        "должны уйти только POST /reg на relay и DELETE /reg/ded-stale без DELETE /reg/old-paid: {calls:?}"
    );
    assert_eq!(calls[0]["method"], "POST");
    assert_eq!(calls[0]["url"], "https://relay.example/v0a4005/reg");
    assert_eq!(calls[1]["method"], "DELETE");
    assert!(calls[1]["url"].as_str().unwrap().ends_with("/reg/ded-stale"));

    let disk_done: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(disk_done.account.unwrap().id, "fresh-c1");
    assert!(disk_done.owned.is_empty());
    assert!(disk_done.tunnel_accounts.is_empty());
    assert!(disk_done.pending_retire.is_empty());
}
