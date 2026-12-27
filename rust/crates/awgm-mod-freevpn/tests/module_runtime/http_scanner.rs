//! HTTP API сканера и «Получить WARP».

use super::*;

// Сквозной HTTP e2e сканера (B20–B30, B38, B40, B42):
// - GET /targets отдаёт link.kernel (opkgtun3, не OpkgTun3), defaultRoute, routes;
// - POST /scan/start при занятом ключе туннеля регистрирует и сохраняет отдельный scanAccount;
// - инвалидации freevpn.state публикуются всегда (scan_started / scan_finished), а потоки — только при viewers;
// - POST /apply (swap) и POST /export применяют переданную маску `awg`.
#[tokio::test]
async fn freevpn_scanner_items_8_9_11_12_http_e2e() {
    let mut h = H::new("fv-scan-e2e").await;
    let stdin_log = h.d.join("warpscout-stdin.jsonl");
    let fetch_fifo = h.d.join("scan-fetch.fifo");
    let mut fetch_tap = FifoTap::new(&fetch_fifo);

    // Фейковый awgm-fetch регистрирует отдельный слот scanAccount и отмечает вызов в FIFO.
    h.install_fake_fetch(&format!(
        "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" > '{}'\nprintf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"scan-slot-1\",\"token\":\"tok-scan-1\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n",
        fetch_fifo.display(),
        WARP_PEER_PUBLIC_KEY,
    ));

    // Фейковый awgm-warpscout записывает stdin JSON в файл и выдаёт 1 hit + done.
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\nbody=$(cat)\nprintf '%s\\n' \"$body\" >> '{}'\nprintf '{{\"type\":\"start\",\"total\":1}}\\n'\nprintf '{{\"type\":\"hit\",\"endpoint\":\"162.159.192.5:2408\",\"handshake_ms\":22,\"ping_ms\":35,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}}\\n'\nprintf '{{\"type\":\"done\",\"scanned\":1,\"hits\":1,\"elapsed_ms\":40}}\\n'\n",
        stdin_log.display(),
    ));

    let primary = sample_acct("prim-1", "tok-prim-1", [61u8; 32]);
    let primary_priv = primary.private_key.clone();
    let primary_pub = primary.public_key.clone();
    let initial = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary.clone()),
        tunnel_accounts: vec![TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: "t-own223".into(),
            account: primary,
        }],
        owned: vec!["t-own223".into()],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&initial).unwrap()).unwrap();

    let mut own_tun = tunnel_json("t-own223", "WARP", "162.159.192.1:2408", Some("freevpn"));
    own_tun["link"] = json!({"ndms": "OpkgTun3", "kernel": "opkgtun3"});
    own_tun["publicKey"] = json!(primary_pub);
    own_tun["defaultRoute"] = json!(false);
    h.fake.rule("GET", "/tunnels", 200, json!([own_tun]));
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-own222"}));
    h.fake.rule("PUT", "/tunnels/t-own223", 204, Value::Null);

    let m = h.started().await;

    // 1. GET /state показывает scannerAvailable=true и пустые scanner/findJunk.
    let (s_st, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s_st, 200);
    assert_eq!(st["scannerAvailable"], true);
    assert_eq!(st["scanner"]["running"], false);
    assert_eq!(st["findJunk"]["best"], Value::Null);

    // 2. GET /targets отдаёт link.kernel ("opkgtun3", не "OpkgTun3") и routes.
    let (s_tgt, tgt) = h.get("/api/m/freevpn/targets").await;
    assert_eq!(s_tgt, 200);
    assert_eq!(tgt["targets"][0]["iface"], "opkgtun3");
    assert_eq!(tgt["obfuscationSources"][0]["iface"], "opkgtun3");
    assert_eq!(tgt["routes"][0]["name"], "opkgtun3");
    assert_eq!(tgt["routes"][0]["kind"], "warp");
    assert_eq!(tgt["routes"][0]["tunnelId"], "t-own223");

    // 3. При viewers=false запуск скана регистрирует отдельный scanAccount
    //    и публикует invalidate(freevpn.state) для scan_started и scan_finished без stream-событий.
    let mut events_rx = h.hits("POST", "/events");
    let (s_scan, scan_res) = h
        .post(
            "/api/m/freevpn/scan/start",
            &json!({
                "endpoints": ["162.159.192.5:2408"],
                "maxHits": 5
            }),
        )
        .await;
    assert_eq!(s_scan, 200);
    assert_eq!(scan_res["running"], true);
    assert_eq!(scan_res["runId"], 1);

    let fetch_req = fetch_tap.next_request().await;
    assert_eq!(fetch_req["method"], "POST");
    assert_eq!(
        fetch_req["url"],
        "https://api.devices.cloudflare.com/v0a4005/reg"
    );

    let mut saw_started = false;
    let mut saw_finished = false;
    let mut saw_stream_without_viewers = false;
    while !saw_finished {
        let ev = recv_timeout(&mut events_rx, "событие скана").await;
        if ev.body.get("stream").is_some() {
            saw_stream_without_viewers = true;
        }
        if ev.body["resource"] == RESOURCE_STATE {
            if ev.body["reason"] == "scan_started" {
                saw_started = true;
            }
            if ev.body["reason"] == "scan_finished" {
                saw_finished = true;
            }
        }
    }
    assert!(saw_started, "ожидалась инвалидация scan_started");
    assert!(!saw_stream_without_viewers, "без viewers поток публиковаться не должен");

    // Ключ в stdin awgm-warpscout — отдельный scanAccount, НЕ ключ занятого туннеля.
    let logged_lines: Vec<String> = std::fs::read_to_string(&stdin_log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(logged_lines.len(), 1);
    let sent_params: Value = serde_json::from_str(&logged_lines[0]).unwrap();
    assert_ne!(
        sent_params["private_key"].as_str(),
        Some(primary_priv.as_str()),
        "скан должен идти ключом отдельного scanAccount, не прерывая туннель"
    );
    assert_eq!(sent_params["tunnel_ip"], "172.16.0.3");

    // 4. Повторный скан при viewers=true переиспользует сохранённый scanAccount без сети
    //    и публикует поток freevpn.scan.
    h.fake.emit(CoreEvent::Viewers { present: true });
    h.fake.emit(CoreEvent::Connected {
        core_version: VERSION.to_owned(),
        instance_id: "sync-viewers".to_owned(),
    });
    loop {
        let ev = recv_timeout(&mut events_rx, "синхронизация viewers").await;
        if ev.body["resource"] == RESOURCE_STATE && ev.body["reason"] == "connected" {
            break;
        }
    }

    let (_s, state_after) = h.get("/api/m/freevpn/state").await;
    assert_eq!(state_after["scanner"]["hits"][0]["endpoint"], "162.159.192.5:2408");
    assert_eq!(state_after["scanner"]["hits"][0]["colo"], "HEL");

    let (s_scan2, _) = h
        .post(
            "/api/m/freevpn/scan/start",
            &json!({"endpoints": ["162.159.192.5:2408"]}),
        )
        .await;
    assert_eq!(s_scan2, 200);
    let mut saw_stream_with_viewers = false;
    loop {
        let ev = recv_timeout(&mut events_rx, "событие второго скана").await;
        if ev.body["stream"] == STREAM_SCAN {
            saw_stream_with_viewers = true;
        }
        if ev.body["resource"] == RESOURCE_STATE && ev.body["reason"] == "scan_finished" {
            break;
        }
    }
    assert!(saw_stream_with_viewers, "при viewers=true ожидался поток freevpn.scan");
    assert!(
        fetch_tap.rx.try_recv().is_err(),
        "повторный скан обязан переиспользовать сохранённый scanAccount"
    );

    // 5. POST /apply (swap) и POST /export применяют переданную маску `awg`.
    let hit_awg = json!({
        "signatureProfile": "custom",
        "jc": 6,
        "jmin": 25,
        "jmax": 75,
        "i1": "<b 0xdeadbeef>",
        "timingJitter": true
    });
    let mut put_hits = h.hits("PUT", "/tunnels/t-own223");
    let (s_sw, _) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "swap",
                "mode": "kernel",
                "targetId": "t-own223",
                "endpoint": "162.159.192.5:2408",
                "protocol": "awg",
                "awg": hit_awg
            }),
        )
        .await;
    assert_eq!(s_sw, 200);
    let put = recv_timeout(&mut put_hits, "PUT /tunnels/t-own223").await;
    assert_eq!(put.body["interface"]["awg"]["jc"], 6);
    assert_eq!(put.body["interface"]["awg"]["jmin"], 25);
    assert_eq!(put.body["interface"]["awg"]["jmax"], 75);
    assert_eq!(put.body["interface"]["awg"]["i1"], "<b 0xdeadbeef>");

    let (s_exp, exp) = h
        .post(
            "/api/m/freevpn/export",
            &json!({
                "endpoint": "162.159.192.5:2408",
                "colo": "HEL",
                "protocol": "awg",
                "awg": hit_awg
            }),
        )
        .await;
    assert_eq!(s_exp, 200);
    let conf = exp["content"].as_str().unwrap();
    assert!(conf.contains("Jc = 6"), "{conf}");
    assert!(conf.contains("I1 = <b 0xdeadbeef>"), "{conf}");

    assert_eq!(m.stop().await, exit::OK);
}

// B46–B50: единая операция «Получить WARP» с нуля:
// - POST /get-warp/start с пустым телом {} сразу возвращает 200 до завершения Cloudflare (переживает обрыв клиента);
// - регистрирует основной аккаунт и сохраняет его на диск;
// - передаёт в awgm-warpscout exclude_colos=["DME","LED"] по умолчанию и default WAN ifname="ppp0";
// - выбирает лучший узел по ping_ms, создаёт туннель POST /tunnels с "enabled": true;
// - публикует freevpn.state (started/stage/finished) и поток freevpn.get_warp при viewers=true без секретов.
#[tokio::test]
async fn freevpn_get_warp_end_to_end_empty_to_tunnel_default_colos_and_disconnect() {
    let mut h = H::new("fv-gw-e2e").await;
    let stdin_log = h.d.join("gw-stdin.jsonl");
    let (entered_fifo, entered_rw) = h.d.pipe("gw-entered.fifo");
    let (release_fifo, mut release_rw) = h.d.pipe("gw-release.fifo");

    let secret_tok = "tok-gw-prim-secret-1";
    h.install_fake_fetch(&format!(
        "#!/bin/sh\nread -r _line\nprintf 'IN\\n' > '{}'\nread -r _go < '{}'\nprintf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-prim-1\",\"token\":\"{}\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n",
        entered_fifo.display(),
        release_fifo.display(),
        secret_tok,
        WARP_PEER_PUBLIC_KEY,
    ));

    h.install_fake_warpscout(&format!(
        "#!/bin/sh\nbody=$(cat)\nprintf '%s\\n' \"$body\" >> '{}'\nprintf '{{\"type\":\"start\",\"total\":2}}\\n'\nprintf '{{\"type\":\"hit\",\"endpoint\":\"162.159.192.8:2408\",\"handshake_ms\":25,\"ping_ms\":42,\"colo\":\"ARN\",\"loc\":\"SE\",\"warp\":\"on\",\"tg_ok\":true}}\\n'\nprintf '{{\"type\":\"hit\",\"endpoint\":\"162.159.192.9:2408\",\"handshake_ms\":14,\"ping_ms\":19,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}}\\n'\nprintf '{{\"type\":\"done\",\"scanned\":2,\"hits\":2,\"elapsed_ms\":30}}\\n'\n",
        stdin_log.display(),
    ));

    live_core(&h, "t-gwaaaa", json!([]), |_| true);
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([
            {
                "id": "PPPoE0",
                "type": "PPPoE",
                "description": "ISP",
                "state": "up",
                "linkUp": true,
                "conf": "running",
                "address": "198.51.100.7",
                "kernel": "ppp0"
            }
        ]),
    );
    h.fake.rule(
        "GET",
        "/ndms/rci/show/ip/route",
        200,
        json!([
            {"destination": "0.0.0.0/0", "gateway": "198.51.100.1", "interface": "PPPoE0"}
        ]),
    );

    let m = h.started().await;
    let mut events_rx = h.hits("POST", "/events");
    let mut create_hits = h.hits("POST", "/tunnels");

    // Включаем viewers=true и синхронизируемся по событию connected.
    h.fake.emit(CoreEvent::Viewers { present: true });
    h.fake.emit(CoreEvent::Connected {
        core_version: VERSION.to_owned(),
        instance_id: "gw-sync".to_owned(),
    });
    loop {
        let ev = recv_timeout(&mut events_rx, "синхронизация viewers").await;
        if ev.body["resource"] == RESOURCE_STATE && ev.body["reason"] == "connected" {
            break;
        }
    }

    // 1. Запускаем «Получить WARP» с пустым телом {}: ответ приходит немедленно, пока fetch ждёт FIFO.
    let (s_start, started) = h.post("/api/m/freevpn/get-warp/start", &json!({})).await;
    assert_eq!(s_start, 200);
    assert_eq!(started["running"], true);
    assert_eq!(started["stage"], "account");
    assert_eq!(started["step"], 1);
    assert_eq!(started["totalSteps"], 4);
    assert_eq!(started["runId"], 1);

    // Клиентское HTTP-соединение уже закрыто (h.call завершён), а фоновая задача доходит до awgm-fetch.
    assert_eq!(pipe_line(entered_rw).await, "IN");

    // Отпускаем регистрацию Cloudflare — задача завершает все 4 стадии сама.
    release_rw.write_all(b"GO\n").unwrap();
    release_rw.flush().unwrap();

    let mut saw_started = false;
    let mut saw_stage = false;
    let mut saw_stream = false;
    let mut all_events = Vec::new();
    loop {
        let ev = recv_timeout(&mut events_rx, "событие операции get-warp").await;
        if ev.body["stream"] == STREAM_GET_WARP {
            saw_stream = true;
        }
        if ev.body["resource"] == RESOURCE_STATE {
            if ev.body["reason"] == "get_warp_started" {
                saw_started = true;
            }
            if ev.body["reason"] == "get_warp_stage" {
                saw_stage = true;
            }
            if ev.body["reason"] == "get_warp_finished" {
                all_events.push(ev.body);
                break;
            }
        }
        all_events.push(ev.body);
    }
    assert!(saw_started, "ожидалась инвалидация get_warp_started");
    assert!(saw_stage, "ожидалась инвалидация get_warp_stage");
    assert!(saw_stream, "при viewers=true ожидался поток freevpn.get_warp");
    assert!(
        !all_events
            .iter()
            .any(|e| e["resource"] == RESOURCE_STATE && e["reason"] == "get_warp_progress"),
        "инвалидация freevpn.state не должна отправляться на каждый прогресс get-warp"
    );

    // 2. Проверяем stdin awgm-warpscout: exclude_colos=["DME","LED"] и default WAN ifname="ppp0".
    let logged = std::fs::read_to_string(&stdin_log).unwrap();
    let sent: Value = serde_json::from_str(logged.lines().next().unwrap()).unwrap();
    assert_eq!(sent["exclude_colos"], json!(["DME", "LED"]));
    assert_eq!(sent["ifname"], "ppp0");
    let created_priv = sent["private_key"].as_str().unwrap().to_owned();
    assert!(!created_priv.is_empty());

    // 3. Проверяем POST /tunnels: лучший узел (HEL, 19 мс), автоимя "WARP HEL", "enabled": true.
    let create_req = recv_timeout(&mut create_hits, "POST /tunnels").await;
    assert_eq!(create_req.body["name"], "WARP HEL");
    assert_eq!(create_req.body["backend"], "kernel");
    assert_eq!(create_req.body["enabled"], true);
    assert_eq!(create_req.body["peer"]["endpoint"], "162.159.192.9:2408");
    assert_eq!(create_req.body["interface"]["addresses"], json!(["172.16.0.2/32"]));

    // 4. Проверяем GET /state и отсутствие секретов в состоянии и событиях.
    let (s_st, st_after) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s_st, 200);
    assert_eq!(st_after["account"]["id"], "gw-prim-1");
    assert_eq!(st_after["owned"], json!(["t-gwaaaa"]));
    assert_eq!(st_after["getWarp"]["stage"], "done");
    assert_eq!(st_after["getWarp"]["running"], false);
    assert_eq!(st_after["getWarp"]["step"], 4);
    assert_eq!(st_after["getWarp"]["totalSteps"], 4);
    assert_eq!(st_after["getWarp"]["accountCreated"], true);
    assert_eq!(
        st_after["getWarp"]["selectedHit"]["endpoint"],
        "162.159.192.9:2408"
    );
    let gw_hits = st_after["getWarp"]["hits"]
        .as_array()
        .expect("getWarp.hits обязан хранить несколько лучших находок");
    assert_eq!(gw_hits.len(), 2);
    assert_eq!(gw_hits[0]["endpoint"], "162.159.192.9:2408");
    assert_eq!(gw_hits[1]["endpoint"], "162.159.192.8:2408");
    assert_eq!(st_after["getWarp"]["result"]["tunnelId"], "t-gwaaaa");
    assert_eq!(st_after["getWarp"]["result"]["accountReused"], true);

    let state_dump = st_after.to_string();
    assert!(!state_dump.contains(&created_priv));
    assert!(!state_dump.contains(secret_tok));
    for ev_body in &all_events {
        let s = ev_body.to_string();
        assert!(!s.contains(&created_priv), "приватный ключ попал в событие: {s}");
        assert!(!s.contains(secret_tok), "токен попал в событие: {s}");
    }

    assert_eq!(m.stop().await, exit::OK);
}

// B46–B50: адаптивный подбор маскировки (стадия masking) + занятый ключ основного аккаунта:
// - регистрируется отдельный scanAccount, первый туннель не прерывается;
// - 1-й прогон даёт 0 находок → включается стадия masking → 2-й прогон находит узел;
// - победившая маска сохраняется в config.awg и применяется в POST /tunnels с "enabled": true;
// - для второго туннеля заводится отдельный аккаунт со свободным IPv4 (172.16.0.3) и переносом лицензии;
// - при viewers=false поток freevpn.get_warp не публикуется.
#[tokio::test]
async fn freevpn_get_warp_adaptive_masking_and_occupied_key_second_tunnel() {
    let mut h = H::new("fv-gw-adapt").await;
    let fetch_cnt = h.d.join("fetch-cnt.txt");
    let scout_cnt = h.d.join("scout-cnt.txt");
    let paid_license = "LIC-WARP-PLUS-SECRET-99";
    let tok_scan = "tok-gw-scan-secret";
    let tok_tun2 = "tok-gw-tun2-secret";

    h.install_fake_fetch(&format!(
        "#!/bin/sh\nread -r line\nc=$(cat '{}' 2>/dev/null || echo 0)\nc=$((c+1))\necho \"$c\" > '{}'\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    if [ \"$c\" -eq 1 ]; then\n      printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-scan-1\",\"token\":\"{}\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    else\n      printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-tun2-1\",\"token\":\"{}\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    fi\n    ;;\n  *'\"method\":\"PUT\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"account_type\":\"unlimited\",\"warp_plus\":true}}\\n'\n    ;;\n  *'\"method\":\"GET\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"account_type\":\"unlimited\",\"warp_plus\":true}}\\n'\n    ;;\nesac\n",
        fetch_cnt.display(),
        fetch_cnt.display(),
        tok_scan,
        WARP_PEER_PUBLIC_KEY,
        tok_tun2,
        WARP_PEER_PUBLIC_KEY,
    ));

    h.install_fake_warpscout(&format!(
        "#!/bin/sh\ncat >/dev/null\nc=$(cat '{}' 2>/dev/null || echo 0)\nc=$((c+1))\necho \"$c\" > '{}'\nif [ \"$c\" -eq 1 ]; then\n  printf '{{\"type\":\"start\",\"total\":1}}\\n'\n  printf '{{\"type\":\"done\",\"scanned\":1,\"hits\":0,\"elapsed_ms\":10}}\\n'\nelse\n  printf '{{\"type\":\"start\",\"total\":1}}\\n'\n  printf '{{\"type\":\"hit\",\"endpoint\":\"162.159.193.7:2408\",\"handshake_ms\":18,\"ping_ms\":28,\"colo\":\"FRA\",\"loc\":\"DE\",\"warp\":\"on\",\"tg_ok\":true}}\\n'\n  printf '{{\"type\":\"done\",\"scanned\":1,\"hits\":1,\"elapsed_ms\":15}}\\n'\nfi\n",
        scout_cnt.display(),
        scout_cnt.display(),
    ));

    let mut primary = sample_acct("gw-prim-existing", "tok-prim-existing", [71u8; 32]);
    primary.warp_plus = true;
    primary.account_type = "unlimited".to_owned();
    primary.license = paid_license.to_owned();
    let primary_pub = primary.public_key.clone();
    let initial = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary.clone()),
        tunnel_accounts: vec![TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: "t-own224".into(),
            account: primary,
        }],
        owned: vec!["t-own224".into()],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&initial).unwrap()).unwrap();

    let mut own_tun = tunnel_json("t-own224", "WARP FRA", "162.159.192.1:2408", Some("freevpn"));
    own_tun["publicKey"] = json!(primary_pub);
    live_core(&h, "t-gw2222", json!([own_tun]), |_| true);

    let m = h.started().await;
    let mut events_rx = h.hits("POST", "/events");
    let mut create_hits = h.hits("POST", "/tunnels");

    let (s_start, _) = h
        .post(
            "/api/m/freevpn/get-warp/start",
            &json!({"endpoints": ["162.159.193.7:2408"]}),
        )
        .await;
    assert_eq!(s_start, 200);

    let mut saw_stream_without_viewers = false;
    loop {
        let ev = recv_timeout(&mut events_rx, "событие get-warp").await;
        if ev.body.get("stream").is_some() {
            saw_stream_without_viewers = true;
        }
        if ev.body["resource"] == RESOURCE_STATE && ev.body["reason"] == "get_warp_finished" {
            break;
        }
    }
    assert!(
        !saw_stream_without_viewers,
        "без viewers поток freevpn.get_warp публиковаться не должен"
    );

    let create_req = recv_timeout(&mut create_hits, "POST /tunnels").await;
    assert_eq!(create_req.body["name"], "WARP FRA 2", "имя первого туннеля занято");
    assert_eq!(create_req.body["enabled"], true);
    assert_eq!(create_req.body["peer"]["endpoint"], "162.159.193.7:2408");
    assert_eq!(
        create_req.body["interface"]["addresses"],
        json!(["172.16.0.3/32"]),
        "второй туннель должен получить свободный неконфликтующий IPv4"
    );
    // Первый кандидат после умолчания `quic_initial` — `dns`.
    let i1 = create_req.body["interface"]["awg"]["i1"].as_str().unwrap().to_owned();
    assert!(i1.starts_with("<r 2><b 0x0100"), "{i1}");

    let (s_st, st_after) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s_st, 200);
    assert_eq!(st_after["getWarp"]["stage"], "done");
    assert_eq!(st_after["getWarp"]["maskAttempt"], 1);
    assert!(st_after["getWarp"]["maskTotal"].as_u64().unwrap() >= 1);
    assert_eq!(st_after["getWarp"]["result"]["tunnelId"], "t-gw2222");
    assert_eq!(st_after["getWarp"]["result"]["accountReused"], false);
    assert_eq!(st_after["config"]["awg"]["signatureProfile"], "dns");
    assert_eq!(st_after["config"]["awg"]["i1"], i1.as_str());
    assert_eq!(st_after["config"]["awg"]["jc"], create_req.body["interface"]["awg"]["jc"]);
    assert_eq!(st_after["owned"], json!(["t-own224", "t-gw2222"]));

    // Секреты (лицензия и токены) не утекли в GET /state.
    let dump = st_after.to_string();
    assert!(!dump.contains(paid_license));
    assert!(!dump.contains(tok_scan));
    assert!(!dump.contains(tok_tun2));

    assert_eq!(m.stop().await, exit::OK);
}
