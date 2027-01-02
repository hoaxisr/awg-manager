//! Право на маршрутизацию: включение, выключение, отказы (B43, B44, B50, B51).

use super::*;

// B43, B50, B51: the holder gets the interface, set up as 2.x does, shoes on it
// and, once shoes answers, the routes, each written down before it is asked for.
#[tokio::test]
async fn b50_b51_the_holder_brings_up_the_interface_shoes_and_routes() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let (tx, mut at_write) = mpsc::unbounded_channel();
    let data = h.path("data/shoes.json");
    h.fake.on("POST", "/ndms/write", move |r| {
        let _ = tx.send((
            r.body.clone(),
            std::fs::read_to_string(&data).expect("a file"),
        ));
    });
    let m = h.started().await;
    let state = h.serving().await;
    assert_eq!(
        state["interface"],
        json!({"id": "OpkgTun0", "kernel": "opkgtun0"})
    );
    assert_eq!(state["clientDns"], "172.18.0.2");
    assert_eq!(state["right"]["held"], true);
    assert_eq!(state["engine"]["version"], "0.3.8-awgm.8");
    assert_eq!(state["missing"], json!(["desyncReset", "bandwidthTest"]));
    assert!(h.yaml().contains("device_name: \"opkgtun0\""));
    assert!(h.yaml().contains("bind_interface: \"nwg0\""));
    let create = h
        .fake
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.path == "/ndms/interfaces")
        .expect("made");
    assert_eq!(
        create.body,
        json!({"class": "OpkgTun", "ownId": "tun", "description": "AWG Manager Shoes"})
    );

    // The IPv4 settings, the IPv6 ones and the rest.
    let mut cmds = Vec::new();
    for _ in 0..3 {
        let (write, _) = at_write.try_recv().expect("the settings");
        cmds.extend(write["cmds"].as_array().expect("commands").clone());
    }
    let setup = json!({ "cmds": cmds });
    let set = |v: Value| json!({"interface": {"OpkgTun0": v}});
    let parse = |line: &str| json!({ "parse": line });
    assert_eq!(
        setup["cmds"],
        json!([
            set(json!({"security-level": {"public": true}})),
            set(json!({"ip": {"address": {"no": true}}})),
            set(json!({"ip": {"address": {"address": "172.18.0.1", "mask": "255.255.255.252"}}})),
            set(json!({"ipv6": {"address": [{"no": true}, {"block": "fdfe:dcba:9876::1/128"}]}})),
            parse("access-list _WEBADMIN_OpkgTun0 permit ip 0.0.0.0 0.0.0.0 0.0.0.0 0.0.0.0"),
            parse("interface OpkgTun0 ip access-group _WEBADMIN_OpkgTun0 in"),
            parse("access-list _WEBADMIN_OpkgTun0 auto-delete"),
            parse("ipv6 access-list _WEBADMIN_OpkgTun0 permit ipv6 ::/0 ::/0"),
            parse("interface OpkgTun0 ipv6 access-group _WEBADMIN_OpkgTun0 in"),
            parse("ipv6 access-list _WEBADMIN_OpkgTun0 auto-delete"),
            set(json!({"ip": {"mtu": 1500, "tcp": {"adjust-mss": {"pmtu": true}}}})),
            set(json!({"up": true})),
        ])
    );
    let (routes, at) = at_write.try_recv().expect("the routes");
    assert_eq!(routes["cmds"].as_array().expect("commands").len(), 3);
    let at: Value = serde_json::from_str(&at).expect("json");
    let all = json!(["198.18.0.0/15", "203.0.113.0/24", "fc00::/18"]);
    assert_eq!(at["owned"], json!({"tun": "OpkgTun0", "routes": all, "ntp": []}));

    // A change of the model: the route that is gone is removed, the new one added.
    h.settled(1).await;
    let before = h.commands().len();
    let changed = model(json!({"rules": [{"ipCidrs": ["192.0.2.0/24"], "target": "block"}]}));
    assert_eq!(h.put_model(&changed).await.0, 204);
    h.settled(2).await;
    let new = h.commands().split_off(before);
    assert_eq!(
        new,
        [
            json!({"ip": {"route": {"interface": "OpkgTun0", "no": true, "network": "203.0.113.0", "mask": "255.255.255.0"}}}),
            json!({"ip": {"route": {"interface": "OpkgTun0", "auto": true, "reject": true, "network": "192.0.2.0", "mask": "255.255.255.0", "comment": "awgm shoes"}}}),
        ]
    );
    assert_eq!(
        h.data()["owned"]["routes"],
        json!(["192.0.2.0/24", "198.18.0.0/15", "fc00::/18"])
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B43: a busy lock and a lock that cannot be opened keep shoes off; the module
// keeps serving.
#[tokio::test]
async fn b43_a_lock_keeps_shoes_off() {
    let h = H::new().await;
    h.fake.rule(
        "GET",
        "/exclusive",
        409,
        json!({"code": "conflict", "message": "busy", "details": {"lock": "FIRC"}}),
    );
    let m = h.started().await;
    let state = h.get("state").await.1;
    assert_eq!(
        state["right"],
        json!({"held": true, "holder": "shoes", "lock": "FIRC", "error": null})
    );
    assert_eq!(
        (&state["lastError"]["code"], &state["running"]),
        (&json!("shoes.lock_held"), &json!(false))
    );
    h.fake.rule(
        "GET",
        "/exclusive",
        500,
        json!({"code": "internal", "message": "cannot open"}),
    );
    h.events(1).await;
    let state = h.get("state").await.1;
    assert_eq!(state["lastError"]["code"], "shoes.right_unavailable");
    assert_eq!(state["right"]["error"], "cannot open");
    assert!(h.starts().is_empty());
    assert_eq!(h.count("POST /ndms/interfaces"), 0);
    assert_eq!(h.get("model").await.0, 200);
    assert_eq!(m.stop().await, exit::OK);
}

// B43: the right is lost: shoes stops, the routes and the interface go.
#[tokio::test]
async fn b43_losing_the_right_removes_everything() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    h.serving().await;
    h.fake.rule(
        "GET",
        "/exclusive",
        200,
        json!({"group": "routing", "holder": "other"}),
    );
    let before = h.commands().len();
    h.events(1).await;
    assert!(!alive(&h.starts()[0]));
    let gone = h.commands().split_off(before);
    assert_eq!(gone.len(), 3, "{gone:?}");
    assert!(
        gone.iter()
            .all(|c| c["ip"]["route"]["no"] == true || c["ipv6"]["route"]["no"] == true)
    );
    assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun0"), 1);
    assert_eq!(h.data()["owned"], json!({"tun": null, "routes": [], "ntp": []}));
    let state = h.get("state").await.1;
    assert_eq!(state["running"], false);
    assert_eq!(state["right"]["holder"], "other");
    assert_eq!(m.stop().await, exit::OK);
}

// B44: what keeps enable from starting shoes is passed on.
#[tokio::test]
async fn b44_enable_passes_refusals_on() {
    let h = H::new().await;
    let m = h.started().await;
    std::fs::rename(h.path("mod/bin/shoes"), h.path("kept")).expect("moved");
    let (status, body) = h.post("enable", json!({})).await;
    assert_eq!((status, &body["code"]), (409, &json!("shoes.not_ready")));
    assert_eq!(h.count("POST /exclusive"), 0);
    std::fs::rename(h.path("kept"), h.path("mod/bin/shoes")).expect("moved");
    for (status, details) in [
        (409, json!({"holder": "other"})),
        (409, json!({"lock": "FIRC"})),
        (500, Value::Null),
    ] {
        let mut answer = json!({"code": "conflict", "message": "no"});
        if !details.is_null() {
            answer["details"] = details;
        }
        h.fake.rule("POST", "/exclusive", status, answer.clone());
        assert_eq!(h.post("enable", json!({})).await, (status, answer));
    }
    assert!(h.starts().is_empty());
    assert_eq!(h.count("POST /ndms/interfaces"), 0);
    assert_eq!(m.stop().await, exit::OK);
}

// B49: while an enable brings shoes up the state says so, and nothing of the
// attempt before; a start that failed is not a start that goes on.
#[tokio::test]
async fn b49_a_start_is_told_from_a_failure() {
    let mut h = H::new().await;
    let m = h.started().await;
    let told = |s: &Value| {
        let held = s["right"]["held"].clone();
        json!([held, s["running"], s["starting"], s["lastError"]["code"]])
    };
    let answer = json!({"code": "internal", "message": "no"});
    h.fake.rule("POST", "/exclusive", 500, answer);
    assert_eq!(h.post("enable", json!({})).await.0, 500);
    let state = h.get("state").await.1;
    assert_eq!(told(&state), json!([false, false, false, null]));

    h.fake.rule("POST", "/exclusive", 204, Value::Null);
    give_the_right(&h);
    std::fs::write(h.path("refuse"), "bad\n").expect("written");
    assert_eq!(h.post("enable", json!({})).await.0, 204);
    let state = h.get("state").await.1;
    let failed = json!([true, false, false, "shoes.config"]);
    assert_eq!(told(&state), failed);

    // The right is taken, shoes is not there yet.
    std::fs::remove_file(h.path("refuse")).expect("removed");
    std::fs::write(h.path("pause"), "").expect("written");
    let (answer, state) = tokio::join!(h.post("enable", json!({})), async {
        within("a check", async {
            while !h.path("paused").exists() {
                tokio::task::yield_now().await;
            }
        })
        .await;
        let state = h.get("state").await.1;
        std::fs::remove_file(h.path("paused")).expect("removed");
        state
    });
    assert_eq!(answer.0, 204);
    assert_eq!(told(&state), json!([true, false, true, null]));
    let state = h.serving().await;
    assert_eq!(told(&state), json!([true, true, false, null]));
    assert_eq!(m.stop().await, exit::OK);
}

// B44: enable takes the right and starts; disable gives it back only when shoes
// is gone and the routes and the interface are removed.
#[tokio::test]
async fn b44_enable_then_disable() {
    let mut h = H::new().await;
    let m = h.started().await;
    let f = h.fake.clone();
    h.fake.on("POST", "/exclusive", move |_| {
        f.rule(
            "GET",
            "/exclusive",
            200,
            json!({"group": "routing", "holder": "shoes"}),
        );
    });
    assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
    h.serving().await;
    let pid = h.starts()[0].clone();
    let (tx, mut at_free) = mpsc::unbounded_channel();
    let f = h.fake.clone();
    h.fake.on("DELETE", "/exclusive", move |_| {
        let done: Vec<String> = f
            .requests()
            .iter()
            .map(|r| format!("{} {}", r.method, r.path))
            .collect();
        let _ = tx.send((alive(&pid), done));
    });
    assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
    let (running, done) = at_free.try_recv().expect("the right is given back");
    assert!(!running);
    assert!(
        done.contains(&"DELETE /ndms/interfaces/OpkgTun0".to_owned()),
        "{done:?}"
    );
    assert_eq!(
        h.commands()
            .iter()
            .filter(|c| c["ip"]["route"]["no"] == true)
            .count(),
        1
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B44: what cannot be removed keeps the right, and nothing starts shoes again.
#[tokio::test]
async fn b44_a_failed_teardown_keeps_the_right() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    h.fake.rule(
        "DELETE",
        "/ndms/interfaces",
        502,
        json!({"code": "ndms_rejected", "message": "no"}),
    );
    let (status, body) = h.post("disable", json!({})).await;
    assert_eq!(
        (status, &body["code"]),
        (502, &json!("shoes.teardown_failed"))
    );
    assert_eq!(h.count("DELETE /exclusive"), 0);
    h.events(1).await;
    h.fake.rule("DELETE", "/ndms/interfaces", 204, Value::Null);
    assert_eq!(h.post("disable", json!({})).await.0, 204);
    assert_eq!(h.starts().len(), 1);
    assert_eq!(h.count("DELETE /exclusive"), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B44: a disable that could not give the right back is not undone by an event.
// Enable ends that state, and so does finding the right gone.
#[tokio::test]
async fn b44_a_right_not_given_back_starts_nothing() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    let refusal = json!({"code": "internal", "message": "no"});
    h.fake.rule("DELETE", "/exclusive", 500, refusal);
    assert_ne!(h.post("disable", json!({})).await.0, 204);
    h.events(1).await;
    assert_eq!(h.starts().len(), 1);
    assert_eq!(h.post("enable", json!({})).await.0, 204);
    h.serving().await;
    assert_eq!(h.starts().len(), 2);

    assert_ne!(h.post("disable", json!({})).await.0, 204);
    h.fake
        .rule("GET", "/exclusive", 200, json!({"group": "routing"}));
    h.events(1).await;
    h.hold();
    h.events(0).await;
    h.serving().await;
    assert_eq!(h.starts().len(), 3);
    assert_eq!(m.stop().await, exit::OK);
}

// B45: a status that could not be read is read again on the next event, without
// a restart or a reload.
#[tokio::test]
async fn b45_a_failed_status_read_is_repeated_on_the_next_event() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    std::fs::write(h.path("run/unread"), "").expect("written");
    let m = h.started().await;
    let state = h
        .state_where(|s| s["ready"] == true || !s["lastError"].is_null())
        .await;
    assert_eq!(state["lastError"]["code"], "shoes.controller");
    assert_eq!(state["ready"], false);
    h.events(1).await;
    let (_, state) = h.get("state").await;
    assert_eq!(state["ready"], true, "{state}");
    assert_eq!(state["lastError"], Value::Null);
    assert_eq!((h.starts().len(), h.hups()), (1, 0));
    assert!(h.commands().iter().any(|c| c["ip"]["route"].is_object()));
    assert_eq!(m.stop().await, exit::OK);
}
