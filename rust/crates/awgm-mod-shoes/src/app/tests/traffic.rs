//! The traffic of the proxies the core asks for (B106).

use awgm_proto::TRAFFIC_PATH;
use awgm_proto::proxy_traffic::{LINES_MAX, ProxyTraffic};

use super::*;

/// shoes counted this: the chain, sent, received.
fn carried(h: &H, ways: &[(&[&str], u64, u64)]) {
    let way = |(chains, upload, download): &(&[&str], u64, u64)| json!({"chains": chains, "upload": upload, "download": download});
    let all: Vec<Value> = ways.iter().map(way).collect();
    std::fs::write(h.path("traffic"), json!({"uploadTotal": 1, "downloadTotal": 1, "chains": all}).to_string()).expect("written");
}

/// What the module answers, which the core has to take.
async fn lines(h: &H) -> Value {
    let (status, got) = h.call("GET", TRAFFIC_PATH, "").await;
    assert_eq!(status, 200, "{got}");
    let manifest = stamp(include_bytes!("../../../manifest.json"), VERSION).expect("stamps");
    let manifest = Manifest::parse(&manifest).expect("a manifest");
    assert!(manifest.traffic, "the core does not ask");
    ProxyTraffic::parse(got.to_string().as_bytes(), &manifest).expect("the core takes it");
    got["lines"].clone()
}

fn titled(id: &str, title: &str, uplink: Value) -> Value {
    with(proxy(id, "fastest", &["a", "b"]), json!({"title": title, "uplink": uplink}))
}

// Mutations: sent and received exchanged; only one of the nodes, or only what no
// group chose; the rest or a proxy with a longer id counted too; the id told for the
// title; the uplink lost, or told for a tunnel without a link: red.
#[tokio::test]
async fn b106_a_proxy_has_what_went_through_its_group() {
    let mut h = H::holder().await;
    h.fake.rule("GET", "/tunnels", 200, tunnels(&[("t-aaaaaa", Some("nwg0")), ("t-bbbbbb", None)]));
    let all = [
        titled("p1", "Мой VPN", json!("t-aaaaaa")),
        titled("p11", "Без\u{200B} имени", json!("t-bbbbbb")),
        titled("p2", "Кино", json!(null)),
    ];
    h.store_proxies(&model(json!({})), &all, json!({}));
    carried(&h, &[
        (&["px.p1.a", "px.p1"], 1, 10),
        (&["px.p1.b", "px.p1"], 2, 20),
        (&["px.p1.b", "px.p1", "g1"], 4, 40),
        (&["px.p11.a", "px.p11"], 8, 80),
        (&["DIRECT"], 100, 1000),
        (&["t-aaaaaa", "via.t-aaaaaa"], 100, 1000),
        (&["px.gone.a", "px.gone"], 100, 1000),
    ]);
    let m = h.started().await;
    h.serving().await;
    assert_eq!(
        lines(&h).await,
        json!([
            {"id": "p1", "name": "Мой VPN", "rx": 70, "tx": 7, "uplink": {"device": "nwg0"}},
            {"id": "p11", "name": "Без имени", "rx": 80, "tx": 8},
            {"id": "p2", "name": "Кино", "rx": 0, "tx": 0},
        ])
    );
    assert_eq!(m.stop().await, exit::OK);
}

// Mutations: the path shoes does not have is an error, or zeros; a broken answer is an empty
// one; a shoes that is off is an empty list, which would forget the history; a list
// so long that the core refuses it whole: red.
#[tokio::test]
async fn b106_a_shoes_without_the_counter_is_no_error() {
    let mut h = H::holder().await;
    let all: Vec<Value> = (0..=LINES_MAX).map(|n| proxy(&format!("p{n}"), "manual", &["a"])).collect();
    h.store_proxies(&model(json!({})), &all, json!({}));
    let m = h.started().await;
    h.serving().await;
    assert_eq!(lines(&h).await, json!([]));

    carried(&h, &[]);
    let got = lines(&h).await;
    assert_eq!(got.as_array().map(Vec::len), Some(LINES_MAX));
    assert_eq!(got[0], json!({"id": "p0", "name": "p0", "rx": 0, "tx": 0}));

    std::fs::write(h.path("traffic"), "{}").expect("written");
    let (status, got) = h.call("GET", TRAFFIC_PATH, "").await;
    assert_eq!((status, &got["code"]), (502, &json!("shoes.engine_error")));

    assert_eq!(h.post("disable", Value::Null).await.0, 204);
    let (status, got) = h.call("GET", TRAFFIC_PATH, "").await;
    assert_eq!((status, &got["code"]), (409, &json!("shoes.not_running")));
    assert_eq!(m.stop().await, exit::OK);
}

// Mutation: shoes is asked, and one that is off is a refusal: red.
#[tokio::test]
async fn b106_without_proxies_nothing_is_asked() {
    let h = H::new().await;
    h.store(&model(json!({})));
    let m = h.started().await;
    assert_eq!(lines(&h).await, json!([]));
    assert_eq!(m.stop().await, exit::OK);
}
