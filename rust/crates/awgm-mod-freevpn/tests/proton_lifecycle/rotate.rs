//! Смена ключа и перевод туннелей.

use super::*;

// П. 16 (B77), п. 3 (остановка перевода на чужих туннелях и по `SIGTERM`), п. 5 (пропуск `PUT`
// для туннеля, у которого `publicKey` уже новый).
#[tokio::test]
async fn proton_item16_rotate_key_moves_owned_skips_already_moved_stops_on_foreign_and_stop() {
    // 1. Успешная смена ключа с сохранением выпавшего сервера, `qlen` и `persistentKeepalive`.
    {
        let mut h = H::with_clock("fv-p-item16a", 1_700_000_000).await;
        let acct = sample_free_proton(41, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-moveaa".to_owned()],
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
                "t-moveaa",
                "ProtonMain",
                &old_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                777
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));

        let k9 = b64_key(9);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u2", "AccessToken": "a2", "RefreshToken": "r2"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_610_000i64}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("CH-FREE#9", "CH", "Zurich", 10, 0, 1, "203.0.113.90", &k9, 1)]))
            } else {
                panic!("неожиданный вызов: {req}");
            }
        });

        let m = h.started().await;
        let (st, v) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(st, 200, "rotate key failed: {v}");
        let new_pub = v["publicKey"].as_str().unwrap().to_owned();
        assert_ne!(new_pub, old_pub);
        assert!(v.get("oldKeys").is_none());

        let put_req = h
            .fake
            .requests()
            .into_iter()
            .find(|r| r.method == "PUT" && r.path == "/tunnels/t-moveaa")
            .expect("PUT /tunnels/t-moveaa");
        assert_eq!(put_req.body["peer"]["endpoint"], "203.0.113.10:51820");
        assert_eq!(put_req.body["peer"]["persistentKeepalive"], "25");
        assert_eq!(put_req.body["interface"]["awg"]["qlen"], 777);
        let sent_priv = put_req.body["interface"]["privateKey"].as_str().unwrap();
        assert_eq!(public_key_of(sent_priv).unwrap(), new_pub);

        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk.proton.as_ref().unwrap().public_key, new_pub);
        assert!(disk.proton.unwrap().old_keys.is_empty());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2. Частичный сбой перевода (PUT -> 503): чужой `TunnelChanged` игнорируется (п. 4),
    // а `TunnelChanged` самого туннеля ProtonVPN доводит перевод до конца.
    {
        let mut h = H::with_clock("fv-p-item16b", 1_700_000_000).await;
        let acct = sample_free_proton(42, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-partaa".to_owned()],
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
            json!([
                proton_tunnel_json(
                    "t-partaa",
                    "ProtonPart",
                    &old_pub,
                    &b64_key(1),
                    "203.0.113.10:51820",
                    true,
                    1000
                ),
                other_running_tunnel_json("t-other2"),
            ]),
        );
        h.fake.rule(
            "PUT",
            "/tunnels/",
            503,
            json!({"code": "unavailable", "message": "туннель занят"}),
        );

        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u3", "AccessToken": "a3", "RefreshToken": "r3"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_610_000i64}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный вызов: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let p0 = h.wait_worker_pass(1).await;
        let (st, _) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(st, 502);
        let _pass_mid = h.wait_worker_pass(p0 + 1).await;

        let (_, st_mid) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st_mid["proton"]["oldKeys"], json!([old_pub]));
        assert!(!st_mid["protonMoveError"].as_str().unwrap_or("").is_empty());

        // Ядро готово: 1) немедленное эхо неудавшегося PUT для всё ещё работающего `t-partaa`
        // подавляется (F5); 2) чужой туннель `t-other2` игнорируется (п. 4); 3) остановка
        // `t-partaa` (`state=stopped`) не является причиной (`TestProtonMaintain_StoppedTunnelIsNotAReason`).
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));
        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-partaa".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_changed").await;
        let _ = h.nudge_proton_worker().await;
        let (_, st_echo) = h.get("/api/m/freevpn/state").await;
        assert_eq!(
            st_echo["proton"]["oldKeys"],
            json!([old_pub]),
            "эхо неудавшегося PUT для работающего туннеля должно подавляться"
        );

        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-other2".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_changed").await;
        let _ = h.nudge_proton_worker().await;
        let (_, st_other) = h.get("/api/m/freevpn/state").await;
        assert_eq!(
            st_other["proton"]["oldKeys"],
            json!([old_pub]),
            "посторонний туннель не должен будить перевод"
        );

        let mut part_stopped = proton_tunnel_json(
            "t-partaa",
            "ProtonPart",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        part_stopped["state"] = json!("stopped");
        h.fake.rule("GET", "/tunnels", 200, json!([part_stopped]));
        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-partaa".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_changed").await;
        let _ = h.nudge_proton_worker().await;
        let (_, st_stopped) = h.get("/api/m/freevpn/state").await;
        assert_eq!(
            st_stopped["proton"]["oldKeys"],
            json!([old_pub]),
            "выключенный туннель ProtonVPN не должен будить перевод"
        );

        // Переход `stopped -> running` (`down -> up`) самого туннеля ProtonVPN доводит перевод.
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-partaa",
                "ProtonPart",
                &old_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );
        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-partaa".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "proton_tunnels_moved").await;

        let (_, st_done) = h.get("/api/m/freevpn/state").await;
        assert!(st_done["proton"].get("oldKeys").is_none());
        assert!(st_done.get("protonMoveError").is_none());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3 (п. 5): туннель в ядре УЖЕ имеет новый `publicKey` (не записалась только привязка) ->
    // `move_proton_tunnels` НЕ вызывает `PUT /tunnels/{id}`, только сохраняет привязку и очищает `oldKeys`.
    {
        let h = H::with_clock("fv-p-item5-skipput", 1_700_000_000).await;
        let mut acct = sample_free_proton(44, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let new_pub = acct.public_key.clone();
        let (_, old_pub) = keypair_from_secret_bytes([45u8; 32]);
        acct.old_keys = vec![old_pub.clone()];
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-alrdaa".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        // В ядре уже стоит `new_pub`!
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-alrdaa",
                "AlreadyMoved",
                &new_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_tunnels_moved").await;

        assert!(
            h.fake
                .requests()
                .iter()
                .all(|r| !(r.method == "PUT" && r.path.starts_with("/tunnels/"))),
            "для туннеля, у которого publicKey уже новый, PUT /tunnels не должен отправляться"
        );
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk.proton.as_ref().unwrap().public_key, new_pub);
        assert!(disk.proton.unwrap().old_keys.is_empty());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 4 (п. 3): при `oldKeys` на диске `move_proton_tunnels` останавливается на чужом туннеле
    // и не правит ни один туннель (0 PUT).
    {
        let h = H::with_clock("fv-p-move-foreign", 1_700_000_000).await;
        let mut acct = sample_free_proton(46, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let (_, old_pub) = keypair_from_secret_bytes([47u8; 32]);
        acct.old_keys = vec![old_pub.clone()];
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-ownaaa".to_owned()],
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
            json!([
                proton_tunnel_json(
                    "t-ownaaa",
                    "OwnProton",
                    &old_pub,
                    &b64_key(1),
                    "203.0.113.10:51820",
                    true,
                    1000
                ),
                proton_tunnel_json(
                    "t-frnaaa",
                    "ForeignProton",
                    &old_pub,
                    &b64_key(1),
                    "203.0.113.10:51820",
                    false,
                    1000
                )
            ]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_move_failed").await;

        assert!(
            h.fake
                .requests()
                .iter()
                .all(|r| !(r.method == "PUT" && r.path.starts_with("/tunnels/"))),
            "перевод обязан остановиться на чужом туннеле без PUT"
        );
        let (_, st) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st["proton"]["oldKeys"], json!([old_pub]));
        assert!(
            st["protonMoveError"]
                .as_str()
                .unwrap_or("")
                .contains("ForeignProton")
        );
        assert_eq!(st["protonMoveErrorCode"], "freevpn.key_in_use");
        assert_eq!(m.stop().await, exit::OK);
    }

    // 5 (п. 3, `TestStop_StartsNoNewMove`): остановка модуля во время первого `PUT` прерывает
    // перевод до второго туннеля и оставляет `oldKeys` на диске.
    {
        let mut h = H::with_clock("fv-p-move-stop", 1_700_000_000).await;
        let mut acct = sample_free_proton(48, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let (_, old_pub) = keypair_from_secret_bytes([49u8; 32]);
        acct.old_keys = vec![old_pub.clone()];
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-mvaaaa".to_owned(), "t-mv2222".to_owned()],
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
            json!([
                proton_tunnel_json(
                    "t-mvaaaa",
                    "Move1",
                    &old_pub,
                    &b64_key(1),
                    "203.0.113.10:51820",
                    true,
                    1000
                ),
                proton_tunnel_json(
                    "t-mv2222",
                    "Move2",
                    &old_pub,
                    &b64_key(2),
                    "203.0.113.20:51820",
                    true,
                    1000
                )
            ]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));
        let mut core = SilentCore::install(&mut h);
        core.hold("PUT /tunnels/t-mvaaaa");

        let m = h.started().await;
        recv_timeout(&mut core.held, "удержание первого PUT /tunnels/t-mvaaaa").await;
        // Останавливаем модуль, ждём подтверждения начала остановки (`stop_tx == true`),
        // затем отпускаем первый PUT: второй PUT начинаться не должен.
        let _ = m.stop.send(());
        h.wait_stopping().await;
        core.release.notify_waiters();
        let code = tokio::time::timeout(common::TEST_WAIT_TIMEOUT, m.task)
            .await
            .expect("таймаут остановки во время move")
            .unwrap();
        assert_eq!(code, exit::OK);

        let puts: Vec<String> = h
            .fake
            .requests()
            .into_iter()
            .filter(|r| r.method == "PUT" && r.path.starts_with("/tunnels/"))
            .map(|r| r.path)
            .collect();
        assert_eq!(
            puts,
            vec!["/tunnels/t-mvaaaa".to_owned()],
            "после остановки второй туннель не должен переводиться"
        );
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk.proton.unwrap().old_keys, vec![old_pub]);
    }

    // 6. Чужой туннель на прежнем ключе Proton -> 409 freevpn.key_in_use ДО обращения к API Proton.
    {
        let mut h = H::with_clock("fv-p-item16c", 1_700_000_000).await;
        let acct = sample_free_proton(43, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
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
                "t-fornaa",
                "UserProton",
                &old_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                false,
                1000
            )]),
        );
        let fs = FetchServer::install(&mut h, |req| {
            panic!("сетевой запрос к Proton не должен уходить при чужом туннеле: {req}")
        });
        let m = h.started().await;
        let (st, v) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!((st, v["code"].as_str()), (409, Some("freevpn.key_in_use")));
        assert_eq!(v["details"]["tunnels"], json!(["UserProton"]));
        assert!(fs.calls().is_empty());
        assert_eq!(m.stop().await, exit::OK);
    }
}
