//! Сверка с 2.x: подключение, смена ключа, импорт.

use super::*;

/// F11 (паритет 2.x):
/// - `TestProtonConnect_SaveFailureKeepsOldKey`;
/// - `TestProtonConnect_FailedMoveFinishedBySwitch`;
/// - `TestProtonImport_MovesTunnelToNewKey`;
/// - `TestProtonMove_WokenByFreedTunnel`;
/// - `TestProtonMaintain_LockedTunnelDoesNotStopAuto` + `TestProtonMaintain_DeadSessionReplacesKeyAndTunnel`;
/// - `TestProtonMaintain_RouteUpDuringAttempt` + `TestProtonMove_ReasonDuringAttempt`.
#[tokio::test]
async fn proton_f11_2x_parity_connect_save_fail_switch_finish_import_move_freed_and_dead_auto() {
    // 1 (`TestProtonConnect_SaveFailureKeepsOldKey`): сбой диска при `POST /proton/connect`
    // возвращает 500 и сохраняет прежний ключ на диске.
    {
        let mut h = H::with_clock("fv-p-f11-savefail", 1_700_000_000).await;
        let orig = sample_free_proton(101, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let orig_pub = orig.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(orig),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u-sf", "AccessToken": "at-sf", "RefreshToken": "rt-sf"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_610_000i64}).to_string())
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });
        let m = h.started().await;
        let part_dir = h.d.join("data/freevpn.json.part");
        std::fs::create_dir_all(part_dir.join("block")).unwrap();

        let (st, _) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(st, 500);
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk.proton.unwrap().public_key, orig_pub);
        std::fs::remove_dir_all(&part_dir).unwrap();
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2 (`TestProtonConnect_FailedMoveFinishedBySwitch`): после неудавшегося `PUT` в `connect`
    // ручной `POST /apply` (`action="swap"`) обновляет туннель и очищает `oldKeys`.
    {
        let mut h = H::with_clock("fv-p-f11-switch-fin", 1_700_000_000).await;
        let old_acct = sample_free_proton(102, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = old_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p2swpa".to_owned()],
                proton: Some(old_acct),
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
                "t-p2swpa",
                "SwFinish",
                &old_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 503, json!({"code": "unavailable", "message": "busy"}));
        let k1 = b64_key(1);
        let k2 = b64_key(2);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u-sw", "AccessToken": "at-sw", "RefreshToken": "rt-sw"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_610_000i64}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (
                    200,
                    sample_logicals_json(&[
                        ("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1),
                        ("DE-FREE#2", "DE", "Frankfurt", 20, 0, 1, "203.0.113.20", &k2, 1),
                    ]),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });
        let m = h.started().await;
        let (st_c, _) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(st_c, 502);
        let (_, st_mid) = h.get("/api/m/freevpn/state").await;
        let new_pub = st_mid["proton"]["publicKey"].as_str().unwrap().to_owned();
        assert_eq!(st_mid["proton"]["oldKeys"], json!([old_pub]));

        // Теперь `PUT` проходит: ручной `swap` отправляет новый ключ и выбранный сервер,
        // обновляет привязку `protonTunnels` и очищает `oldKeys`.
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));
        let puts_before = h
            .fake
            .requests()
            .iter()
            .filter(|r| r.method == "PUT" && r.path == "/tunnels/t-p2swpa")
            .count();
        let (st_s, _) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-p2swpa",
                    "endpoint": "203.0.113.20:51820"
                }),
            )
            .await;
        assert_eq!(st_s, 200);
        let swap_puts: Vec<Value> = h
            .fake
            .requests()
            .into_iter()
            .filter(|r| r.method == "PUT" && r.path == "/tunnels/t-p2swpa")
            .skip(puts_before)
            .map(|r| r.body)
            .collect();
        assert!(!swap_puts.is_empty(), "swap обязан выполнить PUT /tunnels/t-p2swpa");
        let first_priv = swap_puts[0]["interface"]["privateKey"].as_str().unwrap();
        assert_eq!(public_key_of(first_priv).unwrap(), new_pub);
        assert_eq!(swap_puts[0]["peer"]["endpoint"], "203.0.113.20:51820");
        assert_eq!(swap_puts[0]["peer"]["publicKey"], b64_key(2));
        let (_, st_done) = h.get("/api/m/freevpn/state").await;
        assert!(
            st_done["proton"].get("oldKeys").is_none(),
            "swap обязан очистить oldKeys после перевода последнего туннеля"
        );
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk.proton.as_ref().unwrap().old_keys.is_empty());
        assert_eq!(disk.proton.unwrap().public_key, new_pub);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3 (`TestProtonImport_MovesTunnelToNewKey`): `POST /proton/import` переводит собственный
    // туннель на новый импортированный ключ через `PUT /tunnels/{id}` и очищает `oldKeys`.
    {
        let h = H::with_clock("fv-p-f11-imp-move", 1_700_000_000).await;
        let old_acct = sample_free_proton(103, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = old_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p2impa".to_owned()],
                proton: Some(old_acct),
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
                "t-p2impa",
                "ImpMove",
                &old_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));

        let m = h.started().await;
        let (imp_priv, imp_pub) = keypair_from_secret_bytes([104u8; 32]);
        let imp_peer = b64_key(104);
        let conf = format!(
            "[Interface]\nPrivateKey = {imp_priv}\nAddress = 10.2.0.2/32\n\n[Peer]\n# CH-PRO#1\nPublicKey = {imp_peer}\nEndpoint = 198.51.100.44:51820\n"
        );
        let (st, v) = h
            .post("/api/m/freevpn/proton/import", &json!({"confs": [conf]}))
            .await;
        assert_eq!(st, 200);
        assert_eq!(v["publicKey"], imp_pub);
        assert!(v.get("oldKeys").is_none());
        let puts: Vec<Value> = h
            .fake
            .requests()
            .into_iter()
            .filter(|r| r.method == "PUT" && r.path == "/tunnels/t-p2impa")
            .map(|r| r.body)
            .collect();
        assert_eq!(puts.len(), 1);
        assert_eq!(puts[0]["interface"]["privateKey"], imp_priv);
        assert_eq!(puts[0]["peer"]["endpoint"], "198.51.100.44:51820");
        assert_eq!(m.stop().await, exit::OK);
    }

    // 4 (`TestProtonMove_WokenByFreedTunnel`): чужой туннель блокирует перевод `oldKeys`,
    // затем `TunnelDeleted` чужого туннеля будит `proton_worker` и завершает перевод своего.
    {
        let h = H::with_clock("fv-p-f11-freed", 1_700_000_000).await;
        let mut acct = sample_free_proton(105, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let (_, old_pub) = keypair_from_secret_bytes([106u8; 32]);
        acct.old_keys = vec![old_pub.clone()];
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p2own2".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let own_json = proton_tunnel_json(
            "t-p2own2",
            "OwnFree",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        let frn_json = proton_tunnel_json(
            "t-p2frn2",
            "ForeignHold",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            false,
            1000,
        );
        h.fake.rule("GET", "/tunnels", 200, json!([own_json.clone(), frn_json]));
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_move_failed").await;

        // Удаляем чужой туннель: `TunnelDeleted` будит воркер и доводит перевод `t-p2own2`.
        h.fake.rule("GET", "/tunnels", 200, json!([own_json]));
        h.fake.emit(CoreEvent::TunnelDeleted {
            id: "t-p2frn2".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "proton_tunnels_moved").await;
        let (_, st_done) = h.get("/api/m/freevpn/state").await;
        assert!(st_done["proton"].get("oldKeys").is_none());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 5 (`TestProtonMaintain_LockedTunnelDoesNotStopAuto` +
    //    `TestProtonMaintain_DeadSessionReplacesKeyAndTunnel`):
    //    чужой туннель при мёртвой сессии НЕ выставляет `needKey`; после его удаления
    //    автопродление само регистрирует новый ключ Free и переводит свой туннель.
    {
        let mut h = H::with_clock("fv-p-f11-dead-auto", 1_700_600_100).await;
        let old_acct = sample_free_proton(107, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        let old_pub = old_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p2ded2".to_owned()],
                proton: Some(old_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);
        let own_json = proton_tunnel_json(
            "t-p2ded2",
            "AutoOwn",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        let frn_json = proton_tunnel_json(
            "t-p2frn3",
            "AutoForeign",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            false,
            1000,
        );
        h.fake.rule("GET", "/tunnels", 200, json!([own_json.clone(), frn_json]));
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));

        let _fs = FetchServer::install(&mut h, dead_session("auto-new"));

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        // Пока чужой туннель жив — `connect_or_rotate` отклоняется `409` и НЕ ставит `needKey`.
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let _ = h.wait_worker_pass(1).await;
        let (_, st_locked) = h.get("/api/m/freevpn/state").await;
        assert!(
            st_locked["proton"].get("needKey").is_none(),
            "чужой туннель не должен выставлять needKey и останавливать автозамену"
        );

        // Удаляем чужой туннель и подаём WAN: воркер сам регистрирует новый ключ и переводит `t-p2ded2`.
        h.fake.rule("GET", "/tunnels", 200, json!([own_json]));
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_connected").await;
        let (_, st_done) = h.get("/api/m/freevpn/state").await;
        assert_ne!(st_done["proton"]["publicKey"], old_pub);
        assert!(st_done["proton"].get("oldKeys").is_none());
        assert!(
            h.fake
                .requests()
                .iter()
                .any(|r| r.method == "PUT" && r.path == "/tunnels/t-p2ded2"),
            "автозамена мёртвой сессии обязана перевести собственный туннель на новый ключ"
        );
        assert_eq!(m.stop().await, exit::OK);
    }

    // 6 (`TestProtonMaintain_RouteUpDuringAttempt` + `TestProtonMove_ReasonDuringAttempt`):
    //    событие WAN / freed-tunnel, пришедшее ПОСРЕДИ неудавшейся попытки продления или перевода,
    //    не теряется и запускает повтор сразу после завершения текущей попытки.
    {
        let mut h = H::with_clock("fv-p-f11-during", 1_700_600_100).await;
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(sample_free_proton(
                    108,
                    1_700_600_000,
                    1_700_513_600,
                    1_700_000_000,
                )),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);

        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<()>();
        let gate = Gate::new();
        let gate_in = gate.clone();
        let attempt = Arc::new(AtomicUsize::new(0));
        let attempt_in = attempt.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                let n = attempt_in.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let _ = entered_tx.send(());
                    gate_in.wait();
                    (503, json!({"Code": 503, "Error": "transient"}).to_string())
                } else {
                    (200, json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64}).to_string())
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
        recv_timeout(&mut entered_rx, "вход в первую попытку продления").await;

        // Во время идущей попытки приходит WAN: `reason_seq` увеличивается до возврата 503.
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        // Убеждаемся, что `event_worker` обработал `IfaceChanged` (FIFO за ним `TunnelDeleted`).
        h.fake.emit(CoreEvent::TunnelDeleted {
            id: "t-p2rta2".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_deleted").await;

        // Отпускаем 503: воркер сразу выполняет повтор по накопленному `reason_seq` и завершает продление.
        gate.release();
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        assert_eq!(attempt.load(Ordering::SeqCst), 2);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 7 (`TestProtonMove_ReasonDuringAttempt`): событие WAN, пришедшее ПОСРЕДИ неудавшегося
    // `PUT` в `move_proton_tunnels`, не теряется и запускает повтор перевода сразу после него.
    {
        let mut h = H::with_clock("fv-p-f11-move-dur", 1_700_000_000).await;
        let mut acct = sample_free_proton(109, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let (_, old_pub) = keypair_from_secret_bytes([110u8; 32]);
        acct.old_keys = vec![old_pub.clone()];
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p2mvd2".to_owned()],
                proton: Some(acct),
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
                "t-p2mvd2",
                "MoveDuring",
                &old_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 503, json!({"code": "unavailable", "message": "busy"}));
        let mut core = SilentCore::install(&mut h);
        core.hold("PUT /tunnels/t-p2mvd2");

        let m = h.started().await;
        recv_timeout(&mut core.held, "удержание первого PUT /tunnels/t-p2mvd2").await;

        // Пока первый PUT заблокирован и вернёт 503, приходит событие WAN: `reason_seq` растёт.
        // (`IfaceChanged` не берёт `op_lock`; два `IfaceChanged` подряд гарантируют, что к моменту
        // второго `GET /ndms/interfaces` первый уже завершил `note_reason_and_wake()`.)
        let mut ndms_hit = h.hits("GET", "/ndms/interfaces");
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        recv_timeout(&mut ndms_hit, "первый IfaceChanged во время PUT").await;
        recv_timeout(&mut ndms_hit, "второй IfaceChanged (первый уже вызвал wake)").await;

        // Снимаем удержание с `PUT`: первый получает 503, но воркер сразу же повторяет
        // без новых событий благодаря накопленному `reason_seq`.
        core.hold("-");
        core.release.notify_waiters();
        let _ = h.wait_worker_pass(2).await;
        let put_count = h
            .fake
            .requests()
            .iter()
            .filter(|r| r.method == "PUT" && r.path == "/tunnels/t-p2mvd2")
            .count();
        assert!(
            put_count >= 2,
            "причина, пришедшая во время неудавшегося PUT, обязана запустить повтор (puts={put_count})"
        );
        assert_eq!(m.stop().await, exit::OK);
    }
}

pub(super) fn proton_disk_json(h: &H) -> Value {
    serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap()
}

pub(super) async fn proton_target_of(h: &H, id: &str) -> Value {
    let (s, v) = h.get("/api/m/freevpn/targets").await;
    assert_eq!(s, 200, "{v}");
    v["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .unwrap_or_else(|| panic!("нет туннеля {id}: {v}"))
        .clone()
}

pub(super) fn apply_proton_puts(h: &H, tunnels: Value) {
    let fake = h.fake.clone();
    let list = Mutex::new(tunnels);
    h.fake.on("PUT", "/tunnels/", move |r| {
        let mut list = list.lock().unwrap();
        for t in list.as_array_mut().unwrap() {
            if r.path.ends_with(t["id"].as_str().unwrap()) {
                if let Some(ep) = r.body["peer"]["endpoint"].as_str() {
                    t["peer"]["endpoint"] = json!(ep);
                }
                if let Some(pk) = r.body["peer"]["publicKey"].as_str() {
                    t["peer"]["publicKey"] = json!(pk);
                }
                if let Some(priv_k) = r.body["interface"]["privateKey"].as_str() {
                    let pub_k = public_key_of(priv_k).unwrap();
                    t["publicKey"] = json!(pub_k);
                }
            }
        }
        fake.rule("GET", "/tunnels", 200, list.clone());
    });
}

pub(super) fn req_count(h: &H, method: &str, path: &str) -> usize {
    h.fake
        .requests()
        .iter()
        .filter(|r| r.method == method && r.path.starts_with(path))
        .count()
}
