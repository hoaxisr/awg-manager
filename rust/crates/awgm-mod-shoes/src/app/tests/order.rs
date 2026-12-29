//! The order the user makes of the nodes of a proxy, over the API (B74, B81).

use super::panel::{names, subscribed};
use super::*;
use crate::link::node_key;

/// The keys of `names` in the source at `path`.
fn keys(path: &str, names: &[&str]) -> Value {
    let sid = path.rsplit('/').next().expect("an id");
    json!(names.iter().map(|name| node_key(sid, name)).collect::<Vec<_>>())
}

// B74, B81: a download brings new servers below those the user put first, and a
// server that comes back takes its place again. Mutations: the order cleared or
// pruned by a download; not taken by the request; a removed source left in it:
// red.
#[tokio::test]
async fn b74_the_order_outlives_downloads() {
    let (h, panel, m) = subscribed().await;
    let p = h.proxy("One").await;
    let proxy = format!("proxies/{p}");
    let sub = h.subscribe(&panel, &p, &["a", "b", "c"]).await;
    let sid = sub.rsplit('/').next().expect("an id").to_owned();
    let got = h.taken("PUT", &proxy, json!({"nodeOrder": keys(&sub, &["c", "b"])})).await;
    assert_eq!(names(&got["nodes"]), ["c", "b", "a"]);

    for (list, want) in [(["d", "a", "b"].as_slice(), ["b", "d", "a"].as_slice()), (&["a", "b", "c", "d"], &["c", "b", "a", "d"])] {
        panel.lists(list);
        let shown = h.preview(json!({"proxy": p, "source": sid})).await;
        let got = h.taken("PUT", &sub, json!({"preview": shown["preview"]})).await;
        assert_eq!(names(&got["nodes"]), want);
        assert_eq!(got["nodeOrder"], keys(&sub, &["c", "b"]));
    }

    for (order, at) in [(keys(&sub, &["z"]), "nodeOrder[0]"), (keys(&sub, &["a", "a"]), "nodeOrder[1]")] {
        let told = h.refused("PUT", &proxy, json!({"nodeOrder": order}), 400, "shoes.invalid_proxy").await;
        assert_eq!(told, json!({"field": at}));
    }

    let pasted = h.source(&p, json!({"kind": "links", "text": "trojan://s3cret@192.0.2.9:443#own"})).await;
    let both = json!([keys(&pasted, &["own"])[0], keys(&sub, &["b"])[0]]);
    h.taken("PUT", &proxy, json!({"nodeOrder": both})).await;
    let got = h.taken("DELETE", &pasted, Value::Null).await;
    assert_eq!(got["nodeOrder"], keys(&sub, &["b"]));
    assert_eq!(h.data()["proxies"][0]["order"], keys(&sub, &["b"]));
    assert_eq!(m.stop().await, exit::OK);
}
