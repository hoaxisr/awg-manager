//! Остановка, сохранение токенов, импорт и удаление.

use super::*;

// Пп. 6, 7, 8, 17 (B78):
// - сбой `/logicals` после `/certificate` сохраняет токены/срок и будит `proton_worker` для взвода дедлайна (п. 7);
// - `SIGTERM` во время `/auth/v4/refresh` даёт запросу 5 с дойти и записать новый токен (п. 6),
//   а зависший запрос ограничен 5 с (`TestStop_IsBounded`);
// - сбой записи на диск при `/auth/v4/refresh` удерживает новые токены в памяти до следующей записи (п. 6);
// - `proton_worker` ждёт занятый `proton_lock` вместо `try_lock`-пропуска (п. 7);
// - без `pendingProton`: обрыв клиента доводится задачей `spawn_op`, а `SIGTERM` до `/certificate` не портит рабочий аккаунт (п. 8).
#[tokio::test]
async fn proton_item6_item7_item8_stop_grace_token_save_failure_wake_and_lock_wait() {
    // 1 (п. 7 + п. 17): сбой `/logicals` после `/certificate` сохраняет аккаунт и будит воркер,
    // взводя дедлайн `certRefreshUnix` без немедленного повтора.
    {
        let now = 1_700_000_000i64;
        let refresh_at = now + 600;
        let expires_at = now + 86_400;
        let mut h = H::with_clock("fv-p-item7-wake", now).await;
        let fail_logicals = Arc::new(AtomicUsize::new(1));
        let fail_in = fail_logicals.clone();
        let sessions = Arc::new(AtomicUsize::new(0));
        let sessions_in = sessions.clone();
        let k1 = b64_key(1);
        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") {
                sessions_in.fetch_add(1, Ordering::SeqCst);
                (200, json!({"Code": 1000, "UID": "u17a", "AccessToken": "a17a", "RefreshToken": "r17a"}).to_string())
            } else if url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u17a", "AccessToken": "a17a", "RefreshToken": "r17a"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": expires_at, "RefreshTime": refresh_at}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                if fail_in.load(Ordering::SeqCst) > 0 {
                    fail_in.fetch_sub(1, Ordering::SeqCst);
                    (502, json!({"Code": 502, "Error": "upstream down"}).to_string())
                } else {
                    (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
                }
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let p0 = h.wait_worker_pass(1).await;
        let (st_c, _) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(st_c, 502);
        // Воркер обязан проснуться после неудавшегося connect, взвести дедлайн и не повторять `/logicals` сразу.
        h.wait_worker_pass(p0 + 1).await;
        assert_eq!(fs.calls().len(), 4, "sessions + credentialless + cert + 1 failed logicals");

        let disk_mid: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        let p_mid = disk_mid.proton.expect("аккаунт обязан сохраниться до /logicals");
        assert_eq!(p_mid.secrets.uid, "u17a");
        assert_eq!(p_mid.cert_expires_unix, expires_at);

        // Наступает срок `refresh_at` -> взведённый дедлайн автоматически догружает серверы!
        tokio::time::pause();
        h.set_clock(refresh_at);
        tokio::time::advance(Duration::from_secs(601)).await;
        tokio::time::resume();

        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let disk_done: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk_done.proton.unwrap().servers.len(), 1);
        assert_eq!(sessions.load(Ordering::SeqCst), 1);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2 (п. 6, `TestStop_KeepsIssuedTokenAndKey`): `SIGTERM` во время `/auth/v4/refresh` НЕ
    // обрывает запрос сразу — ответ успевает дойти и записать новый токен на диск.
    {
        let mut h = H::with_clock("fv-p-stop-refresh", 1_700_000_000).await;
        let acct = sample_free_proton(52, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);

        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<()>();
        let gate = Gate::new();
        let gate_in = gate.clone();
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                (401, json!({"Code": 401, "Error": "expired"}).to_string())
            } else if url.ends_with("/auth/v4/refresh") {
                let _ = entered_tx.send(());
                gate_in.wait();
                (
                    200,
                    json!({"Code": 1000, "AccessToken": "at-grace-5s", "RefreshToken": "rt-grace-5s"})
                        .to_string(),
                )
            } else {
                panic!("после остановки повтор /certificate уходить не должен: {req}");
            }
        });
        let _gate_guard = gate.guard();

        let m = h.started().await;
        let sock = h.send_and_hold("/api/m/freevpn/proton/refresh", &json!({})).await;
        recv_timeout(&mut entered_rx, "вход в /auth/v4/refresh").await;
        drop(sock);

        // Останавливаем модуль ПОСРЕДИ `/auth/v4/refresh`, ждём начала остановки и отдаём ответ Proton.
        let _ = m.stop.send(());
        h.wait_stopping().await;
        gate.release();

        let code = tokio::time::timeout(common::TEST_WAIT_TIMEOUT, m.task)
            .await
            .expect("таймаут остановки после /auth/v4/refresh")
            .unwrap();
        assert_eq!(code, exit::OK);

        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        let p = disk.proton.unwrap();
        assert_eq!(p.secrets.access_token, "at-grace-5s");
        assert_eq!(p.secrets.refresh_token, "rt-grace-5s");
    }

    // 3 (п. 6, `TestStop_IsBounded`): зависший `/auth/v4/refresh` обрывается по истечении 5 с.
    {
        let mut h = H::with_clock("fv-p-stop-bounded", 1_700_000_000).await;
        let acct = sample_free_proton(53, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);

        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<()>();
        let gate = Gate::new();
        let gate_in = gate.clone();
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                (401, json!({"Code": 401, "Error": "expired"}).to_string())
            } else if url.ends_with("/auth/v4/refresh") {
                let _ = entered_tx.send(());
                gate_in.wait();
                (200, json!({"Code": 1000, "AccessToken": "late", "RefreshToken": "late"}).to_string())
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });
        let _gate_guard = gate.guard();

        let m = h.started().await;
        let sock = h.send_and_hold("/api/m/freevpn/proton/refresh", &json!({})).await;
        recv_timeout(&mut entered_rx, "вход в зависший /auth/v4/refresh").await;
        drop(sock);

        let _ = m.stop.send(());
        h.wait_stopping().await;
        // Не раньше: пока тест ждёт сокет, стоячие часы tokio сами перескочили бы на срок 4 с.
        tokio::time::pause();
        // На 2-й секунде 4-секундный grace ещё не истёк — модуль ещё ждёт `/auth/v4/refresh`.
        tokio::time::advance(Duration::from_secs(2)).await;
        tokio::task::yield_now().await;
        assert!(
            !m.task.is_finished(),
            "остановка не должна обрывать /auth/v4/refresh раньше 4 с"
        );
        // Пересекаем 4-секундный порог — запрос должен оборваться и модуль выйти сразу.
        tokio::time::advance(Duration::from_secs(3)).await;
        tokio::time::resume();

        let code = tokio::time::timeout(Duration::from_secs(2), m.task)
            .await
            .expect("остановка при зависшем /auth/v4/refresh должна уложиться в срок 4 с")
            .unwrap();
        assert_eq!(code, exit::OK);
        gate.release();
    }

    // 4 (п. 6, `TestProtonRefresh_TokenSurvivesSaveFailure`): сбой записи на диск после
    // `/auth/v4/refresh` не глотается (500), но новые токены остаются в памяти и попадают на диск
    // со следующей удачной записью (`POST /config`).
    {
        let mut h = H::with_clock("fv-p-tok-mem", 1_700_000_000).await;
        let acct = sample_free_proton(55, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                (401, json!({"Code": 401, "Error": "expired"}).to_string())
            } else if url.ends_with("/auth/v4/refresh") {
                (
                    200,
                    json!({"Code": 1000, "AccessToken": "at-mem-ok", "RefreshToken": "rt-mem-ok"})
                        .to_string(),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let m = h.started().await;
        // Ломаем атомарную запись `freevpn.json.part`: непустой каталог не даст `remove_file`/open.
        let part_dir = h.d.join("data/freevpn.json.part");
        std::fs::create_dir_all(part_dir.join("block")).unwrap();

        let (st_fail, v_fail) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(
            (st_fail, v_fail["code"].as_str()),
            (500, Some("freevpn.storage_error")),
            "ошибка записи на диск не должна проглатываться: {v_fail}"
        );

        // Чиним диск и сохраняем любую другую настройку (`POST /config`).
        std::fs::remove_dir_all(&part_dir).unwrap();
        let (st_cfg, _) = h
            .post("/api/m/freevpn/config", &json!({"scanInterface": "eth3"}))
            .await;
        assert_eq!(st_cfg, 200);

        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        let p = disk.proton.unwrap();
        assert_eq!(
            p.secrets.access_token, "at-mem-ok",
            "новый access_token обязан выжить в памяти и записаться при следующем сохранении"
        );
        assert_eq!(
            p.secrets.refresh_token, "rt-mem-ok",
            "новый refresh_token обязан выжить в памяти и записаться при следующем сохранении"
        );
        assert_eq!(m.stop().await, exit::OK);
    }

    // 5 (п. 7): занятый `proton_lock` не приводит к пропуску прохода `proton_worker` (`try_lock` убран):
    // задача дожидается освобождения замка и выполняет перевод `oldKeys`.
    {
        let mut h = H::with_clock("fv-p-lock-wait", 1_700_000_000).await;
        let acct = sample_free_proton(56, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);

        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<()>();
        let gate = Gate::new();
        let gate_in = gate.clone();
        let cert_n = Arc::new(AtomicUsize::new(0));
        let cert_n_in = cert_n.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                let n = cert_n_in.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let _ = entered_tx.send(());
                    gate_in.wait();
                    // Первый ручной refresh отдаёт просроченный RefreshTime (в прошлом после сдвига часов).
                    (
                        200,
                        json!({"Code": 1000, "ExpirationTime": 1_700_600_000i64, "RefreshTime": 1_700_500_000i64})
                            .to_string(),
                    )
                } else {
                    (
                        200,
                        json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64})
                            .to_string(),
                    )
                }
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });
        let _gate_guard = gate.guard();

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let p0 = h.wait_worker_pass(1).await;

        // Занимаем `proton_lock` ручным refresh.
        let sock = h.send_and_hold("/api/m/freevpn/proton/refresh", &json!({})).await;
        recv_timeout(&mut entered_rx, "удержание proton_lock в refresh").await;

        // Пока замок занят, сдвигаем часы за `cert_refresh_unix` и даём событие WAN.
        // Воркер входит в проход и ЖДЁТ замок (не пропускает проход через `try_lock`).
        h.set_clock(1_700_550_000);
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        let pass_while_locked = h.wait_worker_busy().await;
        assert_eq!(
            pass_while_locked, p0,
            "при занятом proton_lock воркер обязан ждать замок, а не пропускать проход"
        );

        // Освобождаем замок: воркер дожидается `proton_lock` и выполняет автопродление.
        gate.release();
        drop(sock);

        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        assert_eq!(cert_n.load(Ordering::SeqCst), 2);
        let (_, st) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st["proton"]["certExpiresUnix"], 1_701_200_000i64);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 6 (п. 8 + п. 17 + паникоустойчивый `GateGuard`):
    // - обрыв HTTP-клиента во время `/certificate` всё равно доводит запись до `proton` (`spawn_op`);
    // - `SIGTERM` во время `/certificate` оставляет прежний рабочий аккаунт нетронутым без `pendingProton`.
    {
        let mut h = H::with_clock("fv-p-item8-disc", 1_700_000_000).await;
        let (cert_tx, mut cert_rx) = mpsc::unbounded_channel::<()>();
        let gate = Gate::new();
        let gate_in = gate.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u-disc", "AccessToken": "a-disc", "RefreshToken": "r-disc"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                let _ = cert_tx.send(());
                gate_in.wait();
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_777_000i64, "RefreshTime": 1_700_700_000i64}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });
        let _gate_guard = gate.guard();

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let sock = h.send_and_hold("/api/m/freevpn/proton/connect", &json!({})).await;
        recv_timeout(&mut cert_rx, "вход в /vpn/v1/certificate").await;
        drop(sock);

        gate.release();
        wait_event_reason(&mut ev_rx, "proton_connected").await;
        let disk_done: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk_done.proton.as_ref().unwrap().secrets.uid, "u-disc");
        assert_eq!(disk_done.proton.as_ref().unwrap().cert_expires_unix, 1_700_777_000i64);
        assert_eq!(m.stop().await, exit::OK);
    }

    {
        let mut h = H::with_clock("fv-p-item8-stop", 1_700_000_000).await;
        let working = sample_free_proton(54, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let working_pub = working.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(working),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let (cert_tx, mut cert_rx) = mpsc::unbounded_channel::<()>();
        let gate = Gate::new();
        let gate_in = gate.clone();
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u-aborted", "AccessToken": "a-aborted", "RefreshToken": "r-aborted"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                let _ = cert_tx.send(());
                gate_in.wait();
                (200, json!({"Code": 1000}).to_string())
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });
        let _gate_guard = gate.guard();

        let m = h.started().await;
        let sock = h.send_and_hold("/api/m/freevpn/proton/connect", &json!({})).await;
        recv_timeout(&mut cert_rx, "пауза на /certificate перед SIGTERM").await;
        drop(sock);
        assert_eq!(m.stop().await, exit::OK);
        gate.release();

        let raw_json = std::fs::read_to_string(h.data()).unwrap();
        assert!(!raw_json.contains("pendingProton"), "pendingProton не должно существовать");
        let disk_after_stop: ModuleData = serde_json::from_str(&raw_json).unwrap();
        assert_eq!(
            disk_after_stop.proton.as_ref().unwrap().public_key,
            working_pub,
            "рабочий аккаунт не должен быть затёрт до успеха /certificate"
        );
    }
}

// B73, B77 и изоляция WARP ↔ Proton: импорт `.conf` без сессии (`proton_no_session` на refresh),
// удаление только при свободном ключе, запрет cross-provider swap и конфликта ключа с WARP.
#[tokio::test]
async fn proton_b55_b59_import_custom_no_session_delete_and_warp_isolation() {
    let h = H::with_clock("fv-p-iso", 1_700_000_000).await;
    let warp_acct = sample_acct("warp-iso", "tok-iso", [61; 32]);
    let warp_priv = warp_acct.private_key.clone();
    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            account: Some(warp_acct),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    let m = h.started().await;

    // Конфликт ключа с WARP при импорте Proton -> 409 freevpn.key_in_use.
    let peer_k = b64_key(71);
    let clash_conf = format!(
        "[Interface]\nPrivateKey = {warp_priv}\n[Peer]\n# NL-FREE#1\nPublicKey = {peer_k}\nEndpoint = 203.0.113.10:51820\n"
    );
    let (st_cl, v_cl) = h
        .post("/api/m/freevpn/proton/import", &json!({"confs": [clash_conf]}))
        .await;
    assert_eq!((st_cl, v_cl["code"].as_str()), (409, Some("freevpn.key_in_use")));

    // Нормальный импорт своего `.conf` -> source="custom", hasSession=false.
    let (custom_priv, custom_pub) = keypair_from_secret_bytes([62u8; 32]);
    let ok_conf = format!(
        "[Interface]\nPrivateKey = {custom_priv}\n[Peer]\n# CH-FREE#7\nPublicKey = {peer_k}\nEndpoint = 203.0.113.70:51820\n"
    );
    let (st_im, v_im) = h
        .post("/api/m/freevpn/proton/import", &json!({"confs": [ok_conf]}))
        .await;
    assert_eq!(st_im, 200, "import failed: {v_im}");
    assert_eq!(v_im["source"], "custom");
    assert_eq!(v_im["hasSession"], false);
    assert_eq!(v_im["publicKey"], custom_pub);

    // Refresh на импортированном аккаунте без сессии -> 409 freevpn.proton_no_session.
    let (st_ref, v_ref) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
    assert_eq!(
        (st_ref, v_ref["code"].as_str()),
        (409, Some("freevpn.proton_no_session"))
    );

    // Cross-provider: Proton-туннель нельзя сменить с provider="warp".
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-prtn62"}));
    let (st_cr, _) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "provider": "proton",
                "action": "create",
                "mode": "kernel",
                "endpoint": "203.0.113.70:51820"
            }),
        )
        .await;
    assert_eq!(st_cr, 200);
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([proton_tunnel_json(
            "t-prtn62",
            "ProtonVPN",
            &custom_pub,
            &peer_k,
            "203.0.113.70:51820",
            true,
            1000
        )]),
    );
    let (st_cross, v_cross) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "provider": "warp",
                "action": "swap",
                "mode": "kernel",
                "targetId": "t-prtn62",
                "endpoint": "162.159.192.1:2408"
            }),
        )
        .await;
    assert_eq!((st_cross, v_cross["code"].as_str()), (403, Some("freevpn.not_owned")));

    // Удаление туннеля освобождает ключ и очищает `proton_tunnels`, после чего `proton/delete` проходит.
    let mut ev_rx = h.hits("POST", "/events");
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-prtn62".parse::<TunnelId>().unwrap(),
    });
    wait_event_reason(&mut ev_rx, "tunnel_deleted").await;

    let (st_del, v_del) = h.post("/api/m/freevpn/proton/delete", &json!({})).await;
    assert_eq!(st_del, 200, "delete failed: {v_del}");
    assert_eq!(v_del["deleted"], true);

    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert!(disk.proton.is_none());
    assert_eq!(m.stop().await, exit::OK);
}
