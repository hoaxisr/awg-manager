//! Запись маршрутов в роутер и её отказы (B51, B61).

use super::*;

/// A router that keeps its routes. It answers `no such route` for the removal
/// of one it does not have, or an error of its own if `strange`; and the next
/// `broken` writes that add stop half way and fail.
// B61: a write that fails can have been applied in part. Those routes are
// removed once they are not wanted.
#[tokio::test]
async fn b61_what_a_failed_write_may_have_added_is_removed() {
    let mut h = H::holder().await;
    // Only the list's ranges, so that the first write is of them.
    let mut listed = one_list();
    listed["rules"][0]["ipCidrs"] = json!([]);
    h.store(&listed);
    h.lists(&[(
        "ads",
        &ranges(&["45.0.0.0/24", "45.0.2.0/24", "45.0.4.0/24"]),
        0,
    )]);
    let router = Router::serve(&h);
    router.broken.store(usize::MAX, std::sync::atomic::Ordering::SeqCst);
    let m = h.started().await;
    h.listed().await;
    h.state_where(|s| s["routesError"]["code"] == "notAdded").await;
    assert_eq!(router.table(), routed(&["45.0.0.0", "45.0.2.0"]));

    let without = model(json!({
        "rules": [{"ipCidrs": ["203.0.113.0/24"], "target": {"tunnel": "t-aaaaaa"}}],
        "fakeIp": {"enabled": false, "ipv4Range": "198.18.0.0/15", "ipv6Range": null}
    }));
    router.broken.store(0, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(h.put_model(&without).await.0, 204);
    h.settled(2).await;
    h.written(|_| true).await;
    assert_eq!(router.table(), routed(&["203.0.113.0"]));
    assert_eq!(h.data()["owned"]["routes"], json!(["203.0.113.0/24"]));
    assert_eq!(m.stop().await, exit::OK);
}

// B61: removals that were made are not made again because the additions after
// them failed.
#[tokio::test]
async fn b61_a_failed_addition_does_not_repeat_the_removals() {
    let (mut h, router, m) = strange_router_with_list().await;

    router.broken.store(usize::MAX, std::sync::atomic::Ordering::SeqCst);
    h.lists(&[("ads", &ranges(&["45.0.2.0/24"]), 0)]);
    h.listed().await;
    h.state_where(|s| s["routesError"]["code"] == "notAdded").await;
    router.broken.store(0, std::sync::atomic::Ordering::SeqCst);
    h.events(1).await;
    h.written(|_| true).await;
    assert_eq!(router.table(), routed(&["203.0.113.0", "45.0.2.0"]));
    assert_eq!(m.stop().await, exit::OK);
}

// B61: a removal the router refuses does not hold the additions back, and the
// route stays recorded.
#[tokio::test]
async fn b61_a_refused_removal_does_not_hold_back_the_additions() {
    let (mut h, router, m) = strange_router_with_list().await;

    // Somebody else removed it.
    router
        .table
        .lock()
        .expect("no panic")
        .remove(&format!("45.0.0.0/{C}"));
    h.lists(&[("ads", &ranges(&["45.0.2.0/24"]), 0)]);
    h.listed().await;
    let state = h
        .state_where(|s| s["routesError"]["code"] == "notRemoved" && s["pendingRoutes"] == 1)
        .await;
    assert_eq!(state["running"], true);
    assert_eq!(router.table(), routed(&["203.0.113.0", "45.0.2.0"]));
    assert_eq!(
        h.data()["owned"]["routes"],
        json!(["203.0.113.0/24", "45.0.0.0/24", "45.0.2.0/24"])
    );
    router
        .table
        .lock()
        .expect("no panic")
        .insert(format!("45.0.0.0/{C}"));
    assert_eq!(m.stop().await, exit::OK);
}

// B51: a route of the module that the data file does not know, after a reset of
// the settings, is taken over: removed when unwanted, and on a disable. One of
// somebody else stays.
#[tokio::test]
async fn b51_routes_without_a_record_are_taken_over() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([iface("AWG Manager shoes [awgm:shoes/tun]")]),
    );
    let entry = |host: &str, comment: &str| json!({"host": host, "interface": "OpkgTun0", "comment": comment});
    h.fake.rule(
        "GET",
        "/ndms/rci/ip/route",
        200,
        json!([entry("192.0.2.7", "awgm shoes"), entry("192.0.2.8", "mine")]),
    );
    h.fake.rule("GET", "/ndms/rci/ipv6/route", 200, json!([]));
    let m = h.started().await;
    h.written(|s| s["ready"] == true).await;
    let removed: Vec<String> = h
        .route_changes(0)
        .into_iter()
        .filter(|c| c.starts_with('-'))
        .collect();
    assert_eq!(removed, ["-192.0.2.7/255.255.255.255"]);
    let before = h.commands().len();
    assert_eq!(h.post("disable", Value::Null).await.0, 204);
    // The fake still has it, as a router would after a refused removal.
    let removed = h.route_changes(before);
    assert!(
        removed.contains(&"-192.0.2.7/255.255.255.255".to_owned()),
        "{removed:?}"
    );
    assert!(
        !removed.iter().any(|c| c.contains("192.0.2.8")),
        "{removed:?}"
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B61: a route the router refuses holds no other one back, in its own write or
// a later one, and is asked for again on the next reason to converge.
#[tokio::test]
async fn b61_a_refused_route_holds_no_other_back() {
    let mut h = H::holder().await;
    h.store(&one_list());
    // Every other /32 and more than one write; the first is the refused one.
    let many: Vec<String> = (0..150)
        .map(|i| format!("45.0.0.{}/32", i * 2 % 256))
        .take(128)
        .chain((0..22).map(|i| format!("45.0.1.{}/32", i * 2)))
        .collect();
    h.lists(&[("ads", &many, 0)]);
    let router = Router::serve(&h);
    let bad = "45.0.0.0/255.255.255.255".to_owned();
    router.refuses.lock().expect("no panic").insert(bad.clone());
    let m = h.started().await;
    h.listed().await;
    let state = h
        .state_where(|s| s["ruleLists"][0]["ranges"] == 150 && s["pendingRoutes"] == 1)
        .await;
    let error = &state["routesError"];
    assert_eq!((&error["code"], &error["list"]), (&json!("notAdded"), &Value::Null));
    assert!(!error["message"].as_str().expect("text").is_empty());
    assert_eq!(state["lastError"], Value::Null);
    // The written range and all of the list but one.
    assert_eq!(router.table().len(), 1 + 149);
    assert!(!router.table().contains(&bad));

    router.refuses.lock().expect("no panic").clear();
    h.events(1).await;
    let state = h.written(|_| true).await;
    assert_eq!(state["routesError"], Value::Null);
    assert!(router.table().contains(&bad));
    assert_eq!(m.stop().await, exit::OK);
}

impl H {
    /// [`H::heard`] for a shoes that is still starting, by a line about a list. Its
    /// readiness ends the error the line makes.
    async fn heard_at_start(&mut self, word: &str) {
        std::fs::write(self.path("say"), format!("rule bootstrap {word}: {word}\n")).expect("written");
        self.signal(libc::SIGUSR1);
        while !self.get("state").await.1["lastError"]["message"].as_str().is_some_and(|m| m.contains(word)) {
            self.changed().await;
        }
    }
}

// B61: a write that fails as a whole while the next step is on its way already is
// made good by that step, and the error goes with it.
#[tokio::test]
async fn b61_a_step_that_was_on_its_way_ends_the_error() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let mut h = H::holder().await;
    let mut model = no_list();
    // Two writes.
    let many: Vec<String> = (0..150)
        .map(|i| format!("45.0.{}.{}/32", i / 100, i % 100 * 2))
        .collect();
    model["rules"][0]["ipCidrs"] = json!(many);
    h.store(&model);
    // Of the writes of routes those before the readiness fail, and then the
    // second one.
    let writes = Arc::new(AtomicUsize::new(0));
    let slow = h.path("slow");
    let (fake, count, held) = (h.fake.clone(), Arc::clone(&writes), slow.clone());
    h.fake.on("POST", "/ndms/write", move |r| {
        let cmds = r.body["cmds"].as_array().expect("commands");
        let routes = cmds.iter().any(|c| c["ip"]["route"].is_object());
        if routes && (held.exists() || count.fetch_add(1, SeqCst) == 1) {
            let no = json!({"code": "ndms_timeout", "message": "late"});
            fake.rule("POST", "/ndms/write", 504, no);
        } else {
            fake.rule("POST", "/ndms/write", 200, json!({"replies": []}));
        }
    });
    std::fs::write(&slow, "").expect("written");
    let m = h.started().await;
    h.slowed().await;
    // The readiness finds a reason to converge waiting for it: the routes are
    // begun twice in one go.
    h.events(1).await;
    // The second time for what the last event left to do.
    h.heard_at_start("once").await;
    h.heard_at_start("twice").await;
    let state = h.get("state").await.1;
    assert_eq!(state["routesError"]["code"], "notAdded");
    std::fs::remove_file(&slow).expect("removed");
    let state = h.written(|s| s["ready"] == true).await;
    assert_eq!(state["routesError"], Value::Null);
    assert_eq!(writes.load(SeqCst), 3);
    assert_eq!(m.stop().await, exit::OK);
}

// B61: many routes are written a batch at a time, and a disable that comes
// during the writing is not kept waiting until the end of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b61_routes_are_written_in_batches_between_commands() {
    let h = H::holder().await;
    h.store(&one_list());
    // Every other /32, so that none merge.
    let many: Vec<String> = (0..950)
        .map(|i| format!("192.0.{}.{}/32", i / 128, i % 128 * 2))
        .collect();
    h.lists(&[("ads", &many, 0)]);
    let (first, mut written) = mpsc::unbounded_channel();
    let (go, gate) = std::sync::mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    h.fake.on("POST", "/ndms/write", move |r| {
        if r.body["cmds"][0]["ip"]["route"].is_object() {
            let _ = first.send(());
            // Holds the first batch until the disable is on its way, without
            // holding the worker's I/O with it.
            tokio::task::block_in_place(|| {
                let _ = gate.lock().expect("no panic").recv();
            });
        }
    });
    let m = h.started().await;
    written.recv().await.expect("the first batch");
    let (disabled, _) = tokio::join!(h.post("disable", Value::Null), async {
        let mut freed = h.hits("GET", "/ndms/interfaces");
        // The request is in the module before the batch is let go.
        while h.get("state").await.0 != 200 {}
        drop(go);
        freed.recv().await
    });
    assert_eq!(disabled.0, 204, "{disabled:?}");
    let batches: Vec<usize> = h
        .fake
        .requests()
        .iter()
        .filter(|r| r.path == "/ndms/write")
        .filter(|r| r.body["cmds"][0]["ip"]["route"]["no"].is_null())
        .filter(|r| r.body["cmds"][0]["ip"]["route"].is_object())
        .map(|r| r.body["cmds"].as_array().expect("commands").len())
        .collect();
    assert!(batches.iter().all(|n| *n <= 100), "{batches:?}");
    assert!(
        batches.iter().sum::<usize>() < 951,
        "all was written before the disable: {batches:?}"
    );
    assert_eq!(h.data()["owned"], json!({"tun": null, "routes": [], "ntp": []}));
    let state = h.get("state").await.1;
    assert_eq!((&state["interface"], &state["pendingRoutes"]), (&Value::Null, &json!(0)));
    assert_eq!(m.stop().await, exit::OK);
}

/// Список `ads` из одного диапазона в таблице роутера, который на снятие
/// отсутствующего маршрута отвечает ошибкой.
async fn strange_router_with_list() -> (H, Router, Running) {
    let mut h = H::holder().await;
    h.store(&one_list());
    h.lists(&[("ads", &ranges(&["45.0.0.0/24"]), 0)]);
    let router = Router::serve(&h);
    router
        .strange
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let m = h.started().await;
    h.listed().await;
    h.written(|s| s["ruleLists"][0]["ranges"] == 1).await;
    (h, router, m)
}
