//! The routes of a model and what gets none (B51, B60, B65).

use super::*;

// B60: the ranges of a list get routes under the exclusions of B51, and the
// state counts those that do not.
#[test]
fn b60_lists_are_routed_like_written_addresses() {
    let tunnel = json!({"tunnel": "t-aaaaaa"});
    let set =
        |tag: &str| json!({"tag": tag, "url": format!("https://e/{tag}"), "format": "srs"});
    let changes = json!({
        "fakeIp": {"enabled": false, "ipv4Range": "198.18.0.0/15", "ipv6Range": null},
        "dnsServers": ["udp://9.9.9.9:53"],
        "ruleSets": [set("a"), set("b"), set("c"), set("d"), set("plain")],
        "rules": [
            {"ipCidrs": ["7.0.0.0/8"], "target": "direct"},
            {"ruleSets": ["a"], "target": tunnel},
            {"sources": ["192.168.1.2"], "ruleSets": ["b"], "target": tunnel},
            {"quic": true, "ruleSets": ["b"], "target": "block"},
            {"ruleSets": ["c"], "target": "block"},
            // `a` again, and after it nothing is safe.
            {"ruleSets": ["a", "plain"], "target": "direct"},
            {"ruleSets": ["d"], "ipCidrs": ["8.8.8.0/24"], "target": tunnel}
        ]
    });
    let lists = Lists::from([
        (
            "a".to_owned(),
            list(
                &[
                    "10.1.0.0/16",
                    "0.0.0.0/0",
                    "9.9.9.0/24",
                    "7.1.0.0/16",
                    "5.0.0.0/24",
                    "2001:db9::/32",
                ],
                2,
            ),
        ),
        ("b".to_owned(), list(&["6.0.0.0/24"], 0)),
        ("c".to_owned(), list(&["5.0.1.0/24", "5.0.0.7/32"], 0)),
        ("d".to_owned(), list(&["4.0.0.0/24"], 0)),
        ("plain".to_owned(), list(&["3.0.0.0/24"], 0)),
    ]);
    let (routes, states, _) = model(changes).routes(&lists);
    assert_eq!(
        routes.into_iter().collect::<Vec<_>>(),
        ["2001:db9::/32", "5.0.0.0/23"]
    );
    let state = |tag: &str, ranges, unrouted, omitted, routes| ListState {
        tag: tag.to_owned(),
        ranges,
        unrouted,
        omitted,
        routes,
        over_limit: false,
    };
    assert_eq!(
        states,
        [
            state("a", 6, 4, 2, 2),
            state("b", 1, 1, 0, 0),
            state("c", 2, 0, 0, 2),
            state("d", 1, 1, 0, 0),
        ]
    );
}

/// What a model leaves without routes for each reason but a DNS server.
fn unrouted_for_every_reason() -> Vec<Unrouted> {
    let tunnel = json!({"tunnel": "t-aaaaaa"});
    let changes = json!({
        // The default 8.8.8.8 would take 8.0.0.0/8 out of the routes.
        "dnsServers": ["https://1.1.1.1/dns-query"],
        "fakeIp": {"enabled": false, "ipv4Range": "198.18.0.0/15", "ipv6Range": null},
        "ruleSets": [{"tag": "a", "url": "https://e/a", "format": "srs"}],
        "rules": [
            {"ipCidrs": ["7.0.0.0/8"], "target": "direct"},
            {"ipCidrs": ["10.1.0.0/16", "0.0.0.0/0", "7.1.0.0/16", "8.0.0.0/8"],
             "target": tunnel},
            {"sources": ["192.168.1.2"], "ipCidrs": ["5.0.0.0/8", "8.1.0.0/16"],
             "target": tunnel},
            {"quic": true, "ipCidrs": ["6.0.0.0/8"], "target": "block"},
            {"ruleSets": ["a"], "target": tunnel},
            {"domains": [], "target": "direct"},
            {"ipCidrs": ["9.0.0.0/8"], "target": "block"}
        ]
    });
    let many: Vec<String> = (0..12).map(|i| format!("192.168.{i}.0/24")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let lists = Lists::from([("a".to_owned(), list(&many, 0))]);
    model(changes).routes(&lists).2
}

// B65: each reason has a code of its own, `dnsServer` in the test below;
// the two about a direct rule name it.
#[test]
fn b65_every_unrouted_entry_has_a_code() {
    let said: Vec<Value> = unrouted_for_every_reason()
        .iter()
        .map(|e| {
            let e = serde_json::to_value(e).expect("serializes");
            json!([e["rule"], e["code"], e["by"]])
        })
        .collect();
    assert_eq!(
        said,
        [
            json!([1, "private", null]),
            json!([1, "defaultRoute", null]),
            json!([1, "directOverlap", 0]),
            json!([2, "source", null]),
            json!([3, "quic", null]),
            json!([4, "private", null]),
            json!([6, "afterDirect", 5]),
        ]
    );
}

// B65: every range of a rule that gets no route is named with its rule and
// why. The first case is the one of the review.
#[test]
fn b65_ranges_without_a_route_are_named() {
    let tunnel = json!({"tunnel": "t-aaaaaa"});
    let off = json!({"enabled": false, "ipv4Range": "198.18.0.0/15", "ipv6Range": null});
    let one = model(json!({
        "fakeIp": off,
        "rules": [{"ipCidrs": ["1.0.0.0/8"], "target": tunnel}]
    }));
    let (routes, _, unrouted) = one.routes(&Lists::new());
    assert!(routes.is_empty());
    assert_eq!(
        serde_json::to_value(&unrouted).expect("serializes"),
        json!([{"rule": 0, "ruleSet": null, "ranges": ["1.0.0.0/8"], "count": 1,
                "code": "dnsServer", "by": null,
                "reason": "it holds the DNS server 1.1.1.1, which shoes dials direct"}])
    );

    let unrouted = unrouted_for_every_reason();
    let said: Vec<(usize, &str, usize, &str)> = unrouted
        .iter()
        .map(|e| (e.rule, e.ranges[0].as_str(), e.count, e.reason.as_str()))
        .collect();
    let source = "the rule has a source condition, which a route cannot carry";
    assert_eq!(
        said,
        [
            (
                1,
                "10.1.0.0/16",
                1,
                "it overlaps the private range 10.0.0.0/8 (B32)"
            ),
            (1, "0.0.0.0/0", 1, "a default route is never made"),
            (1, "7.1.0.0/16", 1, "it overlaps 7.0.0.0/8 of direct rule 0"),
            // 8.1.0.0/16 is routed by rule 1 all the same.
            (2, "5.0.0.0/8", 1, source),
            (
                3,
                "6.0.0.0/8",
                1,
                "the rule has a QUIC condition, which a route cannot carry"
            ),
            (
                4,
                "192.168.0.0/24",
                12,
                "it overlaps the private range 192.168.0.0/16 (B32)"
            ),
            (
                6,
                "9.0.0.0/8",
                1,
                "the rule comes after direct rule 5, which may take any address: \
                 it has a rule list or no destination"
            ),
        ]
    );
    assert_eq!(unrouted[5].ranges.len(), UNROUTED_SHOWN);
}

// B60: ranges are merged where the addresses stay the same, never into a
// default route.
#[test]
fn b60_merged_ranges_cover_the_same_addresses() {
    let merge = |ranges: &[&str]| -> Vec<String> {
        merged(list(ranges, 0).ranges)
            .iter()
            .map(Net::to_string)
            .collect()
    };
    assert_eq!(
        merge(&[
            "1.0.1.0/24",
            "1.0.0.0/24",
            "1.0.0.128/25",
            "1.0.2.0/24",
            "1.0.0.0/24"
        ]),
        ["1.0.0.0/23", "1.0.2.0/24"]
    );
    // Neighbours that are not halves of one prefix stay apart.
    assert_eq!(
        merge(&["1.0.1.0/24", "1.0.2.0/24"]),
        ["1.0.1.0/24", "1.0.2.0/24"]
    );
    assert_eq!(
        merge(&["128.0.0.0/1", "0.0.0.0/1", "8000::/1", "::/1"]),
        ["0.0.0.0/1", "128.0.0.0/1", "::/1", "8000::/1"]
    );
    assert_eq!(
        merge(&["255.255.255.255", "255.255.255.254"]),
        ["255.255.255.254/31"]
    );
}

// B51: what is routed into the TUN, and what never is.
#[test]
fn b51_routes_are_the_pools_and_the_safe_addresses() {
    let tunnel = json!({"tunnel": "t-aaaaaa"});
    let changes = json!({
        "dnsServers": ["udp://9.9.9.9:53", "udp://[2001:db8::53]"],
        "rules": [
            {"ipCidrs": ["100.64.1.0/24"], "target": "direct"},
            {"ipCidrs": ["203.0.113.7/24", "2001:db9::/32", "198.51.100.1"], "target": tunnel},
            {"ipCidrs": ["192.0.2.0/24"], "target": "block"},
            // Private, everything, a resolver and a direct range.
            {"ipCidrs": ["10.1.0.0/16", "0.0.0.0/0", "9.9.9.0/24", "2001:db8::/32", "100.64.0.0/16"], "target": tunnel},
            {"sources": ["192.168.1.2"], "ipCidrs": ["5.0.0.0/8"], "target": tunnel},
            {"quic": true, "ipCidrs": ["6.0.0.0/8"], "target": tunnel},
            {"ipCidrs": ["7.0.0.0/8"], "target": "direct"},
            {"ipCidrs": ["8.0.0.0/8"], "target": tunnel}
        ]
    });
    let routes = |changes: &Value| {
        model(changes.clone())
            .routes(&Lists::new())
            .0
            .into_iter()
            .collect::<Vec<_>>()
    };
    assert_eq!(
        routes(&changes),
        [
            "192.0.2.0/24",
            "198.18.0.0/15",
            "198.51.100.1/32",
            "2001:db9::/32",
            "203.0.113.0/24",
            "8.0.0.0/8",
            "fc00::/18"
        ]
    );
    let off =
        json!({"fakeIp": {"enabled": false, "ipv4Range": "198.18.0.0/15", "ipv6Range": null}});
    assert_eq!(routes(&off), Vec::<String>::new());
    // A list that goes direct may hold any address.
    for earlier in [
        json!({"ruleSets": ["l"], "target": "direct"}),
        json!({"sources": ["192.168.1.2"], "target": "direct"}),
    ] {
        let changes = json!({"rules": [earlier, {"ipCidrs": ["8.0.0.0/8"], "target": tunnel}]});
        assert_eq!(routes(&changes), ["198.18.0.0/15", "fc00::/18"]);
    }
}

// B51, B93: the judging pool of the DNS proxy is nowhere in the model, so
// nothing routes it.
#[test]
fn b51_the_judging_pools_get_no_route() {
    let model = model(json!({
        "fakeIp": {"enabled": true, "ipv4Range": "198.18.0.0/15", "ipv6Range": "fc00::/18"}
    }));
    let config = build(&model, &[]).expect("builds");
    let yaml = crate::config::render(&config).expect("renders");
    assert!(yaml.contains("240.0.0.0/8") && yaml.contains("100::/64"), "{yaml}");
    let (routes, ..) = model.routes(&Lists::new());
    assert_eq!(
        routes.into_iter().collect::<Vec<_>>(),
        ["198.18.0.0/15", "fc00::/18"]
    );
}
