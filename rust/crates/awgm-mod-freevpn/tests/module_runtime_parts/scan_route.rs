use super::*;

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
