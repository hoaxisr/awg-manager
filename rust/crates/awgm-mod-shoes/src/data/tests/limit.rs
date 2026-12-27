//! The limit of the routes of the lists (B62).

use super::*;

// B62: lists are routed whole, in the order of the rules, as long as their
// routes fit; a later smaller one may still fit. Pools and written
// addresses do not count and keep their routes.
#[test]
fn b62_lists_beyond_the_limit_get_no_routes() {
    let set =
        |tag: &str| json!({"tag": tag, "url": format!("https://e/{tag}"), "format": "srs"});
    let tunnel = json!({"tunnel": "t-aaaaaa"});
    let changes = json!({
        "dnsServers": ["https://1.1.1.1/dns-query"],
        "ruleSets": [set("z-first"), set("big"), set("small"), set("merging")],
        "rules": [
            {"ruleSets": ["z-first"], "target": tunnel},
            {"ruleSets": ["big", "small", "merging"], "ipCidrs": ["8.0.0.0/8"], "target": tunnel}
        ]
    });
    let room = 10;
    let mut merging = scattered(0x0900_0000, 1);
    // Halves of one /24 and a written range: one route, and none.
    merging.ranges = ["9.0.0.0/25", "9.0.0.128/25", "8.1.0.0/16"]
        .iter()
        .map(|r| Net::parse(r).expect(r))
        .collect();
    let lists = Lists::from([
        (
            "z-first".to_owned(),
            scattered(0x0100_0000, LIST_ROUTE_LIMIT - room),
        ),
        ("big".to_owned(), scattered(0x0200_0000, room + 1)),
        ("small".to_owned(), scattered(0x0300_0000, room - 1)),
        ("merging".to_owned(), merging),
    ]);
    let (routes, states, _) = model(changes).routes(&lists);
    // The two pools and the written range, then the lists.
    assert_eq!(routes.len(), 3 + LIST_ROUTE_LIMIT);
    for route in [
        "198.18.0.0/15",
        "fc00::/18",
        "8.0.0.0/8",
        "9.0.0.0/24",
        "3.0.0.0/32",
    ] {
        assert!(routes.contains(route), "{route}");
    }
    assert!(!routes.contains("2.0.0.0/32"));
    let of = |tag: &str| states.iter().find(|s| s.tag == tag).expect(tag);
    for tag in ["z-first", "small", "merging"] {
        assert!(!of(tag).over_limit, "{tag}");
    }
    assert_eq!(of("merging").routes, 1);
    let big = of("big");
    assert_eq!((big.ranges, big.routes), (room + 1, room + 1));
    assert!(big.over_limit);
}
