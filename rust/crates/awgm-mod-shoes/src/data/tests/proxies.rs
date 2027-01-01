//! What is kept of a proxy and what is answered (B72, B73).

use super::*;
use crate::link::node_key;
use crate::sub::Usage;

fn data() -> Data {
    Data {
        proxies: vec![read(proxy())],
        ..Data::default()
    }
}

// B72: the file holds a proxy as written here, the secrets too, and knows every
// field of it.
#[test]
fn b72_a_proxy_is_kept_whole() {
    let file = serde_json::to_value(data()).expect("serializes");
    assert_eq!(file["proxies"], json!([proxy()]));
    assert_eq!(serde_json::from_value::<Data>(file.clone()).expect("reads"), data());
    let source = "/proxies/0/sources/0";
    for place in ["", "/subscription", "/subscription/headers/0", "/nodes/0"] {
        for of in ["/proxies/0".to_owned(), format!("{source}{place}")] {
            let mut changed = file.clone();
            changed.pointer_mut(&of).expect(&of)["colour"] = json!(1);
            serde_json::from_value::<Data>(changed).expect_err(&of);
        }
    }
}

// B73. The whole answer, so that a field more is seen here. Mutations: `url` or
// `nodes` of the source in the view; a switched off node as enabled; a choice
// that is gone; `hasHeaders` whatever the headers: red.
#[test]
fn b73_the_answer_has_no_secret() {
    let model = model(json!({"rules": [{"domains": ["a.example"], "target": {"proxy": "p1"}}]}));
    let usage = Usage { used: 5, total: Some(10), expire: None };
    let mut proxy = read(proxy());
    let ids = |source: &str| ("p1".to_owned(), source.to_owned());
    let told = SourceSeen { error: Some("shoes.sub_tls".to_owned()), usage: Some(usage), skipped: 2, fetched_at: None };
    let seen = Seen::from([(ids("s1"), told)]);
    let node = |source: &str, name: &str, protocol: &str, rest: Value| {
        let mut node = json!({"key": node_key(source, name), "source": source, "name": name, "protocol": protocol,
                              "server": null, "enabled": true, "unsupported": null, "notes": []});
        for (key, value) in rest.as_object().expect("an object") {
            node[key] = value.clone();
        }
        node
    };
    let answer = serde_json::to_value(view(&model, &proxy, &seen)).expect("serializes");
    assert_eq!(
        answer,
        json!({
            "id": "p1", "title": "Работа", "icon": "globe", "enabled": true, "pick": "manual",
            "uplink": "t-aaaaaa", "chosen": node_key("s1", "fast"),
            "sources": [
                {"id": "s1", "kind": "subscription", "nodes": 3, "host": "sub.example.org", "profile": "happ",
                 "keep": [{"country": "NL"}, {"word": "fast"}], "drop": [{"server": "NL-2"}],
                 "refreshHours": 24, "fetchedAt": 1798000000, "hasHeaders": true, "error": "shoes.sub_tls",
                 "usage": {"used": 5, "total": 10, "expire": null}, "skipped": 2},
                {"id": "s2", "kind": "links", "nodes": 2}
            ],
            "nodes": [
                node("s1", "NL-1", "vless", json!({"server": "nl.example", "notes": ["fp"]})),
                node("s1", "NL grpc", "vless", json!({"unsupported": "grpc"})),
                node("s1", "fast", "trojan", json!({"server": "192.0.2.7"})),
                node("s2", "NL-1", "hysteria2", json!({"server": "192.0.2.8", "enabled": false})),
                node("s2", "ss", "ss", json!({"unsupported": "bad_link"}))
            ],
            "nodeOrder": [],
            "usedIn": {"rules": [0], "groups": [], "rest": false}
        })
    );
    for secret in SECRETS {
        assert!(!answer.to_string().contains(secret), "{secret}");
    }
    proxy.sources[0].subscription.as_mut().expect("a subscription").headers.clear();
    let bare = serde_json::to_value(view(&model, &proxy, &seen)).expect("serializes");
    assert_eq!(bare["sources"][0]["hasHeaders"], false);
    proxy.sources.remove(0);
    assert_eq!(view(&model, &proxy, &seen).chosen, None);
}

// B72. Mutation: a derived `Debug` of what holds a secret: red.
#[test]
fn b72_debug_shows_no_secret() {
    let shown = format!("{:?}", data());
    assert!(shown.contains("sources"), "{shown}");
    for secret in SECRETS {
        assert!(!shown.contains(secret), "{secret}: {shown}");
    }
}

// P49. Mutations: the key of the name alone, or of the link too: red.
#[test]
fn b72_a_node_is_its_source_and_its_name() {
    let key = node_key("s1", "NL-1");
    assert_eq!((key.len(), key.bytes().all(|b| b.is_ascii_hexdigit())), (12, true));
    for (source, name) in [("s2", "NL-1"), ("s1", "NL-2"), ("s1N", "L-1")] {
        assert_ne!(node_key(source, name), key, "{source} {name}");
    }
    // What the disk of a router has: another way to count them loses the
    // switches and the choices.
    assert_eq!(key, "7fb1f69aea0e");
}

// B34, B72: a selector chooses among tunnels and proxies.
#[test]
fn b72_a_proxy_is_a_choice() {
    let groups = json!([{"tag": "auto", "kind": "selector",
                         "members": [{"proxy": "p1"}, {"tunnel": "t-aaaaaa"}, {"proxy": "p2"}]}]);
    let model = model(json!({"groups": groups}));
    let proxy = |id: &str| Member::Proxy(id.to_owned());
    let chosen = |member: Member| BTreeMap::from([("auto".to_owned(), member)]);
    assert_eq!(model.choices(&BTreeMap::new()), chosen(proxy("p1")));
    assert_eq!(model.choices(&chosen(proxy("p2"))), chosen(proxy("p2")));
    assert_eq!(model.choices(&chosen(proxy("p3"))), chosen(proxy("p1")));
    assert_eq!(model.exits().len(), 1);
    assert_eq!((proxy("p1").engine_name(), proxy("p1").to_string()), ("px.p1".to_owned(), "p1".to_owned()));
}

// P45, B73: the wrappers of beta 4 are told by their own words, one of
// NaiveProxy whatever its scheme. Mutations: `naive+https` answered as it is;
// `anytls` or `naive` left out of the report: red.
#[test]
fn b73_anytls_and_naive_are_named() {
    let link = |name: &str, link: &str| json!({"name": name, "item": {"link": link}});
    let mut data = data();
    let nodes = [
        link("a", "anytls://p@a.example"),
        link("n", "naive+https://u:p@n.example"),
        link("q", "naive+quic://u:p@q.example"),
    ];
    let source = serde_json::from_value(json!({"id": "s3", "subscription": null, "nodes": nodes})).expect("a source");
    data.proxies[0].sources = vec![source];
    let view = serde_json::to_value(view(&model(json!({})), &data.proxies[0], &Seen::new())).expect("serializes");
    let told: Vec<_> = (0..3).map(|i| (&view["nodes"][i]["protocol"], &view["nodes"][i]["unsupported"])).collect();
    let (anytls, naive, quic) = (json!("anytls"), json!("naive"), json!("naive_quic"));
    assert_eq!(told, [(&anytls, &Value::Null), (&naive, &Value::Null), (&naive, &quic)]);
    assert_eq!(report(&data, &Seen::new()).nodes, BTreeMap::from([("anytls", 1), ("naive", 2)]));
}
