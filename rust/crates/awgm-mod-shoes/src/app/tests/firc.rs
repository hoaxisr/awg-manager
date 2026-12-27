//! Освобождение FIRC перед взятием права (B49, B55).

use super::*;

// B55: with the right free the router is released of FIRC before the right is
// taken.
#[tokio::test]
async fn b55_firc_is_released_before_the_right_is_taken() {
    let mut h = H::new().await;
    fircd(&h, "exit 0");
    let m = h.started().await;
    give_the_right(&h);
    let (tx, mut at_post) = mpsc::unbounded_channel();
    let runs = h.path("fircd.runs");
    h.fake.on("POST", "/exclusive", move |_| {
        let _ = tx.send(std::fs::read_to_string(&runs).unwrap_or_default());
    });
    assert_eq!(h.post("enable", json!({})).await, (204, Value::Null));
    let config = h.path("firc.conf");
    assert_eq!(
        at_post.try_recv().expect("the right is taken"),
        format!("--config {} --release\n", config.display())
    );
    h.serving().await;
    assert_eq!(m.stop().await, exit::OK);
}

// B55: a right that somebody holds, shoes included, is left alone.
#[tokio::test]
async fn b55_a_held_right_runs_no_release() {
    for holder in ["shoes", "firc"] {
        let h = H::new().await;
        fircd(&h, "exit 1");
        let held = json!({"group": "routing", "holder": holder});
        h.fake.rule("GET", "/exclusive", 200, held);
        let m = h.started().await;
        assert_eq!(h.post("enable", json!({})).await.0, 204, "{holder}");
        assert_eq!(h.count("POST /exclusive"), 1);
        assert_eq!(fircd_runs(&h), Vec::<String>::new());
        assert_eq!(m.stop().await, exit::OK);
    }
}

async fn refused_by_fircd(body: Option<&str>, status: u16, code: &str, message: &str) {
    let h = H::new().await;
    let status_1 = code == "shoes.firc_not_released";
    match body {
        Some(body) => fircd(&h, body),
        // There, and not executable.
        None => std::fs::write(h.path("fircd"), "").expect("written"),
    }
    let m = h.started().await;
    let (got, answer) = h.post("enable", json!({})).await;
    assert_eq!((got, &answer["code"]), (status, &json!(code)), "{answer}");
    assert!(
        answer["message"].as_str().expect("text").contains(message),
        "{answer}"
    );
    assert_eq!(h.count("POST /exclusive"), 0);
    // It stays in the state, an event after it included. That FIRC was not
    // released is over when FIRC stops, which is no event: only the answer has it.
    let error = json!({"code": code, "message": answer["message"], "ruleList": null});
    let kept = if status_1 { Value::Null } else { error };
    assert_eq!(h.get("state").await.1["lastError"], kept);
    h.events(1).await;
    assert_eq!(h.get("state").await.1["lastError"], kept);
    assert!(h.starts().is_empty());
    assert_eq!(m.stop().await, exit::OK);
}

#[tokio::test]
async fn b55_status_1_does_not_enable() {
    refused_by_fircd(
        Some("exit 1"),
        409,
        "shoes.firc_not_released",
        "fircd still runs",
    )
    .await;
}

#[tokio::test]
async fn b55_status_2_asks_to_update_firc() {
    refused_by_fircd(
        Some("exit 2"),
        409,
        "shoes.firc_outdated",
        "FIRC has no --release command: update FIRC",
    )
    .await;
}

#[tokio::test]
async fn b55_another_status_does_not_enable() {
    refused_by_fircd(Some("exit 3"), 502, "shoes.firc_release_failed", "3").await;
}

#[tokio::test]
async fn b55_a_signal_does_not_enable() {
    refused_by_fircd(
        Some("kill -9 $$"),
        502,
        "shoes.firc_release_failed",
        "signal 9",
    )
    .await;
}

#[tokio::test]
async fn b55_a_failed_spawn_does_not_enable() {
    refused_by_fircd(None, 502, "shoes.firc_release_failed", "could not be run").await;
}

/// Runs until the file `go` is there, or its own file is not: a test that fails
/// leaves no process behind. Its process id is in `fircd.pid`.
const SLOW_FIRCD: &str = r#"echo $$ > "$0.pid"
while [ -f "$0" ] && [ ! -f "$(dirname "$0")/go" ]; do sleep 0.02; done"#;

/// The process id of a [`SLOW_FIRCD`] that has started.
async fn slow_fircd_pid(h: &H) -> String {
    loop {
        match std::fs::read_to_string(h.path("fircd.pid")) {
            Ok(pid) if pid.ends_with('\n') => return pid.trim().to_owned(),
            _ => tokio::task::yield_now().await,
        }
    }
}

// B55: the command holds neither the API nor a second enable, which waits for
// the same run; a disable answers the enables, and the command goes on.
#[tokio::test]
async fn b55_the_api_answers_while_fircd_runs() {
    let h = H::new().await;
    fircd(&h, SLOW_FIRCD);
    let m = h.started().await;
    give_the_right(&h);
    // Each command publishes the state once the manager has taken it.
    let mut taken = h.hits("POST", "/events");
    let (first, second, ()) = tokio::join!(
        h.post("enable", json!({})),
        h.post("enable", json!({})),
        async {
            taken.recv().await.expect("the first enable");
            taken.recv().await.expect("the second enable");
            slow_fircd_pid(&h).await;
            assert_eq!(h.get("state").await.0, 200);
            assert_eq!(h.post("disable", json!({})).await.0, 204);
        }
    );
    for (status, body) in [first, second] {
        assert_eq!(
            (status, &body["code"]),
            (409, &json!("shoes.enable_cancelled"))
        );
    }
    assert_eq!(fircd_runs(&h).len(), 1);
    let pid = slow_fircd_pid(&h).await;
    assert!(alive(&pid));
    std::fs::write(h.path("go"), "").expect("written");
    while alive(&pid) {
        tokio::task::yield_now().await;
    }
    assert_eq!(h.post("disable", json!({})).await.0, 204);
    assert_eq!(h.count("POST /exclusive"), 0);
    assert_eq!(m.stop().await, exit::OK);
}

/// [`SLOW_FIRCD`] with the lock of FIRC, as `fircd` takes it for `--release`.
/// It ends as if a `fircd` ran.
fn locking_fircd(h: &H) {
    let lock = format!("exec 9>'{}'; flock -n 9 || exit 3", h.lock().display());
    fircd(h, &format!("{lock}\n{SLOW_FIRCD}\nexit 1"));
}

// B49, B55: `fircd --release` holds the lock of FIRC, and that is no FIRC that
// runs: neither while an enable waits for it nor after a disable. Its end is
// published, and a lock is said again from then on.
#[tokio::test]
async fn b49_the_own_release_is_not_a_running_firc() {
    let h = H::new().await;
    locking_fircd(&h);
    let m = h.started().await;
    let lock = std::fs::File::create(h.lock()).expect("made");
    let right = async || h.get("state").await.1["right"].clone();
    let free = json!({"held": false, "holder": null, "lock": null, "error": null});
    let mut firc = free.clone();
    firc["lock"] = json!("FIRC");
    let go = h.path("go");
    let mut told = h.hits("POST", "/events");
    let ((status, body), ()) = tokio::join!(h.post("enable", json!({})), async {
        told.recv().await.expect("the enable is taken");
        slow_fircd_pid(&h).await;
        assert!(lock.try_lock().is_err());
        assert_eq!(right().await, free);
        std::fs::write(&go, "").expect("written");
    });
    assert_eq!((status, &body["code"]), (409, &json!("shoes.firc_not_released")));
    lock.lock().expect("a free lock");
    assert_eq!(right().await, firc);
    lock.unlock().expect("unlocked");

    std::fs::remove_file(&go).expect("removed");
    std::fs::remove_file(h.path("fircd.pid")).expect("removed");
    let ((status, _), pid) = tokio::join!(h.post("enable", json!({})), async {
        let pid = slow_fircd_pid(&h).await;
        assert_eq!(h.post("disable", json!({})).await.0, 204);
        pid
    });
    assert_eq!(status, 409);
    assert!(lock.try_lock().is_err());
    assert_eq!(right().await, free);
    while told.try_recv().is_ok() {}
    std::fs::write(&go, "").expect("written");
    while alive(&pid) {
        tokio::task::yield_now().await;
    }
    lock.lock().expect("a free lock");
    while right().await != firc {
        tokio::task::yield_now().await;
    }
    h.events(0).await;
    assert_eq!(told.try_recv().expect("published").body["resource"], "shoes.state");
    assert_eq!(m.stop().await, exit::OK);
}

// B55: SIGTERM does not wait for the command.
#[tokio::test]
async fn b55_stop_does_not_wait_for_fircd() {
    let h = H::new().await;
    fircd(&h, SLOW_FIRCD);
    let m = h.started().await;
    let (enable, (pid, code)) = tokio::join!(h.post("enable", json!({})), async {
        let pid = slow_fircd_pid(&h).await;
        (pid, m.stop().await)
    });
    assert_eq!(code, exit::OK);
    assert_eq!(enable.0, 503, "{}", enable.1);
    assert_eq!(h.count("POST /exclusive"), 0);
    assert!(alive(&pid));
    std::fs::write(h.path("go"), "").expect("written");
    while alive(&pid) {
        tokio::task::yield_now().await;
    }
}
