//! A kept subscription downloaded again, and what is written of it (B80).

use awgm_devkit::fetch::FakeReply;
use awgm_proto::{fetch, log};

use super::panel::*;
use super::*;
use crate::link::node_key;

const REFRESH: &str = "proxies/p1/sources/s1/refresh";

/// shoes that serves the servers of [`kept`], and has nothing left to do.
async fn serves(changes: Value) -> (H, Panel, Running) {
    let mut h = H::holder().await;
    kept(&h, changes);
    let panel = Panel::of(&mut h);
    let m = h.started().await;
    h.serving().await;
    h.settled(1).await;
    while h.published.try_recv().is_ok() {}
    log::take_lines();
    (h, panel, m)
}

/// What was published since the last look.
fn told(h: &mut H) -> Vec<String> {
    std::iter::from_fn(|| h.published.try_recv().ok()).collect()
}

// B80: the same servers in another download: nothing is written or sent to
// shoes, but the page learns when it was. Mutation: the time written each time:
// red.
#[tokio::test]
async fn b80_the_same_servers_write_nothing() {
    let (mut h, panel, m) = serves(json!({})).await;
    let file = h.path("data/shoes.json");
    let before = mtime(&file);
    let usage = json!({"subscription-userinfo": "download=5"});
    panel.says(FakeReply::with_headers(200, usage, format!("prose\n{}", list(&["a", "b"]))));
    let got = h.taken("POST", REFRESH, Value::Null).await;
    let source = &got["sources"][0];
    assert_eq!((&source["usage"]["used"], &source["skipped"], &source["error"]), (&json!(5), &json!(1), &Value::Null));
    assert!(source["fetchedAt"].as_u64().is_some_and(|at| at > 7), "{source}");
    h.events(1).await;
    assert_eq!((mtime(&file), h.hups()), (before, 0));
    assert_eq!(told(&mut h), [manager::PROXIES]);
    assert_eq!(h.s1().await, *source);
    assert_eq!(m.stop().await, exit::OK);
}

// B80: other servers are written and sent to shoes; the conditions are applied,
// and the switches of what is gone go. Mutation: the conditions left out: red.
#[tokio::test]
async fn b80_other_servers_are_applied() {
    let (mut h, panel, m) = serves(json!({"drop": [{"server": "x"}]})).await;
    h.taken("PUT", &format!("proxies/p1/nodes/{}", node_key("s1", "b")), json!({"enabled": false})).await;
    h.settled(2).await;
    let hups = h.hups();
    log::take_lines();
    told(&mut h);
    panel.lists(&["a", "x", "NL-c"]);
    let got = h.taken("POST", REFRESH, Value::Null).await;
    assert_eq!(names(&got["nodes"]), ["a", "NL-c"]);
    assert_eq!(told(&mut h)[0], manager::PROXIES);
    h.settled(2).await;
    assert_eq!(h.hups(), hups + 1);
    let kept = &h.data()["proxies"][0];
    assert_eq!((&kept["disabled"], &h.stored()["fetchedAt"]), (&json!([]), &got["sources"][0]["fetchedAt"]));
    let journal = log::take_lines().join("\n");
    assert!(journal.contains("proxy p1: source s1 downloaded, nodes: 2"), "{journal}");
    hidden(&journal);
    assert!(!journal.contains("NL-c") && !journal.contains("192.0.2"), "{journal}");
    assert_eq!(m.stop().await, exit::OK);
}

// B80: a download that is no use leaves the servers there are, and says why
// until one that is. Mutation: the servers of a failure written: red.
#[tokio::test]
async fn b80_a_failure_leaves_the_servers() {
    let (mut h, panel, m) = serves(json!({"keep": [{"server": "a"}, {"server": "b"}]})).await;
    let before = mtime(&h.path("data/shoes.json"));
    panel.says(FakeReply::with_headers(200, json!({"subscription-userinfo": "download=5"}), list(&["a", "b"])));
    h.taken("POST", REFRESH, Value::Null).await;
    let good = h.s1().await;
    told(&mut h);
    for (reply, status, code) in [
        (FakeReply::ok(500, "s3cret"), 502, "shoes.sub_status"),
        (FakeReply::ok(200, "<html>s3cret</html>"), 502, "shoes.sub_format"),
        (FakeReply::refused(fetch::exit::TLS, "s3cret"), 502, "shoes.sub_tls"),
        (FakeReply::ok(200, list(&["c"])), 409, "shoes.sub_none_kept"),
    ] {
        panel.says(reply);
        h.refused("POST", REFRESH, Value::Null, status, code).await;
        // The rest is of the last one that was of use.
        let mut want = good.clone();
        want["error"] = json!(code);
        assert_eq!(h.s1().await, want);
        assert_eq!(told(&mut h), [manager::PROXIES], "{code}");
    }
    assert_eq!(h.names().await, ["a", "b"]);
    assert_eq!((mtime(&h.path("data/shoes.json")), h.hups()), (before, 0));
    let journal = log::take_lines().join("\n");
    assert!(journal.contains("proxy p1: source s1 was not downloaded: shoes.sub_tls"), "{journal}");
    hidden(&journal);
    panel.lists(&["a", "b"]);
    let got = h.taken("POST", REFRESH, Value::Null).await;
    assert_eq!(got["sources"][0]["error"], Value::Null);
    assert_eq!(m.stop().await, exit::OK);
}

// B80: what is asked of a source that is no such one.
#[tokio::test]
async fn b80_only_a_subscription_is_downloaded() {
    let (h, panel, m) = subscribed().await;
    h.refused("POST", REFRESH, Value::Null, 404, "shoes.no_proxy").await;
    let p = h.proxy("One").await;
    let at = format!("proxies/{p}/sources/snone/refresh");
    h.refused("POST", &at, Value::Null, 404, "shoes.no_source").await;
    let pasted = h.source(&p, json!({"kind": "links", "text": list(&["a"])})).await;
    h.refused("POST", &format!("{pasted}/refresh"), Value::Null, 400, "shoes.invalid_source").await;
    assert_eq!(panel.calls().len(), 0);
    assert_eq!(m.stop().await, exit::OK);
}

// B80: one download of a source at a time; one begun before the source was saved
// anew changes nothing of it. Mutations: the second one let through; the
// address not compared; the older end noted: red.
#[tokio::test]
async fn b80_a_later_save_wins_over_a_download() {
    let (mut h, panel, m) = serves(json!({})).await;
    panel.lists(&["new"]);
    let shown = h.preview(json!({"proxy": "p1", "source": "s1", "url": "https://other.example/"})).await;
    let first = h.ask("POST", REFRESH, &Value::Null);
    panel.asked(2).await;
    h.refused("POST", REFRESH, Value::Null, 409, "shoes.sub_busy").await;
    let saved = h.taken("PUT", S1, json!({"preview": shown["preview"]})).await;
    told(&mut h);
    let usage = json!({"subscription-userinfo": "download=5"});
    panel.says(FakeReply::with_headers(200, usage, list(&["old"])));
    assert!(answer_of(first).await.contains(" 200 "));
    assert_eq!(h.names().await, ["new"]);
    assert_eq!(h.s1().await, saved["sources"][0]);
    // The source is free again.
    panel.lists(&["new"]);
    h.taken("POST", REFRESH, Value::Null).await;
    assert_eq!(m.stop().await, exit::OK);
}

// B80: a module that stops does not wait for a download, and says nothing of it.
#[tokio::test]
async fn b80_a_stop_ends_a_download() {
    let (h, panel, m) = serves(json!({})).await;
    let _client = h.ask("POST", REFRESH, &Value::Null);
    panel.asked(1).await;
    assert_eq!(m.stop().await, exit::OK);
    let journal = log::take_lines().join("\n");
    assert!(!journal.contains("not downloaded"), "{journal}");
    assert_eq!(h.stored()["fetchedAt"], 7);
}
