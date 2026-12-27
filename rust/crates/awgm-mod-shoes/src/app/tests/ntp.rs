//! Серверы времени: добавление и снятие (B68).

use super::*;

// B68: with no servers of the user's the names of the router come after the two
// addresses, before shoes is started, and each is recorded before it is asked
// for. Mutations: the record after the write, no names, the step after the
// convergence: red.
#[tokio::test]
async fn b68_enable_adds_the_time_servers() {
    let mut h = H::new().await;
    let clock = Clock::new(&h, &[]);
    let m = h.started().await;
    give_the_right(&h);
    let (tx, mut at_write) = mpsc::unbounded_channel();
    let (data, fake) = (h.path("data/shoes.json"), h.fake.clone());
    h.fake.on("POST", "/ndms/write", move |r| {
        if !r.body["cmds"][0]["ntp"].is_null() {
            let data = std::fs::read(&data).unwrap_or_default();
            let data: Value = serde_json::from_slice(&data).unwrap_or_default();
            let mut before = fake.requests().into_iter();
            let made = before.any(|r| r.method == "POST" && r.path == "/ndms/interfaces");
            let _ = tx.send((data["owned"]["ntp"].clone(), made));
        }
    });
    assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
    assert_eq!(clock.there(), NTP);
    assert_eq!(
        at_write.try_recv().expect("a write"),
        (json!(NTP), false),
        "recorded, and the interface is not made yet"
    );
    h.serving().await;
    assert_eq!(ntp_commands(&h), (NTP.map(ntp_entry).to_vec(), vec![]));

    // Enabled once more there is nothing to add.
    assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
    assert_eq!(ntp_commands(&h).0.len(), 4);
    assert_eq!(owned_ntp(&h), json!(NTP));
    assert_eq!(m.stop().await, exit::OK);
}

// B68: servers of the user's stay, and only the addresses that are missing come
// beside them. One the user has is not recorded: a disable leaves it. Mutations:
// the names always, or what is there not left out: red.
#[tokio::test]
async fn b68_the_users_time_servers_stay() {
    for (own, added) in [
        (vec!["ntp.example"], &NTP[..2]),
        (vec![NTP[0]], &NTP[1..2]),
        (vec![NTP[1], NTP[0]], &[]),
    ] {
        let h = H::new().await;
        let clock = Clock::new(&h, &own);
        let m = h.started().await;
        give_the_right(&h);
        assert_eq!(h.post("enable", json!({})).await.0, 204);
        assert_eq!(clock.there(), [&own[..], added].concat());
        assert_eq!(owned_ntp(&h), json!(added));
        assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
        assert_eq!(clock.there(), own);
        assert_eq!(owned_ntp(&h), json!([]));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B68: a removal names its server, in the one form that takes nothing else. What
// the user removed is not asked for. Mutations: `no` without the server or with
// it under another key, a removal of all that is recorded: red.
#[tokio::test]
async fn b68_a_disable_removes_only_what_is_recorded_and_there() {
    let h = H::new().await;
    let clock = Clock::new(&h, &[]);
    let m = h.started().await;
    give_the_right(&h);
    assert_eq!(h.post("enable", json!({})).await.0, 204);
    clock.set(&["ntp.example", NTP[1], NTP[2], "pool.example"]);
    assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
    assert_eq!(clock.there(), ["ntp.example", "pool.example"]);
    assert_eq!(
        ntp_commands(&h).1,
        [ntp_removal(NTP[1]), ntp_removal(NTP[2])]
    );
    assert_eq!(owned_ntp(&h), json!([]));
    assert_eq!(m.stop().await, exit::OK);
}

// B68: neither an event nor a restart of the module adds what the user removed,
// or asks for the servers at all; the record stays. The next enable adds it.
// Mutation: the step in the convergence: red.
#[tokio::test]
async fn b68_only_an_enable_adds_time_servers() {
    let mut h = H::new().await;
    let clock = Clock::new(&h, &[]);
    let m = h.started().await;
    give_the_right(&h);
    assert_eq!(h.post("enable", json!({})).await.0, 204);
    clock.set(&NTP[1..]);
    h.serving().await;
    h.events(1).await;
    assert_eq!(m.stop().await, exit::OK);
    let m = h.started().await;
    h.events(1).await;
    assert_eq!(h.count("GET /ndms/rci/ntp"), 1);
    assert_eq!(clock.there(), NTP[1..]);
    assert_eq!(owned_ntp(&h), json!(NTP));

    assert_eq!(h.post("enable", json!({})).await.0, 204);
    assert_eq!(ntp_commands(&h).0.len(), 5);
    let mut there = clock.there();
    there.sort();
    let mut all = NTP.to_vec();
    all.sort_unstable();
    assert_eq!(there, all);
    let recorded: Vec<String> = serde_json::from_value(owned_ntp(&h)).expect("a list");
    assert_eq!(recorded.len(), 4);
    assert_eq!(m.stop().await, exit::OK);
}

// B68: routing does not depend on the time servers. An adding that did not come to
// its end is said in the state, is recorded as what the router has of it, and is
// done again on the next reason to converge, once, when the router did not answer.
// One the user adds in between stays the user's. Mutations: no second try, a try at
// every event, the failure passed on, not said, the record as asked for: red.
#[tokio::test]
async fn b68_an_adding_that_failed_is_done_again() {
    let unread: fn(&H, &Clock) = |h, _| {
        let no = json!({"code": "unavailable", "message": "no"});
        h.fake.rule("GET", "/ndms/rci/ntp", 503, no);
    };
    let unanswered: fn(&H, &Clock) = |_, clock| clock.next_write(|_| silent());
    for fails in [unread, unanswered] {
        for (own, added) in [(vec![], &NTP[..]), (vec![NTP[0]], &NTP[1..2])] {
            let mut h = H::new().await;
            let clock = Clock::new(&h, &[]);
            let m = h.started().await;
            give_the_right(&h);
            fails(&h, &clock);
            assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
            let state = h.serving().await;
            assert_eq!(state["lastError"]["code"], "shoes.ndms", "{state}");
            let message = state["lastError"]["message"].as_str().expect("a text");
            assert!(message.contains("time servers"), "{message}");
            assert_eq!(owned_ntp(&h), json!([]));

            clock.set(&own);
            h.events(1).await;
            assert_eq!(clock.there(), [&own[..], added].concat());
            assert_eq!(owned_ntp(&h), json!(added));
            assert_eq!(h.get("state").await.1["lastError"], Value::Null);
            let asked = h.count("GET /ndms/rci/ntp");
            h.events(1).await;
            assert_eq!(h.count("GET /ndms/rci/ntp"), asked);
            assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
            assert_eq!(clock.there(), own);
            assert_eq!(m.stop().await, exit::OK);
        }
    }
}
