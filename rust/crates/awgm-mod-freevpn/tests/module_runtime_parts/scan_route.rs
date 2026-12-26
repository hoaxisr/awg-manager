use super::*;

#[path = "wan_list.rs"]
mod wan_list;

// B40: выбранного для поиска подключения нет или оно не работает — отказ с причиной; движок не
// запускается и на другое подключение поиск не уходит.
#[tokio::test]
async fn saved_scan_interface_unavailable_refuses_search() {
    let h = H::new("fv-scan-route").await;
    let stdin_log = h.d.join("warpscout-route.jsonl");
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\ncat >> '{}'\nprintf '{{\"type\":\"done\",\"scanned\":1,\"hits\":0,\"elapsed_ms\":10}}\\n'\n",
        stdin_log.display(),
    ));
    let initial = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(sample_acct("route-prim", "tok-route", [65u8; 32])),
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&initial).unwrap()).unwrap();
    let mut stopped = tunnel_json("t-own666", "WARP Off", "162.159.192.1:2408", Some("freevpn"));
    stopped["link"] = json!({"ndms": "OpkgTun3", "kernel": "opkgtun3"});
    stopped["state"] = json!("stopped");
    stopped["defaultRoute"] = json!(false);
    h.fake.rule("GET", "/tunnels", 200, json!([stopped]));
    let wan = |id: &str, kernel: &str, state: &str| {
        json!({"id": id, "type": "PPPoE", "description": id, "state": state, "linkUp": state == "up",
               "conf": "running", "address": "198.51.100.7", "kernel": kernel})
    };
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([wan("PPPoE0", "ppp0", "up"), wan("PPPoE1", "ppp1", "down")]),
    );
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");

    for iface in ["ppp1", "ppp7", "opkgtun3"] {
        let (s, _) = h.post("/api/m/freevpn/config", &json!({"scanInterface": iface})).await;
        assert_eq!(s, 200);
        let (s, e) = h
            .post("/api/m/freevpn/scan/start", &json!({"endpoints": ["162.159.192.5:2408"]}))
            .await;
        assert_eq!((s, &e["code"]), (409, &json!("freevpn.scan_route_unavailable")), "{iface}: {e}");

        let (s, _) = h.post("/api/m/freevpn/get-warp/start", &json!({})).await;
        assert_eq!(s, 200);
        loop {
            let ev = recv_timeout(&mut events, "событие get_warp_finished").await;
            if ev.body["reason"] == "get_warp_finished" {
                break;
            }
        }
        let (_, state) = h.get("/api/m/freevpn/state").await;
        assert_eq!(state["getWarp"]["errorCode"], "freevpn.scan_route_unavailable", "{iface}: {state}");
    }
    assert!(!stdin_log.exists(), "поиск не должен начинаться");

    // Работающее подключение принимается.
    let (s, _) = h.post("/api/m/freevpn/config", &json!({"scanInterface": "ppp0"})).await;
    assert_eq!(s, 200);
    let (s, e) = h
        .post("/api/m/freevpn/scan/start", &json!({"endpoints": ["162.159.192.5:2408"]}))
        .await;
    assert_eq!(s, 200, "{e}");

    assert_eq!(m.stop().await, exit::OK);
}

// B40, B43: kernel-имена интерфейсов и маршрут по умолчанию в GET /targets и POST /scan/start:
// - GET /targets читает NDMS-интерфейсы и show/ip/route, возвращает WAN-маршруты (kind="wan",
//   defaultRoute=true на ppp0) и исключает protected-туннели и LAN-бриджи из routes;
// - POST /scan/start при пустом ifname передаёт default WAN ("ppp0", не "") в stdin awgm-warpscout;
// - IPv6 endpoint в POST /scan/start отклоняется 400 freevpn.invalid_input.
#[tokio::test]
async fn freevpn_targets_ndms_default_wan_routes_and_protected_excluded() {
    let h = H::new("fv-ndms-wan").await;
    let stdin_log = h.d.join("warpscout-wan.jsonl");
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\nbody=$(cat)\nprintf '%s\\n' \"$body\" >> '{}'\nprintf '{{\"type\":\"start\",\"total\":1}}\\n'\nprintf '{{\"type\":\"done\",\"scanned\":1,\"hits\":0,\"elapsed_ms\":10}}\\n'\n",
        stdin_log.display(),
    ));

    let primary = sample_acct("wan-prim", "tok-wan-prim", [63u8; 32]);
    let own_acct = sample_acct("wan-own", "tok-wan-own", [64u8; 32]);
    let own_pub = own_acct.public_key.clone();
    let initial = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary),
        tunnel_accounts: vec![TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: "t-own223".into(),
            account: own_acct,
        }],
        owned: vec!["t-own223".into()],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&initial).unwrap()).unwrap();

    let mut own_tun = tunnel_json("t-own223", "WARP Own", "162.159.192.1:2408", Some("freevpn"));
    own_tun["link"] = json!({"ndms": "OpkgTun3", "kernel": "opkgtun3"});
    own_tun["publicKey"] = json!(own_pub);
    own_tun["defaultRoute"] = json!(false);

    let mut foreign_tun = tunnel_json("t-for444", "WARP Foreign", "162.159.192.2:2408", None);
    foreign_tun["link"] = json!({"ndms": "OpkgTun4", "kernel": "opkgtun4"});
    foreign_tun["defaultRoute"] = json!(false);

    let mut err_tun = tunnel_json("t-err555", "WARP Broken", "162.159.192.3:2408", Some("freevpn"));
    err_tun["state"] = json!("error");
    err_tun["reason"] = json!("handshake failed");
    err_tun["stale"] = json!(true);
    err_tun["defaultRoute"] = json!(false);

    h.fake
        .rule("GET", "/tunnels", 200, json!([own_tun, foreign_tun, err_tun]));
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([
            {
                "id": "PPPoE0",
                "type": "PPPoE",
                "description": "ISP PPPoE",
                "state": "up",
                "linkUp": true,
                "conf": "running",
                "address": "198.51.100.7",
                "kernel": "ppp0"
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
                "id": "GigabitEthernet1",
                "type": "GigabitEthernet",
                "description": "Backup ISP",
                "state": "down",
                "linkUp": false,
                "conf": "running",
                "address": "",
                "kernel": "eth3"
            },
            {
                "id": "Bridge0",
                "type": "Bridge",
                "description": "Home",
                "state": "up",
                "linkUp": true,
                "conf": "running",
                "address": "192.168.1.1",
                "kernel": "br0"
            },
            {
                "id": "OpkgTun3",
                "type": "OpkgTun",
                "description": "WARP Own",
                "state": "up",
                "linkUp": true,
                "conf": "running",
                "address": "172.16.0.2",
                "kernel": "opkgtun3"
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

    let (s_tgt, tgt) = h.get("/api/m/freevpn/targets").await;
    assert_eq!(s_tgt, 200);
    let routes = tgt["routes"].as_array().expect("routes array");
    let wan_ppp = routes
        .iter()
        .find(|r| r["name"] == "ppp0")
        .expect("ожидался WAN-маршрут ppp0");
    assert_eq!(wan_ppp["kind"], "wan");
    assert_eq!(wan_ppp["label"], "ISP PPPoE");
    assert_eq!(wan_ppp["up"], true);
    assert_eq!(wan_ppp["defaultRoute"], true);
    assert_eq!(wan_ppp["tunnelId"], "");

    let wan_vlan = routes
        .iter()
        .find(|r| r["name"] == "eth3.2")
        .expect("ожидался VLAN WAN-маршрут eth3.2");
    assert_eq!(wan_vlan["kind"], "wan");
    assert_eq!(wan_vlan["label"], "ISP VLAN");
    assert_eq!(wan_vlan["up"], true);

    let wan_eth = routes
        .iter()
        .find(|r| r["name"] == "eth3")
        .expect("ожидался резервный WAN-маршрут eth3");
    assert_eq!(wan_eth["kind"], "wan");
    assert_eq!(wan_eth["up"], false);
    assert_eq!(wan_eth["defaultRoute"], false);

    // `/targets` отдаёт `state`, `reason` и `stale` из ответа ядра.
    let err_t = tgt["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == "t-err555")
        .expect("ожидался туннель t-err555 в /targets");
    assert_eq!(err_t["running"], false);
    assert_eq!(err_t["state"], "error");
    assert_eq!(err_t["reason"], "handshake failed");
    assert_eq!(err_t["stale"], true);

    assert!(routes.iter().any(|r| r["name"] == "opkgtun3" && r["kind"] == "warp"));
    assert!(
        !routes.iter().any(|r| r["name"] == "br0"),
        "LAN-бридж не должен попадать в routes: {routes:?}"
    );
    assert!(
        !routes.iter().any(|r| r["name"] == "opkgtun4"),
        "защищённый чужой туннель не должен попадать в routes: {routes:?}"
    );

    // IPv6 endpoint в POST /scan/start -> 400 freevpn.invalid_input.
    let (s_v6, err_v6) = h
        .post(
            "/api/m/freevpn/scan/start",
            &json!({"endpoints": ["[2606:4700:d0::a29f:c001]:2408"]}),
        )
        .await;
    assert_eq!(s_v6, 400);
    assert_eq!(err_v6["code"], "freevpn.invalid_input");

    // POST /scan/start без ifname -> в awgm-warpscout уходит ifname="ppp0" (default WAN).
    let mut events_rx = h.hits("POST", "/events");
    let (s_sc, _) = h
        .post(
            "/api/m/freevpn/scan/start",
            &json!({"endpoints": ["162.159.192.5:2408"]}),
        )
        .await;
    assert_eq!(s_sc, 200);
    loop {
        let ev = recv_timeout(&mut events_rx, "событие scan_finished").await;
        if ev.body["resource"] == RESOURCE_STATE && ev.body["reason"] == "scan_finished" {
            break;
        }
    }
    let logged = std::fs::read_to_string(&stdin_log).unwrap();
    let sent: Value = serde_json::from_str(logged.lines().next().unwrap()).unwrap();
    assert_eq!(sent["ifname"], "ppp0");

    assert_eq!(m.stop().await, exit::OK);
}
