//! The engine configuration of a model: cache, links, lists (B42, B47, B48, B56).

use super::*;

// B56: lists are kept on disk only where the model says so.
#[test]
fn b56_the_rule_cache_is_off_by_default() {
    let mut file = serde_json::to_value(Data::default()).expect("serializes");
    let without = file["model"].as_object_mut().expect("an object");
    without.remove("ruleCacheDir");
    let model = serde_json::from_value::<Data>(file).expect("reads").model;
    let dir = |m: &Model| build(m, &[]).map(|c| c.rule_cache_dir);
    assert_eq!(dir(&model), Ok(None));
    for (set, got) in [
        (None, None),
        (Some("shoes-rules"), Some("/opt/etc/s/shoes-rules")),
        (Some("/opt/var/rules"), Some("/opt/var/rules")),
        (Some("lists"), Some("/opt/etc/s/lists")),
    ] {
        let mut model = model.clone();
        model.rule_cache_dir = set.map(str::to_owned);
        assert_eq!(dir(&model), Ok(got.map(PathBuf::from)), "{set:?}");
    }
    for bad in ["", "..", "../x", "./x"] {
        let mut model = model.clone();
        model.rule_cache_dir = Some(bad.to_owned());
        let error = dir(&model).expect_err(bad);
        assert_eq!(error.field.as_deref(), Some("ruleCacheDir"), "{bad}");
    }
}

// B56: with the cache a list is not refreshed more often than the bound;
// without it any interval goes.
#[test]
fn b56_a_cached_list_has_a_shortest_interval() {
    let mut model = rich();
    model.groups.clear();
    model.rules.clear();
    model.fallback = TargetModel::Direct;
    model.rule_sets[0].via = None;
    let mut at = |cache: Option<&str>, interval: &str| {
        model.rule_cache_dir = cache.map(str::to_owned);
        model.rule_sets[0].update_interval = Some(interval.to_owned());
        build(&model, &[]).map(drop).map_err(|e| e.field)
    };
    assert_eq!(at(None, "1s"), Ok(()));
    let refused = Err(Some("ruleSets[0].updateInterval".to_owned()));
    for short in ["1s", "359m", "5h"] {
        assert_eq!(at(Some("lists"), short), refused, "{short}");
    }
    for long in ["6h", "360m", "21600s", "1d"] {
        assert_eq!(at(Some("lists"), long), Ok(()), "{long}");
    }
}

// B47: a tunnel with a link is bound to it, one without to a device that
// does not exist; no rule changes its target.
#[test]
fn b47_a_tunnel_without_a_link_never_means_direct() {
    let all = [
        ("t-aaaaaa", "opkgtun1"),
        ("t-bbbbbb", "nwg0"),
        ("t-cccccc", "nwg1"),
        ("t-dddddd", "nwg2"),
    ];
    let linked = build(&rich(), &all).expect("builds");
    let bare = build(&rich(), &all[1..2]).expect("builds");
    let bound = |config: &EngineConfig| -> Vec<(String, String)> {
        config
            .tunnels
            .iter()
            .map(|t| (t.tag.clone(), t.interface.clone()))
            .collect()
    };
    let want = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    };
    assert_eq!(bound(&linked), want(&all));
    assert_eq!(
        bound(&bare),
        want(&[
            ("t-aaaaaa", NO_LINK),
            ("t-bbbbbb", "nwg0"),
            ("t-cccccc", NO_LINK),
            ("t-dddddd", NO_LINK)
        ])
    );
    assert_eq!(bare.rules, linked.rules);
    assert_eq!(bare.groups, linked.groups);
    assert_eq!(bare.fallback, Target::Tunnel("t-dddddd".to_owned()));
    let yaml = render(&bare).expect("renders");
    assert!(
        yaml.contains(
            "bind_interface: \"awgm.nolink\", protocol: {type: direct}}, bootstrap_url"
        ),
        "{yaml}"
    );
}

// B42: references inside the model.
#[test]
fn b42_broken_references_are_named() {
    let cases = [
        (
            json!({"rules": [{"ruleSets": ["x"], "target": "block"}]}),
            Some("rules[0].ruleSets"),
        ),
        (
            json!({"ruleSets": [{"tag": "a b", "url": "https://e/a", "format": "srs"}]}),
            Some("ruleSets[0]"),
        ),
        (
            json!({"ruleSets": [{"tag": "a", "url": "file:///a", "format": "srs"}]}),
            Some("ruleSets[0]"),
        ),
        (
            json!({"ruleSets": [{"tag": "a", "url": "https://e/a", "format": "srs"},
                              {"tag": "a", "url": "https://e/b", "format": "srs"}]}),
            Some("ruleSets[1]"),
        ),
        (
            json!({"rules": [{"domains": ["a.example"], "target": {"group": "none"}}]}),
            Some("rules[0].target"),
        ),
        (json!({"rules": [{"target": "block"}]}), Some("rules[0]")),
        (json!({"dnsServers": []}), Some("dnsServers")),
    ];
    for (changes, field) in cases {
        let error = build(&model(changes.clone()), &[]).expect_err(&changes.to_string());
        assert_eq!(error.field.as_deref(), field, "{changes}: {error}");
    }
}

// B48: every list has its tag for a name; lists with one URL share the
// first of their tags, because shoes takes one name for one source.
#[test]
fn b48_the_name_of_a_list_is_a_tag_and_one_per_url() {
    let list =
        |tag: &str, url: &str, format: &str| json!({"tag": tag, "url": url, "format": format});
    let changes = json!({
        "ruleSets": [list("zeta", "https://e/a", "srs"), list("own", "https://e/b", "srs"),
                     list("beta", "https://e/a", "srs"), list("Raw", "https://e/c", "json"),
                     list("bin", "https://e/c", "srs")],
        "rules": [{"ruleSets": ["zeta", "own", "beta", "Raw", "bin"], "target": "block"}]
    });
    let yaml = render(&build(&model(changes), &[]).expect("builds")).expect("renders");
    // The rules of the inbound, after the group of names for Fake DNS.
    let (_, rules) = yaml.split_once("- device_name:").expect("the inbound");
    let named: Vec<&str> = rules
        .split("{name: \"")
        .skip(1)
        .map(|rest| rest.split_once('"').expect("closed").0)
        .collect();
    assert_eq!(named, ["beta", "own", "beta", "Raw", "Raw"], "{yaml}");
}

// B48: two tags for one URL and format are one list to shoes, which takes
// one way to fetch it. Another format is another list.
#[test]
fn b48_two_tags_of_one_url_are_fetched_one_way() {
    let tunnel = json!("t-aaaaaa");
    let second = |format: &str, interval: Value, via: Value| {
        let changes = json!({"ruleSets": [
            {"tag": "a", "url": "https://e/a", "format": "srs"},
            {"tag": "b", "url": "https://e/a", "format": format,
             "updateInterval": interval, "via": via}
        ]});
        build(&model(changes), &[]).map(drop).map_err(|e| e.field)
    };
    assert_eq!(second("srs", Value::Null, Value::Null), Ok(()));
    assert_eq!(second("json", json!("1d"), tunnel.clone()), Ok(()));
    let refused = Err(Some("ruleSets[1]".to_owned()));
    assert_eq!(second("srs", json!("1d"), Value::Null), refused);
    assert_eq!(second("srs", Value::Null, tunnel), refused);
}
