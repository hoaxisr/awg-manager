//! The rule by the autolist in the engine configuration (B107).

use super::*;
use crate::data::autolist::Sites;

fn of(sites: &[&str]) -> BTreeSet<String> {
    sites.iter().map(|site| (*site).to_owned()).collect()
}

/// What shoes gets for `rules`, with a group and a proxy to send to.
fn yaml(rules: Value, sites: &[&str]) -> Result<String, Invalid> {
    let model = model(json!({
        "rules": rules,
        "groups": [{"tag": "auto", "kind": "fallback", "members": [{"tunnel": "t-bbbbbb"}]}]
    }));
    let links = BTreeMap::from([("t-aaaaaa".parse().expect("an id"), "nwg0".to_owned())]);
    let proxies = [read(proxy())];
    let sites = of(sites);
    let beside = Beside { proxies: &proxies, autolist: &sites, check_port: 41080 };
    let (run, data) = (Path::new("/run/s"), Path::new("/opt/etc/s"));
    let config = model.engine_config(&beside, &links, "opkgtun0", run, data, &Secret::new("k"))?;
    Ok(render(&config).expect("renders"))
}

fn by_autolist(target: Value) -> Value {
    json!([{"domains": ["a.example"], "target": "block"}, {"autolist": true, "target": target}])
}

/// The entry for checks with its rule.
fn entry(yaml: &str) -> Option<&str> {
    let (_, rest) = yaml.split_once("- address: ")?;
    rest.split_once("\n\n").map(|(entry, _)| entry)
}

// B107. Mutations: the sites not in the rule; the rule not the last of its
// place; the sites not in the group of Fake DNS: red.
#[test]
fn b107_the_sites_are_suffixes_of_the_rule() {
    let got = yaml(by_autolist(json!({"tunnel": "t-aaaaaa"})), &["forum.example.com", "b.example"]).expect("builds");
    let sites = "{domain_suffix: [\"b.example\", \"forum.example.com\"]}";
    let rule = format!("    - conditions: {sites}\n      client_chain: \"via.t-aaaaaa\"\n    - conditions: {{any_destination: true}}\n");
    assert!(got.contains(&rule), "{got}");
    assert!(got.contains(&format!("    - {{domain: [\"a.example\"]}}\n    - {sites}\n\n")), "{got}");
}

// B107. Mutations: the entry listens on every address; it has the rules of the
// TUN; it is there for a rule that leads nowhere: red.
#[test]
fn b107_the_entry_leads_to_the_exit_of_the_rule_alone() {
    for (target, chain) in [
        (json!({"tunnel": "t-aaaaaa"}), "via.t-aaaaaa"),
        (json!({"group": "auto"}), "auto"),
        (json!({"proxy": "p1"}), "px.p1"),
    ] {
        let got = yaml(by_autolist(target), &["b.example"]).expect("builds");
        let wanted = format!(
            "\"127.0.0.1:41080\"\n  name: awgm.check\n  protocol: {{type: socks, udp_enabled: false}}\n  \
             dns: {{servers: awgm-dns}}\n  rules:\n    - conditions: {{any_destination: true}}\n      client_chain: \"{chain}\""
        );
        assert_eq!(entry(&got), Some(wanted.as_str()), "{got}");
    }
    for target in ["direct", "block"] {
        assert_eq!(entry(&yaml(by_autolist(json!(target)), &["b.example"]).expect("builds")), None);
    }
}

// B107. Mutations: an empty list leaves the rule without a condition, which is a
// refusal, or with its source alone, which takes every site of that client: red.
#[test]
fn b107_an_empty_list_takes_nothing() {
    let rules = json!([{"autolist": true, "sources": ["192.168.1.5"], "target": "block"}]);
    let got = yaml(rules, &[]).expect("builds");
    let wanted = "{all: [{source_ip_cidr: [\"192.168.1.5/32\"]}, {domain_suffix: [\"awgm-autolist.invalid\"]}]}";
    assert!(got.contains(wanted), "{got}");
    assert!(!yaml(by_autolist(json!("block")), &["b.example"]).expect("builds").contains("awgm-autolist"));
}

// B107. Mutations: sites kept without a rule, or an entry without one, change the file
// of a model that has none; the field is written into every rule: red.
#[test]
fn b107_without_such_a_rule_nothing_differs() {
    let rules = json!([{"domains": ["a.example"], "target": {"tunnel": "t-aaaaaa"}}]);
    let got = yaml(rules.clone(), &["b.example"]).expect("builds");
    assert_eq!(got, yaml(rules.clone(), &[]).expect("builds"));
    assert!(!got.contains("b.example") && !got.contains("awgm.check") && !got.contains("awgm-autolist"), "{got}");
    let kept = serde_json::to_value(Data { model: model(json!({ "rules": rules })), ..Data::default() }).expect("serializes");
    assert!(!kept.to_string().contains("autolist"), "{kept}");
}

// B107. Mutation: a second rule by the autolist is taken: red.
#[test]
fn b107_one_rule_can_have_it() {
    let two = json!([{"autolist": true, "target": "block"}, {"quic": true, "target": "block"}, {"autolist": true, "target": "direct"}]);
    let refused = yaml(two, &[]).expect_err("refused");
    assert_eq!(refused.to_string(), "rules[2].autolist: rule 0 has the autolist already, and only one rule can");
}

// B107, B62. Mutation: a direct rule by the autolist is one without a
// destination, so that the rules after it lose their routes: red.
#[test]
fn b107_a_direct_rule_by_it_closes_no_route() {
    let rules = json!([{"autolist": true, "target": "direct"}, {"ipCidrs": ["203.0.113.0/24"], "target": {"tunnel": "t-aaaaaa"}}]);
    let (routes, _, unrouted) = model(json!({ "rules": rules })).routes(&Lists::default());
    assert!(routes.contains("203.0.113.0/24"), "{routes:?}");
    assert_eq!(unrouted.len(), 0);
}

// B107. Mutations: an entry as it came; a zone, an address, a pattern or no
// domain at all taken; one more than the limit taken: red.
#[test]
fn b107_what_the_neighbour_says_is_checked() {
    let read = |domains: Value| serde_json::from_value::<Sites>(json!({"domains": domains, "later": 1})).expect("of the form");
    let (sites, none) = read(json!(["Forum.Example.com.", "forum.example.com", "xn--e1aybc.xn--p1ai", "com", "192.0.2.1", "*.a.example", "a b.example", "", "x\"]}"]))
        .checked()
        .expect("few");
    assert_eq!((sites, none), (of(&["forum.example.com", "xn--e1aybc.xn--p1ai"]), 6));
    let many = |count: usize| read((0..count).map(|n| format!("s{n}.example")).collect()).checked().map(|(sites, _)| sites.len());
    assert_eq!((many(AUTOLIST_LIMIT), many(AUTOLIST_LIMIT + 1)), (Ok(2000), Err(2001)));
    for other in [json!({}), json!([]), json!({"domains": "a.example"}), json!({"domains": [1]})] {
        assert!(serde_json::from_value::<Sites>(other).is_err());
    }
}
