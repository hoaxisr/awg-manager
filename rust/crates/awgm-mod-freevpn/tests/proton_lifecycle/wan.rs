//! Маршрут запросов, отказы списка и диска.

use super::*;

/// F1 (P0): переход `custom -> Free`, когда `/vpn/v1/logicals` отвечает 502:
/// ни `connect`, ни проснувшийся `proton_worker` НЕ переводят туннель на custom-сервер
/// с бесплатным ключом (0 `PUT`, `oldKeys` остаётся); после восстановления `/logicals`
/// туннель переводится на сервер Free с новым ключом Free и `oldKeys` очищается.
#[tokio::test]
async fn proton_f1_custom_to_free_logicals_fail_keeps_old_keys_until_free_list_loaded() {
    let mut h = H::with_clock("fv-p-f1-cust-free", 1_700_000_000).await;
    let (cust_priv, cust_pub) = keypair_from_secret_bytes([91u8; 32]);
    let cust_peer = b64_key(91);
    let free_peer = b64_key(92);
    let cust_ep = "198.51.100.77:51820";
    let free_ep = "203.0.113.88:51820";

    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            owned: vec!["t-f2cust".to_owned()],
            proton: Some(ProtonAccount {
                source: ProtonSource::Custom,
                public_key: cust_pub.clone(),
                cert_expires_unix: 0,
                cert_refresh_unix: 0,
                servers: vec![ProtonServer {
                    name: "CUSTOM-PAID#1".to_owned(),
                    country: "CH".to_owned(),
                    city: "Zurich".to_owned(),
                    load: 5,
                    endpoint: cust_ep.to_owned(),
                    public_key: cust_peer.clone(),
                }],
                servers_at_unix: 1_700_000_000,
                old_keys: Vec::new(),
                need_key: String::new(),
                secrets: ProtonSecrets {
                    private_key: cust_priv,
                    uid: String::new(),
                    access_token: String::new(),
                    refresh_token: String::new(),
                },
            }),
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
        json!([proton_tunnel_json(
            "t-f2cust",
            "CustomProton",
            &cust_pub,
            &cust_peer,
            cust_ep,
            true,
            1000
        )]),
    );
    h.fake.rule("PUT", "/tunnels/", 204, json!(null));

    let logicals_ok = Arc::new(AtomicUsize::new(0));
    let logicals_ok_in = logicals_ok.clone();
    let free_peer_in = free_peer.clone();
    let _fs = FetchServer::install(&mut h, move |req| {
        let url = req["url"].as_str().unwrap_or("");
        if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
            (200, json!({"Code": 1000, "UID": "u-f1", "AccessToken": "at-f1", "RefreshToken": "rt-f1"}).to_string())
        } else if url.ends_with("/vpn/v1/certificate") {
            (200, json!({"Code": 1000, "ExpirationTime": 1_700_600_000i64, "RefreshTime": 1_700_500_000i64}).to_string())
        } else if url.contains("/vpn/v1/logicals") {
            if logicals_ok_in.load(Ordering::SeqCst) == 0 {
                (502, json!({"Code": 502, "Error": "logicals unavailable"}).to_string())
            } else {
                (
                    200,
                    sample_logicals_json(&[(
                        "NL-FREE#88",
                        "NL",
                        "Amsterdam",
                        15,
                        0,
                        1,
                        "203.0.113.88",
                        &free_peer_in,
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
    let p0 = h.wait_worker_pass(1).await;

    let (st, _) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
    assert_eq!(st, 502);
    let _ = h.wait_worker_pass(p0 + 1).await;
    let _ = h.nudge_proton_worker().await;

    // Ни одного `PUT /tunnels/*` быть не должно: Free-ключ не попал на custom-сервер.
    assert!(
        h.fake
            .requests()
            .iter()
            .all(|r| !(r.method == "PUT" && r.path.starts_with("/tunnels/"))),
        "Free-ключ нельзя применять к custom-серверу до загрузки /logicals"
    );
    let (_, st_mid) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st_mid["proton"]["source"], "free");
    assert_eq!(st_mid["proton"]["servers"], json!([]));
    assert_eq!(st_mid["proton"]["oldKeys"], json!([cust_pub]));

    // Восстанавливаем `/logicals` и подаём WAN: воркер загружает список Free и переводит
    // туннель именно на сервер Free (`203.0.113.88:51820`), а не на custom-сервер.
    logicals_ok.store(1, Ordering::SeqCst);
    h.fake.emit(CoreEvent::IfaceChanged {
        id: "PPPoE0".to_owned(),
        hook: HookName::IfIpChanged,
    });
    wait_event_reason(&mut ev_rx, "proton_refreshed").await;

    let puts: Vec<Value> = h
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "PUT" && r.path == "/tunnels/t-f2cust")
        .map(|r| r.body)
        .collect();
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0]["peer"]["endpoint"], free_ep);
    assert_eq!(puts[0]["peer"]["publicKey"], free_peer);
    let (_, st_done) = h.get("/api/m/freevpn/state").await;
    assert!(st_done["proton"].get("oldKeys").is_none());
    assert_eq!(m.stop().await, exit::OK);
}

/// F3, F4, F5: явный WAN `config.warpApiRoute = "eth3"` просыпается от NDMS `GigabitEthernet0/Vlan2`,
/// LAN-VLAN `GigabitEthernet0/Vlan1` без IP не будит продление, а в спокойном состоянии
/// `IfaceChanged` не опрашивает `GET /tunnels`.
#[tokio::test]
async fn proton_f3_f4_f5_explicit_wan_route_vlan_filter_and_idle_short_circuit() {
    let ndms_json = json!([
        {
            "id": "GigabitEthernet0/Vlan1",
            "type": "Vlan",
            "description": "Home LAN",
            "kernel": "eth2",
            "state": "up",
            "conf": "running",
            "linkUp": true,
            "address": ""
        },
        {
            "id": "GigabitEthernet0/Vlan2",
            "type": "Vlan",
            "description": "ISP WAN VLAN",
            "kernel": "eth3",
            "state": "up",
            "conf": "running",
            "linkUp": true,
            "address": "198.51.100.2"
        }
    ]);

    // 1 (F3): явный WAN `warpApiRoute = eth3` просыпается от NDMS `GigabitEthernet0/Vlan2`.
    {
        let mut h = H::with_clock("fv-p-f3-wan-route", 1_700_600_100).await;
        let mut data = ModuleData {
            proton: Some(sample_free_proton(
                93,
                1_700_600_000,
                1_700_513_600,
                1_700_000_000,
            )),
            ..ModuleData::default()
        };
        data.config.warp_api_route = Some(FetchRoute {
            ifname: "eth3".to_owned(),
            dns: vec!["1.1.1.1".to_owned()],
        });
        std::fs::write(h.data(), serde_json::to_vec_pretty(&data).unwrap()).unwrap();
        h.fake.rule("GET", "/ndms/interfaces", 200, ndms_json.clone());
        h.fake.rule(
            "GET",
            "/ndms/rci/show/ip/route",
            200,
            json!([{"destination": "0.0.0.0/0", "interface": "GigabitEthernet0/Vlan2"}]),
        );
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([other_running_tunnel_json("t-other7")]),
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
                (200, json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64}).to_string())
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

        // LAN-VLAN `GigabitEthernet0/Vlan1` (kernel `eth2`) не совпадает с `eth3`.
        online.store(1, Ordering::SeqCst);
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "GigabitEthernet0/Vlan1".to_owned(),
            hook: HookName::IfIpChanged,
        });
        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-other7".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_changed").await;
        let _ = h.nudge_proton_worker().await;
        assert_eq!(fs.calls().len(), 1, "LAN VLAN не должен будить маршрут eth3");

        // NDMS WAN VLAN `GigabitEthernet0/Vlan2` -> kernel `eth3` будит и продлевает сертификат.
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "GigabitEthernet0/Vlan2".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2 (F4 + F5): без `warpApiRoute` LAN-VLAN `Vlan1` без IP игнорируется, WAN-VLAN `Vlan2` будит;
    // после успешного продления (в спокойном состоянии) `IfaceChanged` не вызывает `GET /tunnels`.
    {
        let mut h = H::with_clock("fv-p-f4-vlan-idle", 1_700_600_100).await;
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(sample_free_proton(
                    94,
                    1_700_600_000,
                    1_700_513_600,
                    1_700_000_000,
                )),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/ndms/interfaces", 200, ndms_json);
        h.fake.rule("GET", "/ndms/rci/show/ip/route", 200, json!([]));
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([other_running_tunnel_json("t-other7")]),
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
                (200, json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64}).to_string())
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

        online.store(1, Ordering::SeqCst);
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "GigabitEthernet0/Vlan1".to_owned(),
            hook: HookName::IfIpChanged,
        });
        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-other7".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_changed").await;
        let _ = h.nudge_proton_worker().await;
        assert_eq!(fs.calls().len(), 1, "LAN VLAN без IP не должен считаться WAN");

        h.fake.emit(CoreEvent::IfaceChanged {
            id: "GigabitEthernet0/Vlan2".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let _ = h.wait_worker_idle().await;

        // В спокойном состоянии `IfaceChanged` отсекается ДО `GET /tunnels` (F5 п. 3).
        let tunnels_before = h
            .fake
            .requests()
            .iter()
            .filter(|r| r.method == "GET" && r.path == "/tunnels")
            .count();
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "GigabitEthernet0/Vlan2".to_owned(),
            hook: HookName::IfIpChanged,
        });
        // Синхронизируемся по `TunnelDeleted` (очередь event_worker строго FIFO, `TunnelDeleted`
        // не вызывает `GET /tunnels`).
        h.fake.emit(CoreEvent::TunnelDeleted {
            id: "t-other7".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_deleted").await;
        let tunnels_after = h
            .fake
            .requests()
            .iter()
            .filter(|r| r.method == "GET" && r.path == "/tunnels")
            .count();
        assert_eq!(
            tunnels_after, tunnels_before,
            "в спокойном состоянии IfaceChanged не должен опрашивать GET /tunnels"
        );
        assert_eq!(m.stop().await, exit::OK);
    }
}

/// F6, F7, F8:
/// - `TestProtonMaintain_FailedRegistrationWithBrokenDisk` (`no_auto` в памяти при сломанном диске);
/// - `TestProtonRefresh_ClearsNeedKey`;
/// - `TestProtonSwitch_ReportsSaveFailure` (`protonMoveError` + `tried_move_reason` при сбое очистки `oldKeys`);
/// - `check_proton_key_moveable` отклоняет ключ из `data.scan_account`.
#[tokio::test]
async fn proton_f6_f7_f8_broken_disk_no_auto_swap_save_failure_and_scan_key_conflict() {
    // 1 (F6, `TestProtonMaintain_FailedRegistrationWithBrokenDisk` + `TestProtonRefresh_ClearsNeedKey`).
    {
        let mut h = H::with_clock("fv-p-f6-disk", 1_700_600_100).await;
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(sample_free_proton(
                    95,
                    1_700_600_000,
                    1_700_513_600,
                    1_700_000_000,
                )),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let recover = Arc::new(AtomicUsize::new(0));
        let recover_in = recover.clone();
        let k1 = b64_key(1);
        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if recover_in.load(Ordering::SeqCst) == 0 {
                if url.ends_with("/vpn/v1/certificate") {
                    (401, json!({"Code": 401, "Error": "expired"}).to_string())
                } else if url.ends_with("/auth/v4/refresh") {
                    (400, json!({"Code": 10013, "Error": "dead session"}).to_string())
                } else if url.ends_with("/auth/v4/sessions") {
                    (503, json!({"Code": 503, "Error": "guest down"}).to_string())
                } else {
                    panic!("неожиданный запрос: {req}");
                }
            } else if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        // Ломаем диск до старта, чтобы `needKey` не смог сохраниться в `freevpn.json`.
        let part_dir = h.d.join("data/freevpn.json.part");
        std::fs::create_dir_all(part_dir.join("block")).unwrap();

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_need_key").await;
        let p1 = h.wait_worker_pass(1).await;
        let calls_after = fs.calls().len();
        assert_eq!(calls_after, 3);

        // Даже при пустом `need_key` на диске in-memory `no_auto` блокирует автоповторы.
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk.proton.unwrap().need_key.is_empty());
        h.fake.emit(CoreEvent::Connected {
            core_version: awgm_proto::VERSION.to_owned(),
            instance_id: "fake".to_owned(),
        });
        h.wait_worker_pass(p1 + 1).await;
        assert_eq!(
            fs.calls().len(),
            calls_after,
            "in-memory no_auto должен останавливать автозамену при сломанном диске"
        );

        // Чиним диск и восстанавливаем сессию: ручной `POST /proton/refresh` снимает `no_auto`/`needKey`.
        std::fs::remove_dir_all(&part_dir).unwrap();
        recover.store(1, Ordering::SeqCst);
        let (st, v) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(st, 200);
        assert!(v.get("needKey").is_none());
        let (_, st_after) = h.get("/api/m/freevpn/state").await;
        assert!(st_after.get("protonError").is_none());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2 (F7, `TestProtonSwitch_ReportsSaveFailure`): сбой записи на диск при очистке `oldKeys`
    // выставляет `protonMoveError` + `tried_move_reason` (без цикла в `proton_worker`),
    // а `POST /apply` (`action="swap"`) возвращает 500 `Storage`.
    {
        let mut h = H::with_clock("fv-p-f7-swap-save", 1_700_000_000).await;
        let mut acct = sample_free_proton(96, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let (_, old_pub) = keypair_from_secret_bytes([97u8; 32]);
        acct.old_keys = vec![old_pub.clone()];
        let new_pub = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-f6swpa".to_owned()],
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
                "t-f6swpa",
                "SwapSave",
                &new_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));
        let part_dir = h.d.join("data/freevpn.json.part");
        std::fs::create_dir_all(part_dir.join("block")).unwrap();

        let mut ev = h.hits("POST", "/events");
        let m = h.started().await;
        // Воркер доходит до `old_keys.clear()`, получает Storage error и фиксирует `protonMoveError`
        // и `tried_move_reason` (F7), а не молчит и не зацикливается.
        wait_event_reason(&mut ev, "proton_move_failed").await;
        let _ = h.wait_worker_pass(1).await;
        let (_, st_err) = h.get("/api/m/freevpn/state").await;
        assert!(
            !st_err["protonMoveError"].as_str().unwrap_or("").is_empty(),
            "при сбое записи old_keys.clear() обязан выставляться protonMoveError"
        );
        assert_eq!(st_err["protonMoveErrorCode"], "freevpn.storage_error");
        // `POST /apply` (`action="swap"`) также возвращает 500 Storage при сломанном диске.
        let (st_sw, _) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-f6swpa",
                    "endpoint": "203.0.113.20:51820"
                }),
            )
            .await;
        assert_eq!(st_sw, 500);
        let _ = h.nudge_proton_worker().await;
        std::fs::remove_dir_all(&part_dir).unwrap();
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3 (F8): `check_proton_key_moveable` запрещает повторно использовать ключ `data.scan_account`.
    {
        let mut data = ModuleData::default();
        let scan_acct = sample_warp_account(98);
        let scan_pub = scan_acct.public_key.clone();
        data.scan_account = Some(scan_acct);
        let err = awgm_mod_freevpn::proton::check_proton_key_moveable(&[], &data, &[], &scan_pub)
            .unwrap_err();
        assert_eq!(err.code(), "freevpn.key_in_use");
    }
}
