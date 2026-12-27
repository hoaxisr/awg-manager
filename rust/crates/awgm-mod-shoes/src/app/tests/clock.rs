//! Установка часов после неудачного старта shoes (B69).

use super::*;

/// A module whose shoes cannot get its list, as with a clock that makes every
/// certificate one of the future. The stored model names the list.
async fn failing_on_a_list() -> H {
    let h = H::holder().await;
    h.store(&one_list());
    let line = "shoes: rule bootstrap ads: TLS handshake failed; no direct fallback\n";
    std::fs::write(h.path("fail"), line).expect("written");
    h
}

// B69: shoes that failed while the clock was not set is tried once more when it
// is: on the event, or on another reason to converge that comes before it.
// Mutations: the event ignored, or B46 kept in the convergence: red.
#[tokio::test]
async fn b69_a_set_clock_starts_shoes_that_failed_without_it() {
    let changed = CoreEvent::TunnelChanged {
        id: "t-aaaaaa".parse().expect("an id"),
    };
    for event in [CoreEvent::ClockSet {}, changed] {
        let mut h = failing_on_a_list().await;
        h.clock_unset();
        let m = h.started().await;
        h.state_where(|s| s["running"] == false).await;
        assert_eq!(h.starts().len(), 2);
        std::fs::remove_file(h.path("fail")).expect("removed");
        h.clock_at(right_time);
        h.fake.emit(event);
        h.started_in_all(3).await;
        assert_eq!(h.serving().await["lastError"], Value::Null);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B69: the new try is one, with the one restart of B12, however often the router
// sets its clock. Mutation: what the clock was at the try not looked at: red.
#[tokio::test]
async fn b69_a_set_clock_gives_one_try() {
    let mut h = failing_on_a_list().await;
    h.clock_unset();
    let m = h.started().await;
    h.state_where(|s| s["running"] == false).await;
    h.clock_at(right_time);
    h.fake.emit(CoreEvent::ClockSet {});
    h.started_in_all(4).await;
    let state = h.state_where(|s| s["running"] == false).await;
    assert_eq!(state["lastError"]["code"], "shoes.rule_list");
    for _ in 0..2 {
        h.clock_set().await;
    }
    assert_eq!(h.starts().len(), 4);
    assert_eq!(m.stop().await, exit::OK);
}

// B69: an update that leaves the clock as it was, right or not, gives no try.
// Mutation: every update gives one: red.
#[tokio::test]
async fn b69_a_failure_is_left_alone_with_the_same_clock() {
    for set in [true, false] {
        let mut h = failing_on_a_list().await;
        if !set {
            h.clock_unset();
        }
        let m = h.started().await;
        h.state_where(|s| s["running"] == false).await;
        h.clock_set().await;
        assert_eq!(h.starts().len(), 2, "{set}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B69: set is a clock that no longer goes with the time that passed, by more than
// an hour and in either direction; neither the hours that pass nor the seconds of
// an ordinary update are that, whatever the date. Mutations: the passed time not
// taken off, the bound left out, one direction only: red.
#[tokio::test]
async fn b69_a_set_clock_is_one_that_jumped() {
    let hours = |n: u64| Duration::from_secs(n * 3600);
    let (wall, start) = right_time();
    for (then, now, starts) in [
        ((wall, start), (wall + hours(3), start + hours(3)), 2),
        ((wall, start), (wall + hours(1), start), 2),
        ((wall, start), (wall + hours(2), start), 3),
        ((wall, start), (wall - hours(2), start), 3),
        ((UNIX_EPOCH, start), (UNIX_EPOCH + hours(3), start + hours(3)), 2),
    ] {
        let mut h = failing_on_a_list().await;
        h.clock_at(move || then);
        let m = h.started().await;
        h.state_where(|s| s["running"] == false).await;
        std::fs::remove_file(h.path("fail")).expect("removed");
        h.clock_at(move || now);
        h.clock_set().await;
        assert_eq!(h.get("state").await.1["running"], starts == 3, "{starts}");
        h.started_in_all(starts).await;
        assert_eq!(h.starts().len(), starts);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B69: a clock that is set while shoes is on its way to the second failure, with
// the event before it, still gives the try; one that was set for the restart of
// B12 already gives none. Mutations: no look at the clock after the exit, or none
// at the restart: red.
#[tokio::test]
async fn b69_a_clock_set_during_a_start_is_not_missed() {
    for (set_after, all) in [(2, 4), (1, 2)] {
        let mut h = failing_on_a_list().await;
        let starts = h.path("starts");
        // The module looks at the clock before a start.
        h.clock_at(move || {
            let starts = std::fs::read_to_string(&starts).unwrap_or_default();
            let set = starts.lines().count() >= set_after;
            let time = Duration::from_secs(if set { 1_800_000_000 } else { 50 });
            (UNIX_EPOCH + time, Instant::now())
        });
        let m = h.started().await;
        h.started_in_all(all).await;
        h.state_where(|s| s["running"] == false).await;
        h.clock_set().await;
        assert_eq!(h.starts().len(), all);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B69: a try that does not come to a start is a try too. Mutation: only an exit
// notes what the clock was: red.
#[tokio::test]
async fn b69_a_try_without_a_start_is_the_one_try() {
    let mut h = failing_on_a_list().await;
    h.clock_unset();
    let m = h.started().await;
    h.state_where(|s| s["running"] == false).await;
    std::fs::remove_file(h.path("fail")).expect("removed");
    let config = h.path("run/shoes.yaml");
    std::fs::remove_file(&config).expect("removed");
    std::fs::create_dir(&config).expect("created");
    h.clock_at(right_time);
    h.clock_set().await;
    h.state_where(|s| s["lastError"]["code"] == "shoes.config")
        .await;

    std::fs::remove_dir(&config).expect("removed");
    h.clock_set().await;
    assert_eq!(h.get("state").await.1["running"], false);
    assert_eq!(h.starts().len(), 2);
    assert_eq!(m.stop().await, exit::OK);
}

// B69: with a shoes that serves, a set clock is no reason to do anything: neither
// to converge nor to send a refused model again. The convergence of a lost
// interface shows that the event is dealt with, and is the only one. Mutations:
// every such event a convergence, or a shoes that runs not looked at: red.
#[tokio::test]
async fn b69_a_set_clock_is_nothing_to_a_shoes_that_runs() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    h.clock_unset();
    let m = h.started().await;
    h.served().await;
    std::fs::write(h.path("reject"), REJECTED).expect("written");
    h.reloaded(&other_rule()).await;
    h.clock_at(right_time);

    let before = h.count("GET /tunnels");
    let (tx, mut made) = mpsc::unbounded_channel();
    let f = h.fake.clone();
    // A convergence makes the interface first and reads the tunnels then.
    h.fake.on("POST", "/ndms/interfaces", move |_| {
        let all = f.requests();
        let _ = tx.send(all.iter().filter(|r| r.path == "/tunnels").count());
    });
    h.fake.emit(CoreEvent::ClockSet {});
    h.fake.emit(CoreEvent::IfaceChanged {
        id: "OpkgTun0".into(),
        hook: HookName::IfDestroyed,
    });
    let count = within("the interface", made.recv()).await;
    assert_eq!(count, Some(before));
    assert_eq!(m.stop().await, exit::OK);
}
