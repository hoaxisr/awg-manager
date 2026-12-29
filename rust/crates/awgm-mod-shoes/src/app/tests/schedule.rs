//! Downloads by themselves, over the starts of the module and of the router
//! (B81, B82). When one is due is with `sub::schedule`.

use awgm_devkit::fetch::FakeReply;

use super::panel::*;
use super::*;

const DAY: u64 = 24 * 3600;

fn unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).expect("a clock that is set").as_secs()
}

/// Waits until the page is told of a download.
async fn downloaded(h: &mut H) {
    within("a download", async {
        while h.published.recv().await.expect("a publication") != manager::PROXIES {}
    })
    .await;
}

async fn started(changes: Value) -> (H, Panel, Running) {
    let mut h = H::new().await;
    kept(&h, changes);
    let panel = Panel::of(&mut h);
    let m = h.started().await;
    (h, panel, m)
}

// B81, B82: overdue at a start is downloaded at once and once. The next start
// has its time from the file, though the servers are the same.
// Mutation: the times not written at the end: red.
#[tokio::test]
async fn b81_a_restart_downloads_nothing_again() {
    let (mut h, panel, m) = started(json!({"refreshHours": 24, "fetchedAt": unix() - DAY - 60})).await;
    let was = h.stored();
    panel.lists(&["a", "b"]);
    downloaded(&mut h).await;
    assert_eq!(h.stored(), was);
    let shown = h.s1().await;
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(h.stored()["fetchedAt"], shown["fetchedAt"]);
    assert_ne!(h.stored()["fetchedAt"], was["fetchedAt"]);

    let written = mtime(&h.path("data/shoes.json"));
    let m = h.started().await;
    h.events(1).await;
    assert_eq!(panel.calls().len(), 1);
    // What only the memory had is gone, the time is not.
    let source = h.s1().await;
    assert_eq!((&source["error"], &source["fetchedAt"]), (&Value::Null, &shown["fetchedAt"]));
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(mtime(&h.path("data/shoes.json")), written);
}

// B81: neither the user's 0 nor a failure makes one more.
#[tokio::test]
async fn b81_a_failure_and_a_manual_one_are_left_alone() {
    let (h, panel, m) = started(json!({"fetchedAt": null})).await;
    h.events(1).await;
    assert_eq!(panel.calls().len(), 0);
    // Another period is another time: never downloaded, so at once.
    h.taken("PUT", S1, json!({"refreshHours": 24})).await;
    panel.asked(1).await;
    panel.says(FakeReply::refused(10, "s3cret"));
    within("the refusal", async { while h.s1().await["error"] != "shoes.sub_unavailable" {} }).await;
    h.events(2).await;
    assert_eq!(panel.calls().len(), 1);
    assert_eq!(h.names().await, ["a", "b"]);
    assert_eq!(m.stop().await, exit::OK);
}

// B81: a router that has not set its clock yet is waited for: by its clock the
// download is of the future. The event can come while the core is away.
// Mutation: either event not passed on: red.
#[tokio::test]
async fn b81_a_clock_that_is_not_set_is_waited_for() {
    let connected = CoreEvent::Connected { core_version: VERSION.to_owned(), instance_id: "again".to_owned() };
    for event in [CoreEvent::ClockSet {}, connected] {
        let mut h = H::new().await;
        kept(&h, json!({"refreshHours": 24, "fetchedAt": unix() - DAY - 60}));
        let panel = Panel::of(&mut h);
        h.clock_unset();
        let m = h.started().await;
        h.events(1).await;
        assert_eq!(panel.calls().len(), 0);
        h.clock_at(right_time);
        h.fake.emit(event);
        panel.lists(&["a", "b"]);
        downloaded(&mut h).await;
        assert_eq!(panel.calls().len(), 1);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B81: a clock that is set and still behind the time in the file is the right
// one. Mutation: that it was set not noted: red.
#[tokio::test]
async fn b81_a_time_of_the_future_is_no_time() {
    let (mut h, panel, m) = started(json!({"refreshHours": 24, "fetchedAt": unix() + 9 * DAY})).await;
    h.events(1).await;
    assert_eq!(panel.calls().len(), 0);
    h.fake.emit(CoreEvent::ClockSet {});
    panel.lists(&["a", "b"]);
    downloaded(&mut h).await;
    assert_eq!(m.stop().await, exit::OK);
    assert!(h.stored()["fetchedAt"].as_u64().is_some_and(|at| at <= unix()));
}

// B79, B81: the preview was a download: there is no other one at once. A source
// that is gone is none to download.
#[tokio::test]
async fn b81_a_new_subscription_waits_for_its_period() {
    let (h, panel, m) = subscribed().await;
    let p = h.proxy("One").await;
    let at = h.subscribe(&panel, &p, &["a"]).await;
    h.events(1).await;
    assert_eq!(h.stored()["refreshHours"], 24);
    assert_eq!(panel.calls().len(), 1);
    // It is gone, and so is its time.
    assert_eq!(h.api("DELETE", &at, Value::Null).await.0, 200);
    h.events(1).await;
    assert_eq!(m.stop().await, exit::OK);
}
