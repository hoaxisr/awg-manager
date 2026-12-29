//! A server of subscriptions: what stands in the place of `awgm-fetch`.

use awgm_devkit::fetch::{FakeReply, FetchServer};

use super::*;

pub(super) const URL: &str = "https://sub.example.org/s3cret?t=s3cret";

pub(super) struct Panel {
    replies: std::sync::mpsc::Sender<FakeReply>,
    server: FetchServer,
}

impl Panel {
    /// For the downloads of `h`, which is not started yet.
    pub(super) fn of(h: &mut H) -> Panel {
        let (replies, next) = std::sync::mpsc::channel::<FakeReply>();
        let late = |_| FakeReply::refused(10, "the test is over");
        let server = FetchServer::install_replies(&mut h.rig, move |_| next.recv().unwrap_or_else(late));
        Panel { replies, server }
    }

    /// The answer to the next download. One that comes before its answer waits.
    pub(super) fn says(&self, reply: FakeReply) {
        self.replies.send(reply).expect("the server runs");
    }

    pub(super) fn lists(&self, names: &[&str]) {
        self.says(FakeReply::ok(200, list(names)));
    }

    /// What was asked for so far.
    pub(super) fn calls(&self) -> Vec<Value> {
        self.server.calls()
    }

    /// Waits until `count` downloads were begun.
    pub(super) async fn asked(&self, count: usize) {
        within("a download", async {
            while self.calls().len() < count {
                tokio::task::yield_now().await;
            }
        })
        .await;
    }
}

/// Servers with these names.
pub(super) fn list(names: &[&str]) -> String {
    names.iter().map(|name| format!("trojan://s3cret@192.0.2.1:443#{name}\n")).collect()
}

/// A module without a proxy, and its server.
pub(super) async fn subscribed() -> (H, Panel, Running) {
    let mut h = H::new().await;
    h.store(&model(json!({})));
    let panel = Panel::of(&mut h);
    let m = h.started().await;
    (h, panel, m)
}

/// The proxy `p1` with the subscription `s1` of the servers `a` and `b`, as the
/// file has it, with changes to the subscription.
pub(super) fn kept(h: &H, changes: Value) {
    let subscription = json!({"url": URL, "profile": "clash", "headers": [], "hwid": null,
        "keep": [], "drop": [], "refreshHours": 0, "fetchedAt": 7});
    let nodes = ["a", "b"].map(|name| json!({"name": name, "item": {"link": list(&[name]).trim()}}));
    let mut proxy = proxy("p1", "manual", &[]);
    proxy["sources"][0] = json!({"id": "s1", "nodes": nodes, "subscription": with(subscription, changes)});
    h.store_proxies(&model(json!({"fallback": {"proxy": "p1"}})), &[proxy], json!({}));
}

/// The source of [`kept`].
pub(super) const S1: &str = "proxies/p1/sources/s1";

impl H {
    pub(super) async fn preview(&self, body: Value) -> Value {
        self.taken("POST", "sources/preview", body).await
    }

    /// The path of a new subscription of `proxy` to the servers `names`.
    pub(super) async fn subscribe(&self, panel: &Panel, proxy: &str, names: &[&str]) -> String {
        panel.lists(names);
        let shown = self.preview(json!({"url": URL})).await;
        self.source(proxy, json!({"kind": "subscription", "preview": shown["preview"]})).await
    }

    /// The names of the servers of `p1` as they are answered.
    pub(super) async fn names(&self) -> Vec<String> {
        names(&self.taken("GET", "proxies", Value::Null).await[0]["nodes"])
    }

    /// The subscription of [`kept`] as it is answered.
    pub(super) async fn s1(&self) -> Value {
        self.taken("GET", "proxies", Value::Null).await[0]["sources"][0].clone()
    }

    pub(super) fn stored(&self) -> Value {
        self.data()["proxies"][0]["sources"][0]["subscription"].clone()
    }
}

pub(super) fn names(nodes: &Value) -> Vec<String> {
    let nodes = nodes.as_array().expect("nodes");
    nodes.iter().map(|n| n["name"].as_str().expect("a name").to_owned()).collect()
}
