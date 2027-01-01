//! Why a proxy is refused, what holds one, how many nodes it takes (B72).

use super::*;
use crate::sub::{Entry, Item, Rule};

type Refusal = (u16, String, Value);

fn refusal(proxy: &ProxyModel) -> Option<Refusal> {
    let fail = check_proxy(proxy).err()?;
    for secret in SECRETS {
        assert!(!format!("{fail:?}").contains(secret), "{fail:?}");
    }
    Some((fail.0.as_u16(), fail.1.code, fail.1.details.expect("details")))
}

// Mutations: any one of the checks away; `http://` as any other address; the
// address in the message: red.
#[test]
fn b72_refusals_name_the_place() {
    assert_eq!(refusal(&read(proxy())), None);
    let sub = "/sources/0/subscription";
    let header = |name: &str, value: &str| json!([{"name": "X-A", "value": "1"}, {"name": name, "value": value}]);
    let table = [
        ("/id", json!("a.b"), "invalid_proxy", "id"),
        ("/id", json!(""), "invalid_proxy", "id"),
        ("/title", json!(""), "invalid_proxy", "title"),
        ("/icon", json!("No Icon"), "invalid_proxy", "icon"),
        ("/sources/1/id", json!("s1"), "invalid_source", "sources[1].id"),
        ("/sources/1/id", json!("s\u{0}"), "invalid_source", "sources[1].id"),
        ("/url", json!("http://sub.example/s3cret"), "sub_https_only", "url"),
        ("/url", json!("HTTP://sub.example/s3cret"), "sub_https_only", "url"),
        ("/url", json!("file:///s3cret"), "invalid_source", "url"),
        ("/url", json!("s3cret"), "invalid_source", "url"),
        ("/url", json!("https://u:s3cret@sub.example/"), "invalid_source", "url"),
        ("/url", json!("https://sub.example/#s3cret"), "invalid_source", "url"),
        ("/url", json!("https://sub.example:0/s3cret"), "invalid_source", "url"),
        ("/url", json!("https://sub.example/s3cret b"), "invalid_source", "url"),
        ("/headers", header("Host", "s3cret"), "invalid_source", "headers[1].name"),
        ("/headers", header("a b", "s3cret"), "invalid_source", "headers[1].name"),
        ("/headers", header("x-a", "s3cret"), "invalid_source", "headers[1].name"),
        ("/headers", header("X-B", "s3cret\r\nHost: x"), "invalid_source", "headers[1].value"),
        ("/keep", json!([{"country": "NL"}, {"country": "NLD"}]), "invalid_source", "keep[1]"),
        ("/keep", json!([{"country": "Н"}]), "invalid_source", "keep[0]"),
        ("/drop", json!([{"word": " "}]), "invalid_source", "drop[0]"),
        ("/drop", json!([{"server": ""}]), "invalid_source", "drop[0]"),
    ];
    for (at, value, code, field) in table {
        let mut changed = proxy();
        let of_sub = ["/url", "/headers", "/keep", "/drop"].contains(&at);
        let place = if of_sub { format!("{sub}{at}") } else { at.to_owned() };
        *changed.pointer_mut(&place).expect(at) = value.clone();
        let field = if of_sub { format!("sources[0].subscription.{field}") } else { field.to_owned() };
        let want = (400, format!("shoes.{code}"), json!({ "field": field }));
        assert_eq!(refusal(&read(changed)), Some(want), "{at} {value}");
    }
}

// P55, P56. An address from a panel ends with a name.
#[test]
fn b72_a_new_subscription() {
    let sub = Subscription::new(" https://sub.example/a?b=1#Моя подписка ");
    assert_eq!(sub.url.expose(), "https://sub.example/a?b=1");
    assert_eq!((sub.refresh_hours, sub.profile), (24, Profile::Clash));
    let mut with = read(proxy());
    with.sources[0].subscription = Some(sub);
    assert_eq!(refusal(&with), None);
}

// P54. Mutations: 199 or 201 for the limit; one source at a time; the body
// counted before its conditions: red.
#[test]
fn b72_the_limit_is_of_what_the_conditions_took() {
    let entry = |name: String| Entry { name, item: Item::Link("trojan://p@h:1".to_owned()) };
    let body: Vec<Entry> = (0..300).map(|n| entry(format!("{} {n}", if n % 2 == 0 { "NL" } else { "DE" }))).collect();
    let mut sub = Subscription::new("https://sub.example/");
    assert_eq!(sub.take(&body), body);
    sub.keep = vec![Rule::Word("8".to_owned()), Rule::Country("NL".to_owned())];
    sub.drop = vec![Rule::Server("NL 8".to_owned())];
    let taken = sub.take(&body);
    // The first condition first: DE has no eight at the end of an even number.
    assert_eq!(taken[0].name, "NL 18");
    assert!(taken.iter().any(|e| e.name == "DE 81") && !taken.iter().any(|e| e.name == "NL 8"));

    let mut proxy = read(proxy());
    proxy.sources[0].nodes = body[..198].to_vec();
    assert_eq!(refusal(&proxy), None);
    proxy.sources[0].nodes = body[..199].to_vec();
    let details = json!({"nodes": 201, "limit": 200});
    assert_eq!(refusal(&proxy), Some((409, "shoes.too_many_nodes".to_owned(), details)));
    proxy.sources[0].nodes = taken;
    assert_eq!(refusal(&proxy), None);
}

// P38. Mutation: any of the four places not looked at: red.
#[test]
fn b72_what_holds_a_proxy() {
    let p1 = json!({"proxy": "p1"});
    let model = model(json!({
        "rules": [{"domains": ["a"], "target": p1}, {"domains": ["b"], "target": {"group": "p1"}},
                  {"domains": ["c"], "target": {"proxy": "p2"}}, {"domains": ["d"], "target": p1}],
        "groups": [{"tag": "one", "kind": "fallback", "members": [{"tunnel": "t-aaaaaa"}, p1]},
                   {"tag": "p1", "kind": "fallback", "members": [{"proxy": "p2"}]}],
        "policy": {"enabled": false, "rest": p1}
    }));
    let used = |id: &str| serde_json::to_value(used_in(&model, id)).expect("serializes");
    assert_eq!(used("p1"), json!({"rules": [0, 3], "groups": ["one"], "rest": true}));
    assert_eq!(used("p2"), json!({"rules": [2], "groups": ["p1"], "rest": false}));
    assert_eq!(used_in(&model, "p3"), UsedIn::default());
}
