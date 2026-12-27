//! Запись в ядро и замок операций.

use super::*;

// B77, B78 (#1493): `proton_create`, `proton_swap` и `move_proton_tunnels` отпускают `op_lock`
// на время записи в ядро под стражем занятости: конкурирующие ручные запросы Proton сразу
// получают 409 `freevpn.conflict`, а `POST /config` и `tunnel.deleted` не ждут ядро; при удалении
// туннеля во время `PUT` осиротевшего `places`/`protonTunnels` не остаётся.
#[tokio::test]
async fn proton_core_write_releases_op_lock_and_busy_guard_returns_immediate_409() {
    // Часть 1: ручной `proton_swap` удерживает `PUT /tunnels/t-p2ffff`.
    {
        let mut h = H::with_clock("fv-p-busy-swap", 1_700_000_000).await;
        let acct = sample_free_proton(116, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let pub_k = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p2ffff".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let tun = proton_tunnel_json(
            "t-p2ffff",
            "BusySwap",
            &pub_k,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        h.fake.rule("GET", "/tunnels", 200, json!([tun]));
        h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
        let mut core = SilentCore::install(&mut h);
        core.hold("PUT /tunnels/t-p2ffff");

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;

        let _held_req = h
            .send_and_hold(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-p2ffff",
                    "endpoint": "203.0.113.20:51820"
                }),
            )
            .await;
        recv_timeout(&mut core.held, "удержание PUT /tunnels/t-p2ffff").await;

        // Конкурирующие ручные запросы Proton сразу получают 409, не ожидая ядра.
        for (path, body) in [
            (
                "/api/m/freevpn/apply",
                json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-p2ffff",
                    "endpoint": "203.0.113.20:51820"
                }),
            ),
            ("/api/m/freevpn/proton/connect", json!({})),
            ("/api/m/freevpn/proton/refresh", json!({})),
            ("/api/m/freevpn/proton/import", json!({"confs": []})),
            ("/api/m/freevpn/proton/delete", json!({})),
        ] {
            let (s, v) = tokio::time::timeout(common::TEST_WAIT_TIMEOUT, h.post(path, &body))
                .await
                .unwrap_or_else(|_| panic!("{path} ждёт ответа ядра вместо 409"));
            assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.conflict")), "{path}: {v}");
        }

        // `op_lock` отпущен: `POST /config` и `CoreEvent::TunnelDeleted` проходят сразу.
        let (s_cfg, v_cfg) = tokio::time::timeout(
            common::TEST_WAIT_TIMEOUT,
            h.post("/api/m/freevpn/config", &json!({"scanInterface": "eth3"})),
        )
        .await
        .expect("POST /config не должен ждать PUT Proton");
        assert_eq!((s_cfg, &v_cfg["scanInterface"]), (200, &json!("eth3")));

        h.fake.emit(CoreEvent::TunnelDeleted {
            id: "t-p2ffff".parse().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_deleted").await;

        // Отпускаем PUT: для удалённого туннеля не остаётся `places`.
        core.hold("-");
        core.release.notify_waiters();
        wait_event_reason(&mut ev_rx, "apply_swap").await;
        let disk = proton_disk_json(&h);
        assert!(disk.get("places").is_none(), "осиротевший places: {disk}");
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 2: фоновый `move_proton_tunnels` в `proton_worker` удерживает `PUT /tunnels/t-p2gggg`.
    {
        let mut h = H::with_clock("fv-p-busy-move", 1_700_000_000).await;
        let mut acct = sample_free_proton(117, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let (_, old_pub) = keypair_from_secret_bytes([118u8; 32]);
        acct.old_keys = vec![old_pub.clone()];
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p2gggg".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let tun = proton_tunnel_json(
            "t-p2gggg",
            "BusyMove",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        h.fake.rule("GET", "/tunnels", 200, json!([tun.clone()]));
        h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
        apply_proton_puts(&h, json!([tun]));
        let mut core = SilentCore::install(&mut h);
        core.hold("PUT /tunnels/t-p2gggg");

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        recv_timeout(&mut core.held, "удержание PUT /tunnels/t-p2gggg в worker").await;

        let (s_sw, v_sw) = tokio::time::timeout(
            common::TEST_WAIT_TIMEOUT,
            h.post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-p2gggg",
                    "endpoint": "203.0.113.20:51820"
                }),
            ),
        )
        .await
        .expect("ручной swap не должен ждать PUT воркера");
        assert_eq!((s_sw, v_sw["code"].as_str()), (409, Some("freevpn.conflict")), "{v_sw}");

        let (s_cfg, _) = tokio::time::timeout(
            common::TEST_WAIT_TIMEOUT,
            h.post("/api/m/freevpn/config", &json!({"scanInterface": "eth3"})),
        )
        .await
        .expect("POST /config не должен ждать PUT воркера");
        assert_eq!(s_cfg, 200);

        core.hold("-");
        core.release.notify_waiters();
        wait_event_reason(&mut ev_rx, "proton_tunnels_moved").await;
        assert_eq!(
            proton_disk_json(&h)["places"]["t-p2gggg"],
            json!({"colo": "Amsterdam", "endpoint": "203.0.113.10:51820", "since": 1_700_000_000})
        );

        // После снятия стража ручная смена проходит штатно.
        let (s_ok, v_ok) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-p2gggg",
                    "endpoint": "203.0.113.20:51820"
                }),
            )
            .await;
        assert_eq!(s_ok, 200, "{v_ok}");
        assert_eq!(
            proton_disk_json(&h)["places"]["t-p2gggg"],
            json!({"colo": "Tokyo", "endpoint": "203.0.113.20:51820", "since": 1_700_000_000})
        );
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 3: `proton_create` удерживает `POST /tunnels` — второй create получает 409, `config` проходит.
    {
        let mut h = H::with_clock("fv-p-busy-create", 1_700_000_000).await;
        let acct = sample_free_proton(119, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-p2hhhh"}));
        let mut core = SilentCore::install(&mut h);
        core.hold("POST /tunnels");

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let _held_cr = h
            .send_and_hold(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "create",
                    "mode": "kernel",
                    "endpoint": "203.0.113.10:51820",
                    "name": "BusyCreate"
                }),
            )
            .await;
        recv_timeout(&mut core.held, "удержание POST /tunnels").await;

        let (s_dup, v_dup) = tokio::time::timeout(
            common::TEST_WAIT_TIMEOUT,
            h.post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "create",
                    "mode": "kernel",
                    "endpoint": "203.0.113.20:51820",
                    "name": "BusyCreate2"
                }),
            ),
        )
        .await
        .expect("второй create не должен ждать POST /tunnels");
        assert_eq!((s_dup, v_dup["code"].as_str()), (409, Some("freevpn.conflict")), "{v_dup}");

        let (s_cfg, _) = tokio::time::timeout(
            common::TEST_WAIT_TIMEOUT,
            h.post("/api/m/freevpn/config", &json!({"scanInterface": "eth3"})),
        )
        .await
        .expect("POST /config не должен ждать POST /tunnels Proton");
        assert_eq!(s_cfg, 200);

        core.hold("-");
        core.release.notify_waiters();
        wait_event_reason(&mut ev_rx, "apply_create").await;
        assert_eq!(
            proton_disk_json(&h)["places"]["t-p2hhhh"],
            json!({"colo": "Amsterdam", "endpoint": "203.0.113.10:51820", "since": 1_700_000_000})
        );
        assert_eq!(m.stop().await, exit::OK);
    }
}
