//! Место туннеля и неизвестный исход записи.

use super::*;

// B37, B43, B77, B78 (#1493): место сервера (`places` с адресом `endpoint`) пишется на всех
// путях ProtonVPN (create, swap, перевод при смене ключа и импорте), скрывается при внешней
// правке адреса, удаляется вместе с туннелем, а `config.excludeColos` относится только к WARP.
#[tokio::test]
async fn proton_places_written_on_create_swap_rotate_import_and_hidden_on_external_change() {
    let mut h = H::with_clock("fv-p-places", 1_700_000_000).await;
    let init_acct = sample_free_proton(111, 1_700_600_000, 1_700_500_000, 1_700_000_000);
    let init_pub = init_acct.public_key.clone();
    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            proton: Some(init_acct),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-p2aaaa"}));
    h.fake.rule("PUT", "/tunnels/", 204, Value::Null);

    let k3 = b64_key(3);
    let _fs = FetchServer::install(&mut h, move |req| {
        let url = req["url"].as_str().unwrap_or("");
        if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
            (
                200,
                json!({"Code": 1000, "UID": "u-plc", "AccessToken": "a-plc", "RefreshToken": "r-plc"})
                    .to_string(),
            )
        } else if url.ends_with("/vpn/v1/certificate") {
            (
                200,
                json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_600_000i64})
                    .to_string(),
            )
        } else if url.contains("/vpn/v1/logicals") {
            // Прежний Tokyo отмечен `down`, остаётся New York (длинный город с пробелом).
            (
                200,
                sample_logicals_json(&[
                    ("JP-FREE#2", "JP", "Tokyo", 10, 0, 0, "203.0.113.20", &b64_key(2), 0),
                    ("US-FREE#3", "US", "New York", 15, 0, 1, "203.0.113.30", &k3, 1),
                ]),
            )
        } else {
            panic!("неожиданный запрос Proton: {req}");
        }
    });

    let m = h.started().await;

    // 1. `excludeColos` относится только к WARP и не мешает ProtonVPN.
    let (s_cfg, v_cfg) = h
        .post(
            "/api/m/freevpn/config",
            &json!({"excludeColos": ["DME", "LED", "AMS", "NRT", "NYC"]}),
        )
        .await;
    assert_eq!(s_cfg, 200, "{v_cfg}");

    // 2. Создание туннеля ProtonVPN записывает город и адрес в `places` (без `loc`).
    let (s_cr, v_cr) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "provider": "proton",
                "action": "create",
                "mode": "kernel",
                "endpoint": "203.0.113.10:51820",
                "name": "ProtonPlace"
            }),
        )
        .await;
    assert_eq!(s_cr, 200, "{v_cr}");
    let tun_ams = proton_tunnel_json(
        "t-p2aaaa",
        "ProtonPlace",
        &init_pub,
        &b64_key(1),
        "203.0.113.10:51820",
        true,
        1000,
    );
    h.fake.rule("GET", "/tunnels", 200, json!([tun_ams.clone()]));
    apply_proton_puts(&h, json!([tun_ams]));
    let t = proton_target_of(&h, "t-p2aaaa").await;
    assert_eq!(t["colo"], "Amsterdam");
    assert!(t.get("loc").is_none(), "{t}");
    assert_eq!(
        proton_disk_json(&h)["places"]["t-p2aaaa"],
        json!({"colo": "Amsterdam", "endpoint": "203.0.113.10:51820", "since": 1_700_000_000})
    );

    // 3. Ручная смена сервера обновляет `places` новым городом и адресом.
    let (s_sw, v_sw) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "provider": "proton",
                "action": "swap",
                "mode": "kernel",
                "targetId": "t-p2aaaa",
                "endpoint": "203.0.113.20:51820"
            }),
        )
        .await;
    assert_eq!(s_sw, 200, "{v_sw}");
    let t = proton_target_of(&h, "t-p2aaaa").await;
    assert_eq!(t["colo"], "Tokyo");
    assert!(t.get("loc").is_none(), "{t}");
    assert_eq!(
        proton_disk_json(&h)["places"]["t-p2aaaa"],
        json!({"colo": "Tokyo", "endpoint": "203.0.113.20:51820", "since": 1_700_000_000})
    );

    // Переживает перезапуск модуля.
    assert_eq!(m.stop().await, exit::OK);
    let m = h.started().await;
    let t = proton_target_of(&h, "t-p2aaaa").await;
    assert_eq!(t["colo"], "Tokyo");
    assert!(t.get("loc").is_none(), "{t}");

    // 4. Смена ключа (`POST /proton/connect`) переводит туннель на New York и обновляет `places`;
    // `excludeColos` из настроек WARP список серверов Proton не фильтрует.
    let (s_rot, v_rot) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
    assert_eq!(s_rot, 200, "{v_rot}");
    assert_eq!(v_rot["servers"].as_array().unwrap().len(), 1);
    assert_eq!(v_rot["servers"][0]["city"], "New York");
    let t = proton_target_of(&h, "t-p2aaaa").await;
    assert_eq!(t["colo"], "New York");
    assert!(t.get("loc").is_none(), "{t}");
    assert_eq!(
        proton_disk_json(&h)["places"]["t-p2aaaa"],
        json!({"colo": "New York", "endpoint": "203.0.113.30:51820", "since": 1_700_000_000})
    );

    // 5. Импорт пользовательского `.conf` (`# DE-CUSTOM#1`, город неизвестен):
    // `move_proton_tunnels` переводит туннель; прежний город `"New York"` к новому адресу не
    // относится и в `GET /targets` не отдаётся.
    let (custom_priv, custom_pub) = keypair_from_secret_bytes([112u8; 32]);
    let conf = format!(
        "[Interface]\nPrivateKey = {custom_priv}\nAddress = 10.2.0.2/32\n\n\
         [Peer]\n# DE-CUSTOM#1\nPublicKey = {}\nEndpoint = 198.51.100.5:51820\n",
        b64_key(4)
    );
    let (s_imp, v_imp) = h
        .post("/api/m/freevpn/proton/import", &json!({"confs": [conf]}))
        .await;
    assert_eq!(s_imp, 200, "{v_imp}");
    let t = proton_target_of(&h, "t-p2aaaa").await;
    assert!(t.get("colo").is_none(), "прежний город не должен остаться: {t}");
    assert!(t.get("loc").is_none(), "{t}");
    assert_eq!(
        proton_disk_json(&h)["places"]["t-p2aaaa"],
        json!({"colo": "New York", "endpoint": "203.0.113.30:51820", "since": 1_700_000_000})
    );

    // 6. Внешняя правка адреса туннеля в ядре скрывает прежнее место.
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([proton_tunnel_json(
            "t-p2aaaa",
            "ProtonPlace",
            &custom_pub,
            &b64_key(4),
            "198.51.100.99:51820",
            true,
            1000
        )]),
    );
    let t = proton_target_of(&h, "t-p2aaaa").await;
    assert!(t.get("colo").is_none() && t.get("loc").is_none(), "{t}");

    // 7. Удаление туннеля убирает запись из `places`.
    let mut ev_rx = h.hits("POST", "/events");
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-p2aaaa".parse().unwrap(),
    });
    wait_event_reason(&mut ev_rx, "tunnel_deleted").await;
    assert!(
        proton_disk_json(&h).get("places").is_none(),
        "{}",
        proton_disk_json(&h)
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B77, B78 (#1493): `freevpn.outcome_unknown` и однократная сверка при неопределённом сбое ядра
// на создании, смене сервера и переводе ключа ProtonVPN, с готовыми фразами без ответов ядра.
#[tokio::test]
async fn proton_outcome_unknown_readback_on_create_swap_and_key_move() {
    const CREATE_UNKNOWN: &str = "неизвестно, создан ли туннель: он мог появиться — проверьте список туннелей, прежде чем создавать снова";
    const SWAP_UNKNOWN: &str =
        "неизвестно, применилась ли смена сервера — проверьте туннель, прежде чем повторять";
    const KEY_MOVE_UNKNOWN: &str =
        "неизвестно, применилась ли смена ключа — проверьте туннель, прежде чем повторять";

    // Часть 1: `proton_create` при 502 / 400 на `POST /tunnels` — applied / refused / silent / definite.
    for (case_name, post_status, want_status, want_code) in [
        ("applied", 502u16, 200u16, Value::Null),
        ("refused", 502u16, 502u16, json!("freevpn.tunnels_unavailable")),
        ("silent", 502u16, 502u16, json!("freevpn.outcome_unknown")),
        ("definite", 400u16, 400u16, json!("freevpn.router_refused")),
    ] {
        let h = H::with_clock(&format!("fv-p-cr5xx-{case_name}"), 1_700_000_000).await;
        let acct = sample_free_proton(113, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let pub_k = acct.public_key.clone();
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
        h.fake.rule(
            "POST",
            "/tunnels",
            post_status,
            json!({"code": "internal", "message": "raw core post fail"}),
        );
        let fake = h.fake.clone();
        let pub_in = pub_k.clone();
        h.fake.on("POST", "/tunnels", move |_| match case_name {
            "applied" => {
                // Конкурирующий WARP-туннель с `createdBy: "freevpn"` не должен быть захвачен.
                let mut warp_tun = proton_tunnel_json(
                    "t-p2bbbb",
                    "ConcurrentWARP",
                    &b64_key(77),
                    WARP_PEER_PUBLIC_KEY,
                    "162.159.192.1:2408",
                    true,
                    0,
                );
                warp_tun["interface"]["addresses"] = json!(["172.16.0.2/32"]);
                let proton_tun = proton_tunnel_json(
                    "t-p2cccc",
                    "ProtonNew",
                    &pub_in,
                    &b64_key(1),
                    "203.0.113.10:51820",
                    true,
                    1000,
                );
                fake.rule("GET", "/tunnels", 200, json!([warp_tun, proton_tun]));
            }
            "refused" | "definite" => fake.rule("GET", "/tunnels", 200, json!([])),
            _ => fake.rule(
                "GET",
                "/tunnels",
                500,
                json!({"code": "internal", "message": "raw core get fail"}),
            ),
        });
        let m = h.started().await;
        let reads_before = req_count(&h, "GET", "/tunnels");
        let (s, v) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "create",
                    "mode": "kernel",
                    "endpoint": "203.0.113.10:51820",
                    "name": "ProtonNew"
                }),
            )
            .await;
        assert_eq!((s, v["code"].clone()), (want_status, want_code), "{case_name}: {v}");
        assert_eq!(req_count(&h, "POST", "/tunnels"), 1, "{case_name}");
        let expected_reads = if case_name == "definite" { 1 } else { 2 };
        assert_eq!(
            req_count(&h, "GET", "/tunnels") - reads_before,
            expected_reads,
            "{case_name}"
        );
        match case_name {
            "applied" => {
                assert_eq!(v["tunnelId"], "t-p2cccc");
                assert_eq!(
                    proton_disk_json(&h)["places"]["t-p2cccc"],
                    json!({"colo": "Amsterdam", "endpoint": "203.0.113.10:51820", "since": 1_700_000_000})
                );
            }
            "silent" => {
                assert_eq!(v["message"], CREATE_UNKNOWN);
                assert!(!v["message"].as_str().unwrap().contains("raw core"));
            }
            _ => assert!(proton_disk_json(&h).get("places").is_none()),
        }
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 2: `proton_swap` при 502 / 400 на `PUT /tunnels/{id}` — applied / refused / gone / silent / same / definite.
    for (case_name, endpoint, put_status, want) in [
        ("applied", "203.0.113.20:51820", 502u16, (200u16, Value::Null)),
        (
            "refused",
            "203.0.113.20:51820",
            502u16,
            (502u16, json!("freevpn.tunnels_unavailable")),
        ),
        (
            "gone",
            "203.0.113.20:51820",
            502u16,
            (404u16, json!("freevpn.tunnel_gone")),
        ),
        (
            "silent",
            "203.0.113.20:51820",
            502u16,
            (502u16, json!("freevpn.outcome_unknown")),
        ),
        (
            "same",
            "203.0.113.10:51820",
            502u16,
            (502u16, json!("freevpn.outcome_unknown")),
        ),
        (
            "definite",
            "203.0.113.20:51820",
            400u16,
            (400u16, json!("freevpn.router_refused")),
        ),
    ] {
        let h = H::with_clock(&format!("fv-p-sw5xx-{case_name}"), 1_700_000_000).await;
        let acct = sample_free_proton(114, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let pub_k = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p2dddd".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let initial_tun = proton_tunnel_json(
            "t-p2dddd",
            "ProtonSwap",
            &pub_k,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        h.fake.rule("GET", "/tunnels", 200, json!([initial_tun]));
        h.fake.rule(
            "PUT",
            "/tunnels/",
            put_status,
            json!({"code": "internal", "message": "raw core put fail"}),
        );
        let fake = h.fake.clone();
        let pub_in = pub_k.clone();
        h.fake.on("PUT", "/tunnels/", move |_| match case_name {
            "applied" => fake.rule(
                "GET",
                "/tunnels",
                200,
                json!([proton_tunnel_json(
                    "t-p2dddd",
                    "ProtonSwap",
                    &pub_in,
                    &b64_key(2),
                    "203.0.113.20:51820",
                    true,
                    1000
                )]),
            ),
            "gone" => fake.rule("GET", "/tunnels", 200, json!([])),
            "silent" => fake.rule(
                "GET",
                "/tunnels",
                500,
                json!({"code": "internal", "message": "raw core silent"}),
            ),
            _ => {}
        });

        let m = h.started().await;
        let reads_before = req_count(&h, "GET", "/tunnels");
        let (s, v) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-p2dddd",
                    "endpoint": endpoint
                }),
            )
            .await;
        assert_eq!((s, v["code"].clone()), want, "{case_name}: {v}");
        assert_eq!(req_count(&h, "PUT", "/tunnels"), 1, "{case_name}");
        let expected_reads = if case_name == "definite" { 1 } else { 2 };
        assert_eq!(
            req_count(&h, "GET", "/tunnels") - reads_before,
            expected_reads,
            "{case_name}"
        );
        if want.1 == "freevpn.outcome_unknown" {
            assert_eq!(v["message"], SWAP_UNKNOWN, "{case_name}");
            assert!(!v["message"].as_str().unwrap().contains("raw core"));
        }
        let place_colo = proton_disk_json(&h)["places"]["t-p2dddd"]["colo"].clone();
        assert_eq!(
            place_colo,
            if case_name == "applied" { json!("Tokyo") } else { Value::Null },
            "{case_name}"
        );
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 3: `move_proton_tunnels` (смена ключа через `POST /proton/connect`) при 502 / 400 на `PUT`:
    // - `applied` (перечитанный туннель уже на новом ключе и сервере) -> 200, очищает `oldKeys` и пишет `places`;
    // - `refused` (502 + перечитанный туннель всё ещё на старом ключе) -> 502 `freevpn.tunnels_unavailable`, `oldKeys` цел;
    // - `silent` (перечитать не вышло) -> 502 `freevpn.outcome_unknown`, безопасная фраза, `oldKeys` цел;
    // - `no_pubkey` (502 + перечитанный туннель без `publicKey`) -> 502 `freevpn.outcome_unknown`;
    // - `definite` (400 -> без повторного `GET /tunnels`) -> 502 `freevpn.tunnels_unavailable`.
    for (case_name, put_status) in [
        ("applied", 502u16),
        ("refused", 502u16),
        ("silent", 502u16),
        ("no_pubkey", 502u16),
        ("definite", 400u16),
    ] {
        let mut h = H::with_clock(&format!("fv-p-mv5xx-{case_name}"), 1_700_000_000).await;
        let old_acct = sample_free_proton(115, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = old_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p2eeee".to_owned()],
                proton: Some(old_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let tun_old = proton_tunnel_json(
            "t-p2eeee",
            "MoveUnknown",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        h.fake.rule("GET", "/tunnels", 200, json!([tun_old.clone()]));
        h.fake.rule(
            "PUT",
            "/tunnels/",
            put_status,
            json!({"code": "internal", "message": "raw core move fail"}),
        );
        match case_name {
            "applied" => apply_proton_puts(&h, json!([tun_old])),
            "silent" => {
                let fake = h.fake.clone();
                h.fake.on("PUT", "/tunnels/", move |_| {
                    fake.rule(
                        "GET",
                        "/tunnels",
                        500,
                        json!({"code": "internal", "message": "raw core readback fail"}),
                    );
                });
            }
            "no_pubkey" => {
                let fake = h.fake.clone();
                let mut no_pk = proton_tunnel_json(
                    "t-p2eeee",
                    "MoveUnknown",
                    &old_pub,
                    &b64_key(2),
                    "203.0.113.20:51820",
                    true,
                    1000,
                );
                no_pk["publicKey"] = Value::Null;
                h.fake.on("PUT", "/tunnels/", move |_| {
                    fake.rule("GET", "/tunnels", 200, json!([no_pk.clone()]));
                });
            }
            _ => {}
        }
        let k2 = b64_key(2);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (
                    200,
                    json!({"Code": 1000, "UID": "u-mv", "AccessToken": "a-mv", "RefreshToken": "r-mv"})
                        .to_string(),
                )
            } else if url.ends_with("/vpn/v1/certificate") {
                (
                    200,
                    json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_600_000i64})
                        .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                (
                    200,
                    sample_logicals_json(&[
                        ("NL-FREE#1", "NL", "Amsterdam", 10, 0, 0, "203.0.113.10", &b64_key(1), 0),
                        ("JP-FREE#2", "JP", "Tokyo", 12, 0, 1, "203.0.113.20", &k2, 1),
                    ]),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let m = h.started().await;
        let reads_before = req_count(&h, "GET", "/tunnels");
        let (s, v) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(req_count(&h, "PUT", "/tunnels"), 1, "{case_name}");
        // `connect` (1) + `load_and_save_servers` (1) + `move_proton_tunnels` (1) + readback (0 или 1).
        let expected_reads = if case_name == "definite" { 3 } else { 4 };
        assert_eq!(
            req_count(&h, "GET", "/tunnels") - reads_before,
            expected_reads,
            "{case_name}"
        );
        match case_name {
            "applied" => {
                assert_eq!(s, 200, "{v}");
                assert!(v.get("oldKeys").is_none(), "{v}");
                assert_eq!(
                    proton_disk_json(&h)["places"]["t-p2eeee"],
                    json!({"colo": "Tokyo", "endpoint": "203.0.113.20:51820", "since": 1_700_000_000})
                );
            }
            "silent" | "no_pubkey" => {
                assert_eq!((s, v["code"].as_str()), (502, Some("freevpn.outcome_unknown")), "{v}");
                assert_eq!(v["message"], KEY_MOVE_UNKNOWN);
                assert!(!v["message"].as_str().unwrap().contains("raw core"));
                let (_, st) = h.get("/api/m/freevpn/state").await;
                assert_eq!(st["protonMoveError"], KEY_MOVE_UNKNOWN);
                assert_eq!(st["protonMoveErrorCode"], "freevpn.outcome_unknown");
                assert_eq!(st["proton"]["oldKeys"], json!([old_pub]));
            }
            _ => {
                assert_eq!(
                    (s, v["code"].as_str()),
                    (502, Some("freevpn.tunnels_unavailable")),
                    "{case_name}: {v}"
                );
                let (_, st) = h.get("/api/m/freevpn/state").await;
                assert_eq!(st["proton"]["oldKeys"], json!([old_pub]));
                let want_move_code = if case_name == "definite" {
                    "freevpn.router_refused"
                } else {
                    "freevpn.tunnels_unavailable"
                };
                assert_eq!(st["protonMoveErrorCode"], want_move_code, "{case_name}: {st}");
            }
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}
