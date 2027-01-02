//! Маршруты по спискам и предел их числа (B59, B60, B62).

use super::*;

// B59, B60: the ranges of a list are routed, a change of the list writes only
// the difference, and a list the model drops loses its routes.
#[tokio::test]
async fn b59_b60_routes_follow_the_lists() {
    let mut h = H::holder().await;
    h.store(&one_list());
    h.lists(&[("ads", &ranges(&["192.0.2.0/24", "10.1.0.0/16"]), 7)]);
    let m = h.started().await;
    h.listed().await;
    let state = h.written(|s| !s["ruleLists"][0].is_null()).await;
    assert_eq!(
        state["ruleLists"],
        json!([{"tag": "ads", "ranges": 2, "unrouted": 1, "omitted": 7, "routes": 1,
                "overLimit": false}])
    );
    assert_eq!(state["ruleListsError"], Value::Null);
    assert_eq!(state["lastError"], Value::Null);
    // The rule's own range does not wait for the list.
    assert_eq!(
        h.route_changes(0),
        [format!("+203.0.113.0/{C}"), format!("+192.0.2.0/{C}")]
    );
    assert_eq!(
        h.data()["owned"]["routes"],
        json!(["192.0.2.0/24", "203.0.113.0/24"])
    );

    let before = h.commands().len();
    h.lists(&[("ads", &ranges(&["198.51.100.0/24", "192.0.2.0/24"]), 0)]);
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["omitted"] == 0).await;
    assert_eq!(state["ruleLists"][0]["unrouted"], 0);
    assert_eq!(h.route_changes(before), [format!("+198.51.100.0/{C}")]);

    let before = h.commands().len();
    h.lists(&[("ads", &ranges(&["198.51.100.0/24"]), 0)]);
    h.listed().await;
    h.written(|s| s["ruleLists"][0]["ranges"] == 1).await;
    assert_eq!(h.route_changes(before), [format!("-192.0.2.0/{C}")]);

    let before = h.commands().len();
    assert_eq!(h.put_model(&one_rule()).await.0, 204);
    // Fake DNS is on in this one, which takes a restart.
    h.settled(1).await;
    h.written(|s| s["ruleLists"] == json!([])).await;
    let changes = h.route_changes(before);
    assert!(
        changes.contains(&format!("-198.51.100.0/{C}")),
        "{changes:?}"
    );
    assert!(
        !changes.iter().any(|c| c.contains("203.0.113")),
        "{changes:?}"
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B59: a notice of the revision that was read does not read the lists again.
// Mutation: a read at every notice: red.
#[tokio::test]
async fn b59_the_same_revision_is_read_once() {
    let (h, m) = H::with_list().await;
    h.tell_revision();
    // A read too many is answered with the old lists or, late, with these twice.
    let mut reads = 0;
    for range in ["192.0.2.0/24", "198.51.100.0/24"] {
        h.lists(&[("ads", &ranges(&[range]), 0)]);
        reads += h.listed_now().await;
    }
    assert_eq!(reads, 0);
    assert_eq!(m.stop().await, exit::OK);
}

// B59: a module that starts again waits for the lists, and does not take their
// routes away first.
#[tokio::test]
async fn b59_a_restart_keeps_the_routes_of_the_lists() {
    let (mut h, m) = H::with_list().await;
    h.written(|s| !s["ruleLists"][0].is_null()).await;
    assert_eq!(m.stop().await, exit::OK);
    let before = h.commands().len();
    let m = h.started().await;
    h.listed().await;
    h.written(|s| !s["ruleLists"][0].is_null()).await;
    let changes = h.route_changes(before);
    assert!(!changes.iter().any(|c| c.starts_with('-')), "{changes:?}");
    assert_eq!(
        h.data()["owned"]["routes"],
        json!(["192.0.2.0/24", "203.0.113.0/24"])
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B59: ranges that cannot be read do not stop shoes and are said in the state;
// the next reason to converge follows the lists again. So does the end of the
// stream, which leaves the routes as they are.
#[tokio::test]
async fn b59_lists_that_cannot_be_followed_are_said_and_followed_again() {
    let mut h = H::holder().await;
    h.store(&one_list());
    let m = h.started().await;
    let state = h.written(|s| s["ready"] == true).await;
    assert_eq!(state["running"], true);
    assert_eq!(state["lastError"], Value::Null);
    let error = &state["ruleListsError"];
    assert_eq!((&error["code"], &error["list"]), (&json!("notOpened"), &Value::Null));
    assert!(error["message"].as_str().expect("text").contains("not followed"));
    assert_eq!(h.route_changes(0), [format!("+203.0.113.0/{C}")]);

    h.lists(&[("ads", &ranges(&["192.0.2.0/24"]), 0)]);
    h.events(1).await;
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["ranges"] == 1).await;
    assert_eq!(state["ruleListsError"], Value::Null);

    let before = h.commands().len();
    h.lose_the_lists().await;
    let state = h.written(|s| !s["ruleListsError"].is_null()).await;
    assert_eq!(state["ruleListsError"]["code"], "lost");
    assert_eq!(state["running"], true);
    assert_eq!(h.route_changes(before), Vec::<String>::new());
    h.lists(&[("ads", &ranges(&["198.51.100.0/24"]), 3)]);
    h.events(1).await;
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["omitted"] == 3).await;
    assert_eq!(state["ruleListsError"], Value::Null);
    assert_eq!(
        h.route_changes(before),
        [format!("-192.0.2.0/{C}"), format!("+198.51.100.0/{C}")]
    );
    assert_eq!(h.starts().len(), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B59: with a shoes that goes on, one failed read and one lost stream are made up
// for at once, without any event. Mutation: the loss waits for a reason to
// converge: red.
#[tokio::test]
async fn b59_the_lists_are_followed_on_after_one_loss() {
    let mut h = H::holder().await;
    h.store(&one_list());
    h.lists(&[("ads", &ranges(&["192.0.2.0/24"]), 0)]);
    std::fs::write(h.path("unlisted"), "1").expect("written");
    let m = h.started().await;
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["ranges"] == 1).await;
    assert_eq!(state["ruleListsError"], Value::Null);

    // A change of the lists allows the next.
    let mut all = ranges(&["192.0.2.0/24"]);
    for range in ["100.0.0.0", "102.0.0.0"] {
        h.cut().await;
        // The module opens it on its own time.
        within("a new stream", async {
            while h.streams.lock().expect("no panic").is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await;
        all.push(format!("{range}/24"));
        h.lists(&[("ads", &all, 0)]);
        h.listed().await;
        let state = h.written(|s| s["ruleLists"][0]["ranges"] == all.len()).await;
        assert_eq!(state["ruleListsError"], Value::Null);
        assert!(h.route_changes(0).contains(&format!("+{range}/{C}")));
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B59: lists that cannot be read are not asked for on and on: once more, and then
// on the next reason to converge. Mutation: no end to the tries: red.
#[tokio::test]
async fn b59_lists_that_stay_unread_are_asked_for_twice() {
    let mut h = H::holder().await;
    h.store(&one_list());
    h.lists(&[("ads", &ranges(&["192.0.2.0/24"]), 0)]);
    std::fs::write(h.path("unlisted"), "12345").expect("written");
    let m = h.started().await;
    // The reads are in the module's own time, which no line of shoes tells.
    while h.get("state").await.1["ruleListsError"]["code"] != "lost" {
        h.changed().await;
    }
    let left = std::fs::read(h.path("unlisted")).expect("a file");
    assert_eq!(left.len(), 3);
    std::fs::write(h.path("unlisted"), "").expect("written");
    h.events(1).await;
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["ranges"] == 1).await;
    assert_eq!(state["ruleListsError"], Value::Null);
    assert_eq!(m.stop().await, exit::OK);
}

// B59: a restart of shoes by the module ends the stream of the shoes before, whose
// end is then no loss: nothing is asked of a shoes that is still on its way.
// Mutation: the stream left to its end: red.
#[tokio::test]
async fn b59_a_restart_by_the_module_lets_go_of_the_lists() {
    let (mut h, m) = H::with_list().await;
    std::fs::write(h.path("slow"), "").expect("written");
    let mut other = one_list();
    other["fakeIp"]["enabled"] = json!(true);
    h.saved(&other).await;
    // The shoes before is gone and the new one does not answer.
    std::fs::remove_file(h.path("sets")).expect("removed");
    h.cut().await;
    h.events(1).await;
    let state = h.get("state").await.1;
    assert_eq!((&state["starting"], &state["ready"]), (&json!(true), &json!(false)));
    assert_eq!(state["ruleListsError"], Value::Null);

    h.lists(&[("ads", &ranges(&["198.51.100.0/24"]), 3)]);
    std::fs::remove_file(h.path("slow")).expect("removed");
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["omitted"] == 3).await;
    assert_eq!(state["ruleListsError"], Value::Null);
    assert_eq!(h.streams.lock().expect("no panic").len(), 1);
    assert_eq!(h.starts().len(), 2);
    assert_eq!(m.stop().await, exit::OK);
}

// B59, B102: what a stream that was let go of still says is nobody's: it neither
// changes the ranges nor opens another stream. Told to the manager itself, which
// takes its messages in order. Mutation: no look at the number: red.
#[tokio::test]
async fn b59_an_old_stream_is_not_listened_to() {
    let mut h = H::holder().await;
    h.store(&one_list());
    h.lists(&[("ads", &ranges(&["192.0.2.0/24"]), 0)]);
    let env = Env::read(|k| h.env.get(k).cloned()).expect("an environment");
    let store = data::open(env.data_file.clone());
    let shared = Arc::new(Mutex::new(Shared::default()));
    let setup = Setup {
        core: awgm_proto::core::Core::from_env(&env, NAME.parse().expect("a name")),
        store: store.expect("the data"),
        shared: Arc::clone(&shared),
        engine: Arc::new(Engine::new(h.path("mod/bin/shoes"))),
        run_dir: h.path("run"),
        net: h.path("net"),
        data_dir: h.path("data"),
        secret: secret().expect("a secret"),
        selecting: Arc::default(),
        firc: Firc {
            program: h.path("fircd"),
            config: h.path("firc.conf"),
            lock: h.lock(),
        },
        netfilter: netfilter(&h.d),
        now: Box::new(right_time),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    manager::spawn(setup, tx.clone(), rx).expect("a thread");
    tx.send(Msg::Converge).expect("sent");
    let told = || {
        let shared = manager::lock(&shared);
        (shared.snapshot.rule_lists.clone(), shared.snapshot.rule_lists_error.clone())
    };
    while told().0.is_empty() {
        h.changed().await;
    }
    let before = told();
    assert_eq!((before.0[0].ranges, &before.1), (1, &None));

    // The streams are numbered from 1.
    let nets = ["198.51.100.0/24", "100.64.0.0/24"].map(|n| Net::parse(n).expect("a range"));
    let list = ListRanges {
        ranges: nets.to_vec(),
        omitted: 0,
    };
    let lists = Lists::from([("ads".to_owned(), list)]);
    for told in [Ok(lists), Err(ControllerError::Ended)] {
        tx.send(Msg::Lists { watch: 0, told }).expect("sent");
    }
    let silent = r#"{"dns": [{"name": "awgm-dns", "error": "timed_out"}]}"#;
    let silent = Ok(serde_json::from_str(silent).expect("a notice"));
    tx.send(Msg::Health { watch: 0, told: silent }).expect("sent");
    let (done, through) = oneshot::channel();
    tx.send(Msg::Initial(done)).expect("sent");
    within("the end of the messages", through).await.expect("an answer");
    assert_eq!(told(), before);
    assert_eq!(manager::lock(&shared).snapshot.silent_dns, []);
    let opened = h.controller.try_iter();
    assert_eq!(opened.filter(|(r, _)| r == "GET /shoes/rule-sets/changes").count(), 1);

    let (done, stopped) = oneshot::channel();
    tx.send(Msg::Shutdown(done)).expect("sent");
    within("the stop", stopped).await.expect("an answer");
}

/// `count` single addresses, no two of which merge.
fn grown(count: usize) -> Vec<String> {
    (0..count)
        .map(|i| format!("100.{}.{}.{}/32", i / 32768, i / 128 % 256, i % 128 * 2))
        .collect()
}

// B62: the state has the limit as a number, before any list is left out too,
// and says of a list only that it is over it.
#[tokio::test]
async fn b62_the_limit_is_a_number_in_the_state() {
    let mut h = H::new().await;
    h.store(&one_list());
    h.lists(&[("ads", &grown(2001), 0)]);
    let m = h.started().await;
    assert_eq!(h.get("state").await.1["listRouteLimit"], 2000);
    give_the_right(&h);
    assert_eq!(h.post("enable", json!({})).await.0, 204);
    h.listed().await;
    let state = h.written(|s| !s["ruleLists"][0].is_null()).await;
    assert_eq!(
        state["ruleLists"],
        json!([{"tag": "ads", "ranges": 2001, "unrouted": 0, "omitted": 0, "routes": 2001,
                "overLimit": true}])
    );
    assert_eq!(state["listRouteLimit"], 2000);
    assert_eq!(m.stop().await, exit::OK);
}

// B62: a list that outgrows the limit on a refresh loses all its routes, and
// the state says so; written addresses keep theirs.
#[tokio::test]
async fn b62_a_list_that_outgrows_the_limit_loses_its_routes() {
    let mut h = H::holder().await;
    h.store(&one_list());
    h.lists(&[("ads", &grown(2), 0)]);
    let m = h.started().await;
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["ranges"] == 2).await;
    assert_eq!(state["ruleLists"][0]["routes"], 2);
    assert_eq!(state["listsOverLimit"], json!([]));

    let before = h.commands().len();
    let more = crate::data::LIST_ROUTE_LIMIT + 1;
    h.lists(&[("ads", &grown(more), 0)]);
    h.listed().await;
    let state = h.written(|s| s["ruleLists"][0]["ranges"] == more).await;
    assert_eq!(state["ruleLists"][0]["overLimit"], true);
    assert_eq!(state["ruleLists"][0]["routes"], more);
    // What a page needs for its warning, without going through the lists.
    assert_eq!(
        state["listsOverLimit"],
        json!([{"tag": "ads", "routes": more}])
    );
    assert_eq!(
        h.route_changes(before),
        ["-100.0.0.0/255.255.255.255", "-100.0.0.2/255.255.255.255"]
    );
    assert_eq!(h.data()["owned"]["routes"], json!(["203.0.113.0/24"]));
    assert_eq!(state["running"], true);
    assert_eq!(m.stop().await, exit::OK);
}
