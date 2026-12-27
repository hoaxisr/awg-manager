//! Порядок старта и разбора: линк, маршруты, интерфейс (B63–B65).

use super::*;

// B63: shoes that never starts leaves what the rules send into a tunnel
// rejected, not direct, and the state says which. Without the sync before
// shoes answers nothing is written here: red.
#[tokio::test]
async fn b63_a_start_that_fails_still_rejects() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let router = Router::serve(&h);
    std::fs::write(h.path("fail"), "shoes: no\n").expect("written");
    let m = h.started().await;
    let state = h.written(|s| s["running"] == false).await;
    assert_eq!(state["lastError"]["code"], "shoes.exited");
    // The pools of Fake DNS are routes too.
    let all = json!(["198.18.0.0/15", "203.0.113.0/24", "fc00::/18"]);
    assert_eq!(state["blocked"], all);
    assert!(router.table().contains(&routed(&["203.0.113.0"])[0]));
    let added: Vec<Value> = h
        .commands()
        .into_iter()
        .filter(|c| c["ip"]["route"].is_object())
        .collect();
    assert!(!added.is_empty());
    assert!(
        added.iter().all(|c| c["ip"]["route"]["reject"] == true),
        "{added:?}"
    );

    std::fs::remove_file(h.path("fail")).expect("removed");
    let changed = model(json!({"rules": [{"ipCidrs": ["192.0.2.0/24"],
                                           "target": {"tunnel": "t-aaaaaa"}}]}));
    assert_eq!(h.put_model(&changed).await.0, 204);
    let state = h.serving().await;
    assert_eq!(state["blocked"], json!([]));
    assert_eq!(m.stop().await, exit::OK);
}

// B63, B58: shoes may wait for the way into its TUN before it says it is ready
// (0.3.8-awgm.4), so the link and the routes are there while it starts.
#[tokio::test]
async fn b63_the_link_and_the_routes_do_not_wait_for_a_ready_shoes() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let router = Router::serve(&h);
    std::fs::write(h.path("slow"), "").expect("written");
    let m = h.started().await;
    let route = routed(&["203.0.113.0"]).remove(0);
    h.events(1).await;
    assert!(router.table().contains(&route), "{:?}", router.table());
    let state = h.get("state").await.1;
    let told = json!([state["running"], state["starting"], state["ready"]]);
    assert_eq!(told, json!([true, true, false]));
    assert!(state["interface"].is_object(), "{state}");
    let up = h
        .commands()
        .into_iter()
        .any(|c| c["interface"]["OpkgTun0"]["up"] == true);
    assert!(up, "{:?}", h.commands());
    std::fs::remove_file(h.path("slow")).expect("removed");
    h.serving().await;
    assert_eq!(m.stop().await, exit::OK);
}

// B63: shoes killed twice stays stopped, and its routes stay.
#[tokio::test]
async fn b63_routes_stay_when_shoes_dies_for_good() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let router = Router::serve(&h);
    let m = h.started().await;
    let state = h.written(|s| s["ready"] == true).await;
    assert_eq!(state["blocked"], json!([]));
    std::fs::write(h.path("fail"), "shoes: no\n").expect("written");
    h.events(1).await;
    while h.published.try_recv().is_ok() {}
    let pid: i32 = h.starts()[0].parse().expect("a pid");
    // SAFETY: the shoes of this test.
    unsafe { libc::kill(pid, libc::SIGKILL) };
    h.changed().await;
    let state = h.state_where(|s| s["running"] == false).await;
    assert_eq!(state["starting"], false);
    // The pools of Fake DNS are routes too.
    let all = json!(["198.18.0.0/15", "203.0.113.0/24", "fc00::/18"]);
    assert_eq!(state["blocked"], all);
    assert!(router.table().contains(&routed(&["203.0.113.0"])[0]));
    stop_with_nothing_removed(&h, m).await;
}

// B63: a list that was not read in this run keeps what an earlier one routed,
// and it is added again, rejecting. A recorded route without it, from an
// earlier version of the module, gets it the same way.
#[tokio::test]
async fn b63_a_list_not_read_keeps_its_routes() {
    let mut h = H::holder().await;
    let mut data = json!({"schema": 1, "model": one_list(),
                          "owned": {"tun": "OpkgTun0", "routes": []}});
    data["owned"]["routes"] = json!(["203.0.113.0/24", "45.0.0.0/24"]);
    std::fs::write(h.path("data/shoes.json"), data.to_string()).expect("written");
    let router = Router::serve(&h);
    std::fs::write(
        h.path("fail"),
        "shoes: rule bootstrap ads: 404; no direct fallback\n",
    )
    .expect("written");
    let m = h.started().await;
    let state = h.written(|s| s["running"] == false).await;
    assert_eq!(state["lastError"]["ruleList"]["tag"], "ads");
    assert_eq!(state["blocked"], json!(["203.0.113.0/24", "45.0.0.0/24"]));
    assert_eq!(router.table(), routed(&["203.0.113.0", "45.0.0.0"]));
    stop_with_nothing_removed(&h, m).await;
}

// B64: a disable removes the routes, then the interface.
#[tokio::test]
async fn b64_routes_go_before_the_interface() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let _router = Router::serve(&h);
    let m = h.started().await;
    h.written(|s| s["ready"] == true).await;
    assert_eq!(h.post("disable", json!({})).await.0, 204);
    let requests = h.fake.requests();
    let removal = requests
        .iter()
        .position(|r| r.body["cmds"][0]["ip"]["route"]["no"] == true)
        .expect("a removal");
    let delete = requests
        .iter()
        .position(|r| r.method == "DELETE" && r.path.starts_with("/ndms/interfaces"))
        .expect("the interface is removed");
    assert!(removal < delete);
    assert_eq!(m.stop().await, exit::OK);
}

// B64: a disable that could not remove the routes, or not read which there are,
// leaves the interface and the right; repeated, it finishes. Mutations: an error
// of either one is dropped in `teardown`: red.
#[tokio::test]
async fn b64_disable_keeps_the_interface_and_the_right_of_a_route_that_stays() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    h.written(|s| s["ready"] == true).await;
    let no = json!({"code": "ndms_rejected", "message": "no"});
    let late = json!({"code": "ndms_timeout", "message": "late"});
    let empty = || json!([]);
    let done = json!({"replies": []});
    for (method, path, status, refusal, works) in [
        ("POST", "/ndms/write", 502, &no, done),
        ("GET", "/ndms/rci/ip/route", 502, &no, empty()),
        ("GET", "/ndms/rci/ip/route", 504, &late, empty()),
        ("GET", "/ndms/rci/ipv6/route", 504, &late, empty()),
    ] {
        h.fake.rule(method, path, status, refusal.clone());
        let (status, body) = h.post("disable", json!({})).await;
        assert_eq!(
            (status, &body["code"]),
            (502, &json!("shoes.teardown_failed")),
            "{path}"
        );
        assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun0"), 0, "{path}");
        assert_eq!(h.count("DELETE /exclusive"), 0, "{path}");
        assert_eq!(h.data()["owned"]["tun"], "OpkgTun0", "{path}");
        h.fake.rule(method, path, 200, works);
    }
    // Firmware without IPv6.
    h.fake.rule("GET", "/ndms/rci/ipv6/route", 502, no);
    assert_eq!(h.post("disable", json!({})).await.0, 204);
    assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun0"), 1);
    assert_eq!(h.count("DELETE /exclusive"), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B64: after a reset of the settings only the router knows the routes. While it
// does not say, the interface stays. Mutation: the error of the read is dropped
// in `network`: red.
#[tokio::test]
async fn b64_uninstall_keeps_the_interface_when_the_routes_are_not_read() {
    let h = H::holder().await;
    installed(&h, Value::Null);
    std::fs::remove_file(h.path("data/shoes.json")).expect("removed");
    let late = json!({"code": "ndms_timeout", "message": "late"});
    h.fake.rule("GET", "/ndms/rci/ip/route", 504, late);
    assert_eq!(uninstall(&h).await, 1);
    assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun0"), 0);

    let route = json!([{"host": "192.0.2.7", "interface": "OpkgTun0", "comment": "awgm shoes"}]);
    h.fake.rule("GET", "/ndms/rci/ip/route", 200, route);
    assert_eq!(uninstall(&h).await, exit::OK);
    assert_eq!(h.route_changes(0), ["-192.0.2.7/255.255.255.255"]);
    assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun0"), 1);
}

// B64: an interface whose routes were not removed stays (F758).
#[tokio::test]
async fn b64_uninstall_keeps_the_interface_of_a_route_that_stays() {
    let h = H::holder().await;
    installed(&h, Value::Null);
    let no = json!({"code": "ndms_rejected", "message": "no"});
    h.fake.rule("POST", "/ndms/write", 502, no);
    assert_eq!(uninstall(&h).await, 1);
    assert!(
        !h.requests()
            .iter()
            .any(|r| r.starts_with("DELETE /ndms/interfaces")),
        "{:?}",
        h.requests()
    );
    assert_eq!(h.data()["owned"]["tun"], "OpkgTun0");
}

// B65: the model of the review is accepted, and the state says that its rule
// routes nothing.
#[tokio::test]
async fn b65_the_state_names_what_is_not_routed() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    let direct = model(json!({
        "rules": [{"ipCidrs": ["1.0.0.0/8"], "target": {"tunnel": "t-aaaaaa"}}]
    }));
    assert_eq!(h.put_model(&direct).await.0, 204);
    // One read of the start, two of the reload.
    h.settled(3).await;
    let state = h.state_where(|s| s["unrouted"] != json!([])).await;
    assert_eq!(state["unrouted"][0]["rule"], 0);
    assert_eq!(state["unrouted"][0]["ranges"], json!(["1.0.0.0/8"]));
    assert_eq!(state["unrouted"][0]["code"], "dnsServer");
    assert_eq!(m.stop().await, exit::OK);
}

/// Ни один маршрут не снят; модуль останавливается.
async fn stop_with_nothing_removed(h: &H, m: Running) {
    assert!(!h.route_changes(0).iter().any(|c| c.starts_with('-')));
    assert_eq!(m.stop().await, exit::OK);
}
