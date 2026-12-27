//! Вместе со сканером, «Получить WARP» и очередью запросов.

use super::*;

// П. 16 (B77): при смене ключа, если прежний сервер туннеля отмечен Proton как `down`,
// перевод детерминированно выбирает лучший доступный сервер из нового списка, сохраняя
// посторонние поля туннеля (`qlen`, `persistentKeepalive`), и `delete` очищает `protonTunnels`.
#[tokio::test]
async fn proton_item16_down_server_fallback_and_delete_clears_bindings() {
    let mut h = H::with_clock("fv-p-downfb", 1_700_000_000).await;
    let acct = sample_free_proton(77, 1_700_600_000, 1_700_500_000, 1_700_000_000);
    let old_pub = acct.public_key.clone();
    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            owned: vec!["t-downaa".to_owned()],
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
            "t-downaa",
            "ProtonDown",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            888
        )]),
    );
    h.fake.rule("PUT", "/tunnels/", 204, json!(null));

    let k1 = b64_key(1);
    let k8 = b64_key(8);
    let k8_in = k8.clone();
    let _fs = FetchServer::install(&mut h, move |req| {
        let url = req["url"].as_str().unwrap_or("");
        if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
            (200, json!({"Code": 1000, "UID": "u-df", "AccessToken": "a-df", "RefreshToken": "r-df"}).to_string())
        } else if url.ends_with("/vpn/v1/certificate") {
            (200, json!({"Code": 1000, "ExpirationTime": 1_700_800_000i64, "RefreshTime": 1_700_710_000i64}).to_string())
        } else if url.contains("/vpn/v1/logicals") {
            (
                200,
                sample_logicals_json(&[
                    ("NL-FREE#1", "NL", "Amsterdam", 99, 0, 0, "203.0.113.10", &k1, 0),
                    ("SE-FREE#8", "SE", "Stockholm", 12, 0, 1, "203.0.113.80", &k8_in, 1),
                ]),
            )
        } else {
            panic!("неожиданный запрос: {req}");
        }
    });

    let m = h.started().await;
    let (st, v) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
    assert_eq!(st, 200, "rotate with down server failed: {v}");
    let new_pub = v["publicKey"].as_str().unwrap().to_owned();
    assert_ne!(new_pub, old_pub);

    let put_req = h
        .fake
        .requests()
        .into_iter()
        .find(|r| r.method == "PUT" && r.path == "/tunnels/t-downaa")
        .expect("PUT /tunnels/t-downaa");
    assert_eq!(put_req.body["peer"]["endpoint"], "203.0.113.80:51820");
    assert_eq!(put_req.body["peer"]["publicKey"], k8);
    assert_eq!(put_req.body["peer"]["persistentKeepalive"], "25");
    assert_eq!(put_req.body["interface"]["awg"]["qlen"], 888);
    assert_eq!(
        public_key_of(put_req.body["interface"]["privateKey"].as_str().unwrap()).unwrap(),
        new_pub
    );

    // Освобождаем туннель и удаляем аккаунт: `proton_tunnels` очищается.
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let (st_del, _) = h.post("/api/m/freevpn/proton/delete", &json!({})).await;
    assert_eq!(st_del, 200);
    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert!(disk.proton.is_none());
    assert_eq!(m.stop().await, exit::OK);
}

pub(super) fn sample_warp_account(seed: u8) -> WarpAccount {
    sample_acct(&format!("warp-{seed}"), &format!("tok-{seed}"), [seed; 32])
}

/// Proton отвергает прежнюю сессию (`uid-seed`) и её продление, новую (`uid-{new}`) принимает.
pub(super) fn dead_session(new: &'static str) -> impl Fn(&Value) -> (u16, String) {
    let k1 = b64_key(1);
    move |req| {
        let url = req["url"].as_str().unwrap_or("");
        let uid = req["headers"]["x-pm-uid"].as_str().unwrap_or("");
        let (status, body) = if url.ends_with("/vpn/v1/certificate") && uid == "uid-seed" {
            (401, json!({"Code": 401, "Error": "dead"}))
        } else if url.ends_with("/auth/v4/refresh") {
            (400, json!({"Code": 10013, "Error": "dead"}))
        } else if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
            let (uid, access, refresh) = (format!("uid-{new}"), format!("at-{new}"), format!("rt-{new}"));
            (200, json!({"Code": 1000, "UID": uid, "AccessToken": access, "RefreshToken": refresh}))
        } else if url.ends_with("/vpn/v1/certificate") && uid.strip_prefix("uid-") == Some(new) {
            (200, json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64}))
        } else if url.contains("/vpn/v1/logicals") {
            return (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]));
        } else {
            panic!("неожиданный запрос: {req}");
        };
        (status, body.to_string())
    }
}

/// Диск и ядро к «Получить WARP» при одном туннеле ProtonVPN с ключом `old_pub`; скан — `endless_scan`.
pub(super) fn get_warp_beside(h: &H, proton: ProtonAccount, warp_seed: u8, old_pub: &str, id: &str, name: &str) -> File {
    let data = ModuleData {
        account: Some(sample_warp_account(warp_seed)),
        owned: vec![id.to_owned()],
        proton: Some(proton),
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&data).unwrap()).unwrap();
    let tun = proton_tunnel_json(id, name, old_pub, &b64_key(1), "203.0.113.10:51820", true, 1000);
    h.fake.rule("GET", "/tunnels", 200, json!([tun.clone()]));
    h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
    apply_proton_puts(h, json!([tun]));
    mock_pppoe0_wan(h);

    endless_scan(h)
}

/// Скан, который не кончается; о начале пишет в FIFO.
pub(super) fn endless_scan(h: &H) -> File {
    let (fifo, started) = h.d.pipe("gw-started.fifo");
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\ncat >/dev/null\nprintf 'GO\\n' > '{}'\nexec sleep 30\n",
        fifo.display(),
    ));
    started
}

/// «Получить WARP» дошла до скана `endless_scan`.
pub(super) async fn get_warp_running(h: &H, started: File) {
    let body = json!({"endpoints": ["162.159.192.1:2408"], "reuseAccount": true});
    let (status, answer) = h.post("/api/m/freevpn/get-warp/start", &body).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(pipe_line(started).await, "GO");
}

// Взаимодействие #1491 и #1492:
// 1. Сканер, `find-junk` и WARP `/apply` не берут туннель ProtonVPN как цель или маршрут по умолчанию,
//    не прерывают его в `may_interrupt_owners`, а чужой туннель ProtonVPN защищён и скрыт из `routes`.
// 2. Продление ProtonVPN и регистрация `scanAccount` при подготовке скана делят единую очередь
//    `awgm-fetch` без дедлока и с `max_in_flight == 1`; ожидающий в очереди запрос отменяется
//    при остановке модуля сразу, не дожидаясь 5 с grace активного `/auth/v4/refresh`.
#[tokio::test]
async fn proton_scanner_interaction_target_isolation_and_shared_fetch_queue() {
    use awgm_mod_freevpn::fetch::{FetchClient, FetchError, FetchRequest};
    use awgm_mod_freevpn::scanner::resolve_scan_route;
    use awgm_mod_freevpn::warp::{TunnelRef, may_interrupt_owners};
    use awgm_proto::tunnel::TunnelState;
    use tokio::sync::watch;

    // 1. Проверка целевой изоляции ProtonVPN от сканера, `find-junk` и WARP swap.
    {
        let h = H::with_clock("fv-p-scan-iso", 1_700_000_000).await;
        let p_acct = sample_free_proton(81, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let p_pub = p_acct.public_key.clone();
        let w_acct = sample_warp_account(82);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(w_acct),
                owned: vec!["t-prtgta".to_owned()],
                proton: Some(p_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let mut own_proton = proton_tunnel_json(
            "t-prtgta",
            "OwnProtonDefault",
            &p_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        own_proton["defaultRoute"] = json!(true);
        own_proton["link"] = json!({"ndms": "Wireguard0", "kernel": "awg-proton0"});

        let mut foreign_proton = proton_tunnel_json(
            "t-prfrna",
            "ForeignProton",
            &p_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            false,
            1000,
        );
        foreign_proton["link"] = json!({"ndms": "Wireguard1", "kernel": "awg-proton1"});

        h.fake
            .rule("GET", "/tunnels", 200, json!([own_proton, foreign_proton]));
        h.fake.rule(
            "GET",
            "/ndms/interfaces",
            200,
            json!([
                {
                    "id": "GigabitEthernet0/Vlan2",
                    "type": "Vlan",
                    "description": "ISP VLAN",
                    "kernel": "eth3",
                    "state": "up",
                    "conf": "running",
                    "linkUp": true,
                    "address": "198.51.100.2"
                },
                {
                    "id": "Wireguard0",
                    "type": "Wireguard",
                    "description": "OwnProtonDefault",
                    "kernel": "awg-proton0",
                    "state": "up",
                    "conf": "running",
                    "linkUp": true,
                    "address": "10.2.0.2"
                }
            ]),
        );
        h.fake.rule(
            "GET",
            "/ndms/rci/show/ip/route",
            200,
            json!([{"destination": "0.0.0.0/0", "interface": "GigabitEthernet0/Vlan2"}]),
        );

        let params_log = h.d.join("warpscout-params.jsonl");
        h.install_fake_warpscout(&format!(
            "#!/bin/sh\n\
             IFS= read -r line\n\
             printf '%s\\n' \"$line\" >> '{}'\n\
             printf '{{\"type\":\"start\",\"total\":100}}\\n'\n\
             printf '{{\"type\":\"hit\",\"endpoint\":\"162.159.192.1:2408\",\"handshake_ms\":12,\"ping_ms\":20,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}}\\n'\n\
             printf '{{\"type\":\"done\",\"scanned\":100,\"hits\":1,\"elapsed_ms\":10}}\\n'\n",
            params_log.display()
        ));

        // Доменный инвариант: `may_interrupt_owners` и `resolve_scan_route` не берут ProtonVPN.
        let owned_proton_ref = TunnelRef {
            mode: TargetMode::Kernel,
            id: "t-prtgta".to_owned(),
            name: "OwnProtonDefault".to_owned(),
            iface: "awg-proton0".to_owned(),
            endpoint: "203.0.113.10:51820".to_owned(),
            colo: String::new(),
            address_v4: "10.2.0.2".to_owned(),
            local_public_key: p_pub.clone(),
            peer_public_key: b64_key(1),
            is_warp: false,
            is_proton: true,
            owned: true,
            running: true,
            state: TunnelState::Running,
            reason: None,
            stale: false,
            default_route: true,
            protected: false,
            protect_reason: String::new(),
        };
        assert!(
            !may_interrupt_owners(std::slice::from_ref(&owned_proton_ref)),
            "собственный туннель ProtonVPN не должен прерываться фолбэком сканера"
        );
        let route = resolve_scan_route("", "", &[owned_proton_ref], "eth3").unwrap();
        assert_eq!(route.ifname, "eth3");
        assert!(route.outer_tunnel.is_none());

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;

        // `GET /targets`: оба ProtonVPN имеют `isProton=true, isWarp=false`, чужой защищён и скрыт из `routes`.
        let (st_t, targets) = h.get("/api/m/freevpn/targets").await;
        assert_eq!(st_t, 200);
        let t_own = targets["targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == "t-prtgta")
            .unwrap();
        assert_eq!(t_own["isProton"], true);
        assert_eq!(t_own["isWarp"], false);
        assert_eq!(t_own["protected"], false);
        let t_frn = targets["targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == "t-prfrna")
            .unwrap();
        assert_eq!(t_frn["isProton"], true);
        assert_eq!(t_frn["protected"], true);
        assert!(
            targets["routes"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["name"] != "awg-proton1"),
            "чужой защищённый туннель ProtonVPN не должен попадать в routes"
        );

        // WARP `/apply` (`action=swap`) обязан отклонить собственный туннель ProtonVPN кодом 403.
        let (st_swap, v_swap) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-prtgta",
                    "endpoint": "162.159.192.1:2408"
                }),
            )
            .await;
        assert_eq!(
            (st_swap, v_swap["code"].as_str()),
            (403, Some("freevpn.not_owned"))
        );

        // Ручной скан и `find-junk` + `find-junk/apply` идут через WAN `eth3` и не правят ProtonVPN.
        let (st_sc, _) = h.post("/api/m/freevpn/scan/start", &json!({})).await;
        assert_eq!(st_sc, 200);
        wait_event_reason(&mut ev_rx, "scan_finished").await;

        let (st_fj, v_fj) = h
            .post(
                "/api/m/freevpn/find-junk/start",
                &json!({"maxAttempts": 1, "perSubnet": 1}),
            )
            .await;
        assert_eq!(st_fj, 200);
        let fj_run_id = v_fj["runId"].as_u64().unwrap();
        wait_event_reason(&mut ev_rx, "find_junk_finished").await;

        let (st_ap, _) = h
            .post("/api/m/freevpn/find-junk/apply", &json!({"runId": fj_run_id}))
            .await;
        assert_eq!(st_ap, 200);

        let lines: Vec<Value> = std::fs::read_to_string(&params_log)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        for p in &lines {
            assert_eq!(
                p["ifname"], "eth3",
                "сканер и find-junk не должны брать ProtonVPN с defaultRoute вместо WAN"
            );
        }
        assert!(
            h.fake
                .requests()
                .iter()
                .all(|r| !(r.method == "PUT" && r.path.starts_with("/tunnels/"))),
            "сканер и find-junk не должны править туннель ProtonVPN"
        );
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2. Общая очередь `awgm-fetch`: продление ProtonVPN и регистрация `scanAccount` при подготовке
    //    скана выполняются строго последовательно (`max_in_flight == 1`), без взаимной блокировки.
    {
        let now = 1_700_000_000i64;
        let mut h = H::with_clock("fv-p-scan-queue", now).await;
        let p_acct = sample_free_proton(83, now + 3600, now - 60, now - 100);
        let w_acct = sample_warp_account(84);
        let w_pub = w_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(w_acct),
                owned: vec!["t-warp74".to_owned()],
                proton: Some(p_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let mut warp_tun = proton_tunnel_json(
            "t-warp74",
            "WARP",
            &w_pub,
            WARP_PEER_PUBLIC_KEY,
            "162.159.192.1:2408",
            true,
            1000,
        );
        warp_tun["interface"]["addresses"] = json!(["172.16.0.2/32"]);
        h.fake.rule("GET", "/tunnels", 200, json!([warp_tun]));
        h.fake.rule("GET", "/ndms/interfaces", 200, json!([]));
        h.fake.rule("GET", "/ndms/rci/show/ip/route", 200, json!([]));

        h.install_fake_warpscout(
            "#!/bin/sh\n\
             IFS= read -r _\n\
             printf '{\"type\":\"start\",\"total\":1}\\n'\n\
             printf '{\"type\":\"hit\",\"endpoint\":\"162.159.192.1:2408\",\"handshake_ms\":10,\"ping_ms\":15,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}\\n'\n\
             printf '{\"type\":\"done\",\"scanned\":1,\"hits\":1,\"elapsed_ms\":5}\\n'\n",
        );

        let cert_gate = Gate::new();
        let cert_gate_in = cert_gate.clone();
        let (cert_tx, mut cert_rx) = mpsc::unbounded_channel::<()>();
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let in_f = in_flight.clone();
        let max_f = max_in_flight.clone();
        let k1 = b64_key(1);

        let fs = FetchServer::install(&mut h, move |req| {
            let cur = in_f.fetch_add(1, Ordering::SeqCst) + 1;
            max_f.fetch_max(cur, Ordering::SeqCst);
            let url = req["url"].as_str().unwrap_or("");
            let res = if url.ends_with("/vpn/v1/certificate") {
                let _ = cert_tx.send(());
                cert_gate_in.wait();
                (
                    200,
                    json!({
                        "Code": 1000,
                        "ExpirationTime": now + 86_400,
                        "RefreshTime": now + 43_200
                    })
                    .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                (
                    200,
                    sample_logicals_json(&[(
                        "NL-FREE#1",
                        "NL",
                        "Amsterdam",
                        10,
                        0,
                        1,
                        "203.0.113.10",
                        &k1,
                        1,
                    )]),
                )
            } else if url.ends_with("/reg") {
                (
                    200,
                    json!({
                        "id": "scan-slot-84",
                        "token": "tok-scan-84",
                        "warp_enabled": true,
                        "account": {"account_type": "free", "warp_plus": false, "license": ""},
                        "config": {
                            "client_id": "AQID",
                            "peers": [{"public_key": WARP_PEER_PUBLIC_KEY}],
                            "interface": {"addresses": {"v4": "172.16.0.2"}}
                        }
                    })
                    .to_string(),
                )
            } else {
                panic!("неожиданный вызов awgm-fetch: {req}");
            };
            in_f.fetch_sub(1, Ordering::SeqCst);
            res
        });
        let _gate_guard = cert_gate.guard();

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        recv_timeout(&mut cert_rx, "вход proton_worker в /vpn/v1/certificate").await;

        // Пока продление Proton держит очередь `awgm-fetch`, запускаем скан (требует `POST /reg`
        // для `scanAccount`): он переходит в `preparing` и ждёт очередь без дедлока.
        let sock = h.sock();
        let scan_call = tokio::spawn(async move {
            call(sock, "POST", "/api/m/freevpn/scan/start", "{}").await.0
        });

        wait_event_reason(&mut ev_rx, "scan_started").await;
        let (_, mid_state) = h.get("/api/m/freevpn/state").await;
        assert_eq!(mid_state["scanner"]["running"], true);
        assert_eq!(mid_state["scanner"]["stage"], "preparing");
        assert_eq!(fs.calls().len(), 1, "второй awgm-fetch не должен стартовать параллельно");

        cert_gate.release();
        let scan_status = tokio::time::timeout(common::TEST_WAIT_TIMEOUT, scan_call)
            .await
            .expect("таймаут POST /scan/start после освобождения очереди")
            .unwrap();
        assert_eq!(scan_status, 200);
        wait_event_reason(&mut ev_rx, "scan_finished").await;
        h.wait_worker_pass(1).await;

        assert_eq!(max_in_flight.load(Ordering::SeqCst), 1);
        let urls: Vec<String> = fs
            .calls()
            .iter()
            .map(|c| c["url"].as_str().unwrap_or("").to_owned())
            .collect();
        assert!(urls.iter().any(|u| u.ends_with("/vpn/v1/certificate")));
        assert!(urls.iter().any(|u| u.ends_with("/reg")));

        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk.scan_account.unwrap().id, "scan-slot-84");
        assert_eq!(disk.proton.unwrap().cert_expires_unix, now + 86_400);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3. Остановка модуля отменяет ожидающий в очереди `FetchClient` запрос немедленно,
    //    не заставляя его ждать 5 с stop_grace уже отправленного `/auth/v4/refresh`.
    {
        let mut h = H::new("fv-p-fetch-q-cancel").await;
        let gate = Gate::new();
        let gate_in = gate.clone();
        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<()>();
        let _fs = FetchServer::install(&mut h, move |_req| {
            let _ = entered_tx.send(());
            gate_in.wait();
            (200, "{}".to_owned())
        });
        let _gate_guard = gate.guard();

        let fetch_path = std::path::PathBuf::from(h.env[awgm_proto::env::FETCH].clone());
        let (stop_tx, stop_rx) = watch::channel(false);
        let client = FetchClient::new(Some(fetch_path), Some(stop_rx));

        let c1 = client.clone();
        let t1 = tokio::spawn(async move {
            c1.request_with_stop_grace(
                FetchRequest {
                    method: "POST",
                    url: "https://vpn-api.proton.me/auth/v4/refresh",
                    headers: &[],
                    body: "{}",
                    route: None,
                    timeout_sec: Some(30),
                    max_bytes: Some(1024),
                },
                Some(PROTON_REFRESH_STOP_GRACE),
            )
            .await
        });
        recv_timeout(&mut entered_rx, "вход первого запроса в FetchServer").await;

        let c2 = client.clone();
        let t2 = tokio::spawn(async move {
            c2.request(FetchRequest {
                method: "POST",
                url: "https://api.devices.cloudflare.com/v0a4005/reg",
                headers: &[],
                body: "{}",
                route: None,
                timeout_sec: Some(15),
                max_bytes: Some(1024),
            })
            .await
        });
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }

        // Подаём остановку, НЕ отпуская gate первого запроса: второй обязан отмениться сразу.
        let _ = stop_tx.send(true);
        let res2 = tokio::time::timeout(Duration::from_secs(1), t2)
            .await
            .expect("ожидающий в очереди запрос обязан отмениться сразу по stop")
            .unwrap();
        assert_eq!(res2.unwrap_err(), FetchError::Cancelled);

        // Отпускаем gate: первый запрос с stop_grace успешно завершается.
        gate.release();
        let res1 = tokio::time::timeout(common::TEST_WAIT_TIMEOUT, t1)
            .await
            .expect("первый запрос с stop_grace обязан завершиться")
            .unwrap();
        assert_eq!(res1.unwrap().0, 200);
    }
}
