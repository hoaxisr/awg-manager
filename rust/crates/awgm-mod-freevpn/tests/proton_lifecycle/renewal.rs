//! Продление: истёкший ключ, сроки, статусы ответов.

use super::*;

// П. 15 (B76), п. 3 (нет таймерного повтора через advance, `needKey` проверяется после прохода),
// п. 4 (причины повтора — только выбранный маршрут / WAN и туннели ProtonVPN).
#[tokio::test]
async fn proton_item15_expired_key_retry_filters_no_timer_retry_and_need_key_stops_auto() {
    // Часть 1: истёкший ключ, отсутствие таймерного повтора (`tokio::time::advance`), игнор
    // посторонних интерфейсов/туннелей в режиме WAN, повтор по WAN `PPPoE0`.
    {
        let mut h = H::with_clock("fv-p-item15a", 1_700_600_100).await;
        let expired_acct = sample_free_proton(31, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        let pub_key = expired_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-expeaa".to_owned()],
                proton: Some(expired_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([
                proton_tunnel_json(
                    "t-expeaa",
                    "ProtonExp",
                    &pub_key,
                    &b64_key(1),
                    "203.0.113.10:51820",
                    true,
                    1000
                ),
                other_running_tunnel_json("t-other7"),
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
                (
                    200,
                    sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 20, 0, 1, "203.0.113.10", &k1, 1)]),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let pass_after_fail = h.wait_worker_pass(1).await;
        assert_eq!(fs.calls().len(), 1, "ровно одна попытка автопродления при старте");

        // Истёкший ключ блокирует create и swap без обращений к POST/PUT /tunnels.
        let (st_c, v_c) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "create",
                    "mode": "kernel",
                    "endpoint": "203.0.113.10:51820"
                }),
            )
            .await;
        assert_eq!((st_c, v_c["code"].as_str()), (409, Some("freevpn.proton_key_expired")));
        let pass_after_c = h.wait_worker_pass(pass_after_fail + 1).await;
        let (st_s, v_s) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-expeaa",
                    "endpoint": "203.0.113.20:51820"
                }),
            )
            .await;
        assert_eq!((st_s, v_s["code"].as_str()), (409, Some("freevpn.proton_key_expired")));
        assert!(
            h.fake
                .requests()
                .iter()
                .all(|r| !(r.path.starts_with("/tunnels") && (r.method == "POST" || r.method == "PUT"))),
            "с истёкшим ключом ядро не должно получать POST/PUT /tunnels"
        );
        let pass_after_apply = h.wait_worker_pass(pass_after_c + 1).await;
        assert_eq!(fs.calls().len(), 1);

        // П. 3: сдвиг виртуальных часов вперёд (включая 200 мс, 1 с, 300 с) НЕ запускает таймерный повтор!
        tokio::time::pause();
        for step in [
            Duration::from_millis(250),
            Duration::from_secs(5),
            Duration::from_secs(300),
        ] {
            tokio::time::advance(step).await;
        }
        tokio::time::resume();
        let pass_after_adv = h.wait_worker_idle().await;
        assert_eq!(
            pass_after_adv, pass_after_apply,
            "таймерный повтор после отказа запрещён"
        );
        assert_eq!(fs.calls().len(), 1);

        // П. 4: посторонние интерфейсы и чужой туннель НЕ являются причиной повтора.
        online.store(1, Ordering::SeqCst);
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "Bridge0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "Wireguard7".to_owned(),
            hook: HookName::IfLayerChanged,
        });
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "WifiMaster0/AccessPoint0".to_owned(),
            hook: HookName::IfCreated,
        });
        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-other7".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_changed").await;
        // Принудительно прокручиваем проход воркера без новой причины: если фильтр сломан
        // и успел увеличить `reason_seq`, лишний запрос к API гарантированно уйдёт здесь.
        let _ = h.nudge_proton_worker().await;
        assert_eq!(
            fs.calls().len(),
            1,
            "посторонние интерфейсы/туннели не должны будить автопродление"
        );

        // Реальный WAN (`PPPoE0`): автопродление повторяется ровно один раз и проходит.
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let (_, st2) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st2["proton"]["expired"], false);
        assert_eq!(st2["proton"]["certExpiresUnix"], 1_701_200_000i64);
        assert!(st2.get("protonError").is_none());
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 2 (п. 4): при выбранном `config.warpApiRoute` WAN и чужие туннели не будят повтор —
    // будит только интерфейс выбранного маршрута.
    {
        let mut h = H::with_clock("fv-p-item4-route", 1_700_600_100).await;
        let mut data = ModuleData {
            proton: Some(sample_free_proton(
                34,
                1_700_600_000,
                1_700_513_600,
                1_700_000_000,
            )),
            ..ModuleData::default()
        };
        data.config.warp_api_route = Some(FetchRoute {
            ifname: "opkgtun0".to_owned(),
            dns: vec!["1.1.1.1".to_owned()],
        });
        std::fs::write(h.data(), serde_json::to_vec_pretty(&data).unwrap()).unwrap();
        let (_, warp_pub) = keypair_from_secret_bytes([35u8; 32]);
        let mut warp_tun = proton_tunnel_json(
            "t-warpaa",
            "WARP",
            &warp_pub,
            WARP_PEER_PUBLIC_KEY,
            "162.159.192.1:2408",
            true,
            1000,
        );
        warp_tun["link"] = json!({"ndms": "OpkgTun0", "kernel": "opkgtun0"});
        mock_pppoe0_wan(&h);
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([warp_tun, other_running_tunnel_json("t-other7")]),
        );

        let online = Arc::new(AtomicUsize::new(0));
        let online_in = online.clone();
        let k1 = b64_key(1);
        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if online_in.load(Ordering::SeqCst) == 0 {
                return (503, json!({"Code": 503, "Error": "route down"}).to_string());
            }
            if url.ends_with("/vpn/v1/certificate") {
                (
                    200,
                    json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64})
                        .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                (
                    200,
                    sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 20, 0, 1, "203.0.113.10", &k1, 1)]),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let _ = h.wait_worker_pass(1).await;
        assert_eq!(fs.calls().len(), 1);

        // При заданном `warpApiRoute = opkgtun0` события WAN `PPPoE0` и чужого `OpkgTun7` игнорируются.
        online.store(1, Ordering::SeqCst);
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "OpkgTun7".to_owned(),
            hook: HookName::IfIpChanged,
        });
        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-other7".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_changed").await;
        let _ = h.nudge_proton_worker().await;
        assert_eq!(fs.calls().len(), 1);

        // Подъём NDMS-интерфейса выбранного маршрута (`OpkgTun0` -> `opkgtun0`) запускает повтор.
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "OpkgTun0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 3 (п. 3): мёртвая сессия фиксирует `needKey`; последующее событие WAN дожидается
    // полного завершения прохода `proton_worker` и подтверждает 0 лишних запросов.
    {
        let mut h = H::with_clock("fv-p-item15b", 1_700_600_100).await;
        let dead_acct = sample_free_proton(32, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(dead_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                (401, json!({"Code": 401, "Error": "expired session"}).to_string())
            } else if url.ends_with("/auth/v4/refresh") {
                (400, json!({"Code": 10013, "Error": "invalid refresh token"}).to_string())
            } else if url.ends_with("/auth/v4/sessions") {
                (503, json!({"Code": 503, "Error": "guest service down"}).to_string())
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_need_key").await;
        let pass_after_stop = h.wait_worker_pass(1).await;
        let calls_after_stop = fs.calls().len();
        assert_eq!(calls_after_stop, 3, "cert(401) -> refresh(400) -> sessions(503)");

        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(!disk.proton.unwrap().need_key.is_empty());

        // Даём `IfaceChanged` и `CoreEvent::Connected` и ЖДЁМ полного окончания прохода `proton_worker`.
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        h.fake.emit(CoreEvent::Connected {
            core_version: awgm_proto::VERSION.to_owned(),
            instance_id: "fake".to_owned(),
        });
        h.wait_worker_pass(pass_after_stop + 1).await;
        assert_eq!(
            fs.calls().len(),
            calls_after_stop,
            "при установленном needKey повторных запросов к API быть не должно"
        );
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 4: код 2500 (`PROTON_CODE_KEY_CONFLICT`) при `POST /proton/refresh` автоматически
    // регистрирует новый ключ и переводит собственный туннель без удаления.
    {
        let mut h = H::with_clock("fv-p-item15c", 1_700_000_000).await;
        let acct = sample_free_proton(33, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-confaa".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-confaa",
                "ProtonConf",
                &old_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));

        let k1 = b64_key(1);
        let cert_hit = Arc::new(AtomicUsize::new(0));
        let cert_hit_in = cert_hit.clone();
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                if cert_hit_in.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        400,
                        json!({"Code": PROTON_CODE_KEY_CONFLICT, "Error": "key conflict"})
                            .to_string(),
                    )
                } else {
                    (
                        200,
                        json!({"Code": 1000, "ExpirationTime": 1_700_900_000i64, "RefreshTime": 1_700_810_000i64})
                            .to_string(),
                    )
                }
            } else if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u-c2500", "AccessToken": "a-c2500", "RefreshToken": "r-c2500"}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let m = h.started().await;
        let (st_r, v_r) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(st_r, 200, "refresh after code 2500 failed: {v_r}");
        assert_ne!(v_r["publicKey"].as_str().unwrap(), old_pub);
        assert!(v_r.get("oldKeys").is_none());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// П. 15 (B76): одноразовый дедлайн `certRefreshUnix` срабатывает ровно один раз, а устаревший на
// 48 ч список серверов НЕ вызывает TTL-обновление до наступления дедлайна.
#[tokio::test]
async fn proton_item15_one_shot_deadline_fires_once_and_no_24h_server_ttl() {
    let now = 1_700_000_000i64;
    let refresh_at = now + 600;
    let expires_at = now + 86_400;
    let mut h = H::with_clock("fv-p-deadline", now).await;
    let acct = sample_free_proton(71, expires_at, refresh_at, now - 48 * 3600);
    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            proton: Some(acct),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();

    let cert_calls = Arc::new(AtomicUsize::new(0));
    let cert_calls_in = cert_calls.clone();
    let k1 = b64_key(1);
    let fs = FetchServer::install(&mut h, move |req| {
        let url = req["url"].as_str().unwrap_or("");
        if url.ends_with("/vpn/v1/certificate") {
            cert_calls_in.fetch_add(1, Ordering::SeqCst);
            let body: Value = serde_json::from_str(req["body"].as_str().unwrap()).unwrap();
            assert_eq!(body["Mode"], "persistent");
            assert_eq!(body["Duration"], PROTON_CERT_DURATION);
            assert_eq!(body["Renew"], true);
            (
                200,
                json!({
                    "Code": 1000,
                    "ExpirationTime": expires_at + 7 * 86_400,
                    "RefreshTime": expires_at + 6 * 86_400
                })
                .to_string(),
            )
        } else if url.contains("/vpn/v1/logicals") {
            (
                200,
                sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 12, 0, 1, "203.0.113.10", &k1, 1)]),
            )
        } else {
            panic!("неожиданный запрос: {req}");
        }
    });

    let mut ev_rx = h.hits("POST", "/events");
    let m = h.started().await;
    wait_event_reason(&mut ev_rx, "ready").await;
    let p1 = h.wait_worker_pass(1).await;

    // Даже при `IfaceChanged` и `Connected` до `certRefreshUnix` 48-часовой список серверов не запускает обновление.
    h.fake.emit(CoreEvent::IfaceChanged {
        id: "PPPoE0".to_owned(),
        hook: HookName::IfIpChanged,
    });
    h.fake.emit(CoreEvent::Connected {
        core_version: awgm_proto::VERSION.to_owned(),
        instance_id: "fake".to_owned(),
    });
    h.wait_worker_pass(p1 + 1).await;
    let (_, st_before) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st_before["proton"]["expired"], false);
    assert!(
        fs.calls().is_empty(),
        "до certRefreshUnix и без TTL-кэша сетевых запросов быть не должно: {:?}",
        fs.calls()
    );

    // Сдвигаем управляемые часы и виртуальный таймер к дедлайну (без sleep).
    tokio::time::pause();
    h.set_clock(refresh_at);
    tokio::time::advance(Duration::from_secs(601)).await;
    tokio::time::resume();

    wait_event_reason(&mut ev_rx, "proton_refreshed").await;
    assert_eq!(cert_calls.load(Ordering::SeqCst), 1);

    let (_, st_after) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st_after["proton"]["certExpiresUnix"], expires_at + 7 * 86_400);
    assert_eq!(st_after["proton"]["certRefreshUnix"], expires_at + 6 * 86_400);
    assert_eq!(m.stop().await, exit::OK);
}

// B76 + п. 3: защита от бесконечных продлений, когда сервер вернул `RefreshTime <= now` или при
// спешащих часах роутера (`PROTON_CLOCK_HINT`), проверяемая ПОСЛЕ повторного прохода `proton_worker`
// и сдвига виртуального времени `tokio::time::advance`.
#[tokio::test]
async fn proton_b58_no_repeat_loop_when_refresh_time_not_in_future_and_clock_ahead() {
    // Граничные случаи `apply_cert_times` и `is_expired`.
    {
        let mut a = sample_free_proton(72, 0, 0, 1000);
        apply_cert_times(&mut a, 0, 0, 10_000);
        assert_eq!(a.cert_expires_unix, 10_000 + 7 * 86_400);
        assert_eq!(a.cert_refresh_unix, a.cert_expires_unix - 86_400);
        assert!(!a.is_expired(a.cert_expires_unix - 1));
        assert!(a.is_expired(a.cert_expires_unix));

        apply_cert_times(&mut a, 500_000, 600_000, 10_000);
        assert_eq!(a.cert_expires_unix, 500_000);
        assert_eq!(a.cert_refresh_unix, 500_000 - 86_400);

        apply_cert_times(&mut a, 500_000, 500_000, 10_000);
        assert_eq!(a.cert_refresh_unix, 500_000);

        a.source = ProtonSource::Custom;
        assert!(!a.is_expired(999_999));
    }

    // Часть A: сервер возвращает `RefreshTime <= now`, `ExpirationTime > now` — ровно 1 продление
    // даже после повторного пробуждения воркера (без новой причины) и сдвига виртуальных часов.
    {
        let now = 1_700_600_000i64;
        let mut h = H::with_clock("fv-p-noloop-a", now).await;
        let acct = sample_free_proton(73, now + 10_000, now - 100, now);
        let pub_key = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-noloop".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-noloop",
                "NoLoopA",
                &pub_key,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );

        let cert_calls = Arc::new(AtomicUsize::new(0));
        let cert_calls_in = cert_calls.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                cert_calls_in.fetch_add(1, Ordering::SeqCst);
                (
                    200,
                    json!({
                        "Code": 1000,
                        "ExpirationTime": now + 3_600,
                        "RefreshTime": now - 10
                    })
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
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let p1 = h.wait_worker_pass(1).await;

        // 1) Сдвигаем виртуальное время (ловит цикл на 0-дедлайне/таймере).
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::time::resume();
        let p_after_adv = h.wait_worker_idle().await;
        assert_eq!(p_after_adv, p1);

        // 2) Будим воркер без новой причины (`delete` -> 409 будит `proton_rt.wake()`):
        // если пост-состояние `why_after` сломано, второй проход пошлёт 2-й `/certificate`.
        let (st_del, _) = h.post("/api/m/freevpn/proton/delete", &json!({})).await;
        assert_eq!(st_del, 409);
        h.wait_worker_pass(p1 + 1).await;

        let (_, st) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st["proton"]["expired"], false);
        assert_eq!(st["proton"]["certExpiresUnix"], now + 3_600);
        assert_eq!(st["proton"]["certRefreshUnix"], now - 10);
        assert!(st.get("protonError").is_none());
        assert_eq!(
            cert_calls.load(Ordering::SeqCst),
            1,
            "при RefreshTime <= now повторного продления без новой причины быть не должно"
        );
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть B: часы роутера спешат (`ExpirationTime <= now` после продления) — ровно 1 продление
    // + подсказка о времени роутера, которая пропадает после исправления часов.
    {
        let now = 1_705_000_000i64;
        let mut h = H::with_clock("fv-p-noloop-b", now).await;
        let acct = sample_free_proton(74, now - 1000, now - 2000, now);
        let pub_key = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-noloop".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-noloop",
                "NoLoopB",
                &pub_key,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );

        let cert_calls = Arc::new(AtomicUsize::new(0));
        let cert_calls_in = cert_calls.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                cert_calls_in.fetch_add(1, Ordering::SeqCst);
                (
                    200,
                    json!({
                        "Code": 1000,
                        "ExpirationTime": now - 500,
                        "RefreshTime": now - 1500
                    })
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
        wait_event_reason(&mut ev_rx, "proton_clock_skew").await;
        let p1 = h.wait_worker_pass(1).await;

        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::time::resume();
        assert_eq!(h.wait_worker_idle().await, p1);

        let (st_del, _) = h.post("/api/m/freevpn/proton/delete", &json!({})).await;
        assert_eq!(st_del, 409);
        h.wait_worker_pass(p1 + 1).await;

        let (_, st) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st["proton"]["expired"], true);
        assert!(
            st["protonError"]
                .as_str()
                .unwrap_or("")
                .contains("проверьте время роутера")
        );
        assert_eq!(st["protonErrorCode"], PROTON_ERR_CLOCK_SKEW);
        assert_eq!(
            cert_calls.load(Ordering::SeqCst),
            1,
            "при спешащих часах роутера повторного продления быть не должно"
        );

        // Время роутера исправлено -> подсказка и код пропадают в `/state`.
        h.set_clock(now - 2_000);
        let (_, st_fixed) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st_fixed["proton"]["expired"], false);
        assert!(st_fixed.get("protonError").is_none());
        assert!(st_fixed.get("protonErrorCode").is_none());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B71, B74, B76: классификация статусов `/auth/v4/refresh` (403/429/500 не убивают сессию и не
// заменяют ключ), строгий успех `HTTP 200 && Code == 1000` и видимость `needKey` в `protonError`
// сразу после перезапуска модуля.
#[tokio::test]
async fn proton_b56_refresh_status_classification_and_strict_code_1000() {
    for refresh_status in [403u16, 429u16, 500u16] {
        let mut h = H::with_clock(&format!("fv-p-cls-{refresh_status}"), 1_700_000_000).await;
        let acct = sample_free_proton(75, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let orig_pub = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                (401, json!({"Code": 401, "Error": "expired token"}).to_string())
            } else if url.ends_with("/auth/v4/refresh") {
                (
                    refresh_status,
                    json!({"Code": refresh_status, "Error": "temporary"}).to_string(),
                )
            } else {
                panic!("статус {refresh_status} не должен заводить новую сессию: {req}");
            }
        });

        let m = h.started().await;
        let (st_r, _) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        let want_http = if refresh_status == 429 { 429 } else { 502 };
        assert_eq!(st_r, want_http);
        assert_eq!(fs.calls().len(), 2);

        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk.proton.unwrap().public_key, orig_pub);
        assert_eq!(m.stop().await, exit::OK);
    }

    // Код 1001 при HTTP 200 отклоняется, а сохранённый `needKey` виден в `GET /state.protonError`.
    let mut h = H::with_clock("fv-p-code1000", 1_700_000_000).await;
    let mut acct = sample_free_proton(76, 1_700_600_000, 1_700_500_000, 1_700_000_000);
    acct.need_key = "требуется смена ключа".to_owned();
    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            proton: Some(acct),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    let _fs = FetchServer::install(&mut h, |req| {
        let url = req["url"].as_str().unwrap_or("");
        if url.ends_with("/vpn/v1/certificate") {
            (200, json!({"Code": 1001, "Error": "multi"}).to_string())
        } else {
            panic!("неожиданный запрос: {req}");
        }
    });

    let m = h.started().await;
    let (_, st_init) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st_init["protonError"], "требуется смена ключа");
    assert_eq!(st_init["protonErrorCode"], PROTON_ERR_NEED_KEY);

    let (st_ref, _) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
    assert_eq!(st_ref, 502);
    assert_eq!(m.stop().await, exit::OK);
}
