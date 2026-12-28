//! Изменения, клиент которых ушёл или которых ждёт остановка (B66).

use super::*;

// B66: a client that goes away while shoes takes the choice leaves the choice
// in the file and the state published. The stop waits for it, so nothing here
// waits for ever.
#[tokio::test]
async fn b66_a_choice_does_not_need_its_client() {
    let mut h = H::holder().await;
    chosen(&h);
    let m = h.started().await;
    h.serving().await;
    h.events(1).await;
    while h.published.try_recv().is_ok() {}
    std::fs::write(h.path("hold"), "").expect("written");
    let client = h.ask("POST", "select", &json!({"group": "auto", "tunnel": "t-aaaaaa"}));
    h.asked("PUT /proxies/auto").await;
    h.hang_up(client).await;
    assert!(h.published.try_recv().is_err());
    std::fs::remove_file(h.path("hold")).expect("removed");
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(h.data()["choices"], json!({"auto": {"tunnel": "t-aaaaaa"}}));
    assert_eq!(h.published.try_recv().expect("published"), "shoes.state");
}

// B66: the same for a model, whose client goes while shoes checks it.
#[tokio::test]
async fn b66_a_model_does_not_need_its_client() {
    let mut h = H::new().await;
    let m = h.started().await;
    while h.published.try_recv().is_ok() {}
    let client = model_at_check(&h).await;
    h.hang_up(client).await;
    std::fs::remove_file(h.path("paused")).expect("removed");
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(h.data()["model"]["rules"][0]["ipCidrs"], json!(["203.0.113.0/24"]));
    assert_eq!(h.published.try_recv().expect("published"), "shoes.model");
}

// B66: a disable whose client went before its turn came is carried out, the
// right given back.
#[tokio::test]
async fn b66_a_disable_does_not_need_its_client() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    h.serving().await;
    // The manager is at the check of another configuration.
    std::fs::write(h.path("pause"), "").expect("written");
    let other = tunnels(&[("t-aaaaaa", Some("nwg7"))]);
    h.fake.rule("GET", "/tunnels", 200, other);
    h.fake.emit(CoreEvent::TunnelChanged {
        id: "t-aaaaaa".parse().expect("an id"),
    });
    while !h.path("paused").exists() {
        tokio::task::yield_now().await;
    }
    let client = h.ask("POST", "disable", &json!({}));
    h.hang_up(client).await;
    std::fs::remove_file(h.path("paused")).expect("removed");
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(h.count("DELETE /exclusive"), 1);
    assert_eq!(h.data()["owned"], json!({"tun": null, "routes": [], "ntp": []}));
}

// B66: shoes is stopped while a change is waited for, not after it: a controller
// that does not answer would keep the module longer than the core allows.
#[tokio::test]
async fn b66_a_stop_does_not_leave_shoes_until_the_change_is_done() {
    let mut h = H::holder().await;
    chosen(&h);
    let m = h.started().await;
    h.serving().await;
    std::fs::write(h.path("hold"), "").expect("written");
    let client = h.ask("POST", "select", &json!({"group": "auto", "tunnel": "t-aaaaaa"}));
    h.asked("PUT /proxies/auto").await;
    m.stop.send(()).expect("runs");
    let pid = h.starts().pop().expect("a shoes");
    while alive(&pid) {
        tokio::task::yield_now().await;
    }
    std::fs::remove_file(h.path("hold")).expect("removed");
    assert_eq!(m.task.await.expect("no panic"), exit::OK);
    assert_eq!(h.data()["choices"], json!({"auto": {"tunnel": "t-aaaaaa"}}));
    drop(client);
}

// B66: a stop waits for a change that has begun, whose client learns that it was
// made, and takes no new one.
#[tokio::test]
async fn b66_a_stop_waits_for_a_change_that_has_begun() {
    let h = H::new().await;
    let m = h.started().await;
    let client = model_at_check(&h).await;
    m.stop.send(()).expect("runs");
    for _ in 0..3 {
        assert_eq!(h.get("state").await.0, 200);
    }
    assert!(!m.task.is_finished());
    let other = model(json!({}));
    let ((status, body), ()) = tokio::join!(h.put_model(&other), async {
        for _ in 0..3 {
            assert_eq!(h.get("state").await.0, 200);
        }
        std::fs::remove_file(h.path("paused")).expect("removed");
    });
    assert_eq!((status, &body["code"]), (503, &json!("unavailable")), "{body}");
    assert_eq!(m.task.await.expect("no panic"), exit::OK);
    assert_eq!(h.data()["model"]["rules"][0]["ipCidrs"], json!(["203.0.113.0/24"]));
    let answer = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        BufReader::new(client).read_line(&mut line).map(|_| line)
    });
    let line = answer.await.expect("no panic").expect("an answer");
    assert_eq!(line, "HTTP/1.1 204 No Content\r\n");
}

/// Отдаёт модель и ждёт, пока shoes не остановится на её проверке.
async fn model_at_check(h: &H) -> UnixStream {
    std::fs::write(h.path("pause"), "").expect("written");
    let client = h.ask("PUT", "model", &one_rule());
    while !h.path("paused").exists() {
        tokio::task::yield_now().await;
    }
    client
}
