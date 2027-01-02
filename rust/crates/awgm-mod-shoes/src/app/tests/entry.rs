//! What a neighbour reads to check a site: `shoes.entry` (B107).

use super::*;
use crate::dnsredirect::stand_in::Calls;
use crate::shared::entry::ENTRY;
use std::net::TcpListener;

async fn entry(h: &H) -> Value {
    let (status, entry) = h.call("GET", "/shared/shoes.entry", "").await;
    assert_eq!(status, 200, "{entry}");
    entry
}

fn by_autolist(target: Value) -> Value {
    model(json!({
        "rules": [{"autolist": true, "target": target}],
        "groups": [{"tag": "g1", "title": "Кино", "kind": "fallback", "members": [{"tunnel": "t-aaaaaa"}]}]
    }))
}

/// How many times the change was published.
fn told(h: &H) -> usize {
    h.fake.requests().iter().filter(|r| r.path == "/events" && r.body["shared"] == ENTRY).count()
}

// B107. Mutations: a shoes that does not serve has an exit; the exit without its
// port or the port without it; the id for the name; a change that is not
// published, or a publication without a change: red.
#[tokio::test]
async fn b107_a_neighbour_reads_the_exit_and_hears_of_a_change() {
    let mut h = H::holder().await;
    h.store_proxies(&by_autolist(json!({"tunnel": "t-aaaaaa"})), &[proxy("p1", "manual", &["a"])], json!({}));
    std::fs::write(h.path("slow"), "").expect("written");
    dns::bridges(&h, &["127.0.0.1"]);
    let m = h.started().await;
    assert_eq!(entry(&h).await, json!({"serving": false}));
    assert_eq!(told(&h), 0);

    std::fs::remove_file(h.path("slow")).expect("removed");
    h.served().await;
    let first = entry(&h).await;
    let port = first["checkPort"].as_u64().expect("a port");
    assert!(h.yaml().contains(&format!("- address: \"127.0.0.1:{port}\"")), "{}", h.yaml());
    let dns = first["dns"].as_str().expect("an address").to_owned();
    assert!(h.table().iter().any(|rule| rule.ends_with(dns.strip_prefix("127.0.0.1").expect("of the bridge"))), "{dns}");
    let with_exit = |title: &str| {
        json!({"serving": true, "fakeIps": ["198.18.0.0/15", "fc00::/18"], "dns": dns, "exit": {"title": title}, "checkPort": port})
    };
    assert_eq!(first, with_exit("name of t-aaaaaa"));
    let before = told(&h);
    h.events(2).await;
    assert_eq!(told(&h), before);

    let mut renamed = tunnels(&[("t-aaaaaa", Some("nwg0"))]);
    renamed[0]["name"] = json!("Нидерланды");
    h.fake.rule("GET", "/tunnels", 200, renamed);
    h.events(1).await;
    assert_eq!((entry(&h).await, told(&h)), (with_exit("Нидерланды"), before + 1));

    for (target, title) in [(json!({"group": "g1"}), "Кино"), (json!({"proxy": "p1"}), "p1")] {
        h.reloaded(&by_autolist(target)).await;
        assert_eq!(entry(&h).await, with_exit(title));
    }
    h.reloaded(&by_autolist(json!("direct"))).await;
    assert_eq!(entry(&h).await, json!({"serving": true, "fakeIps": ["198.18.0.0/15", "fc00::/18"], "dns": dns}));

    let before = told(&h);
    assert_eq!(h.post("disable", Value::Null).await.0, 204);
    assert_eq!((entry(&h).await, told(&h)), (json!({"serving": false}), before + 1));
    assert_eq!(m.stop().await, exit::OK);
}

// B107. Mutation: the port is named though another program has it, and shoes
// refuses the whole configuration: red.
#[test]
fn b107_a_taken_port_is_not_used() {
    let other = TcpListener::bind("127.0.0.1:0").expect("a port");
    let taken = other.local_addr().expect("an address").port();
    assert_ne!(manager::free_port(taken), taken);
    // The tests beside this one take ports of the same range: one may take the free port in between.
    assert!((0..10).map(|_| manager::free_port(taken)).any(|free| manager::free_port(free) == free));
}
