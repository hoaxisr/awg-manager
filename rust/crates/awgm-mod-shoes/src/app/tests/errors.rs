//! События туннелей и ошибки в состоянии (B45–B49).

use super::*;

// B45, B47: a link that appears or goes changes the configuration and reloads
// it; an event that changes nothing does not.
#[tokio::test]
async fn b45_b47_tunnel_events_reconfigure_only_on_a_difference() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    h.fake
        .rule("GET", "/tunnels", 200, tunnels(&[("t-aaaaaa", None)]));
    let m = h.started().await;
    let state = h.serving().await;
    assert_eq!(state["unavailableTunnels"], json!(["t-aaaaaa"]));
    assert!(h.yaml().contains("bind_interface: \"awgm.nolink\""));
    h.events(2).await;
    assert_eq!(h.hups(), 0);
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        tunnels(&[("t-aaaaaa", Some("nwg7"))]),
    );
    h.events(1).await;
    let state = h.get("state").await.1;
    assert_eq!(state["unavailableTunnels"], json!([]));
    assert!(h.yaml().contains("bind_interface: \"nwg7\""));
    h.events(1).await;
    assert_eq!(h.starts().len(), 1);
    // Deleted in the core: still not direct.
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.events(1).await;
    let state = h.get("state").await.1;
    assert_eq!(state["unavailableTunnels"], json!(["t-aaaaaa"]));
    assert!(h.yaml().contains("bind_interface: \"awgm.nolink\""));
    assert!(h.yaml().contains("client_chain: \"via.t-aaaaaa\""));
    assert_eq!(m.stop().await, exit::OK);
}

// B49: a reload is published although nothing else of the state changes, with
// another number; so is a new run of shoes. A refused reload has neither.
// Mutations: `applied` that never grows, does so on a start only, on a reload
// only, or on each read of the status: red.
#[tokio::test]
async fn b49_a_reload_with_the_same_state_is_published() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    let mut state = h.serving().await;
    h.settled(1).await;
    let mut other = one_rule();
    other["rules"][0]["domains"] = json!(["a.example"]);
    while h.published.try_recv().is_ok() {}
    assert_eq!(h.put_model(&other).await.0, 204);
    h.settled(2).await;
    let published: Vec<String> = std::iter::from_fn(|| h.published.try_recv().ok()).collect();
    assert_eq!(published, ["shoes.model", "shoes.state"]);
    let mut reloaded = h.get("state").await.1;
    let first = state["applied"].take();
    let second = reloaded["applied"].take();
    assert!(first.is_u64() && second.is_u64(), "{first} {second}");
    assert_ne!(first, second);
    assert_eq!(state, reloaded);

    // SAFETY: the shoes of this test.
    unsafe { libc::kill(h.starts()[0].parse().expect("a pid"), libc::SIGKILL) };
    h.settled(1).await;
    assert_eq!(h.starts().len(), 2);
    let state = h.get("state").await.1;
    assert_eq!(state["ready"], true);
    assert_ne!(state["applied"], second);

    // The controller tells of a refusal from the first reload on.
    std::fs::remove_file(h.path("hups")).expect("removed");
    std::fs::write(
        h.path("reject"),
        "Reload rejected; current servers retained: x\n",
    )
    .expect("written");
    assert_eq!(h.put_model(&one_rule()).await.0, 204);
    h.settled(2).await;
    let refused = h.get("state").await.1;
    assert_eq!(refused["lastError"]["code"], "shoes.refused");
    assert_eq!(refused["applied"], state["applied"]);
    assert_eq!(m.stop().await, exit::OK);
}

// B46: a configuration shoes does not take stays unsent, and what was said of it
// is past once the running one is wanted again.
#[tokio::test]
async fn b46_an_error_ends_with_the_configuration_it_was_about() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    h.serving().await;
    std::fs::write(h.path("refuse"), "shoes: no\n").expect("written");
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        tunnels(&[("t-aaaaaa", Some("nwg7"))]),
    );
    h.events(1).await;
    let state = h.get("state").await.1;
    assert_eq!(state["lastError"]["code"], "shoes.config");
    assert_eq!(state["running"], true);
    assert!(h.yaml().contains("\"nwg0\""));
    // Events do not send it again, although shoes would take it now.
    std::fs::remove_file(h.path("refuse")).expect("removed");
    h.events(2).await;
    assert!(h.yaml().contains("\"nwg0\""));
    assert_eq!(h.hups(), 0);
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        tunnels(&[("t-aaaaaa", Some("nwg0"))]),
    );
    h.events(1).await;
    assert_eq!(h.get("state").await.1["lastError"], Value::Null);
    assert_eq!(h.starts().len(), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B46, B48: a start that fails is restarted once and then left alone; the list
// it failed on is named. A new model is tried.
#[tokio::test]
async fn b46_b48_a_failed_list_is_named_and_not_retried() {
    let mut h = H::holder().await;
    let url = "https://user:pw@lists.example/a.srs?token=secret";
    let set =
        json!({"tag": "ads", "url": url, "format": "srs", "updateInterval": null, "via": null});
    let stored =
        model(json!({"ruleSets": [set], "rules": [{"ruleSets": ["ads"], "target": "block"}]}));
    h.store(&stored);
    std::fs::write(
        h.path("fail"),
        format!("shoes: rule bootstrap ads: GET {url}: 404; no direct fallback\n"),
    )
    .expect("written");
    let m = h.started().await;
    // What shoes says is taken before its exit.
    let state = h.state_where(|s| s["running"] == false).await;
    assert_eq!(state["lastError"]["code"], "shoes.rule_list");
    let list = &state["lastError"]["ruleList"];
    assert_eq!(
        *list,
        json!({"tag": "ads", "url": "https://lists.example/a.srs", "via": null})
    );
    let message = state["lastError"]["message"].as_str().expect("text");
    assert!(
        message.contains("through a tunnel") && message.contains("404"),
        "{message}"
    );
    // Nothing said that a route is in the way.
    assert!(!message.contains("direct rule"), "{message}");
    assert!(!state.to_string().contains("secret"), "{state}");
    h.events(3).await;
    assert_eq!(h.starts().len(), 2);
    std::fs::remove_file(h.path("fail")).expect("removed");
    assert_eq!(h.put_model(&one_rule()).await.0, 204);
    let state = h.serving().await;
    assert_eq!(state["lastError"], Value::Null);
    assert_eq!(h.starts().len(), 3);
    assert_eq!(m.stop().await, exit::OK);
}

// B48: the lines of shoes 0.3.8-awgm.4 for a route that stays in the way are read
// as any other, and the state says what helps. The second one comes when the
// rejecting route stands beside the route into the TUN.
#[tokio::test]
async fn b48_a_refused_route_to_a_list_is_said() {
    for reason in [
        "the route to 198.51.100.10:8000 is refused: No route to host (os error 113)",
        "the route to 198.51.100.10:8000 leads into shoes' own TUN and no default route avoids it",
    ] {
        let mut h = H::holder().await;
        h.store(&one_list());
        std::fs::write(
            h.path("fail"),
            format!(
                "shoes: Could not validate config files [\"/x/shoes.yaml\"]: rule bootstrap ads: \
                 {reason}; no direct fallback\n"
            ),
        )
        .expect("written");
        let m = h.started().await;
        let state = h.state_where(|s| s["running"] == false).await;
        assert_eq!(state["lastError"]["code"], "shoes.rule_list");
        assert_eq!(state["lastError"]["ruleList"]["tag"], "ads");
        let message = state["lastError"]["message"].as_str().expect("text");
        assert!(
            message.contains(reason) && message.contains("direct rule"),
            "{message}"
        );
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B48: a reload that shoes rejects names the list too, and stays said when the
// refusal of the file is learnt.
#[tokio::test]
async fn b48_a_list_that_fails_a_reload_is_named() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    h.serving().await;
    std::fs::write(
        h.path("reject"),
        "Reload rejected; current servers retained: rule bootstrap ads: HTTP 404\n",
    )
    .expect("written");
    let list = |tag: &str| {
        json!({"tag": tag, "url": "https://lists.example/a.srs?t=secret", "format": "srs",
               "updateInterval": null, "via": "t-aaaaaa"})
    };
    let with = model(json!({"ruleSets": [list("zz"), list("ads")],
                            "rules": [{"ruleSets": ["zz"], "target": "block"}]}));
    assert_eq!(h.put_model(&with).await.0, 204);
    // One read of the start, two of the reload.
    h.settled(3).await;
    let state = h.get("state").await.1;
    assert_eq!(state["lastError"]["code"], "shoes.rule_list");
    assert_eq!(
        state["lastError"]["ruleList"],
        json!({"tag": "ads", "url": "https://lists.example/a.srs", "via": "t-aaaaaa"})
    );
    let message = state["lastError"]["message"].as_str().expect("text");
    assert!(message.contains("Check the tunnel"), "{message}");
    // The refusal is learnt by now: the refused file is replaced.
    assert!(!h.yaml().contains("lists.example"), "{}", h.yaml());
    assert_eq!(m.stop().await, exit::OK);
}
