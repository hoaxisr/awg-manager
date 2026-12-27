//! Занятость, остановка и защита идущих операций.

use super::*;

// B46, B50: вычистка нормализованного `relayUrl` (с `/v0a4005` при завершающем `/`) из ошибок
// операции «Получить WARP» + отклонение всех HTTP-мутаций `account/*` и `apply create` кодом
// `409 freevpn.scanner_busy` во время активной операции.
#[tokio::test]
async fn get_warp_redacts_normalized_relay_url_and_blocks_account_mutations_via_http() {
    let mut h = H::new("fv-gw-priv-http").await;
    let raw_relay = "https://relay.example.org/top-secret-path/";
    let norm_relay = "https://relay.example.org/top-secret-path/v0a4005";

    h.install_fake_fetch(&format!(
        "#!/bin/sh\nread -r _line\nprintf 'connect failed to %s/reg (raw %s)\\n' '{}' '{}' >&2\nexit 10\n",
        norm_relay,
        raw_relay,
    ));
    h.install_fake_warpscout(
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"done\",\"scanned\":0,\"hits\":0}\\n'\n",
    );
    h.fake.rule("GET", "/tunnels", 200, json!([]));

    let m = h.started().await;
    let mut events_rx = h.hits("POST", "/events");

    // 1. Ошибка сети, содержащая нормализованный и сырой relayUrl, полностью редактируется.
    let (s_start, _) = h
        .post(
            "/api/m/freevpn/get-warp/start",
            &json!({"relayUrl": raw_relay}),
        )
        .await;
    assert_eq!(s_start, 200);
    loop {
        let ev = recv_timeout(&mut events_rx, "событие get_warp_finished").await;
        if ev.body["resource"] == RESOURCE_STATE && ev.body["reason"] == "get_warp_finished" {
            break;
        }
    }
    let (s_st, st_fail) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s_st, 200);
    assert_eq!(st_fail["getWarp"]["stage"], "failed");
    assert_eq!(st_fail["getWarp"]["failedStage"], "account");
    let err_msg = st_fail["getWarp"]["error"].as_str().unwrap();
    assert!(
        err_msg.contains("<redacted>"),
        "ожидалась замена relayUrl на <redacted>: {err_msg}"
    );
    assert!(
        !err_msg.contains("relay.example.org")
            && !err_msg.contains("top-secret-path")
            && !err_msg.contains("/v0a4005"),
        "нормализованный или сырой relayUrl утёк в ошибку: {err_msg}"
    );
    assert_eq!(m.stop().await, exit::OK);

    // 2. Во время активного get-warp все мутации account/* и apply(create) отклоняются 409 scanner_busy.
    let mut h2 = H::new("fv-gw-busy-http").await;
    let (busy_fifo, busy_rw) = h2.d.pipe("gw-http-busy.fifo");

    h2.install_fake_fetch("#!/bin/sh\nread -r _line\nexit 10\n");
    h2.install_fake_warpscout(&format!(
        "#!/bin/sh\ncat >/dev/null\nprintf 'BUSY_HTTP\\n' > '{}'\nprintf '{{\"type\":\"start\",\"total\":5}}\\n'\nexec sleep 30\n",
        busy_fifo.display(),
    ));
    let primary = sample_acct("gw-busy-prim", "tok-busy-prim", [77u8; 32]);
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary.clone()),
        ..ModuleData::default()
    };
    std::fs::write(h2.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    h2.fake.rule("GET", "/tunnels", 200, json!([]));

    let m2 = h2.started().await;
    let (s_go, _) = h2
        .post(
            "/api/m/freevpn/get-warp/start",
            &json!({"endpoints": ["162.159.192.6:2408"]}),
        )
        .await;
    assert_eq!(s_go, 200);
    assert_eq!(pipe_line(busy_rw).await, "BUSY_HTTP");

    for (path, body) in [
        ("/api/m/freevpn/account/register", json!({"force": true})),
        (
            "/api/m/freevpn/account/import",
            json!({"raw": format!("[Interface]\nPrivateKey = {}\nAddress = 172.16.0.2/32\n[Peer]\nPublicKey = {WARP_PEER_PUBLIC_KEY}\nEndpoint = 162.159.192.1:2408\n", primary.private_key)}),
        ),
        (
            "/api/m/freevpn/account/license",
            json!({"license": "AAAA-BBBB-CCCC"}),
        ),
        (
            "/api/m/freevpn/account/address",
            json!({"address": "172.16.0.9"}),
        ),
        ("/api/m/freevpn/account/delete", json!({})),
        (
            "/api/m/freevpn/apply",
            json!({"action": "create", "mode": "kernel", "endpoint": "162.159.192.6:2408", "protocol": "awg", "reuseAccount": true}),
        ),
    ] {
        let (code, resp) = h2.post(path, &body).await;
        assert_eq!(
            code, 409,
            "ожидался 409 на {path} во время get-warp, получено {code}: {resp}"
        );
        assert_eq!(resp["code"], "freevpn.scanner_busy", "{path}: {resp}");
    }

    let (s_stop, stop_body) = h2.post("/api/m/freevpn/get-warp/stop", &json!({})).await;
    assert_eq!(s_stop, 200);
    assert_eq!(stop_body["stopped"], true);

    assert_eq!(m2.stop().await, exit::OK);
}

// B25, B34, B48: HTTP-ручки `/scan/stop`, `/find-junk/stop` и `/get-warp/stop` принимают
// необязательное поле `runId`; устаревший `runId` не останавливает новый активный прогон и не
// снимает защиту его ключа, а совпадающий `runId` останавливает прогон штатно.
#[tokio::test]
async fn freevpn_stop_endpoints_respect_optional_run_id() {
    let mut h = H::new("fv-stop-runid").await;
    let (ready_fifo, ready_rw) = h.d.pipe("stop-runid-ready.fifo");
    let ready_reader = Arc::new(Mutex::new(BufReader::new(ready_rw)));

    h.install_fake_fetch("#!/bin/sh\nread -r _line\nexit 10\n");
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\ncat >/dev/null\nprintf 'READY\\n' > '{}'\nprintf '{{\"type\":\"start\",\"total\":3}}\\n'\nexec sleep 30\n",
        ready_fifo.display(),
    ));
    let primary = sample_acct("stop-rid-prim", "tok-stop-rid", [81u8; 32]);
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary),
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    h.fake.rule("GET", "/tunnels", 200, json!([]));

    let m = h.started().await;

    let wait_ready = |reader: Arc<Mutex<BufReader<std::fs::File>>>| async move {
        let line = tokio::task::spawn_blocking(move || {
            let mut s = String::new();
            let _ = reader.lock().unwrap().read_line(&mut s);
            s
        })
        .await
        .unwrap();
        assert_eq!(line.trim(), "READY");
    };

    // 1. /scan/stop с устаревшим runId не трогает новый прогон и защиту ключа.
    let (code, s1) = h
        .post(
            "/api/m/freevpn/scan/start",
            &json!({"endpoints": ["162.159.192.6:2408"]}),
        )
        .await;
    assert_eq!(code, 200, "scan1: {s1}");
    let r1 = s1["runId"].as_u64().unwrap();
    wait_ready(ready_reader.clone()).await;
    let (code, _) = h
        .post("/api/m/freevpn/scan/stop", &json!({"runId": r1}))
        .await;
    assert_eq!(code, 200);

    let (code, s2) = h
        .post(
            "/api/m/freevpn/scan/start",
            &json!({"endpoints": ["162.159.192.6:2408"]}),
        )
        .await;
    assert_eq!(code, 200, "scan2: {s2}");
    let r2 = s2["runId"].as_u64().unwrap();
    assert!(r2 > r1);
    wait_ready(ready_reader.clone()).await;

    let (code, body) = h
        .post("/api/m/freevpn/scan/stop", &json!({"runId": r1}))
        .await;
    assert_eq!(code, 200);
    assert_eq!(body["stopped"], true);

    let (_, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["scanner"]["running"], true, "новый скан не должен был остановиться: {st}");
    assert_eq!(st["scanner"]["runId"], r2);
    let (del_code, del_body) = h.post("/api/m/freevpn/account/delete", &json!({})).await;
    assert_eq!(del_code, 409, "ключ активного скана должен оставаться защищённым: {del_body}");
    assert_eq!(del_body["code"], "freevpn.key_in_use");

    let (code, _) = h
        .post("/api/m/freevpn/scan/stop", &json!({"runId": r2}))
        .await;
    assert_eq!(code, 200);
    let (_, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["scanner"]["running"], false);
    assert_eq!(st["scanner"]["aborted"], true);

    // 2. /find-junk/stop с устаревшим runId не останавливает новый прогон.
    let (code, fj1) = h
        .post(
            "/api/m/freevpn/find-junk/start",
            &json!({"maxAttempts": 1, "perSubnet": 1}),
        )
        .await;
    assert_eq!(code, 200, "fj1: {fj1}");
    let fj_r1 = fj1["runId"].as_u64().unwrap();
    wait_ready(ready_reader.clone()).await;
    let (code, _) = h
        .post("/api/m/freevpn/find-junk/stop", &json!({"runId": fj_r1}))
        .await;
    assert_eq!(code, 200);

    let (code, fj2) = h
        .post(
            "/api/m/freevpn/find-junk/start",
            &json!({"maxAttempts": 1, "perSubnet": 1}),
        )
        .await;
    assert_eq!(code, 200, "fj2: {fj2}");
    let fj_r2 = fj2["runId"].as_u64().unwrap();
    assert!(fj_r2 > fj_r1);
    wait_ready(ready_reader.clone()).await;

    let (code, _) = h
        .post("/api/m/freevpn/find-junk/stop", &json!({"runId": fj_r1}))
        .await;
    assert_eq!(code, 200);
    let (_, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["findJunk"]["running"], true, "новый find-junk не должен остановиться: {st}");
    assert_eq!(st["findJunk"]["runId"], fj_r2);

    let (code, _) = h
        .post("/api/m/freevpn/find-junk/stop", &json!({"runId": fj_r2}))
        .await;
    assert_eq!(code, 200);
    let (_, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["findJunk"]["running"], false);
    assert_eq!(st["findJunk"]["aborted"], true);

    // 3. /get-warp/stop с устаревшим runId не останавливает новую операцию.
    let (code, gw1) = h
        .post(
            "/api/m/freevpn/get-warp/start",
            &json!({"endpoints": ["162.159.192.6:2408"]}),
        )
        .await;
    assert_eq!(code, 200, "gw1: {gw1}");
    let gw_r1 = gw1["runId"].as_u64().unwrap();
    wait_ready(ready_reader.clone()).await;
    let (code, _) = h
        .post("/api/m/freevpn/get-warp/stop", &json!({"runId": gw_r1}))
        .await;
    assert_eq!(code, 200);

    let (code, gw2) = h
        .post(
            "/api/m/freevpn/get-warp/start",
            &json!({"endpoints": ["162.159.192.6:2408"]}),
        )
        .await;
    assert_eq!(code, 200, "gw2: {gw2}");
    let gw_r2 = gw2["runId"].as_u64().unwrap();
    assert!(gw_r2 > gw_r1);
    wait_ready(ready_reader.clone()).await;

    let (code, _) = h
        .post("/api/m/freevpn/get-warp/stop", &json!({"runId": gw_r1}))
        .await;
    assert_eq!(code, 200);
    let (_, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["getWarp"]["running"], true, "новый get-warp не должен остановиться: {st}");
    assert_eq!(st["getWarp"]["runId"], gw_r2);

    let (code, _) = h
        .post("/api/m/freevpn/get-warp/stop", &json!({"runId": gw_r2}))
        .await;
    assert_eq!(code, 200);
    let (_, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["getWarp"]["running"], false);

    assert_eq!(m.stop().await, exit::OK);
}

// B62: если неудачная попытка регистрации `scanAccount` не смогла откатить промежуточную
// регистрацию и записала её в `pendingRetire`, фоновая задача `retire_worker` будится сразу
// без ожидания перезапуска модуля или нового события ядра.
#[tokio::test]
async fn freevpn_scan_account_abandoned_attempt_wakes_retire_worker() {
    let mut h = H::new("fv-scan-retire-wake").await;
    let post_count = Arc::new(AtomicUsize::new(0));
    let del_count = Arc::new(AtomicUsize::new(0));
    let post_c = post_count.clone();
    let del_c = del_count.clone();

    let fetch = FetchServer::install(&mut h, move |req| {
        let method = req["method"].as_str().unwrap_or("");
        let url = req["url"].as_str().unwrap_or("");
        if method == "POST" && url.ends_with("/reg") {
            let n = post_c.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 {
                (200, reg_disabled_json("abandoned-scan-1", "tok-abandoned-1"))
            } else {
                (503, String::new())
            }
        } else if method == "PATCH" && url.ends_with("/reg/abandoned-scan-1") {
            (503, String::new())
        } else if method == "DELETE" && url.ends_with("/reg/abandoned-scan-1") {
            let n = del_c.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 {
                // Первая попытка отката внутри register_persisted_slot падает -> уходит в pendingRetire.
                (503, String::new())
            } else {
                // Пробуждённый retire_worker снимает запись.
                (204, String::new())
            }
        } else {
            (500, String::new())
        }
    });

    h.install_fake_warpscout(
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"done\",\"scanned\":0,\"hits\":0}\\n'\n",
    );

    let primary = sample_acct("scan-wake-prim", "tok-scan-wake", [82u8; 32]);
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary.clone()),
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();

    // Два чужих туннеля с ключом primary -> фолбэк запрещён, сканер обязан заводить scanAccount.
    let mut t1 = tunnel_json("t-wakeaa", "ForeignA", "162.159.192.1:2408", None);
    t1["publicKey"] = json!(primary.public_key);
    let mut t2 = tunnel_json("t-wakeab", "ForeignB", "162.159.192.2:2408", None);
    t2["publicKey"] = json!(primary.public_key);
    h.fake.rule("GET", "/tunnels", 200, json!([t1, t2]));

    let m = h.started().await;
    let mut events_rx = h.hits("POST", "/events");

    let (code, body) = h
        .post(
            "/api/m/freevpn/scan/start",
            &json!({"endpoints": ["162.159.192.6:2408"]}),
        )
        .await;
    assert_eq!(code, 409, "ожидался 409 при сбое регистрации scanAccount: {body}");
    assert_eq!(body["code"], "freevpn.key_in_use");

    // Ждём события `account_retired` от немедленно пробуждённого retire_worker (без рестарта).
    loop {
        let ev = recv_timeout(&mut events_rx, "событие account_retired после сбоя scanAccount").await;
        if ev.body["resource"] == RESOURCE_STATE && ev.body["reason"] == "account_retired" {
            break;
        }
    }

    assert!(
        del_count.load(Ordering::SeqCst) >= 2,
        "retire_worker должен был выполнить повторный DELETE для abandoned-scan-1"
    );
    let saved: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert!(
        saved.pending_retire.is_empty(),
        "после пробуждения retire_worker очередь pendingRetire должна опустеть: {:?}",
        saved.pending_retire
    );

    assert_eq!(m.stop().await, exit::OK);
    drop(fetch);
}

// Регрессии п. 4, п. 5, п. 14, п. 15:
// - VLAN WAN (`GigabitEthernet0/Vlan2` -> `eth3.2`) выбирается как default WAN даже при активном
//   WARP-туннеле с `defaultRoute: true`;
// - `POST /apply` (`action="create"`, пустой `addressV4`) подбирает свободный IPv4 (`172.16.0.3/32`),
//   если `172.16.0.2` уже занят другим туннелем;
// - ошибка 400 от ядра возвращается человеку без префикса `code:` (`"bad tunnel"`).
#[tokio::test]
async fn freevpn_vlan_default_wan_ignores_default_route_warp_apply_ipv4_and_clean_error() {
    let mut h = H::new("fv-vlan-apply").await;
    let stdin_log = h.d.join("vlan-scan.jsonl");
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\nbody=$(cat)\nprintf '%s\\n' \"$body\" >> '{}'\nprintf '{{\"type\":\"start\",\"total\":1}}\\n'\nprintf '{{\"type\":\"done\",\"scanned\":1,\"hits\":0,\"elapsed_ms\":10}}\\n'\n",
        stdin_log.display(),
    ));
    let fs = FetchServer::install(&mut h, move |req| {
        let method = req["method"].as_str().unwrap_or("");
        let url = req["url"].as_str().unwrap_or("");
        if method == "POST" && url.ends_with("/reg") {
            (200, reg_ok_json("apply-ip2", "tok-apply-ip2"))
        } else if method == "DELETE" {
            (204, String::new())
        } else {
            (500, String::new())
        }
    });

    let primary = sample_acct("vln-prim", "tok-vln-prim", [83u8; 32]);
    let own_acct = sample_acct("vln-own", "tok-vln-own", [84u8; 32]);
    let own_pub = own_acct.public_key.clone();
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary),
        tunnel_accounts: vec![TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: "t-vlnaaa".into(),
            account: own_acct,
        }],
        owned: vec!["t-vlnaaa".into()],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();

    // Работающий WARP-туннель с defaultRoute=true и адресом 172.16.0.2/32.
    let mut warp_def = tunnel_json("t-vlnaaa", "WARP Def", "162.159.192.1:2408", Some("freevpn"));
    warp_def["link"] = json!({"ndms": "OpkgTun3", "kernel": "opkgtun3"});
    warp_def["publicKey"] = json!(own_pub);
    warp_def["defaultRoute"] = json!(true);
    warp_def["interface"]["addresses"] = json!(["172.16.0.2/32"]);

    h.fake.rule("GET", "/tunnels", 200, json!([warp_def]));
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-vlnaab"}));
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([
            {
                "id": "GigabitEthernet0/Vlan1",
                "type": "Vlan",
                "description": "Home LAN VLAN",
                "state": "up",
                "linkUp": true,
                "conf": "running",
                "address": "",
                "kernel": "eth2.1"
            },
            {
                "id": "GigabitEthernet0/Vlan2",
                "type": "Vlan",
                "description": "ISP VLAN",
                "state": "up",
                "linkUp": true,
                "conf": "running",
                "address": "203.0.113.5",
                "kernel": "eth3.2"
            },
            {
                "id": "OpkgTun3",
                "type": "OpkgTun",
                "description": "WARP Def",
                "state": "up",
                "linkUp": true,
                "conf": "running",
                "address": "172.16.0.2",
                "kernel": "opkgtun3"
            }
        ]),
    );
    // Даже если системный маршрут 0.0.0.0/0 указывает на туннель OpkgTun3, default_wan берёт WAN eth3.2.
    h.fake.rule(
        "GET",
        "/ndms/rci/show/ip/route",
        200,
        json!([
            {"destination": "0.0.0.0/0", "gateway": "", "interface": "OpkgTun3"}
        ]),
    );

    let m = h.started().await;
    let mut events_rx = h.hits("POST", "/events");
    let mut create_hits = h.hits("POST", "/tunnels");

    // 1. Безадресный мостовой LAN-VLAN `eth2.1` не попадает в маршруты, а скан без явного ifname
    //    идёт через ISP VLAN WAN `eth3.2`, а не через defaultRoute WARP `opkgtun3`.
    let (s_tgt, tgt_body) = h.get("/api/m/freevpn/targets").await;
    assert_eq!(s_tgt, 200);
    let route_names: Vec<&str> = tgt_body["routes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["name"].as_str())
        .collect();
    assert!(
        !route_names.contains(&"eth2.1"),
        "безадресный мостовой LAN-VLAN не должен попадать в WAN routes: {route_names:?}"
    );
    assert!(route_names.contains(&"eth3.2"));

    let (s_sc, _) = h
        .post(
            "/api/m/freevpn/scan/start",
            &json!({"endpoints": ["162.159.192.5:2408"]}),
        )
        .await;
    assert_eq!(s_sc, 200);
    wait_event_reason(&mut events_rx, "scan_finished").await;
    let sent: Value = serde_json::from_str(
        std::fs::read_to_string(&stdin_log).unwrap().lines().next().unwrap(),
    )
    .unwrap();
    assert_eq!(sent["ifname"], "eth3.2");

    // 2. `/apply` create без addressV4 при занятом 172.16.0.2/32 подбирает 172.16.0.3/32.
    let (s_ap, ap_body) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "mode": "kernel",
                "endpoint": "162.159.192.9:2408",
                "protocol": "awg",
                "reuseAccount": false
            }),
        )
        .await;
    assert_eq!(s_ap, 200, "apply create: {ap_body}");
    let create_req = recv_timeout(&mut create_hits, "POST /tunnels").await;
    assert_eq!(
        create_req.body["interface"]["addresses"],
        json!(["172.16.0.3/32"])
    );

    // 3. Ошибка 400 от ядра отдаётся без префикса `invalid_body:`.
    h.fake.rule(
        "POST",
        "/tunnels",
        400,
        json!({"code": "invalid_body", "message": "bad tunnel"}),
    );
    let (s_err, err_body) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "mode": "kernel",
                "endpoint": "162.159.192.10:2408",
                "protocol": "awg",
                "reuseAccount": false
            }),
        )
        .await;
    assert_eq!(s_err, 400);
    assert_eq!(err_body["message"], "bad tunnel");

    assert_eq!(m.stop().await, exit::OK);
    drop(fs);
}

// Регрессия п. 6 (`skip_pending_create = false` в `converge` в `module.rs`):
// пока «Получить WARP» находится в стадии `create` (после `POST /reg`, записавшего `pendingCreate`,
// на паузе в `PUT /account`), событие `CoreEvent::TunnelChanged` запускает `converge`.
// Благодаря `skip_pending_create = st.scanner.is_create_in_flight()` `converge` НЕ сносит
// `pendingCreate` в `pendingRetire` и НЕ отправляет `DELETE` — туннель создаётся с живой регистрацией.
#[tokio::test]
async fn freevpn_converge_preserves_in_flight_get_warp_pending_create() {
    let mut h = H::new("fv-conv-in-flight-pc").await;
    let (put_in_tx, put_in_rx) = std::sync::mpsc::channel::<()>();
    let (put_go_tx, put_go_rx) = std::sync::mpsc::channel::<()>();
    let put_in_tx = Arc::new(std::sync::Mutex::new(Some(put_in_tx)));
    let put_go_rx = Arc::new(std::sync::Mutex::new(put_go_rx));
    let del_count = Arc::new(AtomicUsize::new(0));
    let del_c = del_count.clone();

    let fs = FetchServer::install(&mut h, move |req| {
        let method = req["method"].as_str().unwrap_or("");
        let url = req["url"].as_str().unwrap_or("");
        if method == "POST" && url.ends_with("/reg") {
            (200, reg_ok_json("gw-inflight-1", "tok-inflight-1"))
        } else if method == "PUT" && url.ends_with("/reg/gw-inflight-1/account") {
            if let Some(tx) = put_in_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let _ = put_go_rx.lock().unwrap().recv();
            (
                200,
                json!({"account_type": "unlimited", "warp_plus": true}).to_string(),
            )
        } else if method == "GET" && url.ends_with("/reg/gw-inflight-1/account") {
            (
                200,
                json!({"account_type": "unlimited", "warp_plus": true}).to_string(),
            )
        } else if method == "DELETE" {
            del_c.fetch_add(1, Ordering::SeqCst);
            (204, String::new())
        } else {
            (500, String::new())
        }
    });
    // При панике `put_go_tx` обязан сброситься ДО `fs`, чтобы `FetchServer::drop` не завис на `recv()`.
    let put_go_tx = put_go_tx;

    h.install_fake_warpscout(
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"start\",\"total\":1}\\n'\nprintf '{\"type\":\"hit\",\"endpoint\":\"162.159.192.6:2408\",\"handshake_ms\":12,\"ping_ms\":20,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}\\n'\nprintf '{\"type\":\"done\",\"scanned\":1,\"hits\":1,\"elapsed_ms\":10}\\n'\n",
    );

    let mut primary = sample_acct("conv-prim", "tok-conv-prim", [85u8; 32]);
    primary.warp_plus = true;
    primary.account_type = "unlimited".to_owned();
    primary.license = "LIC-CONV-GUARD".to_owned();
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary),
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();

    live_core(&h, "t-cnvaaa", json!([]), |_| true);

    let m = h.started().await;
    let mut events_rx = h.hits("POST", "/events");

    let (s_start, _) = h
        .post(
            "/api/m/freevpn/get-warp/start",
            &json!({"endpoints": ["162.159.192.6:2408"], "reuseAccount": false}),
        )
        .await;
    assert_eq!(s_start, 200);

    // Ждём входа в `PUT /account` — `pendingCreate` уже на диске, а `in_flight_creates > 0`.
    tokio::time::timeout(
        Duration::from_secs(5),
        tokio::task::spawn_blocking(move || put_in_rx.recv().unwrap()),
    )
    .await
    .expect("таймаут ожидания PUT /account")
    .unwrap();

    let mid_disk: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(
        mid_disk.pending_create.as_ref().map(|p| p.account.id.as_str()),
        Some("gw-inflight-1")
    );

    // Провоцируем `converge` через `TunnelChanged` прямо во время in-flight создания туннеля.
    h.fake.emit(CoreEvent::TunnelChanged {
        id: "t-anyaaa".parse().unwrap(),
    });
    wait_event_reason(&mut events_rx, "tunnel_changed").await;

    // Если `skip_pending_create = false`, `converge` снёс бы `pendingCreate` в `pendingRetire`
    // и разбудил `retire_worker` на `DELETE /reg/gw-inflight-1`.
    let after_conv: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(
        after_conv
            .pending_create
            .as_ref()
            .map(|p| p.account.id.as_str()),
        Some("gw-inflight-1"),
        "converge не имеет права трогать активный pendingCreate во время get-warp create"
    );
    assert!(
        after_conv.pending_retire.is_empty(),
        "pendingRetire обязан остаться пустым: {:?}",
        after_conv.pending_retire
    );
    assert_eq!(
        del_count.load(Ordering::SeqCst),
        0,
        "DELETE для активного pendingCreate не должен отправляться"
    );

    // Отпускаем `PUT /account` -> туннель создаётся с неснятой регистрацией.
    put_go_tx.send(()).unwrap();
    wait_event_reason(&mut events_rx, "get_warp_finished").await;

    let (s_st, st_after) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s_st, 200);
    assert_eq!(st_after["getWarp"]["stage"], "done");
    assert_eq!(st_after["getWarp"]["result"]["tunnelId"], "t-cnvaaa");
    assert_eq!(del_count.load(Ordering::SeqCst), 0);

    assert_eq!(m.stop().await, exit::OK);
    drop(fs);
}

// Регрессия F7 (`skip_pending_register = st.scanner.is_reg_in_flight()` в `converge` в `module.rs`):
// пока регистрация `scanAccount` стоит на паузе в `PATCH` (с `pendingRegister` на диске),
// событие `CoreEvent::TunnelChanged` запускает `converge`. `converge` НЕ имеет права переносить
// активный `pendingRegister` в `pendingRetire` или отправлять `DELETE`.
#[tokio::test]
async fn freevpn_converge_preserves_in_flight_scan_account_pending_register() {
    let mut h = H::new("fv-conv-in-flight-pr").await;
    let (patch_in_tx, patch_in_rx) = std::sync::mpsc::channel::<()>();
    let (patch_go_tx, patch_go_rx) = std::sync::mpsc::channel::<()>();
    let patch_in_tx = Arc::new(std::sync::Mutex::new(Some(patch_in_tx)));
    let patch_go_rx = Arc::new(std::sync::Mutex::new(patch_go_rx));
    let del_count = Arc::new(AtomicUsize::new(0));
    let del_c = del_count.clone();

    let fs = FetchServer::install(&mut h, move |req| {
        let method = req["method"].as_str().unwrap_or("");
        let url = req["url"].as_str().unwrap_or("");
        if method == "POST" && url.ends_with("/reg") {
            (200, reg_disabled_json("sc-inflight-1", "tok-sc-inflight-1"))
        } else if method == "PATCH" && url.ends_with("/reg/sc-inflight-1") {
            if let Some(tx) = patch_in_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let _ = patch_go_rx.lock().unwrap().recv();
            (200, reg_ok_json("sc-inflight-1", "tok-sc-inflight-1"))
        } else if method == "DELETE" {
            del_c.fetch_add(1, Ordering::SeqCst);
            (204, String::new())
        } else {
            (500, String::new())
        }
    });
    // При панике `patch_go_tx` обязан сброситься ДО `fs`, чтобы `FetchServer::drop` не завис на `recv()`.
    let patch_go_tx = patch_go_tx;

    h.install_fake_warpscout(
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"done\",\"scanned\":0,\"hits\":0}\\n'\n",
    );

    let primary = sample_acct("conv-pr-prim", "tok-conv-pr-prim", [86u8; 32]);
    let primary_pub = primary.public_key.clone();
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary.clone()),
        tunnel_accounts: vec![TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: "t-cpraaa".into(),
            account: primary,
        }],
        owned: vec!["t-cpraaa".into()],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();

    let mut own_tun = tunnel_json("t-cpraaa", "WARP Busy", "162.159.192.1:2408", Some("freevpn"));
    own_tun["publicKey"] = json!(primary_pub);
    own_tun["defaultRoute"] = json!(false);
    h.fake.rule("GET", "/tunnels", 200, json!([own_tun]));

    let m = h.started().await;
    let mut events_rx = h.hits("POST", "/events");

    let mut scan_conn = h
        .send_and_hold(
            "/api/m/freevpn/scan/start",
            &json!({"endpoints": ["162.159.192.6:2408"]}),
        )
        .await;

    tokio::time::timeout(
        Duration::from_secs(5),
        tokio::task::spawn_blocking(move || patch_in_rx.recv().unwrap()),
    )
    .await
    .expect("таймаут ожидания PATCH scanAccount")
    .unwrap();

    let mid: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(
        mid.pending_register.as_ref().map(|p| p.id.as_str()),
        Some("sc-inflight-1")
    );

    h.fake.emit(CoreEvent::TunnelChanged {
        id: "t-cpraaa".parse().unwrap(),
    });
    wait_event_reason(&mut events_rx, "tunnel_changed").await;

    let after_conv: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(
        after_conv.pending_register.as_ref().map(|p| p.id.as_str()),
        Some("sc-inflight-1"),
        "converge не имеет права сносить активный pendingRegister во время регистрации scanAccount"
    );
    assert!(
        after_conv.pending_retire.is_empty(),
        "pendingRetire обязан остаться пустым: {:?}",
        after_conv.pending_retire
    );
    assert_eq!(del_count.load(Ordering::SeqCst), 0);

    patch_go_tx.send(()).unwrap();
    let mut resp_buf = [0u8; 64];
    let n = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::io::AsyncReadExt::read(&mut scan_conn, &mut resp_buf),
    )
    .await
    .expect("таймаут ответа POST /scan/start")
    .unwrap();
    assert!(
        std::str::from_utf8(&resp_buf[..n])
            .unwrap_or("")
            .starts_with("HTTP/1.1 200"),
        "ожидался HTTP 200 от POST /scan/start"
    );
    drop(scan_conn);
    wait_event_reason(&mut events_rx, "scan_finished").await;

    let end: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(
        end.scan_account.as_ref().map(|a| a.id.as_str()),
        Some("sc-inflight-1")
    );
    assert!(end.pending_register.is_none());
    assert_eq!(del_count.load(Ordering::SeqCst), 0);

    assert_eq!(m.stop().await, exit::OK);
    drop(fs);
}

// Регрессия F1/R3: восстановленная защита `is_key_protected` в `run_retire_worker` не отправляет
// `DELETE` для записи в `pendingRetire`, пока её ключ защищён активным сканом (проверяется
// детерминированно по проходу мимо `prot-retire-1` к следующей записи `prot-sentinel-2`, без sleep);
// после остановки скана (`exec sleep 30`) повторное пробуждение снимает запись.
#[tokio::test]
async fn freevpn_retire_worker_skips_protected_scan_key_until_scan_stops() {
    let mut h = H::new("fv-retire-protected-key").await;
    let (boot_del_tx, boot_del_rx) = std::sync::mpsc::channel::<()>();
    let boot_del_tx = Arc::new(std::sync::Mutex::new(Some(boot_del_tx)));
    let sentinel_boot_dels = Arc::new(AtomicUsize::new(0));
    let sentinel_boot_c = sentinel_boot_dels.clone();
    let allow_retire = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let allow_retire_c = allow_retire.clone();
    let deleted_urls = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let deleted_urls_c = deleted_urls.clone();
    let fs = FetchServer::install(&mut h, move |req| {
        if req["method"] == "DELETE" {
            let url = req["url"].as_str().unwrap_or("").to_owned();
            if !allow_retire_c.load(Ordering::SeqCst) {
                // Стартовый проход проходит `prot-retire-1`, затем `prot-sentinel-2` (по 2 хоста Cloudflare).
                if url.ends_with("/reg/prot-sentinel-2")
                    && sentinel_boot_c.fetch_add(1, Ordering::SeqCst) + 1 >= 2
                    && let Some(tx) = boot_del_tx.lock().unwrap().take()
                {
                    let _ = tx.send(());
                }
                (503, String::new())
            } else {
                deleted_urls_c.lock().unwrap().push(url);
                (204, String::new())
            }
        } else {
            (500, String::new())
        }
    });

    let (started_fifo, started_rw) = h.d.pipe("scan-started.fifo");
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\ncat >/dev/null\nprintf 'STARTED\\n' > '{}'\nexec sleep 30\n",
        started_fifo.display()
    ));

    let primary = sample_acct("prot-prim", "tok-prot-prim", [87u8; 32]);
    // Запись в pendingRetire с тем же публичным ключом, но другим id (проверяет защиту is_key_protected),
    // и независимая запись-маркер после неё, подтверждающая завершение прохода retire_worker.
    let mut pending_same_key = primary.clone();
    pending_same_key.id = "prot-retire-1".to_owned();
    pending_same_key.token = "tok-prot-retire-1".to_owned();
    let sentinel = sample_acct("prot-sentinel-2", "tok-prot-sentinel-2", [88u8; 32]);
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary),
        pending_retire: vec![pending_same_key, sentinel],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    h.fake.rule("GET", "/tunnels", 200, json!([]));

    let m = h.started().await;
    let mut events_rx = h.hits("POST", "/events");
    // Дожидаемся завершения всего стартового прохода retire_worker (обе записи получили 503).
    tokio::time::timeout(
        Duration::from_secs(5),
        tokio::task::spawn_blocking(move || boot_del_rx.recv().unwrap()),
    )
    .await
    .expect("таймаут стартового прохода retire_worker")
    .unwrap();
    allow_retire.store(true, Ordering::SeqCst);

    let (s_sc, _) = h
        .post(
            "/api/m/freevpn/scan/start",
            &json!({"endpoints": ["162.159.192.6:2408"]}),
        )
        .await;
    assert_eq!(s_sc, 200);
    assert_eq!(pipe_line(started_rw).await, "STARTED");

    // Будим `retire_worker` событием `TunnelDeleted`, пока скан активен на ключе `prot-retire-1`.
    // Снятие следующей записи `prot-sentinel-2` детерминированно доказывает, что `retire_worker`
    // прошёл мимо `prot-retire-1`, не отправив для него `DELETE`.
    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-anybbb".parse().unwrap(),
    });
    wait_event_reason(&mut events_rx, "account_retired").await;
    {
        let urls = deleted_urls.lock().unwrap();
        assert!(
            urls.iter().any(|u| u.ends_with("/reg/prot-sentinel-2")),
            "ожидалось снятие маркерной записи prot-sentinel-2: {urls:?}"
        );
        assert!(
            !urls.iter().any(|u| u.ends_with("/reg/prot-retire-1")),
            "run_retire_worker не имеет права отправлять DELETE для защищённого активным сканом ключа: {urls:?}"
        );
    }

    // Остановка скана (`exec sleep 30`) завершается быстро, после чего следующее пробуждение снимает запись.
    let (s_stop, _) = tokio::time::timeout(
        Duration::from_secs(5),
        h.post("/api/m/freevpn/scan/stop", &json!({})),
    )
    .await
    .expect("POST /scan/stop обязан завершиться быстро без зависания на sleep");
    assert_eq!(s_stop, 200);
    wait_event_reason(&mut events_rx, "scan_finished").await;

    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-anybbc".parse().unwrap(),
    });
    wait_event_reason(&mut events_rx, "account_retired").await;
    assert!(
        deleted_urls
            .lock()
            .unwrap()
            .iter()
            .any(|u| u.ends_with("/reg/prot-retire-1")),
        "после остановки скана запись prot-retire-1 обязана сняться"
    );

    assert_eq!(m.stop().await, exit::OK);
    drop(fs);
}
