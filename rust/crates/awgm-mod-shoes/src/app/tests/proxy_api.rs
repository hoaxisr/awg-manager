//! The API of proxies and their sources (B74-B76).

use super::panel::subscribed;
use super::*;
use crate::link::node_key;
use awgm_proto::log;

/// Links with `s3cret` or a uuid for every credential; line 3 and line 4 hold
/// no link, line 2 a broken one.
fn text() -> String {
    format!(
        "vless://{UUID}@nl.example:443?security=tls#NL-1\ntrojan://s3cret@#broken\nprose s3cret\n\
         http://s3cret.example\nhy2://s3cret@192.0.2.8:443#two"
    )
}

fn links(from: usize, count: usize) -> String {
    (from..from + count).map(|n| format!("trojan://p@192.0.2.1:443#n{n}\n")).collect()
}

fn titles(list: &Value) -> Vec<&str> {
    let list = list.as_array().expect("a list");
    list.iter().map(|p| p["title"].as_str().expect("a title")).collect()
}

// B74: the list, the life of a proxy, what an edit leaves alone, the events.
#[tokio::test]
async fn b74_a_proxy_is_made_edited_and_removed() {
    let (mut h, m) = module().await;
    while h.published.try_recv().is_ok() {}
    let (status, made) = h.api("POST", "proxies", json!({"title": " One ", "icon": "globe"})).await;
    assert_eq!(status, 201, "{made}");
    let want = json!({"id": made["id"], "title": "One", "icon": "globe", "enabled": true,
        "pick": "manual", "uplink": null, "chosen": null, "sources": [], "nodes": [], "nodeOrder": [],
        "usedIn": {"rules": [], "groups": [], "rest": false}});
    assert_eq!(made, want);
    assert_eq!(h.published.recv().await.expect("published"), manager::PROXIES);
    let one = made["id"].as_str().expect("an id");
    let two = h.proxy("Two").await;
    assert_ne!(one, two);
    assert_eq!(titles(&h.taken("GET", "proxies", Value::Null).await), ["One", "Two"]);

    let path = format!("proxies/{one}");
    let edit = json!({"enabled": false, "pick": "fastest", "uplink": "t-aaaaaa"});
    let got = h.taken("PUT", &path, edit).await;
    assert_eq!(
        (&got["title"], &got["icon"], &got["enabled"], &got["pick"], &got["uplink"]),
        (&json!("One"), &json!("globe"), &json!(false), &json!("fastest"), &json!("t-aaaaaa"))
    );
    // A stored tunnel that is gone since does not hold another edit up.
    h.fake.rule("GET", "/tunnels", 200, tunnels(&[]));
    let edit = json!({"title": "Uno", "icon": null, "uplink": "t-aaaaaa", "order": 9});
    let got = h.taken("PUT", &path, edit).await;
    assert_eq!((&got["icon"], &got["uplink"], &got["enabled"]), (&Value::Null, &json!("t-aaaaaa"), &json!(false)));
    assert_eq!(titles(&h.taken("GET", "proxies", Value::Null).await), ["Two", "Uno"]);
    h.taken("PUT", &path, json!({"order": 0, "uplink": null})).await;
    let list = h.taken("GET", "proxies", Value::Null).await;
    assert_eq!((titles(&list), &list[0]["uplink"]), (vec!["Uno", "Two"], &Value::Null));
    assert_eq!(h.data()["proxies"][0]["title"], "Uno");

    while h.published.try_recv().is_ok() {}
    assert_eq!(h.api("DELETE", &path, Value::Null).await.0, 204);
    assert_eq!(h.published.recv().await.expect("published"), manager::PROXIES);
    assert_eq!(titles(&h.taken("GET", "proxies", Value::Null).await), ["Two"]);
    assert_eq!(m.stop().await, exit::OK);
}

// B74-B76: every refusal leaves the file as it was.
#[tokio::test]
async fn b74_what_is_refused_is_not_written() {
    let (h, panel, m) = subscribed().await;
    let p = h.proxy("One").await;
    let path = format!("proxies/{p}");
    let sources = format!("{path}/sources");
    let sub = h.subscribe(&panel, &p, &["a"]).await;
    let pasted = h.source(&p, json!({"kind": "links", "text": links(0, 1)})).await;

    for (method, at, body) in [
        ("PUT", "proxies/pnone", json!({})),
        ("DELETE", "proxies/pnone", Value::Null),
        ("POST", "proxies/pnone/sources", json!({"kind": "links", "text": links(0, 1)})),
        ("PUT", "proxies/pnone/sources/s1", json!({})),
        ("DELETE", "proxies/pnone/sources/s1", Value::Null),
        ("PUT", "proxies/pnone/nodes/000000000000", json!({"enabled": true})),
    ] {
        h.refused(method, at, body, 404, "shoes.no_proxy").await;
    }
    let none = format!("{sources}/snone");
    h.refused("PUT", &none, json!({}), 404, "shoes.no_source").await;
    h.refused("DELETE", &none, Value::Null, 404, "shoes.no_source").await;
    let node = format!("{path}/nodes/000000000000");
    h.refused("PUT", &node, json!({"enabled": false}), 404, "shoes.no_node").await;
    assert_eq!(h.api("GET", &format!("{none}/reveal"), Value::Null).await.0, 404);

    let code = "shoes.invalid_proxy";
    for (method, at, body, field) in [
        ("POST", "proxies", json!({"title": "  "}), "title"),
        ("POST", "proxies", json!({"title": "x", "icon": "No icon"}), "icon"),
        ("PUT", path.as_str(), json!({"title": ""}), "title"),
        ("PUT", path.as_str(), json!({"uplink": "t-zzzzzz"}), "uplink"),
    ] {
        assert_eq!(h.refused(method, at, body, 400, code).await, json!({"field": field}));
    }

    let code = "shoes.invalid_source";
    for (method, at, body) in [
        ("PUT", &sub, json!({"keep": [{"country": "s3cret"}]})),
        ("PUT", &sub, json!({"text": links(0, 1)})),
        ("PUT", &pasted, json!({"keep": [{"word": "s3cret"}]})),
        ("PUT", &pasted, json!({"refreshHours": 1, "text": links(0, 1)})),
    ] {
        h.refused(method, at, body, 400, code).await;
    }
    let told = h.refused("PUT", &sub, json!({"drop": [{"word": ""}]}), 400, code).await;
    assert_eq!(told, json!({"field": "drop[0]"}));
    for text in ["", "s3cret", "<html>s3cret</html>", "socks://s3cret@h:1"] {
        let body = json!({"kind": "links", "text": text});
        h.refused("POST", &sources, body, 400, "shoes.no_links").await;
        h.refused("PUT", &pasted, json!({"text": text}), 400, "shoes.no_links").await;
    }
    // A body that does not parse is never quoted.
    for body in [
        json!({"kind": "subscription", "preview": "v1", "refreshHours": "s3cret"}),
        // The address comes with a preview alone.
        json!({"kind": "subscription", "url": "https://a.example/s3cret"}),
        json!({"kind": "s3cret"}),
        json!({"kind": "links", "text": "x", "extra": "s3cret"}),
        json!("s3cret"),
    ] {
        h.refused("POST", &sources, body, 400, "invalid_body").await;
    }
    h.refused("PUT", &sub, json!({"url": "https://a.example/s3cret"}), 400, "invalid_body").await;

    // 201 in one paste, then 200 in all and one more.
    let body = json!({"kind": "links", "text": links(0, 199)});
    let want = json!({"nodes": 201, "limit": 200});
    assert_eq!(h.refused("POST", &sources, body, 409, "shoes.too_many_nodes").await, want);
    h.source(&p, json!({"kind": "links", "text": links(0, 198)})).await;
    let body = json!({"kind": "links", "text": links(0, 1)});
    assert_eq!(h.refused("POST", &sources, body, 409, "shoes.too_many_nodes").await, want);

    for (at, target) in [
        ("rules", json!({"rules": [{"ipCidrs": ["203.0.113.0/24"], "target": {"proxy": p}}]})),
        ("groups", json!({"groups": [{"tag": "g", "kind": "selector", "members": [{"tunnel": "t-aaaaaa"}, {"proxy": p}]}]})),
        ("rest", json!({"policy": {"enabled": false, "rest": {"proxy": p}}})),
    ] {
        assert_eq!(h.put_model(&model(target)).await.0, 204);
        let used = h.refused("DELETE", &path, Value::Null, 409, "shoes.proxy_in_use").await;
        let empty = json!({"rules": [], "groups": [], "rest": false});
        assert_ne!(used[at], empty[at], "{used}");
    }
    h.put_model(&model(json!({}))).await;
    assert_eq!(h.api("DELETE", &path, Value::Null).await.0, 204);
    assert_eq!(m.stop().await, exit::OK);
}

// B74: a proxy removed while a model that names it is checked: the model is
// refused by its mutator.
#[tokio::test]
async fn b74_a_proxy_removed_under_a_model() {
    let mut h = H::new().await;
    let m = h.started().await;
    let p = h.proxy("One").await;
    std::fs::write(h.path("pause"), "").expect("written");
    let body = sending(json!({"proxy": p}));
    let client = h.ask("PUT", "model", &body);
    while !h.path("paused").exists() {
        tokio::task::yield_now().await;
    }
    assert_eq!(h.api("DELETE", &format!("proxies/{p}"), Value::Null).await.0, 204);
    while h.published.try_recv().is_ok() {}
    std::fs::remove_file(h.path("paused")).expect("removed");
    let answer = answer_of(client).await;
    assert!(answer.contains(" 400 "), "{answer}");
    assert_eq!(h.data()["model"]["rules"], json!([]));
    assert_eq!(m.stop().await, exit::OK);
}

// B75: what is pasted is kept without its broken lines lost or quoted.
#[tokio::test]
async fn b75_pasted_links_are_kept_and_never_quoted() {
    let (h, m) = module().await;
    let p = h.proxy("One").await;
    log::take_lines();
    let sources = format!("proxies/{p}/sources");
    let (status, got) = h.api("POST", &sources, json!({"kind": "links", "text": text()})).await;
    assert_eq!(status, 201, "{got}");
    assert_eq!((&got["skipped"], &got["skippedLines"]), (&json!(2), &json!([3, 4])), "{got}");
    hidden(&got.to_string());
    let sid = got["sources"][0]["id"].as_str().expect("an id").to_owned();
    let nodes = got["nodes"].as_array().expect("nodes");
    let shown: Vec<_> = nodes.iter().map(|n| (n["name"].as_str().unwrap(), &n["unsupported"])).collect();
    assert_eq!(shown, [("NL-1", &Value::Null), ("broken", &json!("bad_link")), ("two", &Value::Null)]);
    let journal = log::take_lines().join("\n");
    assert!(journal.contains(&format!("proxy {p}: source {sid} saved, nodes: 3")), "{journal}");
    hidden(&journal);
    assert!(h.data().to_string().contains("s3cret"));

    let at = format!("{sources}/{sid}");
    let (status, got) = h.api("GET", &format!("{at}/reveal"), Value::Null).await;
    assert_eq!(status, 200);
    assert_eq!(got["links"][1], "trojan://s3cret@#broken", "{got}");

    // A node is switched off; it and the choice go with the node.
    let two = node_key(&sid, "two");
    let first = node_key(&sid, "NL-1");
    for key in [&two, &first] {
        h.taken("PUT", &format!("proxies/{p}/nodes/{key}"), json!({"enabled": false})).await;
    }
    let got = h.taken("PUT", &format!("proxies/{p}/nodes/{first}"), json!({"enabled": true})).await;
    let enabled: Vec<_> = got["nodes"].as_array().unwrap().iter().map(|n| n["enabled"].clone()).collect();
    assert_eq!(enabled, [json!(true), json!(true), json!(false)]);
    let got = h.taken("PUT", &at, json!({})).await;
    assert_eq!((&got["sources"][0]["nodes"], got.get("skipped")), (&json!(3), None));
    let got = h.taken("PUT", &at, json!({"text": links(0, 2)})).await;
    assert_eq!((&got["sources"][0]["nodes"], &got["skipped"]), (&json!(2), &json!(0)));
    assert_eq!(h.data()["proxies"][0]["disabled"], json!([]));
    let n0 = node_key(&sid, "n0");
    h.taken("PUT", &format!("proxies/{p}/nodes/{n0}"), json!({"enabled": false})).await;
    let got = h.taken("DELETE", &at, Value::Null).await;
    assert_eq!((&got["sources"], &got["nodes"]), (&json!([]), &json!([])));
    assert_eq!(h.data()["proxies"][0]["disabled"], json!([]));
    assert!(log::take_lines().join("\n").contains(&format!("source {sid} removed")));
    assert_eq!(m.stop().await, exit::OK);
}

// B76, P54: the limit is counted after the conditions, which also forget the
// switches of what they leave out.
#[tokio::test]
async fn b76_the_limit_is_counted_after_the_conditions() {
    let h = H::new().await;
    let entry = |n: usize| json!({"name": format!("n{n}"), "item": {"link": "trojan://p@192.0.2.1:443"}});
    let nodes: Vec<Value> = (0..201).map(entry).collect();
    // More than fit, as no edit leaves it.
    let data = json!({"schema": SCHEMA, "model": model(json!({})), "owned": {"tun": null, "routes": []},
        "proxies": [{"id": "p1", "title": "x", "enabled": true, "pick": "manual", "uplink": null,
            "sources": [{"id": "s1", "nodes": nodes, "subscription": {"url": "https://a.example/",
                "profile": "clash", "headers": [], "hwid": null, "keep": [], "drop": [],
                "refreshHours": 0, "fetchedAt": 7}}],
            "disabled": [node_key("s1", "n0"), node_key("s1", "n1")], "chosen": node_key("s1", "n0")}]});
    std::fs::write(h.path("data/shoes.json"), data.to_string()).expect("written");
    let m = h.started().await;
    let at = "proxies/p1/sources/s1";
    let drop = json!({"drop": [{"server": "n0"}]});
    let got = h.taken("PUT", at, drop).await;
    assert_eq!(got["sources"][0]["nodes"], 200, "{}", got["sources"]);
    assert_eq!((&got["chosen"], &got["sources"][0]["fetchedAt"]), (&Value::Null, &json!(7)));
    assert_eq!(h.data()["proxies"][0]["disabled"], json!([node_key("s1", "n1")]));
    let got = h.taken("PUT", at, json!({"keep": [{"server": "n5"}, {"server": "n2"}]})).await;
    let names: Vec<_> = got["nodes"].as_array().unwrap().iter().map(|n| n["name"].clone()).collect();
    assert_eq!(names, [json!("n5"), json!("n2")]);
    let kept = &h.data()["proxies"][0]["sources"][0]["subscription"];
    assert_eq!(kept["drop"], json!([{"server": "n0"}]));
    assert_eq!(m.stop().await, exit::OK);
}
