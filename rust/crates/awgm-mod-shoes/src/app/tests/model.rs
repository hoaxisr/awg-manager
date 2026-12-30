//! Приём модели и причины отказов (B2, B41, B42, B49).

use super::*;

// B2: `shoes -V` is run once for a binary, whatever asks, and again for a
// replaced one.
#[tokio::test]
async fn b2_the_version_is_asked_once_per_binary() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    h.events(3).await;
    assert_eq!(h.get("state").await.0, 200);
    assert_eq!(h.get("state").await.0, 200);
    let asked = || {
        std::fs::read_to_string(h.path("asked"))
            .expect("asked")
            .len()
    };
    assert_eq!(asked(), 1);
    // As an update does: another file under the same name.
    let next = h.d.script("next", SHOES);
    std::fs::rename(next, h.path("mod/bin/shoes")).expect("replaced");
    assert_eq!(h.get("state").await.0, 200);
    assert_eq!(asked(), 2);
    assert_eq!(m.stop().await, exit::OK);
}

// B44, B49: why an enable was refused, and why the right was not given back,
// stay in the state.
#[tokio::test]
async fn b49_the_reasons_of_refusals_are_in_the_state() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    let no = json!({"code": "internal", "message": "the core says no"});
    h.fake.rule("DELETE", "/exclusive", 500, no);
    assert_ne!(h.post("disable", json!({})).await.0, 204);
    let state = h.get("state").await.1;
    assert_eq!(
        state["lastError"]["code"], "shoes.right_not_freed",
        "{state}"
    );
    let message = state["lastError"]["message"].as_str().expect("text");
    assert!(message.contains("the core says no"), "{message}");

    std::fs::remove_file(h.path("mod/bin/shoes")).expect("removed");
    assert_eq!(h.post("enable", json!({})).await.0, 409);
    let state = h.get("state").await.1;
    assert_eq!(state["lastError"]["code"], "shoes.not_ready", "{state}");
    assert_eq!(state["lastError"]["message"], "Absent");
    assert_eq!(m.stop().await, exit::OK);
}

// B42: what is refused leaves the file as it was.
#[tokio::test]
async fn b42_a_bad_model_is_not_written() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    assert_eq!(h.put_model(&one_rule()).await.0, 204);
    let kept = h.data()["model"].clone();
    let mut unknown = one_rule();
    unknown["colour"] = json!(1);
    let (status, body) = h.put_model(&unknown).await;
    assert_eq!((status, &body["code"]), (400, &json!("invalid_body")));
    let mut chosen = one_rule();
    chosen["fallback"] = json!("direct");
    let (status, body) = h.put_model(&chosen).await;
    assert_eq!((status, &body["code"]), (400, &json!("invalid_body")));
    let stranger = sending(json!({"tunnel": "t-zzzzzz"}));
    let no_group = sending(json!({"group": "none"}));
    let no_set = model(json!({"rules": [{"ruleSets": ["x"], "target": "block"}]}));
    for bad in [&stranger, &no_group, &no_set] {
        let (status, body) = h.put_model(bad).await;
        assert_eq!(
            (status, &body["code"]),
            (400, &json!("shoes.invalid_model")),
            "{body}"
        );
    }
    assert_eq!(
        h.put_model(&no_set).await.1["details"],
        json!({"field": "rules[0].ruleSets"})
    );
    std::fs::write(h.path("refuse"), "shoes: no such thing\n").expect("written");
    let (status, body) = h
        .put_model(&model(json!({"dnsServers": ["udp://9.9.9.9"]})))
        .await;
    assert_eq!(
        (status, &body["code"]),
        (400, &json!("shoes.invalid_model"))
    );
    assert!(
        body["message"]
            .as_str()
            .expect("text")
            .contains("no such thing"),
        "{body}"
    );
    assert_eq!(h.data()["model"], kept);
    // A tunnel that is stored and was deleted since stays valid.
    std::fs::remove_file(h.path("refuse")).expect("removed");
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let mut again = one_rule();
    again["dnsServers"] = json!(["udp://9.9.9.9"]);
    assert_eq!(h.put_model(&again).await.0, 204);
    let (status, read) = h.get("model").await;
    assert_eq!(
        (status, &read["dnsServers"], &read["rules"][0]["ipCidrs"]),
        (200, &again["dnsServers"], &again["rules"][0]["ipCidrs"])
    );
    assert_eq!(h.data()["model"], read);
    assert_eq!(m.stop().await, exit::OK);
}

// B10, B41: titles are kept with the model, without the spaces around them, and
// a change of them alone does not touch shoes.
#[tokio::test]
async fn b41_a_title_is_given_back_and_shoes_is_left_alone() {
    let mut h = H::holder().await;
    let mut titled = one_list();
    titled["groups"] = json!([{"tag": "auto", "kind": "selector", "members": members(&["t-aaaaaa"])}]);
    h.store(&titled);
    let m = h.started().await;
    h.serving().await;
    titled["groups"][0]["title"] = json!("  Для телевизора ");
    titled["ruleSets"][0]["title"] = json!("Реклама");
    assert_eq!(h.put_model(&titled).await.0, 204);
    let read = h.get("model").await.1;
    assert_eq!(read["groups"][0]["title"], "Для телевизора");
    assert_eq!(read["ruleSets"][0]["title"], "Реклама");
    assert_eq!(h.data()["model"], read);
    // The convergence of the model is one of those it waits for.
    h.events(1).await;
    assert_eq!((h.starts().len(), h.hups()), (1, 0));
    assert_eq!(m.stop().await, exit::OK);
}

// B42: a title is 1-64 characters without the spaces around it, none of them a
// control one; what is refused is named and not written.
#[tokio::test]
async fn b42_bad_title_is_refused() {
    let h = H::new().await;
    let m = h.started().await;
    let mut titled = one_list();
    titled["groups"] = json!([{"tag": "a", "kind": "selector", "members": members(&["t-aaaaaa"])},
                              {"tag": "b", "kind": "selector", "members": members(&["t-aaaaaa"])}]);
    let long = "ы".repeat(65);
    for (list, index) in [("groups", 1), ("ruleSets", 0)] {
        for bad in ["", " \t ", &long, "a\nb"] {
            let mut model = titled.clone();
            model[list][index]["title"] = json!(bad);
            let (status, body) = h.put_model(&model).await;
            assert_eq!(
                (status, &body["code"], &body["details"]),
                (
                    400,
                    &json!("shoes.invalid_model"),
                    &json!({"field": format!("{list}[{index}].title")})
                ),
                "{bad:?}: {body}"
            );
        }
    }
    assert!(!h.path("data/shoes.json").exists());
    titled["groups"][1]["title"] = json!(format!(" {} ", "ы".repeat(64)));
    titled["ruleSets"][0]["title"] = json!("x");
    assert_eq!(h.put_model(&titled).await, (204, Value::Null));
    assert_eq!(m.stop().await, exit::OK);
}

// B41, B42: an icon goes through `PUT` and back; a wrong one is refused at its
// group, and the file keeps the one before.
#[tokio::test]
async fn b42_an_icon_is_given_back_and_a_bad_one_is_refused() {
    let h = H::new().await;
    let m = h.started().await;
    let mut model = one_list();
    model["groups"] = json!([{"tag": "a", "kind": "selector", "members": members(&["t-aaaaaa"])},
                             {"tag": "b", "icon": "blackmatrix7.qure!Netflix_Letter+2&", "kind": "selector", "members": members(&["t-aaaaaa"])}]);
    assert_eq!(h.put_model(&model).await.0, 204);
    model["groups"][1]["icon"] = json!("Flag NL");
    let (status, body) = h.put_model(&model).await;
    assert_eq!(
        (status, &body["code"], &body["details"]),
        (
            400,
            &json!("shoes.invalid_model"),
            &json!({"field": "groups[1].icon"})
        )
    );
    let read = h.get("model").await.1;
    assert_eq!(read["groups"][0].get("icon"), None);
    assert_eq!(read["groups"][1]["icon"], "blackmatrix7.qure!Netflix_Letter+2&");
    assert_eq!(m.stop().await, exit::OK);
}

// B42: a refusal names the place in the model, one row for each of them; the
// page finds the field by it. What `shoes check` refuses has no place.
#[tokio::test]
async fn b42_refusals_name_the_field() {
    let h = H::new().await;
    let m = h.started().await;
    let known = json!({"tunnel": "t-aaaaaa"});
    let stranger = json!({"tunnel": "t-zzzzzz"});
    let rule = |changes: Value| {
        let mut second = json!({"domains": ["b.example"], "target": known});
        for (key, change) in changes.as_object().expect("an object") {
            second[key] = change.clone();
        }
        json!({"rules": [{"domains": ["a.example"], "target": known}, second]})
    };
    let group = |tag: &str, of: &[&str]| {
        json!({"groups": [{"tag": "first", "kind": "selector", "members": members(&["t-aaaaaa"])},
                          {"tag": tag, "kind": "fallback", "members": members(of)}]})
    };
    let list = |changes: Value| {
        let mut second = json!({"tag": "b", "url": "https://e.example/b", "format": "srs"});
        for (key, change) in changes.as_object().expect("an object") {
            second[key] = change.clone();
        }
        json!({"ruleSets": [{"tag": "a", "url": "https://e.example/a", "format": "srs"}, second]})
    };
    let pools = |v4: &str, v6: &str| json!({"fakeIp": {"enabled": true, "ipv4Range": v4, "ipv6Range": v6}});
    let rewrite = |first: &str, pattern: &str, addresses: &[&str]| {
        json!({"rewrites": [{"pattern": first, "addresses": ["192.0.2.1"]},
                            {"pattern": pattern, "addresses": addresses}]})
    };
    let v6 = "fc00::/18";
    let v4 = "198.18.0.0/15";
    let mut often = list(json!({"updateInterval": "1h"}));
    often["ruleCacheDir"] = json!("lists");
    let refused = [
        (rule(json!({"target": {"group": "none"}})), "rules[1].target"),
        (rule(json!({"target": stranger})), "rules[1].target"),
        (rule(json!({"domains": []})), "rules[1]"),
        (rule(json!({"domains": ["a b"]})), "rules[1].domains"),
        (rule(json!({"domainSuffixes": ["a b"]})), "rules[1].domainSuffixes"),
        (rule(json!({"ipCidrs": ["1.2.3.4/33"]})), "rules[1].ipCidrs"),
        (rule(json!({"sources": ["x"]})), "rules[1].sources"),
        (rule(json!({"ruleSets": ["none"]})), "rules[1].ruleSets"),
        (group("second", &["t-aaaaaa", "t-zzzzzz"]), "groups[1].members"),
        (rule(json!({"target": {"proxy": "p1"}})), "rules[1].target"),
        (
            json!({"groups": [{"tag": "one", "kind": "fallback",
                               "members": [{"tunnel": "t-aaaaaa"}, {"proxy": "p1"}]}]}),
            "groups[0].members",
        ),
        (group("second", &[]), "groups[1]"),
        (group("second", &["t-aaaaaa", "t-aaaaaa"]), "groups[1]"),
        (group("first", &["t-aaaaaa"]), "groups[1]"),
        (group("t-aaaaaa", &["t-aaaaaa"]), "groups[1]"),
        (group("a b", &["t-aaaaaa"]), "groups[1]"),
        (list(json!({"via": "t-zzzzzz"})), "ruleSets[1].via"),
        (list(json!({"tag": "a"})), "ruleSets[1]"),
        (list(json!({"url": "file:///b"})), "ruleSets[1]"),
        (often, "ruleSets[1].updateInterval"),
        (json!({"dnsServers": []}), "dnsServers"),
        (json!({"dnsServers": ["1.1.1.1"]}), "dnsServers"),
        (pools("x", v6), "fakeIp.ipv4Range"),
        (pools("198.18.0.0/31", v6), "fakeIp.ipv4Range"),
        // One value in both: right for the first, wrong for the second.
        (pools(v4, v4), "fakeIp.ipv6Range"),
        (rewrite("a.example", "*", &["192.0.2.2"]), "rewrites[1]"),
        (rewrite("a.example", "a.example", &[]), "rewrites[1]"),
        (
            rewrite("a.example", "b.example", &["192.0.2.2", "192.0.2.300"]),
            "rewrites[1].addresses",
        ),
        (
            rewrite("a*.example.com", "*bcd.example.com", &["192.0.2.2"]),
            "rewrites[1]",
        ),
        (json!({"ruleCacheDir": "../x"}), "ruleCacheDir"),
    ];
    for (changes, field) in refused {
        let (status, body) = h.put_model(&model(changes.clone())).await;
        assert_eq!(
            (status, &body["code"], &body["details"]),
            (400, &json!("shoes.invalid_model"), &json!({"field": field})),
            "{changes}: {body}"
        );
    }
    std::fs::write(h.path("refuse"), "shoes: no such thing\n").expect("written");
    let (status, body) = h.put_model(&one_rule()).await;
    assert_eq!(
        (status, &body["code"], &body["details"]),
        (400, &json!("shoes.invalid_model"), &json!({"stage": "check"})),
        "{body}"
    );
    assert!(!h.path("data/shoes.json").exists());
    assert_eq!(m.stop().await, exit::OK);
}
