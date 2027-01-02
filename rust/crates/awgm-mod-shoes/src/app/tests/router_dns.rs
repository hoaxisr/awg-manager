//! `GET router-dns`: whether the router names the DNS server of shoes (B52).

use super::*;

// Mutations: any server counts; a single object is not looked at; a refusal of
// the router, inside an answer of 200 too, reads as "not listed": red.
#[tokio::test]
async fn b52_the_router_is_asked_whether_it_names_shoes() {
    let h = H::new().await;
    let m = h.started().await;
    let ours = json!({"address": "172.18.0.2"});
    let other = json!({"address": "1.1.1.1", "interface": "ISP"});
    for (answer, listed) in [
        (json!([other, ours]), true),
        (ours.clone(), true),
        (json!([other]), false),
        (json!([]), false),
        (json!({}), false),
    ] {
        h.fake.rule("GET", "/ndms/rci/ip/name-server", 200, answer.clone());
        let want = (200, json!({ "listed": listed }));
        assert_eq!(h.get("router-dns").await, want, "{answer}");
    }
    h.fake.rule("GET", "/ndms/rci/ip/name-server", 200, awgm_devkit::unread());
    assert_eq!(h.get("router-dns").await.0, 500);
    let no = json!({"code": "unavailable", "message": "no"});
    h.fake.rule("GET", "/ndms/rci/ip/name-server", 503, no);
    assert_eq!(h.get("router-dns").await.0, 503);
    assert_eq!(m.stop().await, exit::OK);
}
