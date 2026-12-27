//! Находки ревью и аудита.

use super::*;

/// Регрессии по замечаниям владельца `8032794573` и аудиту `rev1492d`:
/// 1) изоляция `get-warp` (ручные `proton_create`/`proton_swap` -> `409 scanner_busy`, фоновый
///    перевод `oldKeys` ждёт конца `get-warp` без 409; WARP `find_created_tunnel` не крадёт
///    конкурирующий туннель ProtonVPN);
/// 2) ручная правка ключа/сервера туннеля пользователем без `protonTunnels`: перевод ключа не
///    переписывает чужую настройку, `POST /proton/delete` проходит;
/// 3) частичное автопродление (сертификат обновлён, `/logicals` упал): по следующей причине
///    догружается только `/logicals`, обновляется список серверов и снимается `protonError`;
/// 4) `needKey` на диске удерживает запрет автопродления после перезапуска модуля;
/// 5) при отказе ядра `IfaceChanged` пропускается без угадывания имени WAN;
/// 6) ожидающий на `proton_lock` ручной запрос немедленно получает 409 при входе в `core_write`.
#[tokio::test]
async fn proton_review_8032794573_mandatory_and_audit_regressions() {
    // 1. Изоляция `get-warp`: `proton_create`/`proton_swap` получают `409 scanner_busy`, а фоновый
    //    `move_proton_tunnels` дожидается завершения `get-warp` и затем переводит туннель.
    {
        let mut h = H::with_clock("fv-p-gw-iso", 1_700_000_000).await;
        let clean_acct = sample_free_proton(121, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let p_pub = clean_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(sample_warp_account(120)),
                owned: vec!["t-p3gwma".to_owned()],
                proton: Some(clean_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let tun_cur = proton_tunnel_json(
            "t-p3gwma",
            "ProtonWaitGw",
            &p_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        h.fake.rule("GET", "/tunnels", 200, json!([tun_cur]));
        h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
        h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-p3gwwa"}));
        mock_pppoe0_wan(&h);

        let started = endless_scan(&h);

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let _ = h.wait_worker_pass(1).await;

        get_warp_running(&h, started).await;

        // Пока идёт `get-warp`, ручные `proton_create` и `proton_swap` получают `409 scanner_busy`.
        let (s_pc, v_pc) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "create",
                    "mode": "kernel",
                    "endpoint": "203.0.113.10:51820",
                    "name": "BlockedByGw"
                }),
            )
            .await;
        assert_eq!((s_pc, v_pc["code"].as_str()), (409, Some("freevpn.scanner_busy")), "{v_pc}");

        let (s_ps, v_ps) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-p3gwma",
                    "endpoint": "203.0.113.20:51820"
                }),
            )
            .await;
        assert_eq!((s_ps, v_ps["code"].as_str()), (409, Some("freevpn.scanner_busy")), "{v_ps}");

        // Останавливаем `get-warp` штатным `/get-warp/stop` (не уходим во 2-й запуск masking).
        let (s_stop, _) = h.post("/api/m/freevpn/get-warp/stop", &json!({})).await;
        assert_eq!(s_stop, 200);
        wait_event_reason(&mut ev_rx, "get_warp_finished").await;
        assert_eq!(m.stop().await, exit::OK);
    }

    // 1b (Аудит2 P1 #1): автозамена мёртвой сессии во время активной «Получить WARP»
    // сохраняет новый ключ, отпускает `proton_lock` (ручной `POST /apply` сразу получает
    // `409 scanner_busy`, не вися на замке), а шаг 3 (`maintain_move_old_keys`) ждёт конца
    // `get-warp` без замка и переводит туннель после её завершения.
    {
        let mut h = H::with_clock("fv-p-gw-bgwait", 1_700_000_000).await;
        let mut acct = sample_free_proton(123, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        let old_pub = acct.public_key.clone();
        acct.cert_expires_unix = 1_700_600_000;
        acct.cert_refresh_unix = 1_700_500_000;
        let started = get_warp_beside(&h, acct, 124, &old_pub, "t-p3bgwa", "ProtonBgWait");

        let _fs = FetchServer::install(&mut h, dead_session("bgw"));

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let _ = h.wait_worker_pass(1).await;

        get_warp_running(&h, started).await;

        // Пока идёт `get-warp`, сдвигаем часы и будим воркер: шаг 2 регистрирует новый ключ,
        // публикует `proton_connected` и ОТПУСКАЕТ `proton_lock` до ожидания `get-warp`.
        h.set_clock(1_700_550_000);
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_connected").await;
        assert_eq!(
            req_count(&h, "PUT", "/tunnels"),
            0,
            "перевод туннеля не должен начинаться, пока идёт get-warp"
        );
        // `proton_lock` отпущен: ручной `POST /apply` Proton не висит, а сразу получает 409!
        let (s_fast, v_fast) = tokio::time::timeout(
            common::TEST_WAIT_TIMEOUT,
            h.post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-p3bgwa",
                    "endpoint": "203.0.113.10:51820"
                }),
            ),
        )
        .await
        .expect("proton_lock не должен удерживаться во время ожидания get-warp");
        assert_eq!(
            (s_fast, v_fast["code"].as_str()),
            (409, Some("freevpn.scanner_busy")),
            "{v_fast}"
        );
        let (_, st_mid) = h.get("/api/m/freevpn/state").await;
        assert!(st_mid.get("protonMoveError").is_none(), "{st_mid}");
        assert_eq!(st_mid["proton"]["oldKeys"], json!([old_pub]));

        // Останавливаем `get-warp`: шаг 3 просыпается и переводит `t-p3bgwa` без 409.
        let (s_stop, _) = h.post("/api/m/freevpn/get-warp/stop", &json!({})).await;
        assert_eq!(s_stop, 200);
        wait_event_reason(&mut ev_rx, "proton_tunnels_moved").await;
        let (_, st_done) = h.get("/api/m/freevpn/state").await;
        assert!(st_done["proton"].get("oldKeys").is_none(), "{st_done}");
        assert!(st_done.get("protonMoveError").is_none(), "{st_done}");
        assert_eq!(req_count(&h, "PUT", "/tunnels"), 1);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 1d (Аудит2 P1 #1): `refresh_proton(by_user = false)` загружает пустой список `/logicals`
    // при `oldKeys` во время активной «Получить WARP» — НЕ вызывает `PUT` до конца `get-warp`
    // и не держит `proton_lock`, а после конца `get-warp` шаг 3 переводит туннель.
    {
        let mut h = H::with_clock("fv-p-gw-refwait", 1_700_000_000).await;
        let mut acct = sample_free_proton(137, 1_700_600_000, 1_700_500_000, 0);
        let (_, old_pub) = keypair_from_secret_bytes([138u8; 32]);
        acct.servers.clear();
        acct.old_keys = vec![old_pub.clone()];
        let started = get_warp_beside(&h, acct, 139, &old_pub, "t-p3rfwa", "ProtonRefWait");

        let online = Arc::new(AtomicUsize::new(0));
        let online_in = online.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if online_in.load(Ordering::SeqCst) == 0 {
                return (503, json!({"Code": 503, "Error": "offline"}).to_string());
            }
            if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let _ = h.wait_worker_pass(1).await;

        get_warp_running(&h, started).await;

        // Пока идёт `get-warp`, приходит WAN: `refresh_proton` загружает `/logicals` и публикует
        // `proton_refreshed`, НО не трогает ядро (`PUT == 0`) и отпускает `proton_lock`.
        online.store(1, Ordering::SeqCst);
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        assert_eq!(req_count(&h, "PUT", "/tunnels"), 0);
        let (s_fast, v_fast) = tokio::time::timeout(
            common::TEST_WAIT_TIMEOUT,
            h.post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-p3rfwa",
                    "endpoint": "203.0.113.10:51820"
                }),
            ),
        )
        .await
        .expect("proton_lock должен быть свободен при ожидании get-warp");
        assert_eq!((s_fast, v_fast["code"].as_str()), (409, Some("freevpn.scanner_busy")));

        let (s_stop, _) = h.post("/api/m/freevpn/get-warp/stop", &json!({})).await;
        assert_eq!(s_stop, 200);
        wait_event_reason(&mut ev_rx, "proton_tunnels_moved").await;
        assert_eq!(req_count(&h, "PUT", "/tunnels"), 1);
        let (_, st_done) = h.get("/api/m/freevpn/state").await;
        assert!(st_done["proton"].get("oldKeys").is_none(), "{st_done}");
        assert_eq!(m.stop().await, exit::OK);
    }

    // 1c (Аудит #1 P0): WARP `find_created_tunnel` и стартовый `converge` (`reconcile_pending_create`)
    // никогда не захватывают конкурирующий туннель ProtonVPN с `createdBy: "freevpn"`.
    {
        let h = H::with_clock("fv-p-no-hijack", 1_700_000_000).await;
        let p_acct = sample_free_proton(125, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let p_pub = p_acct.public_key.clone();
        let mut warp_pending = sample_warp_account(126);
        warp_pending.id = "warp-pending-temp".to_owned();
        warp_pending.token = "tok-pending-temp".to_owned();
        warp_pending.token_origin = TokenOrigin::Official;
        let data = ModuleData {
            proton: Some(p_acct),
            pending_create: Some(awgm_mod_freevpn::data::PendingCreate {
                account: warp_pending.clone(),
                temp_created: true,
            }),
            ..ModuleData::default()
        };
        let proton_tun = proton_tunnel_json(
            "t-p3hija",
            "ProtonConcurrent",
            &p_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        let snap = SnapshotDir::from_core(
            serde_json::from_value(json!([proton_tun.clone()])).unwrap(),
            &data,
        );
        assert!(snap.tunnels()[0].is_proton);
        assert!(
            snap.find_created_tunnel(&BTreeSet::new(), &warp_pending.peer_public_key)
                .is_none(),
            "WARP find_created_tunnel не имеет права захватывать туннель ProtonVPN"
        );
        std::fs::write(h.data(), serde_json::to_vec_pretty(&data).unwrap()).unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([proton_tun]));
        let m = h.started().await;
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk.pending_create.is_none(), "pendingCreate должен быть сведён при старте");
        assert!(
            disk.tunnel_accounts.is_empty(),
            "туннель ProtonVPN не должен попадать в WARP tunnelAccounts: {:?}",
            disk.tunnel_accounts
        );
        assert!(
            disk.pending_retire.iter().any(|a| a.id == "warp-pending-temp"),
            "несозданный временный WARP-аккаунт должен уйти в pendingRetire: {:?}",
            disk.pending_retire
        );
        let t = proton_target_of(&h, "t-p3hija").await;
        assert_eq!((&t["isProton"], &t["isWarp"]), (&json!(true), &json!(false)));
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2 (Обязательно #2): человек вручную сменил ключ и сервер в туннеле ProtonVPN — без
    // `protonTunnels` туннель больше не считается ProtonVPN, смена ключа его не переписывает,
    // а `POST /proton/delete` проходит с 200.
    {
        let mut h = H::with_clock("fv-p-manual-edit", 1_700_000_000).await;
        let acct = sample_free_proton(127, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p3mana".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let (_, user_custom_pub) = keypair_from_secret_bytes([128u8; 32]);
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-p3mana",
                "UserRepurposed",
                &user_custom_pub,
                &b64_key(129),
                "198.51.100.88:51820",
                true,
                0
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u-man", "AccessToken": "a-man", "RefreshToken": "r-man"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_600_000i64}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let m = h.started().await;
        let t = proton_target_of(&h, "t-p3mana").await;
        assert_eq!(t["isProton"], false, "туннель с чужим ключом не должен быть isProton: {t}");

        let (s_rot, v_rot) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(s_rot, 200, "{v_rot}");
        assert_eq!(
            req_count(&h, "PUT", "/tunnels"),
            0,
            "смена ключа не должна переписывать туннель, перенастроенный пользователем"
        );

        let (s_del, v_del) = h.post("/api/m/freevpn/proton/delete", &json!({})).await;
        assert_eq!(s_del, 200, "удаление аккаунта Proton должно проходить: {v_del}");
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3 (Обязательно #4): частичное автопродление — сертификат обновился, но `/vpn/v1/logicals`
    // упал с 503 при непустом старом списке серверов. По следующей причине воркер догружает ТОЛЬКО
    // `/logicals` (без повторного `/certificate`), обновляет серверы и снимает `protonError`.
    {
        let mut h = H::with_clock("fv-p-part-log", 1_700_600_100).await;
        let acct = sample_free_proton(130, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        assert!(!acct.servers.is_empty());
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

        let cert_calls = Arc::new(AtomicUsize::new(0));
        let log_calls = Arc::new(AtomicUsize::new(0));
        let cert_in = cert_calls.clone();
        let log_in = log_calls.clone();
        let k9 = b64_key(9);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                cert_in.fetch_add(1, Ordering::SeqCst);
                (
                    200,
                    json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64})
                        .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                let n = log_in.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (503, json!({"Code": 503, "Error": "logicals down"}).to_string())
                } else {
                    (
                        200,
                        sample_logicals_json(&[(
                            "CH-FREE#9",
                            "CH",
                            "Zurich",
                            5,
                            0,
                            1,
                            "203.0.113.99",
                            &k9,
                            1,
                        )]),
                    )
                }
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let _ = h.wait_worker_pass(1).await;
        assert_eq!(cert_calls.load(Ordering::SeqCst), 1);
        assert_eq!(log_calls.load(Ordering::SeqCst), 1);
        let (_, st_mid) = h.get("/api/m/freevpn/state").await;
        assert!(
            st_mid["protonError"]
                .as_str()
                .unwrap_or("")
                .contains("Ключ продлён, список серверов обновить не удалось"),
            "{st_mid}"
        );
        assert_eq!(
            st_mid["protonErrorCode"],
            PROTON_ERR_SERVERS_REFRESH_FAILED,
            "{st_mid}"
        );
        assert_eq!(st_mid["proton"]["certExpiresUnix"], 1_701_200_000i64);

        // По следующей причине WAN воркер догружает только `/logicals` и снимает `protonError`.
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let _ = h.wait_worker_idle().await;
        assert_eq!(
            cert_calls.load(Ordering::SeqCst),
            1,
            "сертификат уже обновлён — повторный /certificate не нужен"
        );
        assert_eq!(log_calls.load(Ordering::SeqCst), 2);
        let (_, st_ok) = h.get("/api/m/freevpn/state").await;
        assert!(st_ok.get("protonError").is_none(), "ошибка обязана сняться: {st_ok}");
        assert!(
            st_ok.get("protonErrorCode").is_none(),
            "код ошибки обязан сняться: {st_ok}"
        );
        assert_eq!(st_ok["proton"]["servers"][0]["endpoint"], "203.0.113.99:51820");
        assert_eq!(m.stop().await, exit::OK);
    }

    // 4 (Тесты #1): `needKey` на диске удерживает запрет автопродления после перезапуска модуля
    // (когда in-memory `no_auto` сброшен).
    {
        let mut h = H::with_clock("fv-p-needkey-rst", 1_700_600_100).await;
        let mut acct = sample_free_proton(131, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        acct.need_key = "ключ больше не действует — нажмите «Сменить ключ»".to_owned();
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
        let fs = FetchServer::install(&mut h, move |req| {
            panic!("при needKey на диске после перезапуска запросов быть не должно: {req}");
        });

        let m = h.started().await;
        let p1 = h.wait_worker_pass(1).await;
        let (_, st) = h.get("/api/m/freevpn/state").await;
        assert_eq!(
            st["protonError"],
            "ключ больше не действует — нажмите «Сменить ключ»"
        );
        assert_eq!(st["protonErrorCode"], PROTON_ERR_NEED_KEY);
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        h.fake.emit(CoreEvent::Connected {
            core_version: awgm_proto::VERSION.to_owned(),
            instance_id: "fake".to_owned(),
        });
        let _ = h.wait_worker_pass(p1 + 1).await;
        let _ = h.nudge_proton_worker().await;
        assert_eq!(fs.calls().len(), 0);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 5 (Мелочи #1): если ядро не ответило на `GET /tunnels` при `IfaceChanged`, событие
    // пропускается без угадывания имени WAN по префиксу.
    {
        let mut h = H::with_clock("fv-p-no-wan-guess", 1_700_600_100).await;
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(sample_free_proton(
                    132,
                    1_700_600_000,
                    1_700_513_600,
                    1_700_000_000,
                )),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let online = Arc::new(AtomicUsize::new(0));
        let online_in = online.clone();
        let fs = FetchServer::install(&mut h, move |_req| {
            if online_in.load(Ordering::SeqCst) == 0 {
                (503, json!({"Code": 503, "Error": "offline"}).to_string())
            } else {
                panic!("при недоступном ядре IfaceChanged PPPoE0 не должен будить повтор");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let _ = h.wait_worker_pass(1).await;
        assert_eq!(fs.calls().len(), 1);

        // Ядро отказывает в `/tunnels` — `IfaceChanged PPPoE0` должен быть пропущен.
        online.store(1, Ordering::SeqCst);
        h.fake.rule("GET", "/tunnels", 500, json!({"code": "internal", "message": "down"}));
        let mut tun_hits = h.hits("GET", "/tunnels");
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        recv_timeout(&mut tun_hits, "первый IfaceChanged при 500 /tunnels").await;
        recv_timeout(&mut tun_hits, "второй IfaceChanged (первый уже обработан)").await;
        let _ = h.nudge_proton_worker().await;
        assert_eq!(fs.calls().len(), 1);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 6 (Аудит #11): ручной запрос, УЖЕ ждущий `proton_lock` в `spawn_proton_op`, немедленно
    // получает `409 freevpn.conflict`, как только активная операция входит в `begin_core_write()`.
    {
        let mut h = H::with_clock("fv-p-sel-409", 1_700_000_000).await;
        let old_acct = sample_free_proton(133, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = old_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p3sela".to_owned()],
                proton: Some(old_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let tun_old = proton_tunnel_json(
            "t-p3sela",
            "SelectWait",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        h.fake.rule("GET", "/tunnels", 200, json!([tun_old.clone()]));
        h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
        apply_proton_puts(&h, json!([tun_old]));
        let mut core = SilentCore::install(&mut h);
        core.hold("PUT /tunnels/t-p3sela");

        let (cert_tx, mut cert_rx) = mpsc::unbounded_channel::<()>();
        let gate = Gate::new();
        let gate_in = gate.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u-sel", "AccessToken": "a-sel", "RefreshToken": "r-sel"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                let _ = cert_tx.send(());
                gate_in.wait();
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_600_000i64}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });
        let _gate_guard = gate.guard();

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let _first = h.send_and_hold("/api/m/freevpn/proton/connect", &json!({})).await;
        recv_timeout(&mut cert_rx, "connect занял proton_lock в /certificate").await;

        // Второй запрос встаёт в очередь `spawn_proton_op` (`tokio::select!`) ДО `begin_core_write()`.
        let sock2 = h.sock();
        let queued_task = tokio::spawn(async move {
            call(sock2, "POST", "/api/m/freevpn/proton/delete", "{}").await
        });
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        assert!(!queued_task.is_finished(), "второй запрос должен ждать proton_lock до core_write");

        // Отпускаем `/certificate` -> `connect` доходит до удержанного `PUT /tunnels/t-p3sela`:
        // `begin_core_write()` немедленно будит `select!` и возвращает второму запросу `409`.
        gate.release();
        recv_timeout(&mut core.held, "удержание PUT /tunnels/t-p3sela").await;
        let (s2, v2) = tokio::time::timeout(common::TEST_WAIT_TIMEOUT, queued_task)
            .await
            .expect("ожидающий запрос должен сразу получить 409 при входе в core_write")
            .unwrap();
        assert_eq!((s2, v2["code"].as_str()), (409, Some("freevpn.conflict")), "{v2}");

        core.hold("-");
        core.release.notify_waiters();
        wait_event_reason(&mut ev_rx, "proton_connected").await;
        assert_eq!(m.stop().await, exit::OK);
    }

    // 7 (Аудит2 P1 #2): при висящей ошибке `protonError` (без `oldKeys`) удаление постороннего
    // туннеля и удаление собственного WARP-туннеля НЕ будят автопродление ProtonVPN, тогда как
    // удаление наблюдаемого туннеля ProtonVPN — будит.
    {
        let mut h = H::with_clock("fv-p-del-filter", 1_700_600_100).await;
        let p_acct = sample_free_proton(140, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        let p_pub = p_acct.public_key.clone();
        let warp_acct = sample_warp_account(141);
        let warp_pub = warp_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(warp_acct),
                owned: vec!["t-p3wrpa".to_owned(), "t-p3prta".to_owned()],
                proton: Some(p_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let warp_tun = proton_tunnel_json(
            "t-p3wrpa",
            "OwnedWarp",
            &warp_pub,
            WARP_PEER_PUBLIC_KEY,
            "162.159.192.1:2408",
            true,
            0,
        );
        let proton_tun = proton_tunnel_json(
            "t-p3prta",
            "OwnedProton",
            &p_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([
                warp_tun,
                proton_tun,
                other_running_tunnel_json("t-p3frna"),
            ]),
        );

        let online = Arc::new(AtomicUsize::new(0));
        let online_in = online.clone();
        let k1 = b64_key(1);
        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if online_in.load(Ordering::SeqCst) == 0 {
                return (503, json!({"Code": 503, "Error": "offline"}).to_string());
            }
            if url.ends_with("/vpn/v1/certificate") {
                (
                    200,
                    json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64})
                        .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let _ = h.wait_worker_pass(1).await;
        assert_eq!(fs.calls().len(), 1);

        // Включаем API, но удаляем сначала чужой туннель, затем свой WARP — 0 лишних повторов!
        online.store(1, Ordering::SeqCst);
        h.fake.emit(CoreEvent::TunnelDeleted {
            id: "t-p3frna".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_deleted").await;
        h.fake.emit(CoreEvent::TunnelDeleted {
            id: "t-p3wrpa".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_deleted").await;
        let _ = h.nudge_proton_worker().await;
        assert_eq!(
            fs.calls().len(),
            1,
            "удаление чужого и WARP-туннеля не должно будить автопродление ProtonVPN"
        );

        // Удаление наблюдаемого туннеля ProtonVPN — будит и продлевает сертификат.
        h.fake.emit(CoreEvent::TunnelDeleted {
            id: "t-p3prta".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        assert!(fs.calls().len() >= 3);
        assert_eq!(m.stop().await, exit::OK);
    }
}
