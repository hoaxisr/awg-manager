//! Серверы времени при отказах и молчании роутера (B68).

use super::*;

// B68: what the router refused it is not asked for again by an event, which would
// be another command, another save of its settings and two writes of the data file
// each time. The reason stays in the state. A start of the module and an enable
// try again. Mutations: a refusal repeated like no answer, only one by name taken
// for an answer, the reason dropped, the adding taken for finished: red.
#[tokio::test]
async fn b68_a_refused_adding_is_not_repeated_by_events() {
    // As with a limit on their number.
    let in_part: fn(&Clock) -> Option<(u16, Value)> = |clock| {
        clock.set(&NTP[..1]);
        let full = |index| json!({"index": index, "message": "too many"});
        let details = json!({"errors": [full(1), full(2), full(3)]});
        let no = json!({"code": "ndms_rejected", "message": "no", "details": details});
        Some((502, no))
    };
    let whole: fn(&Clock) -> Option<(u16, Value)> = |_| refused_whole();
    // The router answered, and the core does not know the form.
    let odd: fn(&Clock) -> Option<(u16, Value)> =
        |_| Some((500, json!({"code": "internal", "message": "no"})));
    for (refusal, left) in [(in_part, 1), (whole, 0), (odd, 0)] {
        let mut h = H::new().await;
        let clock = Clock::new(&h, &[]);
        let m = h.started().await;
        give_the_right(&h);
        clock.refuse(refusal);
        assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
        h.written(|s| s["ready"] == true).await;
        h.heard().await;
        assert_eq!(ntp_commands(&h).0.len(), 4);
        let (written, asked) = (data_file(&h), h.count("GET /ndms/rci/ntp"));
        h.events(5).await;
        assert_eq!(ntp_commands(&h).0.len(), 4);
        assert_eq!(h.count("GET /ndms/rci/ntp"), asked);
        assert_eq!(data_file(&h), written);
        assert_eq!(owned_ntp(&h), json!(NTP[..left]));
        assert_eq!(h.get("state").await.1["lastError"]["code"], "shoes.ndms");
        assert_eq!(m.stop().await, exit::OK);

        let m = h.started().await;
        assert_eq!(ntp_commands(&h).0.len(), 8 - left);
        h.events(1).await;
        assert_eq!(ntp_commands(&h).0.len(), 8 - left);
        clock.next_write(|_| None);
        assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
        assert_eq!(clock.there(), NTP);
        assert_eq!(h.serving().await["lastError"], Value::Null);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B68: while the router says nothing, each event asks it again, and the data file is
// left as it is. Mutation: the mark taken off before each try: red.
#[tokio::test]
async fn b68_a_router_that_is_silent_costs_no_writes() {
    let mut h = H::new().await;
    let clock = Clock::new(&h, &[]);
    let m = h.started().await;
    give_the_right(&h);
    let (status, no) = silent().expect("an answer");
    h.fake.rule("GET", "/ndms/rci/ntp", status, no);
    assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
    h.written(|s| s["ready"] == true).await;
    h.heard().await;
    let (written, asked) = (data_file(&h), h.count("GET /ndms/rci/ntp"));
    h.events(5).await;
    assert!(h.count("GET /ndms/rci/ntp") >= asked + 5);
    assert_eq!(data_file(&h), written);
    assert_eq!(h.data()["owned"]["ntpUnfinished"], true);
    clock.show();
    h.events(1).await;
    assert_eq!(clock.there(), NTP);
    assert_eq!(m.stop().await, exit::OK);
}

// B68: an adding is done when the router has all of it, whatever the answer was.
// What it took is the module's, and what somebody else added at that moment is not.
// Mutations: nothing recorded after a failure, the refusal by name not looked at,
// the answer alone decides: red.
#[tokio::test]
async fn b68_what_a_failed_adding_left_is_recorded() {
    let applied: Instead = Box::new(|clock| {
        clock.set(&NTP);
        silent()
    });
    let another: Instead = Box::new(|clock| {
        clock.servers.lock().expect("no panic").push(NTP[1].into());
        None
    });
    for (instead, own) in [(applied, vec![]), (another, vec![NTP[1]])] {
        let mut h = H::new().await;
        let clock = Clock::new(&h, &[]);
        let m = h.started().await;
        give_the_right(&h);
        clock.next_write(instead);
        assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
        let ours: Vec<&str> = NTP.into_iter().filter(|s| !own.contains(s)).collect();
        assert_eq!(owned_ntp(&h), json!(ours));
        assert_eq!(h.data()["owned"]["ntpUnfinished"], Value::Null);
        assert_eq!(h.serving().await["lastError"], Value::Null);
        let asked = h.count("GET /ndms/rci/ntp");
        h.events(1).await;
        assert_eq!(h.count("GET /ndms/rci/ntp"), asked);
        assert_eq!(owned_ntp(&h), json!(ours));
        assert_eq!(ntp_commands(&h).0.len(), 4);
        assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
        assert_eq!(clock.there(), own);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B68: with a router that is not read after the failure either, all that was
// asked for stays recorded, and a module that starts anew, as after a reboot,
// goes on. Mutations: the record emptied, the adding remembered by the process
// only: red.
#[tokio::test]
async fn b68_an_unfinished_adding_outlives_the_module() {
    let h = H::new().await;
    let clock = Clock::new(&h, &[]);
    let m = h.started().await;
    give_the_right(&h);
    clock.next_write(|clock| {
        let (status, no) = silent().expect("an answer");
        clock.fake.rule("GET", "/ndms/rci/ntp", status, no);
        silent()
    });
    assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
    assert_eq!(owned_ntp(&h), json!(NTP));
    assert_eq!(m.stop().await, exit::OK);

    clock.set(&[]);
    let m = h.started().await;
    assert_eq!(clock.there(), NTP);
    assert_eq!(owned_ntp(&h), json!(NTP));
    let done = json!({"tun": "OpkgTun0", "routes": h.data()["owned"]["routes"], "ntp": NTP});
    assert_eq!(h.data()["owned"], done);
    assert_eq!(m.stop().await, exit::OK);
}

// B68: a disable ends an adding that was not finished: nothing is added later,
// and nothing is left to do. Mutation: the disable leaves it on: red.
#[tokio::test]
async fn b68_a_disable_ends_an_unfinished_adding() {
    let h = H::new().await;
    let clock = Clock::new(&h, &[]);
    let m = h.started().await;
    give_the_right(&h);
    clock.next_write(|_| silent());
    assert_eq!(h.post("enable", json!({})).await.0, 204);
    assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
    let none = json!({"tun": null, "routes": [], "ntp": []});
    assert_eq!(h.data()["owned"], none);
    // The right comes back without an enable of this module.
    h.hold();
    h.events(1).await;
    assert_eq!(clock.there(), Vec::<String>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// B68: a router with a setting of its own and no server has none, as a KN-1810
// with 5.2.2 shows it: the servers are added, and removed with the setting there.
// Mutation: only `{}` is none: red.
#[tokio::test]
async fn b68_other_settings_are_no_time_servers() {
    let period = json!({"sync-period": {"period": 1440}});
    let mut h = H::new().await;
    let clock = Clock::new(&h, &[]);
    *clock.settings.lock().expect("no panic") = period;
    clock.show();
    let m = h.started().await;
    give_the_right(&h);
    assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
    assert_eq!(h.serving().await["lastError"], Value::Null);
    assert_eq!(clock.there(), NTP);
    assert_eq!(owned_ntp(&h), json!(NTP));

    // The user removes them all: the setting is alone again.
    clock.set(&[]);
    assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
    assert_eq!(ntp_commands(&h).1, Vec::<Value>::new());
    assert_eq!(owned_ntp(&h), json!([]));

    assert_eq!(h.post("enable", json!({})).await.0, 204);
    assert_eq!(clock.there(), NTP);
    assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
    assert_eq!(clock.there(), Vec::<String>::new());
    assert_eq!(owned_ntp(&h), json!([]));
    assert_eq!(m.stop().await, exit::OK);
}

// B68: an object without `server` and an empty list are "no servers". Of another
// form nothing is added or removed, the record stays, and what is said names the
// form, not what was in it. `status` is how RCI says an error. It is an answer: no
// event asks again. Mutations: anything without `server` taken for none, `status`
// too, the whole answer in the message, an event asks: red.
#[tokio::test]
async fn b68_an_unknown_form_changes_nothing() {
    for (odd, form) in [
        (json!(null), "null"),
        (json!([]), "a list"),
        (json!("pool.example"), "a string"),
        (json!({"server": null}), "server: null"),
        (
            json!({"server": ["a.example", {"server": "pool.example"}]}),
            "server: a list with an object with server",
        ),
        (
            json!({"status": [{"status": "error", "message": "no.example"}]}),
            "an object with status",
        ),
    ] {
        let mut h = H::new().await;
        let clock = Clock::new(&h, &[]);
        let m = h.started().await;
        give_the_right(&h);
        h.fake.rule("GET", "/ndms/rci/ntp", 200, odd.clone());
        assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
        let state = h.serving().await;
        let message = state["lastError"]["message"].as_str().expect("a text");
        assert!(message.ends_with(form), "{message}");
        assert!(!message.contains(".example"), "{message}");
        assert_eq!(ntp_commands(&h), (vec![], vec![]));

        h.fake.rule("GET", "/ndms/rci/ntp", 200, json!({"server": []}));
        h.events(1).await;
        assert_eq!(h.count("GET /ndms/rci/ntp"), 1);
        assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
        assert_eq!(clock.there(), NTP);
        h.fake.rule("GET", "/ndms/rci/ntp", 200, odd);
        assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
        assert_eq!(owned_ntp(&h), json!(NTP));
        assert_eq!(ntp_commands(&h).1, Vec::<Value>::new());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B68: a disable is done without the time servers; what stays is recorded, and
// the next reason to converge removes it. Mutations: the record emptied whatever
// the answer, no removal without the right: red.
#[tokio::test]
async fn b68_what_a_disable_left_is_removed_later() {
    let h = H::new().await;
    let clock = Clock::new(&h, &[]);
    let m = h.started().await;
    give_the_right(&h);
    let f = h.fake.clone();
    h.fake.on("DELETE", "/exclusive", move |_| {
        f.rule("GET", "/exclusive", 200, json!({"group": "routing"}));
    });
    assert_eq!(h.post("enable", json!({})).await.0, 204);
    let no = json!({"code": "ndms_timeout", "message": "no answer"});
    h.fake.rule("GET", "/ndms/rci/ntp", 504, no);
    assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
    assert_eq!(h.get("state").await.1["lastError"], Value::Null);
    assert_eq!(owned_ntp(&h), json!(NTP));

    clock.show();
    h.events(1).await;
    assert_eq!(clock.there(), Vec::<String>::new());
    assert_eq!(owned_ntp(&h), json!([]));
    let asked = h.count("GET /ndms/rci/ntp");
    h.events(1).await;
    assert_eq!(h.count("GET /ndms/rci/ntp"), asked);
    assert_eq!(m.stop().await, exit::OK);
}

// B68: after a refused removal the record is what is still there: one that the
// user adds then stays the user's, and what was not removed goes later. Mutations:
// the record kept as it was, the record emptied: red.
#[tokio::test]
async fn b68_a_refused_removal_leaves_what_is_there_recorded() {
    // One goes unseen: the read before the write still has it.
    let in_part: Instead = Box::new(|clock| {
        clock.servers.lock().expect("no panic").remove(2);
        None
    });
    for (instead, left) in [
        (in_part, &NTP[..0]),
        (Box::new(|_: &Clock| refused_whole()), &NTP[..]),
    ] {
        let h = H::new().await;
        let clock = Clock::new(&h, &[]);
        let m = h.started().await;
        give_the_right(&h);
        assert_eq!(h.post("enable", json!({})).await.0, 204);
        clock.next_write(instead);
        assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
        assert_eq!(clock.there(), left);
        assert_eq!(owned_ntp(&h), json!(left));

        if left.is_empty() {
            clock.set(&NTP[..1]);
        }
        h.fake
            .rule("GET", "/exclusive", 200, json!({"group": "routing"}));
        h.events(1).await;
        let users = if left.is_empty() { &NTP[..1] } else { &[] };
        assert_eq!(clock.there(), users);
        assert_eq!(owned_ntp(&h), json!([]));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B68: while the right is still held, the servers are too: a disable that stops
// at either step before leaves them and the record, and the next one removes
// them. Mutation: the removal at the start of the disable: red.
#[tokio::test]
async fn b68_a_disable_that_failed_keeps_the_time_servers() {
    for path in ["/ndms/interfaces", "/exclusive"] {
        let h = H::new().await;
        let clock = Clock::new(&h, &[]);
        let m = h.started().await;
        give_the_right(&h);
        assert_eq!(h.post("enable", json!({})).await.0, 204);
        let no = json!({"code": "ndms_rejected", "message": "no"});
        h.fake.rule("DELETE", path, 502, no);
        assert_eq!(h.post("disable", json!({})).await.0, 502, "{path}");
        assert_eq!(clock.there(), NTP);
        assert_eq!(owned_ntp(&h), json!(NTP));

        h.fake.rule("DELETE", path, 204, Value::Null);
        assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
        assert_eq!(clock.there(), Vec::<String>::new());
        assert_eq!(owned_ntp(&h), json!([]));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B68, B57: an uninstall removes what is recorded, whatever is with the
// interface; what stays is a failure, and the next run goes on. Mutation: the
// record cleared with that of the interface: red.
#[tokio::test]
async fn b68_uninstall_removes_the_time_servers() {
    let h = H::new().await;
    let clock = Clock::new(&h, &["ntp.example", NTP[0], NTP[1]]);
    installed(&h, Value::Null);
    let mut data = h.data();
    data["owned"]["ntp"] = json!(NTP[..2]);
    std::fs::write(h.path("data/shoes.json"), data.to_string()).expect("written");
    let no = json!({"code": "ndms_timeout", "message": "no answer"});
    h.fake.rule("GET", "/ndms/rci/ntp", 504, no.clone());
    assert_eq!(uninstall(&h).await, 1);
    let left = json!({"tun": null, "routes": [], "ntp": NTP[..2]});
    assert_eq!(h.data()["owned"], left);

    clock.show();
    h.fake.rule("GET", "/ndms/interfaces", 502, no);
    assert_eq!(uninstall(&h).await, 1);
    assert_eq!(clock.there(), ["ntp.example"]);
    assert_eq!(owned_ntp(&h), json!([]));
    assert_eq!(
        ntp_commands(&h),
        (vec![], vec![ntp_removal(NTP[0]), ntp_removal(NTP[1])])
    );
}
