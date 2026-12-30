//! A subscription before it is saved, and saved by what was shown (B78, B79).

use awgm_devkit::fetch::FakeReply;
use awgm_proto::log;

use super::panel::*;
use super::*;

const PREVIEW: &str = "sources/preview";

fn states(shown: &Value) -> Vec<(String, String)> {
    let nodes = shown["nodes"].as_array().expect("nodes");
    let text = |v: &Value| v.as_str().expect("a text").to_owned();
    nodes.iter().map(|n| (text(&n["name"]), text(&n["state"]))).collect()
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect()
}

// B77, B78: all that was downloaded is shown, with what the conditions do to it,
// and nothing is kept in the file. Mutations: only the taken servers shown;
// other conditions downloaded again: red.
#[tokio::test]
async fn b78_a_preview_shows_all_and_writes_nothing() {
    let (h, panel, m) = subscribed().await;
    log::take_lines();
    let before = mtime(&h.path("data/shoes.json"));
    let usage = json!({"subscription-userinfo": "upload=1; download=2; total=10; expire=1800000000"});
    let body = format!("{}prose\nvless://{UUID}@h:443?type=grpc#DE", list(&["NL-1", "NL-2"]));
    panel.says(FakeReply::with_headers(200, usage, body));
    let shown = h.preview(json!({"url": URL, "keep": [{"country": "nl"}], "drop": [{"server": "NL-2"}]})).await;
    let node = |name: &str, protocol: &str, rest: Value| {
        let node = json!({"name": name, "protocol": protocol, "server": "192.0.2.1",
                          "countries": ["NL"], "unsupported": null, "notes": []});
        with(node, rest)
    };
    let want = json!({"preview": shown["preview"], "skipped": 1,
        "usage": {"used": 3, "total": 10, "expire": 1_800_000_000},
        "nodes": [node("NL-1", "trojan", json!({"state": "in"})),
                  node("NL-2", "trojan", json!({"state": "dropped"})),
                  node("DE", "vless", json!({"state": "not_kept", "server": null, "countries": ["DE"],
                                             "unsupported": "grpc"}))]});
    assert_eq!(shown, want);
    let again = h.preview(json!({"preview": shown["preview"], "drop": [{"country": "DE"}]})).await;
    assert_eq!(states(&again), pairs(&[("NL-1", "in"), ("NL-2", "in"), ("DE", "dropped")]));
    assert_eq!((&again["preview"], &again["usage"]), (&shown["preview"], &shown["usage"]));

    let asked = panel.calls();
    assert_eq!(asked.len(), 1);
    assert_eq!((&asked[0]["url"], &asked[0]["redirects"]), (&json!(URL), &json!(5)));
    assert_eq!(asked[0].get("interface"), None);
    assert_eq!(mtime(&h.path("data/shoes.json")), before);
    assert_eq!(m.stop().await, exit::OK);
    let journal = log::take_lines().join("\n");
    hidden(&journal);
    assert!(!journal.contains("NL-") && !journal.contains("sub.example"), "{journal}");
}

// B78: what is refused, and what a failed download says.
#[tokio::test]
async fn b78_a_refused_preview() {
    let (h, panel, m) = subscribed().await;
    let field = json!({"url": URL, "drop": [{"word": " "}]});
    for (body, status, code) in [
        (json!({"url": "HTTP://sub.example/s3cret"}), 400, "shoes.sub_https_only"),
        (json!({"url": "s3cret"}), 400, "shoes.invalid_source"),
        (json!({"url": URL, "headers": [{"name": "Host", "value": "s3cret"}]}), 400, "shoes.invalid_source"),
        (field.clone(), 400, "shoes.invalid_source"),
        (json!({"url": URL, "keep": "s3cret"}), 400, "invalid_body"),
        (json!({"url": URL, "preview": "s3cret"}), 400, "invalid_body"),
        (json!({"proxy": "p1", "source": "s1"}), 404, "shoes.no_proxy"),
        (json!({"preview": "s3cret"}), 409, "shoes.preview_gone"),
    ] {
        h.refused("POST", PREVIEW, body, status, code).await;
    }
    assert_eq!(h.refused("POST", PREVIEW, field, 400, "shoes.invalid_source").await, json!({"field": "drop[0]"}));
    assert_eq!(panel.calls().len(), 0);
    panel.says(FakeReply::ok(403, "s3cret"));
    let told = h.refused("POST", PREVIEW, json!({"url": URL}), 502, "shoes.sub_status").await;
    assert_eq!(told, json!({"status": 403}));

    // Conditions are checked for what is kept too.
    panel.lists(&["a"]);
    let shown = h.preview(json!({"url": URL})).await;
    let body = json!({"preview": shown["preview"], "keep": [{"country": "s3cret"}]});
    h.refused("POST", PREVIEW, body, 400, "shoes.invalid_source").await;
    assert_eq!(m.stop().await, exit::OK);
}

// B78: a client that goes away takes its download with it: the next one would
// wait for it. Mutation: the preview not of its request: red.
#[tokio::test]
async fn b78_a_preview_ends_with_its_client() {
    let (h, panel, m) = subscribed().await;
    let client = h.ask("POST", PREVIEW, &json!({"url": URL}));
    panel.asked(1).await;
    h.hang_up(client).await;
    let next = h.ask("POST", PREVIEW, &json!({"url": URL}));
    // The answer to the one that is gone, and to the next.
    panel.lists(&["gone"]);
    panel.lists(&["a"]);
    assert!(answer_of(next).await.contains("\"a\""));
    assert_eq!(m.stop().await, exit::OK);
}

// B79: a subscription is saved by what was shown, once and without a download.
// Mutations: the preview kept after it; the conditions of the preview taken for
// the ones that are sent: red.
#[tokio::test]
async fn b79_a_subscription_is_saved_by_its_preview() {
    let (h, panel, m) = subscribed().await;
    let p = h.proxy("One").await;
    log::take_lines();
    let sources = format!("proxies/{p}/sources");
    panel.says(FakeReply::with_headers(200, json!({"subscription-userinfo": "download=5"}), list(&["a", "b", "c"])));
    let headers = json!([{"name": "X-Key", "value": "s3cret"}]);
    let url = format!("{URL}#name");
    let shown = h.preview(json!({"url": url, "headers": headers, "drop": [{"server": "c"}]})).await;
    let save = |more: Value| with(json!({"kind": "subscription", "preview": shown["preview"]}), more);
    let none = json!({"keep": [{"server": "z"}]});
    h.refused("POST", &sources, save(none), 409, "shoes.sub_none_kept").await;
    let got = h.taken("POST", &sources, save(json!({"drop": [{"server": "a"}], "refreshHours": 0}))).await;
    hidden(&got.to_string());
    assert_eq!(names(&got["nodes"]), ["b", "c"]);
    let source = &got["sources"][0];
    assert_eq!((&source["host"], &source["usage"]["used"]), (&json!("sub.example.org"), &json!(5)));
    assert!(source["fetchedAt"].as_u64().is_some_and(|at| at > 1_700_000_000), "{source}");
    let stored = h.stored();
    assert_eq!(
        (&stored["url"], &stored["headers"], &stored["drop"], &stored["refreshHours"], &stored["fetchedAt"]),
        (&json!(URL), &headers, &json!([{"server": "a"}]), &json!(0), &source["fetchedAt"])
    );
    h.refused("POST", &sources, save(json!({})), 409, "shoes.preview_gone").await;
    assert_eq!(panel.calls().len(), 1);

    let many: Vec<String> = (0..199).map(|n| format!("n{n}")).collect();
    panel.lists(&many.iter().map(String::as_str).collect::<Vec<_>>());
    let shown = h.preview(json!({"url": URL})).await;
    let body = json!({"kind": "subscription", "preview": shown["preview"]});
    let told = h.refused("POST", &sources, body, 409, "shoes.too_many_nodes").await;
    assert_eq!(told, json!({"nodes": 201, "limit": 200}));

    let journal = log::take_lines().join("\n");
    assert!(journal.contains("saved, nodes: 2"), "{journal}");
    hidden(&journal);
    let at = format!("{sources}/{}", source["id"].as_str().expect("an id"));
    let revealed = h.taken("GET", &format!("{at}/reveal"), Value::Null).await;
    assert_eq!(revealed, json!({"url": URL, "headers": headers}));
    let head = answer_of(h.ask("GET", &format!("{at}/reveal"), &Value::Null)).await.to_lowercase();
    assert!(head.contains("cache-control: no-store"), "{head}");
    assert_eq!(m.stop().await, exit::OK);
}

// B79: a source that is kept is downloaded with the address of the file, or with
// another one, which is saved with what came from it.
#[tokio::test]
async fn b79_a_kept_subscription_is_edited_by_a_preview() {
    let mut h = H::new().await;
    kept(&h, json!({"headers": [{"name": "X-Key", "value": "s3cret"}], "drop": [{"server": "b"}]}));
    let panel = Panel::of(&mut h);
    let m = h.started().await;
    let of = json!({"proxy": "p1", "source": "s1"});
    panel.lists(&["a", "b", "c"]);
    let shown = h.preview(of.clone()).await;
    assert_eq!(states(&shown), pairs(&[("a", "in"), ("b", "dropped"), ("c", "in")]));
    let call = &panel.calls()[0];
    assert_eq!((&call["url"], &call["headers"]["X-Key"]), (&json!(URL), &json!("s3cret")));
    // It is of this source: another one is not made of it.
    let body = json!({"kind": "subscription", "preview": shown["preview"]});
    h.refused("POST", "proxies/p1/sources", body, 409, "shoes.preview_gone").await;
    let got = h.taken("PUT", S1, json!({"preview": shown["preview"]})).await;
    assert_eq!(names(&got["nodes"]), ["a", "c"]);
    assert_eq!(h.stored()["drop"], json!([{"server": "b"}]));

    let other = "https://other.example/s3cret";
    panel.lists(&["x", "b"]);
    let shown = h.preview(with(of, json!({"url": other, "headers": [], "drop": []}))).await;
    let got = h.taken("PUT", S1, json!({"preview": shown["preview"], "drop": [], "refreshHours": 0})).await;
    assert_eq!(names(&got["nodes"]), ["x", "b"]);
    assert_eq!((&h.stored()["url"], &h.stored()["headers"]), (&json!(other), &json!([])));

    // What a preview of nothing kept shows is not saved over a source.
    panel.lists(&["y"]);
    let shown = h.preview(json!({"url": URL})).await;
    h.refused("PUT", S1, json!({"preview": shown["preview"]}), 409, "shoes.preview_gone").await;
    assert_eq!(m.stop().await, exit::OK);
}

// B78, P56: a panel counts devices: a source is one, from its first preview on.
// Mutation: another one for each preview: red.
#[tokio::test]
async fn b78_a_source_is_one_device() {
    let (h, panel, m) = subscribed().await;
    let p = h.proxy("One").await;
    let device = |call: usize| panel.calls()[call]["headers"]["X-HWID"].clone();
    let happ = json!({"url": URL, "profile": "happ"});
    for _ in 0..3 {
        panel.lists(&["a"]);
    }
    h.preview(happ.clone()).await;
    let shown = h.preview(happ.clone()).await;
    assert_eq!(device(0).as_str().expect("a device").len(), 32);
    assert_eq!(device(1), device(0));
    let at = h.source(&p, json!({"kind": "subscription", "preview": shown["preview"]})).await;
    assert_eq!(h.stored()["hwid"], device(0));
    let got = h.taken("POST", &format!("{at}/refresh"), Value::Null).await;
    assert_eq!(device(2), device(0));
    assert!(!got.to_string().contains(device(0).as_str().expect("a device")));

    // A second subscription to the same address is another one.
    panel.lists(&["a"]);
    h.preview(happ).await;
    assert_ne!(device(3), device(0));
    assert_eq!(m.stop().await, exit::OK);
}
