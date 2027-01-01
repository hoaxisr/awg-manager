//! Свои и чужие туннели и серверы.

use super::*;
use awgm_mod_freevpn::proton::check_owned_proton_target;
use awgm_mod_freevpn::warp::TunnelRef;
use awgm_proto::tunnel::TunnelState;

// П. 1 (`TestProtonConnect_CustomServerNotAdded` и `TestProtonRefresh_ForeignServerNotAdded`):
// переход со своих конфигов (`custom`) на Free не переносит сервер конфига в список Free и
// переводит туннель на бесплатный сервер; refresh не добавляет сервер туннеля на чужом ключе.
#[tokio::test]
async fn proton_item1_custom_to_free_and_foreign_server_not_added() {
    // Часть 1: Custom -> Free (`TestProtonConnect_CustomServerNotAdded`).
    {
        let mut h = H::with_clock("fv-p-item1a", 1_700_000_000).await;
        let (custom_priv, custom_pub) = keypair_from_secret_bytes([81u8; 32]);
        let custom_peer = b64_key(82);
        let custom_ep = "198.51.100.7:51820";
        let custom_conf = format!(
            "[Interface]\nPrivateKey = {custom_priv}\n[Peer]\n# NL#7\nPublicKey = {custom_peer}\nEndpoint = {custom_ep}\n"
        );

        let k_free = b64_key(83);
        let k_free_in = k_free.clone();
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (
                    200,
                    json!({"Code": 1000, "UID": "u-c2f", "AccessToken": "a-c2f", "RefreshToken": "r-c2f"})
                        .to_string(),
                )
            } else if url.ends_with("/vpn/v1/certificate") {
                cert_ok(1_700_600_000i64, 1_700_510_000i64)
            } else if url.contains("/vpn/v1/logicals") {
                nl_logicals(15, &k_free_in)
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-custaa"}));
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));
        let m = h.started().await;

        let (st_imp, _) = h
            .post("/api/m/freevpn/proton/import", &json!({"confs": [custom_conf]}))
            .await;
        assert_eq!(st_imp, 200);
        let (st_cr, _) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "create",
                    "mode": "kernel",
                    "endpoint": custom_ep,
                    "name": "CustomProton"
                }),
            )
            .await;
        assert_eq!(st_cr, 200);
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-custaa",
                "CustomProton",
                &custom_pub,
                &custom_peer,
                custom_ep,
                true,
                1000
            )]),
        );

        let (st_conn, v_conn) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(st_conn, 200, "custom->free connect failed: {v_conn}");
        let eps: Vec<&str> = v_conn["servers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["endpoint"].as_str())
            .collect();
        assert!(
            !eps.contains(&custom_ep),
            "сервер своего конфига не должен попадать в список Free: {eps:?}"
        );
        assert_eq!(eps, vec!["203.0.113.10:51820"]);

        let put_req = h
            .fake
            .requests()
            .into_iter()
            .find(|r| r.method == "PUT" && r.path == "/tunnels/t-custaa")
            .expect("PUT /tunnels/t-custaa");
        assert_eq!(
            put_req.body["peer"]["endpoint"], "203.0.113.10:51820",
            "туннель должен уйти на бесплатный сервер, а не остаться на сервере custom"
        );
        assert_eq!(put_req.body["peer"]["publicKey"], k_free);
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 2: туннель на старом/чужом ключе при refresh (`TestProtonRefresh_ForeignServerNotAdded`).
    {
        let mut h = H::with_clock("fv-p-item1b", 1_700_000_000).await;
        let mut acct = sample_free_proton(84, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let (_, foreign_key) = keypair_from_secret_bytes([85u8; 32]);
        acct.old_keys = vec![foreign_key.clone()];
        let foreign_ep = "198.51.100.7:51820";
        // Доменная проверка: туннель на `old_keys` распознаётся как `is_proton`, но его сервер
        // с чужого/старого ключа не попадает в `proton_used_servers`.
        let snap_check = SnapshotDir::from_core(
            serde_json::from_value(json!([proton_tunnel_json(
                "t-oldkaa",
                "OldKeyTun",
                &foreign_key,
                &b64_key(86),
                foreign_ep,
                true,
                1000
            )]))
            .unwrap(),
            &ModuleData {
                owned: vec!["t-oldkaa".to_owned()],
                proton: Some(acct.clone()),
                ..ModuleData::default()
            },
        );
        assert!(snap_check.tunnels()[0].is_proton);
        assert!(
            proton_used_servers(snap_check.tunnels(), Some(&acct), &[], &BTreeSet::new()).is_empty(),
            "сервер туннеля на старом ключе не должен переноситься в список Free"
        );
        seed_owned_proton(&h, "t-oldkaa", acct);
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-oldkaa",
                "OldKeyTun",
                &foreign_key,
                &b64_key(86),
                foreign_ep,
                true,
                1000
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));

        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            nl_api(req, 10, &k1, || {
                cert_ok(1_700_700_000i64, 1_700_600_000i64)
            })
        });

        let m = h.started().await;
        let _ = h.wait_worker_pass(1).await;
        let (st_ref, v_ref) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(st_ref, 200, "refresh failed: {v_ref}");
        let eps: Vec<&str> = v_ref["servers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["endpoint"].as_str())
            .collect();
        assert!(
            !eps.contains(&foreign_ep),
            "сервер туннеля на старом/чужом ключе не должен попадать в список Free: {eps:?}"
        );
        assert_eq!(m.stop().await, exit::OK);
    }
}

// П. 13 (B75), п. 3 (`isProton` без `protonTunnels`, запрет второго туннеля на том же ключе):
// сохранение сервера своего туннеля при выпадении из свежего `/vpn/v1/logicals`, распознавание
// `isProton` по `publicKey`/`oldKeys` даже без `protonTunnels` и `409 key_in_use` на второй туннель.
#[tokio::test]
async fn proton_item13_tunnel_ownership_server_retention_second_tunnel_and_is_proton_without_bindings() {
    // Часть 1: `isProton` без `protonTunnels` (по `publicKey` и `oldKeys` из `GET /tunnels`).
    {
        let h = H::with_clock("fv-p-nobind", 1_700_000_000).await;
        let mut acct = sample_free_proton(20, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let (_, old_pub) = keypair_from_secret_bytes([22u8; 32]);
        let cur_pub = acct.public_key.clone();
        acct.old_keys = vec![old_pub.clone()];
        seed_proton(&h, acct);
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([
                proton_tunnel_json(
                    "t-prnbaa",
                    "ForeignCur",
                    &cur_pub,
                    &b64_key(1),
                    "203.0.113.10:51820",
                    false,
                    1000
                ),
                proton_tunnel_json(
                    "t-prnb22",
                    "ForeignOld",
                    &old_pub,
                    &b64_key(2),
                    "203.0.113.20:51820",
                    false,
                    1000
                )
            ]),
        );

        let m = h.started().await;
        let (st, targets) = h.get("/api/m/freevpn/targets").await;
        assert_eq!(st, 200);
        let list = targets["targets"].as_array().unwrap();
        assert_eq!(list.len(), 2);
        for item in list {
            assert_eq!(
                item["isProton"], true,
                "туннель на ключе Proton обязан иметь isProton=true даже без protonTunnels: {item}"
            );
            assert_eq!(item["protected"], true);
        }
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 2: сохранение выпавшего сервера + запрет второго туннеля на том же ключе + down removal.
    {
        let mut h = H::with_clock("fv-p-item13", 1_700_000_000).await;
        let initial = sample_free_proton(21, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let pub_key = initial.public_key.clone();
        seed_proton(&h, initial);

        let refresh_round = Arc::new(AtomicUsize::new(0));
        let round_in = refresh_round.clone();
        let k3 = b64_key(33);
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                cert_ok(1_700_700_000i64, 1_700_600_000i64)
            } else if url.contains("/vpn/v1/logicals") {
                let n = round_in.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (
                        200,
                        sample_logicals_json(&[(
                            "US-FREE#3",
                            "US",
                            "NY",
                            15,
                            0,
                            1,
                            "203.0.113.30",
                            &k3,
                            1,
                        )]),
                    )
                } else {
                    (
                        200,
                        sample_logicals_json(&[
                            ("US-FREE#3", "US", "NY", 15, 0, 1, "203.0.113.30", &k3, 1),
                            ("NL-FREE#1", "NL", "Amsterdam", 99, 0, 0, "203.0.113.10", &k1, 0),
                        ]),
                    )
                }
            } else {
                panic!("неожиданный вызов: {req}");
            }
        });

        h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-prtnaa"}));
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));
        let m = h.started().await;

        let (st_cr, v_cr) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "create",
                    "mode": "kernel",
                    "endpoint": "203.0.113.10:51820",
                    "name": "My Proton"
                }),
            )
            .await;
        assert_eq!(st_cr, 200, "create failed: {v_cr}");
        assert_eq!(v_cr["tunnelId"], "t-prtnaa");

        let create_req = h
            .fake
            .requests()
            .into_iter()
            .find(|r| r.method == "POST" && r.path == "/tunnels")
            .expect("POST /tunnels");
        assert_eq!(create_req.body["enabled"], true);
        assert_eq!(create_req.body["interface"]["addresses"], json!(["10.2.0.2/32"]));

        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([own_proton_tunnel("t-prtnaa", "My Proton", &pub_key)]),
        );

        // П. 3: второй туннель на том же ключе ProtonVPN запрещён (`409 freevpn.key_in_use`).
        let posts_before = h
            .fake
            .requests()
            .iter()
            .filter(|r| r.method == "POST" && r.path == "/tunnels")
            .count();
        let (st_dup, v_dup) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "create",
                    "mode": "kernel",
                    "endpoint": "203.0.113.20:51820",
                    "name": "Second Proton"
                }),
            )
            .await;
        assert_eq!(
            (st_dup, v_dup["code"].as_str()),
            (409, Some("freevpn.key_in_use"))
        );
        assert_eq!(v_dup["details"]["tunnels"], json!(["My Proton"]));
        let posts_after = h
            .fake
            .requests()
            .iter()
            .filter(|r| r.method == "POST" && r.path == "/tunnels")
            .count();
        assert_eq!(posts_after, posts_before, "второй POST /tunnels не должен уходить");

        // Refresh #1: сервер 203.0.113.10 выпал из свежего списка, но остаётся в `servers`.
        let (st_r1, v_r1) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(st_r1, 200, "refresh 1 failed: {v_r1}");
        let eps: Vec<&str> = v_r1["servers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["endpoint"].as_str())
            .collect();
        assert!(eps.contains(&"203.0.113.10:51820"), "свой сервер пропал: {eps:?}");
        assert!(eps.contains(&"203.0.113.30:51820"));

        let (st_del, v_del) = h.post("/api/m/freevpn/proton/delete", &json!({})).await;
        assert_eq!((st_del, v_del["code"].as_str()), (409, Some("freevpn.key_in_use")));
        assert_eq!(v_del["details"]["tunnels"], json!(["My Proton"]));

        let (st_sw, v_sw) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-prtnaa",
                    "endpoint": "203.0.113.30:51820"
                }),
            )
            .await;
        assert_eq!(st_sw, 200, "swap failed: {v_sw}");

        // Refresh #2: сервер 203.0.113.10 помечен `down` — в список не возвращается.
        let (st_r2, v_r2) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(st_r2, 200);
        let eps2: Vec<&str> = v_r2["servers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["endpoint"].as_str())
            .collect();
        assert!(
            !eps2.contains(&"203.0.113.10:51820"),
            "снятый сервер не должен оставаться: {eps2:?}"
        );
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B76: ядро шлёт `tunnel.changed` на каждую серию провалов проверки. Туннель, который лежит, как лежал, —
// не причина повторить продление, оживший — причина. Мутация: не сравнивать туннель с прежним → красный.
#[tokio::test]
async fn proton_failed_checks_are_not_a_reason() {
    let mut h = H::with_clock("fv-p-checks", 1_700_600_100).await;
    let acct = sample_free_proton(31, 1_700_600_000, 1_700_513_600, 1_700_000_000);
    let (id, server) = ("t-expeaa", &acct.servers[0]);
    let mut tunnel = proton_tunnel_json(
        id,
        "ProtonExp",
        &acct.public_key,
        &server.public_key,
        &server.endpoint,
        true,
        1000,
    );
    h.fake.rule("GET", "/tunnels", 200, json!([tunnel]));
    let data = ModuleData { owned: vec![id.to_owned()], proton: Some(acct), ..ModuleData::default() };
    h.seed(&data);
    let fs = FetchServer::install(&mut h, |_| api_fail(503, 503, "offline"));
    let mut ev_rx = h.hits("POST", "/events");
    let m = h.started().await;
    h.wait_worker_pass(1).await;
    assert_eq!(fs.calls().len(), 1);

    for (state, fails, calls) in [("down", 3, 1), ("down", 6, 1), ("down", 9, 1), ("ok", 0, 2)] {
        tunnel["check"]["state"] = json!(state);
        tunnel["check"]["fails"] = json!(fails);
        tunnel["tx"] = json!(fails);
        h.fake.rule("GET", "/tunnels", 200, json!([tunnel]));
        h.fake.emit(CoreEvent::TunnelChanged { id: id.parse().unwrap() });
        wait_event_reason(&mut ev_rx, "tunnel_changed").await;
        h.nudge_proton_worker().await;
        assert_eq!(fs.calls().len(), calls, "{state} {fails}");
    }
    assert_eq!(m.stop().await, exit::OK);
}

// Смена сервера правит только свой незащищённый туннель, тот самый, что назван: иначе `403`, а
// туннель в ядре не тронут.
#[tokio::test]
async fn proton_swap_refuses_target_that_is_not_ours() {
    let acct = sample_free_proton(61, 1_700_600_000, 1_700_500_000, 1_700_000_000);
    let foreign = foreign_proton_tunnel("t-frnaaa", "Foreign", &acct.public_key);
    let data = ModuleData { owned: vec!["t-ownaaa".into(), "t-prtaaa".into()], ..ModuleData::default() };
    let own = TunnelRef {
        mode: TargetMode::Kernel,
        id: "t-ownaaa".into(),
        name: "Own".into(),
        iface: String::new(),
        endpoint: String::new(),
        colo: String::new(),
        address_v4: String::new(),
        local_public_key: String::new(),
        peer_public_key: String::new(),
        is_warp: false,
        is_proton: true,
        owned: true,
        adopted: false,
        running: true,
        state: TunnelState::Stopped,
        reason: None,
        stale: false,
        default_route: false,
        protected: false,
        protect_reason: String::new(),
    };
    assert!(check_owned_proton_target(&own, TargetMode::Kernel, "t-ownaaa", &data).is_ok());
    for (name, tun, mode, id) in [
        ("чужой", TunnelRef { id: "t-frnaaa".into(), ..own.clone() }, TargetMode::Kernel, "t-frnaaa"),
        ("защищённый", TunnelRef { id: "t-prtaaa".into(), protected: true, ..own.clone() }, TargetMode::Kernel, "t-prtaaa"),
        ("другой id", own.clone(), TargetMode::Kernel, "t-prtaaa"),
        ("другой режим", own.clone(), TargetMode::Native, "t-ownaaa"),
    ] {
        let err = check_owned_proton_target(&tun, mode, id, &data).expect_err(name);
        assert_eq!(err.code(), "freevpn.not_owned", "{name}");
    }

    // То же по API: чужой туннель ядра.
    let h = H::with_clock("fv-p-swap-foreign", 1_700_000_000).await;
    seed_proton(&h, acct);
    h.fake.rule("GET", "/tunnels", 200, json!([foreign]));
    let m = h.started().await;
    let (s, v) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({"provider": "proton", "action": "swap", "mode": "kernel",
                    "targetId": "t-frnaaa", "endpoint": "203.0.113.20:51820"}),
        )
        .await;
    assert_eq!((s, v["code"].as_str()), (403, Some("freevpn.not_owned")), "{v}");
    assert_eq!(count_writes(&h), 0);
    assert_eq!(m.stop().await, exit::OK);
}

/// Сколько раз модуль правил туннели ядра.
fn count_writes(h: &H) -> usize {
    h.fake.requests().iter().filter(|r| r.method != "GET" && r.path.starts_with("/tunnels")).count()
}
