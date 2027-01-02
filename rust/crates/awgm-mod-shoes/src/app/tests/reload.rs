//! Перезагрузка конфигурации и отказ shoes от неё (B45, B46, B48, B59).

use super::*;

impl H {
    /// A shoes that serves [`one_rule`]: its state and the commands so far.
    pub(super) async fn served(&mut self) -> (Value, usize) {
        self.serving().await;
        self.settled(1).await;
        let state = self.written(|s| s["ready"] == true).await;
        (state, self.commands().len())
    }

    /// Ends the change streams of the lists from the side of shoes. The module
    /// opens one more, unless that was just done.
    pub(super) async fn cut(&self) {
        let streams = std::mem::take(&mut *self.streams.lock().expect("no panic"));
        tokio::task::spawn_blocking(move || {
            for mut stream in streams {
                stream.shutdown(std::net::Shutdown::Write).expect("closed");
                // To its end, which comes when the module has let go of it too.
                stream.set_read_timeout(Some(LIMIT)).expect("a limit");
                // A notice it did not read makes that a reset.
                match stream.read_to_end(&mut Vec::new()) {
                    Err(e) if e.kind() != std::io::ErrorKind::ConnectionReset => {
                        panic!("the module does not let go of the stream: {e}")
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("no panic");
    }

    /// Ends the change stream and the one the module opens then. Both have the
    /// lists as they are.
    pub(super) async fn lose_the_lists(&mut self) {
        while self.controller.try_recv().is_ok() {}
        self.cut().await;
        self.listed_now().await;
        self.cut().await;
        self.state_where(|s| s["ruleListsError"]["code"] == "lost")
            .await;
    }

    pub(super) fn signal(&self, signal: libc::c_int) {
        let pid = self.starts().pop().expect("a shoes");
        // SAFETY: the shoes of this test.
        unsafe { libc::kill(pid.parse().expect("a pid"), signal) };
    }

    /// Sends the model and waits until the module has converged to it and once
    /// more by an event. The convergence of the change is not taken for one of
    /// an event: that would be left over.
    pub(super) async fn saved(&self, model: &Value) {
        self.changed_by("PUT", "model", model).await;
    }

    /// [`H::saved`] for any request that changes the data.
    pub(super) async fn changed_by(&self, method: &str, path: &str, body: &Value) {
        let mut seen = self.hits("GET", "/exclusive");
        let path = format!("/api/m/shoes/{path}");
        let (status, answer) = self.call(method, &path, &body.to_string()).await;
        assert!((200..300).contains(&status), "{path}: {status} {answer}");
        within("a convergence", seen.recv())
            .await
            .expect("a convergence");
        self.events(1).await;
    }

    /// Sends the model and waits until the module has dealt with the first
    /// read of the status after shoes said that it is through. No event.
    pub(super) async fn reloaded(&mut self, model: &Value) -> Value {
        assert_eq!(self.put_model(model).await.0, 204);
        self.read_after_reload().await
    }

    /// The end of the reload shoes was in: its line, and the module's read of
    /// the status.
    pub(super) async fn hup_read(&mut self) {
        while self.controller.try_recv().is_ok() {}
        self.signal(libc::SIGHUP);
        self.asked("GET /configs").await;
        self.heard().await;
    }

    /// The state once the module has read the outcome of a reload.
    pub(super) async fn read_after_reload(&mut self) -> Value {
        self.asked("GET /configs").await;
        self.asked("GET /configs").await;
        self.heard().await;
        self.get("state").await.1
    }
}

// B45: while the outcome of a reload was not read, its model is not taken for
// the one shoes runs. The next event reads it: here a refusal.
#[tokio::test]
async fn b45_an_unread_refusal_is_read_on_the_next_event() {
    let (mut h, m, served, before) = one_rule_served().await;
    std::fs::write(h.path("reject"), REJECTED).expect("written");
    // The read before the signal gets its answer.
    std::fs::write(h.path("run/unread"), "1").expect("written");
    let state = h.reloaded(&other_rule()).await;
    assert_eq!(state["lastError"]["code"], "shoes.controller");
    for _ in 0..2 {
        h.events(1).await;
        let state = h.written(|_| true).await;
        assert_eq!(state["lastError"]["code"], "shoes.refused");
        assert_eq!(state["ready"], true);
        assert_eq!(state["applied"], served["applied"]);
        assert_eq!(h.route_changes(before), Vec::<String>::new());
        assert!(!h.yaml().contains("198.51.100"), "{}", h.yaml());
    }
    assert_eq!((h.starts().len(), h.hups()), (1, 1));
    assert_eq!(m.stop().await, exit::OK);
}

// B45, B49: and here shoes took it: the routes follow then, and `applied` tells
// that the delay history is gone.
#[tokio::test]
async fn b45_an_unread_reload_is_read_on_the_next_event() {
    let (mut h, m, served, before) = one_rule_served().await;
    std::fs::write(h.path("run/unread"), "1").expect("written");
    let state = h.reloaded(&other_rule()).await;
    assert_eq!(state["lastError"]["code"], "shoes.controller");
    assert_eq!(h.route_changes(before), Vec::<String>::new());
    h.events(1).await;
    assert_taken(&mut h, &served, before).await;
    assert_eq!((h.starts().len(), h.hups()), (1, 1));
    assert_eq!(m.stop().await, exit::OK);
}

// B45, B49: an attempt that was for an older file says nothing of the model, and
// neither does an event: no routes and no number until shoes has read it, and
// why the attempt failed stays in the state.
#[tokio::test]
async fn b45_a_model_shoes_has_not_read_is_not_taken() {
    let (mut h, m, served, before) = one_rule_served().await;
    std::fs::write(h.path("waits"), "").expect("written");
    let line = REJECTED.replace(": x", ": rule bootstrap ads: HTTP 404");
    std::fs::write(h.path("reject"), line).expect("written");
    let mut state = h.reloaded(&other_rule()).await;
    for _ in 0..2 {
        assert_eq!(state["lastError"]["code"], "shoes.rule_list");
        assert_eq!(state["applied"], served["applied"]);
        assert_eq!(h.route_changes(before), Vec::<String>::new());
        h.events(1).await;
        state = h.written(|_| true).await;
    }
    std::fs::remove_file(h.path("reject")).expect("removed");
    std::fs::remove_file(h.path("waits")).expect("removed");
    // The line that ends the attempt for the new file.
    h.signal(libc::SIGHUP);
    h.settled(1).await;
    assert_taken(&mut h, &served, before).await;
    assert_eq!(m.stop().await, exit::OK);
}

// B45, B59: with a refused model the routes go on following the lists of the one
// shoes runs.
#[tokio::test]
async fn b45_the_lists_are_followed_for_the_model_shoes_runs() {
    let (mut h, m) = H::with_list().await;
    h.written(|s| !s["ruleLists"][0].is_null()).await;
    let before = refuse_no_list(&mut h).await;
    h.lists(&[("ads", &ranges(&["192.0.2.0/24", "100.0.0.0/24"]), 0)]);
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["ranges"] == 2).await;
    assert_eq!(state["lastError"]["code"], "shoes.refused");
    assert_eq!(h.route_changes(before), [format!("+100.0.0.0/{C}")]);
    assert_eq!(m.stop().await, exit::OK);
}

// B45, B59: with a refused model a lost stream of the lists is opened again for
// the one that runs, by an event and by a reload of shoes itself, and a route
// that failed is tried again. The refusal stays what the state tells.
#[tokio::test]
async fn b59_the_lists_of_the_model_shoes_runs_are_followed_again() {
    let (mut h, m) = H::with_list().await;
    h.written(|s| !s["ruleLists"][0].is_null()).await;
    refuse_no_list(&mut h).await;
    std::fs::remove_file(h.path("reject")).expect("removed");

    for (event, range) in [(true, "100.0.0.0"), (false, "101.0.0.0")] {
        let before = h.commands().len();
        h.lose_the_lists().await;
        h.lists(&[("ads", &ranges(&[&format!("{range}/24")]), 0)]);
        if event {
            h.events(1).await;
        } else {
            while h.controller.try_recv().is_ok() {}
            h.signal(libc::SIGHUP);
            h.asked("GET /configs").await;
            h.heard().await;
        }
        h.listed().await;
        let added = format!("+{range}/{C}");
        let state = h.written(|s| s["ruleListsError"].is_null()).await;
        assert!(h.route_changes(before).contains(&added), "{range}");
        assert_eq!(state["lastError"]["code"], "shoes.refused");
    }

    let no = json!({"code": "ndms_rejected", "message": "no"});
    h.fake.rule("POST", "/ndms/write", 502, no);
    h.lists(&[("ads", &ranges(&["102.0.0.0/24"]), 0)]);
    h.listed().await;
    // The removal before it failed too: that some addresses go direct says more.
    // Each notice of the lists begins both writes anew, so either error can be
    // there in between.
    let mut state = h.get("state").await.1;
    while state["routesError"]["code"] != "notAdded" {
        h.changed().await;
        state = h.get("state").await.1;
    }
    assert_ne!(state["pendingRoutes"], 0);
    assert_eq!(state["lastError"]["code"], "shoes.refused");
    h.fake
        .rule("POST", "/ndms/write", 200, json!({"replies": []}));
    h.events(1).await;
    let state = h.written(|s| s["pendingRoutes"] == 0).await;
    assert_eq!(state["routesError"], Value::Null);
    assert_eq!(state["lastError"]["code"], "shoes.refused");
    assert_eq!(m.stop().await, exit::OK);
}

// B45: a crash after a refusal does not take its reason away once shoes serves
// again. When shoes stays stopped, that is what the state tells.
#[tokio::test]
async fn b45_a_refusal_outlives_a_crash_of_shoes() {
    let (mut h, m, served, _) = one_rule_served().await;
    std::fs::write(h.path("reject"), REJECTED).expect("written");
    let refused = h.reloaded(&other_rule()).await;
    assert_eq!(refused["lastError"]["code"], "shoes.refused");
    std::fs::remove_file(h.path("reject")).expect("removed");
    h.signal(libc::SIGKILL);
    h.settled(1).await;
    let state = h.written(|s| s["ready"] == true).await;
    assert_eq!(state["lastError"], refused["lastError"]);
    assert_ne!(state["applied"], served["applied"]);
    assert_eq!(h.starts().len(), 2);

    std::fs::write(h.path("fail"), "shoes: broken\n").expect("written");
    h.signal(libc::SIGKILL);
    while h.get("state").await.1["running"] == true {
        h.changed().await;
    }
    for _ in 0..2 {
        let state = h.get("state").await.1;
        assert_eq!(state["lastError"]["code"], "shoes.exited");
        h.events(1).await;
    }
    assert_eq!(h.starts().len(), 3);
    assert_eq!(m.stop().await, exit::OK);
}

// B45, B48: the list that failed a reload is still named when the outcome of the
// reload is read later.
#[tokio::test]
async fn b48_a_list_is_named_although_the_outcome_was_not_read() {
    let mut h = H::holder().await;
    h.store(&no_list());
    let m = h.started().await;
    h.served().await;
    let line = REJECTED.replace(": x", ": rule bootstrap ads: HTTP 404");
    std::fs::write(h.path("reject"), line).expect("written");
    std::fs::write(h.path("run/unread"), "1").expect("written");
    let unread = h.reloaded(&one_list()).await;
    assert_eq!(unread["lastError"]["ruleList"]["tag"], "ads");
    h.events(1).await;
    let state = h.get("state").await.1;
    assert_eq!(state["lastError"], unread["lastError"]);
    // The refusal was read: the refused file is replaced.
    assert!(!h.yaml().contains("lists.example"), "{}", h.yaml());
    assert_eq!(m.stop().await, exit::OK);
}

// B46: a refusal of a configuration that waited says nothing of a later one that
// did not pass the check: its error stays, and it is not checked again.
#[tokio::test]
async fn b46_an_older_refusal_does_not_replace_a_failed_check() {
    let (mut h, m, ..) = one_rule_served().await;
    std::fs::write(h.path("waits"), "").expect("written");
    h.reloaded(&other_rule()).await;
    std::fs::write(h.path("refuse"), "shoes: no\n").expect("written");
    let moved = tunnels(&[("t-aaaaaa", Some("nwg7"))]);
    h.fake.rule("GET", "/tunnels", 200, moved);
    h.events(1).await;
    let state = h.get("state").await.1;
    assert_eq!(state["lastError"]["code"], "shoes.config");
    // A second check would let it through.
    std::fs::remove_file(h.path("refuse")).expect("removed");
    std::fs::remove_file(h.path("waits")).expect("removed");
    std::fs::write(h.path("reject"), REJECTED).expect("written");
    h.signal(libc::SIGHUP);
    h.settled(1).await;
    assert_eq!(h.get("state").await.1["lastError"], state["lastError"]);
    assert_eq!(h.hups(), 2);
    assert!(h.yaml().contains("203.0.113"), "{}", h.yaml());
    assert_eq!(m.stop().await, exit::OK);
}

/// The convergences from now on get no tunnels from the core while `down` is
/// set. The check of a model that is saved gets them.
pub(super) fn tunnels_down(h: &H) -> Arc<std::sync::atomic::AtomicBool> {
    let down = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (f, d) = (h.fake.clone(), Arc::clone(&down));
    h.fake.on("GET", "/exclusive", move |_| {
        let no = json!({"code": "internal", "message": "no"});
        if d.load(std::sync::atomic::Ordering::SeqCst) {
            f.rule("GET", "/tunnels", 500, no);
        } else {
            let there = tunnels(&[("t-aaaaaa", Some("nwg0"))]);
            f.rule("GET", "/tunnels", 200, there);
        }
    });
    down
}

// B45: why a model was refused is said of another one that gives the same
// configuration, and not of one that has its own reason not to be sent.
#[tokio::test]
async fn b45_a_refusal_is_not_said_of_a_later_model() {
    let mut h = H::holder().await;
    let mut model = no_list();
    h.store(&model);
    let m = h.started().await;
    h.served().await;
    std::fs::write(h.path("reject"), REJECTED).expect("written");
    model["rules"][0]["ipCidrs"] = json!(["192.0.2.0/24"]);
    let refused = h.reloaded(&model).await;
    assert_eq!(refused["lastError"]["code"], "shoes.refused");
    std::fs::remove_file(h.path("reject")).expect("removed");

    // Fake DNS is off, so shoes does not get the range.
    model["fakeIp"]["ipv4Range"] = json!("198.18.0.0/16");
    h.saved(&model).await;
    assert_eq!(h.get("state").await.1["lastError"], refused["lastError"]);
    assert_eq!(h.hups(), 1);

    // The convergence that is left over has the tunnels: it is not to meet the
    // model that comes now.
    h.heard().await;
    let down = tunnels_down(&h);
    model["rules"][0]["ipCidrs"] = json!(["203.0.113.0/24"]);
    h.saved(&model).await;
    assert_eq!(h.get("state").await.1["lastError"]["code"], "shoes.core");
    assert_eq!(h.hups(), 1);

    down.store(false, std::sync::atomic::Ordering::SeqCst);
    while h.controller.try_recv().is_ok() {}
    h.events(1).await;
    h.settled(2).await;
    assert_eq!(h.get("state").await.1["lastError"], Value::Null);
    assert_eq!(h.hups(), 2);
    assert_eq!(m.stop().await, exit::OK);
}

// B45: nor is what became of a model that waited, taken or refused, an answer to
// why the later one was not sent.
#[tokio::test]
async fn b45_an_older_outcome_does_not_hide_why_a_model_was_not_sent() {
    for refused in [false, true] {
        let (mut h, m, ..) = one_rule_served().await;
        std::fs::write(h.path("waits"), "").expect("written");
        h.reloaded(&other_rule()).await;
        tunnels_down(&h);
        h.saved(&no_list()).await;
        if refused {
            std::fs::write(h.path("reject"), REJECTED).expect("written");
        }
        std::fs::remove_file(h.path("waits")).expect("removed");
        h.hup_read().await;
        let state = h.get("state").await.1;
        assert_eq!(state["lastError"]["code"], "shoes.core", "{refused}");
        // The outcome was read: the live file is the accepted one.
        assert_eq!(h.yaml().contains("198.51.100"), !refused);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B37, B46: a crash during a reload brings the accepted configuration back, and
// its answer is none for the model that was given up. The lists are followed
// again for the one that runs.
#[tokio::test]
async fn b46_a_given_up_reload_is_not_taken_after_the_restart() {
    let (mut h, m) = H::with_list().await;
    let served = h.written(|s| !s["ruleLists"][0].is_null()).await;
    while h.controller.try_recv().is_ok() {}
    let before = h.commands().len();
    std::fs::write(h.path("waits"), "").expect("written");
    h.reloaded(&no_list()).await;
    // Of the shoes that is killed: they get no notice of what is there later.
    let old = std::mem::take(&mut *h.streams.lock().expect("no panic"));
    while h.controller.try_recv().is_ok() {}
    h.signal(libc::SIGKILL);
    h.settled(1).await;
    h.lists(&[("ads", &ranges(&["192.0.2.0/24", "100.0.0.0/24"]), 0)]);
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["ranges"] == 2).await;
    assert_eq!(state["lastError"]["code"], "shoes.exited");
    assert_ne!(state["applied"], served["applied"]);
    assert!(!h.yaml().contains("198.51.100"), "{}", h.yaml());
    assert_eq!(h.route_changes(before), [format!("+100.0.0.0/{C}")]);
    assert_eq!(h.starts().len(), 2);
    drop(old);
    assert_eq!(m.stop().await, exit::OK);
}

// B46, B49: a reload shoes makes of itself is another generation, which gets a
// number although its line was for no reload of the module. It says nothing of
// the model refused before, read at once or on the next event.
#[tokio::test]
async fn b46_a_refusal_outlives_a_reload_of_shoes_itself() {
    let (mut h, m, served, _) = one_rule_served().await;
    std::fs::write(h.path("reject"), REJECTED).expect("written");
    let mut last = h.reloaded(&other_rule()).await;
    assert_eq!(last["applied"], served["applied"]);
    std::fs::remove_file(h.path("reject")).expect("removed");
    for unread in [false, true] {
        if unread {
            std::fs::write(h.path("run/unread"), "").expect("written");
        }
        std::fs::write(h.path("again"), "").expect("written");
        h.signal(libc::SIGHUP);
        h.settled(1).await;
        let state = h.written(|_| true).await;
        assert_eq!(state["lastError"]["code"], "shoes.refused");
        assert_ne!(state["applied"], last["applied"]);
        last = state;
    }
    assert_eq!(m.stop().await, exit::OK);
}

/// Держатель права с одним правилом, которое shoes уже ведёт: модуль, ответ
/// о состоянии и число команд роутеру к этому мигу.
async fn one_rule_served() -> (H, Running, Value, usize) {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    let (served, before) = h.served().await;
    (h, m, served, before)
}

/// Маршрут первого правила снят, маршрут [`other_rule`] добавлен.
fn assert_moved_to_other_rule(h: &H, before: usize) {
    let routes = [format!("-203.0.113.0/{C}"), format!("+198.51.100.0/{C}")];
    assert_eq!(h.route_changes(before), routes);
}

/// Модель прочитана и принята: ошибки нет, номер новый, маршруты — другого
/// правила.
async fn assert_taken(h: &mut H, served: &Value, before: usize) {
    let state = h.written(|_| true).await;
    assert_eq!(state["lastError"], Value::Null);
    assert_ne!(state["applied"], served["applied"]);
    assert_moved_to_other_rule(h, before);
}

/// shoes отвергает модель без списков; число команд роутеру до неё.
async fn refuse_no_list(h: &mut H) -> usize {
    std::fs::write(h.path("reject"), REJECTED).expect("written");
    while h.controller.try_recv().is_ok() {}
    let before = h.commands().len();
    let state = h.reloaded(&no_list()).await;
    assert_eq!(state["lastError"]["code"], "shoes.refused");
    before
}
