//! HTTP API: учётные записи и запись туннеля.

use super::*;

// Сквозной HTTP API WARP: state, targets (link.kernel), частичный config, импорт с маршрутом
// в warpApiRoute, лицензия + пустая лицензия 400, addressV4 при создании, reuse + 409,
// swap с сохранением qlen и persistentKeepalive, один PUT при переименовании + чужой 403,
// export, local_public_key после сброса, delete с проверкой снятия warpApiRoute.
#[tokio::test]
async fn freevpn_http_api_end_to_end_warp() {
    let mut h = H::new("fv-e2e").await;
    let fs = FetchServer::install(&mut h, |req| match req["method"].as_str().unwrap_or("") {
        "PUT" => (200, "{}".to_owned()),
        "GET" => (
            200,
            json!({"account_type":"unlimited","warp_plus":true,"quota":100}).to_string(),
        ),
        "DELETE" => (204, String::new()),
        _ => (200, "{}".to_owned()),
    });

    let foreign = tunnel_json("t-forgn2", "Foreign WARP", "162.159.192.9:2408", None);
    let mut orphan_own = tunnel_json("t-orphna", "Old After Reset", "162.159.192.8:2408", Some("freevpn"));
    orphan_own["interface"]["addresses"] = json!(["172.16.0.55/32"]);
    h.fake
        .rule("GET", "/tunnels", 200, json!([foreign.clone(), orphan_own.clone()]));
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-ownaaa"}));
    h.fake.rule("PUT", "/tunnels/t-ownaaa", 204, Value::Null);

    let m = h.started().await;

    let (s, st) = h.get("/api/m/freevpn/status").await;
    assert_eq!(
        (s, st["module"].as_str(), st["ready"].as_bool()),
        (200, Some("freevpn"), Some(true))
    );

    // Частичный POST /config и отказ на неподдерживаемый профиль сигнатуры.
    let (s_bad, v_bad) = h
        .post(
            "/api/m/freevpn/config",
            &json!({"awg": {"signatureProfile": "stun"}}),
        )
        .await;
    assert_eq!((s_bad, v_bad["code"].as_str()), (400, Some("freevpn.invalid_input")));

    let (s_c1, c1) = h
        .post("/api/m/freevpn/config", &json!({"scanInterface": "eth3"}))
        .await;
    assert_eq!(s_c1, 200);
    assert_eq!(c1["scanInterface"], "eth3");
    assert_eq!(c1["awg"]["signatureProfile"], "quic_initial");

    let (s_c2, c2) = h
        .post("/api/m/freevpn/config", &json!({"awg": {"jc": 6}}))
        .await;
    assert_eq!(s_c2, 200);
    assert_eq!(c2["scanInterface"], "eth3", "второе сохранение не затёрло scanInterface");
    let (s_c3, _) = h
        .post("/api/m/freevpn/config", &json!({"scanInterface": ""}))
        .await;
    assert_eq!(s_c3, 200);
    assert_eq!(c2["awg"]["jc"], 6);

    // Импорт с маршрутом (ifname, dns) сохраняет маршрут в config.warpApiRoute.
    let (priv_k, _pub_k) = awgm_mod_freevpn::warp::keypair_from_secret_bytes([41u8; 32]);
    let import_json = json!({
        "id": "imp-e2e",
        "token": "tok-e2e",
        "privateKey": priv_k
    })
    .to_string();
    let (s_imp, imp) = h
        .post(
            "/api/m/freevpn/account/import",
            &json!({"raw": import_json, "ifname": "opkgtun3", "dns": ["1.1.1.1"]}),
        )
        .await;
    assert_eq!(s_imp, 200);
    assert_eq!(imp["hasToken"], true);
    assert_eq!(imp["tokenOrigin"], "official");
    let (_s_st, st_after_imp) = h.get("/api/m/freevpn/state").await;
    assert_eq!(
        st_after_imp["config"]["warpApiRoute"],
        json!({"ifname": "opkgtun3", "dns": ["1.1.1.1"]}),
        "маршрут при импорте должен сохраниться в warpApiRoute"
    );

    // Пустая лицензия -> 400.
    let (s_empty_lic, v_empty_lic) = h
        .post("/api/m/freevpn/account/license", &json!({"license": "   "}))
        .await;
    assert_eq!(
        (s_empty_lic, v_empty_lic["code"].as_str()),
        (400, Some("freevpn.invalid_input"))
    );

    // Лицензия берёт сохранённый warpApiRoute.
    let (s_lic, lic) = h
        .post("/api/m/freevpn/account/license", &json!({"license": "WARP-PLUS-KEY"}))
        .await;
    assert_eq!(s_lic, 200);
    assert_eq!(lic["warpPlus"], true);
    let lic_calls = fs.calls();
    assert_eq!(lic_calls[0]["interface"], "opkgtun3");
    assert_eq!(lic_calls[0]["dns"], json!(["1.1.1.1"]));
    assert_eq!(WARP_API_TIMEOUT_SEC, 15);
    assert_eq!(lic_calls[0]["timeoutSec"], 15);

    // Занятый addressV4 (172.16.0.55) при создании отклоняется 409 freevpn.address_in_use.
    let (s_addr_busy, v_addr_busy) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.1:2408",
                "mode": "kernel",
                "addressV4": "172.16.0.55",
                "reuseAccount": true
            }),
        )
        .await;
    assert_eq!(
        (s_addr_busy, v_addr_busy["code"].as_str()),
        (409, Some("freevpn.address_in_use"))
    );

    // orphan_own (createdBy=freevpn, но нет в tunnelAccounts) НЕ блокирует reuseAccount=true.
    let (s_cr, cr) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.1:2408",
                "mode": "kernel",
                "name": "WARP",
                "protocol": "awg",
                "reuseAccount": true
            }),
        )
        .await;
    assert_eq!(s_cr, 200);
    assert_eq!(cr["tunnelId"], "t-ownaaa");
    assert_eq!(cr["accountReused"], true);

    // Обновляем список туннелей в фейке: теперь t-ownaaa жив с qlen=1000 и persistentKeepalive="25-35".
    let mut own = tunnel_json("t-ownaaa", "WARP", "162.159.192.1:2408", Some("freevpn"));
    own["interface"]["awg"]["qlen"] = json!(1000);
    own["peer"]["persistentKeepalive"] = json!("25-35");
    h.fake.rule("GET", "/tunnels", 200, json!([foreign, orphan_own.clone(), own.clone()]));

    // Второй reuseAccount=true на том же ключе -> 409 freevpn.key_in_use.
    let (s_dup, dup) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.2:2408",
                "mode": "kernel",
                "reuseAccount": true
            }),
        )
        .await;
    assert_eq!((s_dup, dup["code"].as_str()), (409, Some("freevpn.key_in_use")));

    // Swap на чужой туннель -> 403 freevpn.not_owned.
    let (s_for, v_for) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "swap",
                "mode": "kernel",
                "targetId": "t-forgn2",
                "endpoint": "162.159.192.3:2408"
            }),
        )
        .await;
    assert_eq!((s_for, v_for["code"].as_str()), (403, Some("freevpn.not_owned")));

    // Swap на собственный туннель с protocol=awg сохраняет qlen=1000, persistentKeepalive="25-35"
    // и применяет global AWG.
    let mut put_hits = h.hits("PUT", "/tunnels/t-ownaaa");
    let (s_sw, sw) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "swap",
                "mode": "kernel",
                "targetId": "t-ownaaa",
                "endpoint": "162.159.192.4:2408",
                "protocol": "awg"
            }),
        )
        .await;
    assert_eq!(s_sw, 200);
    assert_eq!(sw["endpoint"], "162.159.192.4:2408");
    let put = recv_timeout(&mut put_hits, "PUT /tunnels/t-ownaaa").await;
    assert_eq!(put.body["interface"]["awg"]["qlen"], 1000, "swap awg обязан сохранить qlen");
    assert_eq!(put.body["interface"]["awg"]["jc"], 6);
    assert_eq!(put.body["interface"]["awg"]["jmin"], 40);
    assert_eq!(put.body["interface"]["awg"]["h1"], "1");
    assert_eq!(put.body["peer"]["endpoint"], "162.159.192.4:2408");
    assert_eq!(
        put.body["peer"]["persistentKeepalive"], "25-35",
        "swap awg обязан сохранить persistentKeepalive"
    );
    assert!(put.body.get("name").is_none());

    // Swap с protocol=wg также сохраняет qlen=1000 и persistentKeepalive="25-35".
    let (s_wg, _) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "swap",
                "mode": "kernel",
                "targetId": "t-ownaaa",
                "endpoint": "162.159.192.5:2408",
                "protocol": "wg"
            }),
        )
        .await;
    assert_eq!(s_wg, 200);
    let put_wg = recv_timeout(&mut put_hits, "PUT /tunnels/t-ownaaa wg").await;
    assert_eq!(put_wg.body["interface"]["awg"]["qlen"], 1000, "swap wg обязан сохранить qlen");
    assert_eq!(put_wg.body["interface"]["awg"]["jc"], 0);
    assert_eq!(
        put_wg.body["peer"]["persistentKeepalive"], "25-35",
        "swap wg обязан сохранить persistentKeepalive"
    );

    // Swap на другую площадку — ОДИН PUT, имя туннеля прежнее.
    let puts_before_rename = h
        .fake
        .requests()
        .iter()
        .filter(|r| r.method == "PUT" && r.path == "/tunnels/t-ownaaa")
        .count();
    let (s_ren, sw_ren) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "swap",
                "mode": "kernel",
                "targetId": "t-ownaaa",
                "endpoint": "162.159.192.6:2408",
                "colo": "FRA"
            }),
        )
        .await;
    assert_eq!(s_ren, 200);
    assert_eq!(sw_ren["name"], "WARP");
    assert_eq!(sw_ren["endpoint"], "162.159.192.6:2408");
    let put_ren = recv_timeout(&mut put_hits, "единый PUT /tunnels/t-ownaaa").await;
    assert_eq!(put_ren.body["name"], Value::Null);
    assert_eq!(put_ren.body["peer"]["endpoint"], "162.159.192.6:2408");
    assert_eq!(put_ren.body["peer"]["persistentKeepalive"], "25-35");
    let puts_after_rename = h
        .fake
        .requests()
        .iter()
        .filter(|r| r.method == "PUT" && r.path == "/tunnels/t-ownaaa")
        .count();
    assert_eq!(
        puts_after_rename - puts_before_rename,
        1,
        "смена сервера с новым именем обязана делать ровно один PUT"
    );

    // GET /targets отдаёт link.kernel ("opkgtun3"), а не link.ndms ("OpkgTun3").
    let (s_t, targets) = h.get("/api/m/freevpn/targets").await;
    assert_eq!(s_t, 200);
    assert!(targets["usedIpv4"].as_array().unwrap().contains(&json!("172.16.0.2")));
    let target_items = targets["targets"].as_array().unwrap();
    assert!(
        !target_items.is_empty(),
        "список targets не должен быть пустым"
    );
    for item in target_items {
        assert_eq!(item["iface"], "opkgtun3", "iface должен быть link.kernel");
    }
    let source_items = targets["obfuscationSources"].as_array().unwrap();
    assert!(
        !source_items.is_empty(),
        "список obfuscationSources не должен быть пустым"
    );
    for src in source_items {
        assert_eq!(src["iface"], "opkgtun3", "obfuscationSource.iface должен быть link.kernel");
    }

    // Export .conf возвращает конфиг.
    let (s_exp, exp) = h
        .post(
            "/api/m/freevpn/export",
            &json!({"endpoint": "162.159.192.4:2408", "colo": "FRA"}),
        )
        .await;
    assert_eq!(s_exp, 200);
    assert_eq!(exp["filename"], "warp-fra.conf");

    // Удаление аккаунта пока ключ занят -> 409 freevpn.key_in_use.
    let (s_del_busy, del_busy) = h.post("/api/m/freevpn/account/delete", &json!({})).await;
    assert_eq!((s_del_busy, del_busy["code"].as_str()), (409, Some("freevpn.key_in_use")));

    // Сброс warpApiRoute в настройках немедленно снимает маршрут для последующего DELETE.
    let (s_clr, _) = h
        .post("/api/m/freevpn/config", &json!({"warpApiRoute": null}))
        .await;
    assert_eq!(s_clr, 200);

    // В ядре остался orphan_own (без записи в tunnelAccounts), но t-ownaaa удалён -> delete 200.
    h.fake.rule("GET", "/tunnels", 200, json!([orphan_own]));
    let mut events_rx = h.hits("POST", "/events");
    let (s_del, del) = h.post("/api/m/freevpn/account/delete", &json!({})).await;
    assert_eq!((s_del, del["deleted"].as_bool()), (200, Some(true)));
    wait_event_reason(&mut events_rx, "account_retired").await;
    let del_call = fs.calls().into_iter().last().unwrap();
    assert_eq!(del_call["method"], "DELETE");
    assert!(
        del_call.get("interface").is_none() || del_call["interface"].is_null(),
        "после сброса warpApiRoute запрос DELETE не должен привязываться к старому маршруту: {del_call}"
    );
    let disk_after_del: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert!(
        disk_after_del.pending_retire.is_empty(),
        "после успешного DELETE удалённый аккаунт убирается из pendingRetire"
    );

    assert_eq!(m.stop().await, exit::OK);
}

// Тесты выделенного аккаунта при создании: reuseAccount=false через HTTP, отказ ядра с откатом,
// неопределённый отказ (оба исхода, игнорирование чужих туннелей без `createdBy == "freevpn"`,
// хвост pendingCreate без ложного 409) и восстановление после падения (включая переименованный туннель).
#[tokio::test]
async fn freevpn_apply_create_dedicated_rollback_ambiguous_and_crash_recovery() {
    let mut h = H::new("fv-ded-http").await;
    let reg_seq = Arc::new(AtomicUsize::new(0));
    let reg_seq_in = reg_seq.clone();
    let fs = FetchServer::install(&mut h, move |req| {
        let m = req["method"].as_str().unwrap_or("");
        let url = req["url"].as_str().unwrap_or("");
        match m {
            "POST" if url.ends_with("/reg") => {
                let n = reg_seq_in.fetch_add(1, Ordering::Relaxed) + 1;
                (200, reg_ok_json(&format!("ded-{n}"), &format!("tok-{n}")))
            }
            "PUT" => (200, "{}".to_owned()),
            "GET" => (
                200,
                json!({"account_type": "unlimited", "warp_plus": true, "quota": 500}).to_string(),
            ),
            "DELETE" => (204, String::new()),
            _ => (200, "{}".to_owned()),
        }
    });

    let mut primary = sample_acct("prim-1", "tok-p1", [61u8; 32]);
    primary.warp_plus = true;
    primary.account_type = "unlimited".to_owned();
    primary.license = "PAID-KEY-1".to_owned();
    let init = ModuleData {
        account: Some(primary.clone()),
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();

    // 1. Успешный reuseAccount=false через HTTP (с переносом лицензии и сборкой CreateBody напрямую).
    let mut post_hits = h.hits("POST", "/tunnels");
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-dedaaa"}));

    let m = h.started().await;
    let (s1, v1) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.1:2408",
                "colo": "HEL",
                "mode": "kernel",
                "protocol": "awg",
                "reuseAccount": false
            }),
        )
        .await;
    assert_eq!(s1, 200);
    assert_eq!(v1["tunnelId"], "t-dedaaa");
    assert_eq!(v1["name"], "WARP HEL");
    assert_eq!(v1["accountReused"], false);
    assert!(v1.get("warnings").is_none());
    let create_req = recv_timeout(&mut post_hits, "POST /tunnels").await;
    assert_ne!(
        create_req.body["interface"]["privateKey"],
        primary.private_key,
        "при reuseAccount=false туннель получает отдельный ключ"
    );
    assert_eq!(create_req.body["backend"], "kernel");
    assert_eq!(create_req.body["enabled"], true, "созданный по кнопке туннель сразу включён");
    let (_st_s, st1) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st1["tunnelAccounts"][0]["tunnelId"], "t-dedaaa");
    assert_eq!(st1["tunnelAccounts"][0]["account"]["id"], "ded-1");
    assert_eq!(st1["tunnelAccounts"][0]["account"]["warpPlus"], true);

    // 2. Определённый отказ ядра (400) -> откат временной регистрации через DELETE /reg/ded-2.
    let tun1 = tunnel_json("t-dedaaa", "WARP HEL", "162.159.192.1:2408", Some("freevpn"));
    h.fake.rule("GET", "/tunnels", 200, json!([tun1.clone()]));
    h.fake.rule(
        "POST",
        "/tunnels",
        400,
        json!({"code": "invalid_body", "message": "bad tunnel"}),
    );
    let (s2, v2) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.2:2408",
                "mode": "kernel",
                "reuseAccount": false
            }),
        )
        .await;
    assert_eq!((s2, v2["code"].as_str()), (400, Some("freevpn.router_refused")));
    assert!(
        fs.calls()
            .iter()
            .any(|c| c["method"] == "DELETE" && c["url"].as_str().unwrap().ends_with("/reg/ded-2")),
        "при определённом отказе ядра временная регистрация должна быть снята"
    );
    let disk_after_400: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert!(
        disk_after_400.pending_create.is_none(),
        "при определённом отказе ядра pendingCreate должен быть снят с диска"
    );

    // 3. Неопределённый отказ ядра (500), но туннель появился в ядре (переименованный пользователем),
    //    причём в списке ядра ПЕРЕД ним стоят чужие туннели (без createdBy и от другого модуля).
    let fake_amb = h.fake.clone();
    let tun1_amb = tun1.clone();
    h.fake.on("POST", "/tunnels", move |_| {
        let foreign_manual =
            tunnel_json("t-forgnx", "Manual New", "198.51.100.11:51820", None);
        let foreign_other_mod =
            tunnel_json("t-hellox", "Other Module", "198.51.100.12:51820", Some("hello"));
        let created_renamed =
            tunnel_json("t-ambiga", "Renamed Immediately", "1.2.3.4:51820", Some("freevpn"));
        fake_amb.rule(
            "GET",
            "/tunnels",
            200,
            json!([tun1_amb.clone(), foreign_manual, foreign_other_mod, created_renamed]),
        );
    });
    h.fake.rule(
        "POST",
        "/tunnels",
        500,
        json!({"code": "internal", "message": "timeout"}),
    );
    let post_count_before = h
        .fake
        .requests()
        .iter()
        .filter(|r| r.method == "POST" && r.path == "/tunnels")
        .count();
    let (s3, v3) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.3:2408",
                "mode": "kernel",
                "reuseAccount": false
            }),
        )
        .await;
    assert_eq!(s3, 200);
    assert_eq!(v3["tunnelId"], "t-ambiga");
    let post_count_after = h
        .fake
        .requests()
        .iter()
        .filter(|r| r.method == "POST" && r.path == "/tunnels")
        .count();
    assert_eq!(
        post_count_after - post_count_before,
        1,
        "при неопределённом сбое повторного POST /tunnels быть не должно"
    );
    assert!(
        !fs.calls()
            .iter()
            .any(|c| c["method"] == "DELETE" && c["url"].as_str().unwrap().ends_with("/reg/ded-3")),
        "созданный туннель найден — его регистрацию снимать нельзя"
    );
    assert_eq!(m.stop().await, exit::OK);

    // 4. Неопределённый отказ ядра (500), наш туннель НЕ появился, но в ядре есть чужие туннели
    //    (createdBy=None и createdBy="hello") -> чужие не захватываются, откат DELETE;
    //    а затем 500 на POST и 500 на GET -> хвост pendingCreate сводится следующим POST /apply без 409.
    let mut h2 = H::new("fv-amb-none").await;
    let reg_seq2 = Arc::new(AtomicUsize::new(0));
    let reg_seq2_in = reg_seq2.clone();
    let (del_amb2_tx, mut del_amb2_rx) = mpsc::unbounded_channel::<()>();
    let fs2 = FetchServer::install(&mut h2, move |req| match req["method"].as_str().unwrap_or("") {
        "POST" => {
            let n = reg_seq2_in.fetch_add(1, Ordering::Relaxed) + 1;
            (200, reg_ok_json(&format!("amb-{n}"), &format!("tok-a{n}")))
        }
        "DELETE" => {
            if req["url"].as_str().is_some_and(|u| u.ends_with("/reg/amb-2")) {
                let _ = del_amb2_tx.send(());
            }
            (204, String::new())
        }
        _ => (200, "{}".to_owned()),
    });
    std::fs::write(
        h2.data(),
        serde_json::to_vec_pretty(&ModuleData {
            account: Some(sample_acct("p2", "tp2", [62u8; 32])),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    let foreign_tunnels = json!([
        tunnel_json("t-forgn6", "User Created", "198.51.100.1:51820", None),
        tunnel_json("t-other6", "Other Mod", "198.51.100.2:51820", Some("hello")),
    ]);
    // В начальном GET /tunnels чужих ещё нет — они появляются во время POST /tunnels,
    // поэтому не попадают в known_ids и по-настоящему проверяют фильтр `createdBy == "freevpn"`.
    h2.fake.rule("GET", "/tunnels", 200, json!([]));
    h2.fake.rule(
        "POST",
        "/tunnels",
        500,
        json!({"code": "internal", "message": "boom"}),
    );
    let post_step2 = Arc::new(AtomicUsize::new(0));
    let fake_h2 = h2.fake.clone();
    let foreign_on_post = foreign_tunnels.clone();
    h2.fake.on("POST", "/tunnels", move |_| {
        let step = post_step2.fetch_add(1, Ordering::SeqCst);
        if step == 0 {
            fake_h2.rule("GET", "/tunnels", 200, foreign_on_post.clone());
        } else if step == 1 {
            fake_h2.rule(
                "GET",
                "/tunnels",
                500,
                json!({"code": "internal", "message": "still down"}),
            );
        }
    });
    let m2 = h2.started().await;
    let (s4, v4) = h2
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.4:2408",
                "mode": "kernel",
                "reuseAccount": false
            }),
        )
        .await;
    assert_eq!(
        (s4, v4["code"].as_str()),
        (502, Some("freevpn.tunnels_unavailable"))
    );
    assert!(
        fs2.calls()
            .iter()
            .any(|c| c["method"] == "DELETE" && c["url"].as_str().unwrap().ends_with("/reg/amb-1")),
        "туннель не появился при перечитывании — временная регистрация должна откатиться"
    );
    let disk_after_amb1: ModuleData =
        serde_json::from_slice(&std::fs::read(h2.data()).unwrap()).unwrap();
    assert!(
        disk_after_amb1.owned.is_empty() && disk_after_amb1.tunnel_accounts.is_empty(),
        "чужие туннели без createdBy=freevpn не должны захватываться при поиске создания"
    );

    // Отказ POST 500 + GET 500 -> pendingCreate остаётся, но следующий /apply сводит его без 409.
    let (s5, _) = h2
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.5:2408",
                "mode": "kernel",
                "reuseAccount": false
            }),
        )
        .await;
    assert_eq!(s5, 502);
    let disk_mid: ModuleData =
        serde_json::from_slice(&std::fs::read(h2.data()).unwrap()).unwrap();
    assert_eq!(
        disk_mid.pending_create.as_ref().map(|p| p.account.id.as_str()),
        Some("amb-2")
    );

    // Ядро ожило (туннель так и не создался, чужие остались): следующее /apply сводит хвост amb-2 без 409.
    h2.fake.rule("GET", "/tunnels", 200, foreign_tunnels);
    h2.fake.rule("POST", "/tunnels", 201, json!({"id": "t-recaac"}));
    let (s6, v6) = h2
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.6:2408",
                "mode": "kernel",
                "reuseAccount": false
            }),
        )
        .await;
    assert_eq!(s6, 200, "хвост pendingCreate не должен давать вечный 409: {v6}");
    assert_eq!(v6["tunnelId"], "t-recaac");
    recv_timeout(&mut del_amb2_rx, "DELETE /reg/amb-2 при сведении хвоста").await;
    assert_eq!(m2.stop().await, exit::OK);
    assert!(
        fs2.calls()
            .iter()
            .any(|c| c["method"] == "DELETE" && c["url"].as_str().unwrap().ends_with("/reg/amb-2")),
        "брошенный хвост amb-2 должен сняться при сведении"
    );

    // 5. Восстановление после падения (старт модуля с pendingCreate на диске):
    //    Подслучай A: туннель был создан до падения и переименован пользователем; перед ним в списке
    //    ядра стоит чужой туннель без createdBy, который обязан быть проигнорирован.
    let mut h3 = H::new("fv-crash-rec").await;
    let fifo_c = h3.d.join("crash.fifo");
    let mut tap_c = FifoTap::new(&fifo_c);
    h3.install_fake_fetch(&format!(
        "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" > '{}'\nprintf '{{\"status\":204,\"headers\":{{}}}}\\n'\n",
        fifo_c.display()
    ));
    let crashed_acct = sample_acct("crash-ok", "tok-crash-ok", [63u8; 32]);
    std::fs::write(
        h3.data(),
        serde_json::to_vec_pretty(&ModuleData {
            account: Some(sample_acct("prim-c", "tok-pc", [64u8; 32])),
            owned: vec!["t-oldaaa".into()],
            pending_create: Some(PendingCreate {
                account: crashed_acct,
                temp_created: true,
            }),
            places: [("t-oldaaa".to_owned(), unknown_place("162.159.192.1:2408"))].into(),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    let mut renamed =
        tunnel_json("t-renamd", "User Renamed It", "198.51.100.9:51820", Some("freevpn"));
    renamed["enabled"] = json!(false);
    // Создан с сервером в Домодедово: этого города в списке проверки нет.
    renamed["check"]["settings"]["excludeColos"] = json!(["LED"]);
    h3.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([
            tunnel_json("t-oldaaa", "Old", "162.159.192.1:2408", Some("freevpn")),
            tunnel_json("t-forgn5", "Foreign First", "198.51.100.8:51820", None),
            renamed,
        ]),
    );
    let m3 = h3.started().await;
    let (_s, st3) = h3.get("/api/m/freevpn/state").await;
    assert!(st3["owned"].as_array().unwrap().contains(&json!("t-renamd")));
    assert!(!st3["owned"].as_array().unwrap().contains(&json!("t-forgn5")));
    assert_eq!(st3["tunnelAccounts"][0]["tunnelId"], "t-renamd");
    assert_eq!(disk_json(&h3)["places"]["t-renamd"]["colo"], "DME");
    assert_eq!(st3["tunnelAccounts"][0]["account"]["id"], "crash-ok");
    assert_eq!(m3.stop().await, exit::OK);
    assert!(
        tap_c.rx.try_recv().is_err(),
        "переименованный созданный туннель не должен считаться брошенным"
    );
    assert!(
        h3.fake
            .requests()
            .iter()
            .all(|r| r.method == "GET" || !r.path.starts_with("/tunnels")),
        "найденный по createdBy туннель пользователь успел выключить — модуль его не трогает"
    );

    //    Подслучай B: нашего туннеля в ядре нет (есть только чужие) -> чужой не захватывается,
    //    брошенная регистрация снимается после POST /ready.
    let mut h4 = H::new("fv-crash-aban").await;
    let fifo_a = h4.d.join("aban.fifo");
    let mut tap_a = FifoTap::new(&fifo_a);
    h4.install_fake_fetch(&format!(
        "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" > '{}'\nprintf '{{\"status\":204,\"headers\":{{}}}}\\n'\n",
        fifo_a.display()
    ));
    std::fs::write(
        h4.data(),
        serde_json::to_vec_pretty(&ModuleData {
            pending_create: Some(PendingCreate {
                account: sample_acct("crash-lost", "tok-lost", [65u8; 32]),
                temp_created: true,
            }),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    h4.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([
            tunnel_json("t-forgn7", "Foreign Only", "198.51.100.7:51820", None),
            tunnel_json("t-other7", "Other Mod", "198.51.100.17:51820", Some("hello")),
        ]),
    );
    let m4 = h4.started().await;
    let del_req = tap_a.next_request().await;
    assert_eq!(del_req["method"], "DELETE");
    assert!(del_req["url"].as_str().unwrap().ends_with("/reg/crash-lost"));
    let (_s4, st4) = h4.get("/api/m/freevpn/state").await;
    assert_eq!(st4["owned"], json!([]));
    assert_eq!(st4["tunnelAccounts"], json!([]));
    assert_eq!(m4.stop().await, exit::OK);
}

// Обрыв HTTP-соединения клиентом во время запроса к Cloudflare НЕ прерывает
// регистрацию, перевыпуск ключа (PATCH) и создание туннеля — задачи в tokio::spawn
// доводят запись до конца (ожидание строго по событиям, без `sleep`).
#[tokio::test]
async fn freevpn_client_disconnect_completes_mutations() {
    let mut h = H::new("fv-disconn").await;
    let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<(String, String)>();
    let (release_tx_init, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let reg_n = Arc::new(AtomicUsize::new(0));
    let reg_n_in = reg_n.clone();

    let fs = FetchServer::install(&mut h, move |req| {
        let method = req["method"].as_str().unwrap_or("").to_owned();
        let url = req["url"].as_str().unwrap_or("").to_owned();
        if method == "DELETE" {
            return (204, String::new());
        }
        let _ = entered_tx.send((method.clone(), url));
        let _ = release_rx.lock().unwrap().recv();
        if method == "PATCH" {
            (204, String::new())
        } else {
            let n = reg_n_in.fetch_add(1, Ordering::Relaxed) + 1;
            (200, reg_ok_json(&format!("surv-{n}"), &format!("tok-s{n}")))
        }
    });
    // `release_tx` объявлен после `fs`, чтобы при любой панике канал закрывался раньше `FetchServer::drop`.
    let release_tx = release_tx_init;

    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-survva"}));
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;
    wait_event_reason(&mut events_rx, "ready").await;

    // 1. Обрыв POST /account/register на пустом слоте: клиент закрывает сокет до ответа Cloudflare.
    let sock1 = h.send_and_hold("/api/m/freevpn/account/register", &json!({})).await;
    let (m1, u1) = recv_timeout(&mut entered_rx, "POST /reg").await;
    assert_eq!(m1, "POST");
    assert!(u1.ends_with("/reg"));
    drop(sock1);
    let (s_ping1, _) = h.get("/api/m/freevpn/status").await;
    assert_eq!(s_ping1, 200);
    release_tx.send(()).unwrap();
    wait_event_reason(&mut events_rx, "account_registered").await;

    let (s_st, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s_st, 200);
    assert_eq!(st["account"]["id"], "surv-1");
    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    let old_acct = disk.account.unwrap();
    assert_eq!(old_acct.token, "tok-s1");
    let old_pub = old_acct.public_key.clone();

    // 2. Обрыв POST /account/register {force:true} во время PATCH /reg/{id} (ротация через pendingKey).
    let sock_rot = h
        .send_and_hold("/api/m/freevpn/account/register", &json!({"force": true}))
        .await;
    let (m_rot, u_rot) = recv_timeout(&mut entered_rx, "PATCH /reg/surv-1").await;
    assert_eq!(m_rot, "PATCH");
    assert!(u_rot.ends_with("/reg/surv-1"));
    let disk_pre_patch: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(
        disk_pre_patch.account.unwrap().public_key,
        old_pub,
        "рабочий аккаунт не должен перезаписываться до подтверждения PATCH"
    );
    let pk_mid = disk_pre_patch
        .pending_key
        .expect("новый ключ обязан быть записан в pendingKey до PATCH");
    assert_ne!(pk_mid.public_key, old_pub);
    drop(sock_rot);
    let (s_ping_rot, _) = h.get("/api/m/freevpn/status").await;
    assert_eq!(s_ping_rot, 200);
    release_tx.send(()).unwrap();
    wait_event_reason(&mut events_rx, "account_registered").await;

    let patch_call = fs
        .calls()
        .into_iter()
        .find(|c| c["method"] == "PATCH")
        .expect("запрос PATCH /reg/surv-1");
    let patch_body: Value = serde_json::from_str(patch_call["body"].as_str().unwrap()).unwrap();
    let expected_rot_pub = patch_body["key"].as_str().unwrap().to_owned();
    let disk_after_rot: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    let rot_acct = disk_after_rot.account.unwrap();
    assert_eq!(rot_acct.id, "surv-1");
    assert_eq!(rot_acct.public_key, expected_rot_pub);
    assert_ne!(rot_acct.public_key, old_pub);
    assert!(disk_after_rot.pending_key.is_none());

    // 3. Обрыв POST /apply (create, reuseAccount=false): клиент закрывает сокет во время POST /reg.
    let sock2 = h
        .send_and_hold(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.1:2408",
                "mode": "kernel",
                "reuseAccount": false
            }),
        )
        .await;
    let (m2, u2) = recv_timeout(&mut entered_rx, "POST /reg create").await;
    assert_eq!(m2, "POST");
    assert!(u2.ends_with("/reg"));
    drop(sock2);
    let (s_ping2, _) = h.get("/api/m/freevpn/status").await;
    assert_eq!(s_ping2, 200);
    release_tx.send(()).unwrap();
    wait_event_reason(&mut events_rx, "apply_create").await;

    let (_, st2) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st2["owned"], json!(["t-survva"]));
    assert_eq!(st2["tunnelAccounts"][0]["account"]["id"], "surv-2");

    // Следующий POST /apply работает штатно и НЕ отвечает 409.
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([tunnel_json("t-survva", "WARP", "162.159.192.1:2408", Some("freevpn"))]),
    );
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-survv2"}));
    release_tx.send(()).unwrap();
    let (s_next, v_next) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.2:2408",
                "mode": "kernel",
                "reuseAccount": false
            }),
        )
        .await;
    assert_eq!(s_next, 200);
    assert_eq!(v_next["tunnelId"], "t-survv2");

    assert_eq!(m.stop().await, exit::OK);
}
