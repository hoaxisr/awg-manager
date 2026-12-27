//! Порядок событий (Q1), хуки своего интерфейса, остановка.

use super::*;

// --- Порядок событий (Q1) ---

// Каждое событие застаёт намерение, записанное до него: шаг задерживается фейком,
// следующее событие встаёт в очередь посреди шага.
#[tokio::test(start_paused = true)]
async fn tunnels_q1_events_processed_in_arrival_order() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.f.rule("\"up\":true", Reply::Delay(Duration::from_secs(1), Box::new(Reply::Ok)));
    x.f.rule("\"up\":false", Reply::Delay(Duration::from_secs(1), Box::new(Reply::Ok)));
    x.go();
    x.ev(Event::Enable);
    until(|| x.ups().len() == 1).await;
    x.intent(false).await;
    x.ev(Event::Disable);
    until(|| x.ups().len() == 2).await;
    x.intent(true).await;
    x.ev(Event::Enable);
    until(|| x.ups().len() == 3).await;
    x.sync().await;
    assert_eq!(x.ups(), [true, false, true]);
    assert_eq!(x.reason(), None);
}

// Мутация: шаг `!enabled` без `stop` → во втором случае `up:false` нет, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_q1_stop_during_start_no_up_after() {
    // Задержан батч настроек — до `up`: `up:true` не уходит вовсе.
    let mut x = fx(Be::K, "disabled", None, |_| {}).await;
    x.f.rule("\"global\"", Reply::Delay(Duration::from_secs(2), Box::new(Reply::Ok)));
    x.go();
    x.ev(Event::Enable);
    until(|| x.posts().iter().any(Value::is_array)).await;
    x.intent(false).await;
    x.ev(Event::Disable);
    x.sync().await;
    assert!(!x.ups().contains(&true), "{:?}", x.posts());
    assert_eq!(x.reason(), None);
    assert!(!x.notice_up());

    // Задержан сам `up:true`: после него — `up:false`, и больше `up:true` нет.
    let mut x = fx(Be::K, "disabled", None, |_| {}).await;
    x.f.rule("\"up\":true", Reply::Delay(Duration::from_secs(2), Box::new(Reply::Ok)));
    x.go();
    x.ev(Event::Enable);
    until(|| x.ups() == [true]).await;
    x.intent(false).await;
    x.ev(Event::Disable);
    x.sync().await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(x.ups(), [true, false]);
    assert_eq!(x.reason(), None);
}

// --- Хуки своего интерфейса поводом не служат (ревью C1, B19) ---

// Мутация: шаг на любой хук при `!admin_up` → красный (список отстаёт от хука `conf`
// до строки `link running`: на этом окне мутация шлёт старт заново).
#[tokio::test(start_paused = true)]
async fn tunnels_c1_hooks_after_own_start_cause_nothing() {
    for be in [Be::K, Be::N] {
        for dirty in [false, true] {
            let mut x = fx(be, "disabled", None, |_| {}).await;
            x.converge().await;
            let before = x.sent();
            // Список NDMS ещё не показал подъём.
            x.conf("disabled");
            if dirty {
                x.w.ndms.ifaces().mark_dirty();
            }
            let hs = be.burst(11..=18, 110..=113);
            let t0 = Instant::now();
            for (at, h) in hs {
                tokio::time::sleep_until(t0 + at).await;
                if h.layer == "link" && h.level == "running" {
                    x.conf("running");
                }
                x.ev(Event::Hook(h));
            }
            x.sync().await;
            assert_eq!(x.sent(), before, "{be:?} dirty={dirty}: {:?}", x.posts());
        }
    }
}

// Мутация: шаг на любой хук при `!admin_up` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_c1_external_disable_burst_no_command() {
    for be in [Be::K, Be::N] {
        for dirty in [false, true] {
            let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
            x.go();
            let hs = be.burst(20..=23, 114..=117);
            let t0 = Instant::now();
            for (n, (at, h)) in hs.into_iter().enumerate() {
                tokio::time::sleep_until(t0 + at).await;
                x.ev(Event::Hook(h));
                if n == 0 {
                    x.conf("disabled");
                }
                if dirty {
                    x.w.ndms.ifaces().mark_dirty();
                }
            }
            x.sync().await;
            assert_eq!(x.sent(), (0, 0), "{be:?} dirty={dirty}: {:?}", x.posts());
        }
    }
}

// Мутация: шаг на любой хук при `!admin_up` → красный (строка 23 выключает запись).
#[tokio::test(start_paused = true)]
async fn tunnels_b19_own_hooks_cause_no_action() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.converge().await;
    let before = x.sent();
    let hs = hookcap(5..=34, Some(("Wireguard2", Be::N.ndms(), Be::N.kernel())));
    assert_eq!(hs.len(), 28);
    x.hooks(hs, true).await;
    assert_eq!(x.sent(), before, "{:?}", x.posts());
}

// --- Остановка ---

// Мутация: отказ остановки без причины → `External`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_f1020_failed_stop_keeps_intent() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.f.rule("\"up\":false", Reply::Status("busy"));
    x.go();
    x.intent(false).await;
    x.ev(Event::Disable);
    x.sync().await;
    assert!(!x.t().enabled());
    assert!(matches!(x.observed().await, State::Error(Reason::Rejected(_))), "{:?}", x.observed().await);
}

// Мутация: `Suspend` ставит `Ndms` вместо `NoModule` → хуки вне окна повторяют старт, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i2_suspend_holds_until_kmod_loaded() {
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    x.go();
    let (tx, rx) = oneshot::channel();
    x.ev(Event::Suspend(tx));
    assert_eq!(rx.await.unwrap(), Ok(()));
    assert_eq!(x.ups(), [false]);
    assert!(x.t().enabled());
    assert!(matches!(x.reason(), Some(Reason::NoModule(_))));
    // Хуки собственной остановки и чужого подъёма — и в окне, и после.
    let before = x.sent();
    x.hooks(Be::K.burst(20..=23, 114..=117), true).await;
    tokio::time::sleep(OWN_WINDOW + Duration::from_secs(1)).await;
    x.hooks(Be::K.burst(11..=18, 110..=113), false).await;
    x.ev(Event::World);
    x.sync().await;
    assert_eq!(x.sent(), before, "{:?}", x.posts());
    x.conf("disabled");
    x.ev(Event::KmodLoaded);
    x.sync().await;
    let lines = x.lines();
    assert!(has(&lines, "awg setconf") && has(&lines, "link add dev opkgtun3"), "{lines:?}");
    assert_eq!(x.reason(), None);
}

// Финальное ревью (minor): `Suspend` без ответа NDMS на `down` — модуль не
// перезагружается, задача получает `KmodLoaded` и поднимается обратно. Мутация: `Ndms`
// без `KmodLoaded` в таблице → `up` нет, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_suspend_ndms_failure_restarted_by_kmod_loaded() {
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    x.f.rule("\"up\":false", Reply::Transport);
    x.go();
    let (tx, rx) = oneshot::channel();
    x.ev(Event::Suspend(tx));
    assert!(matches!(rx.await.unwrap(), Err(Reason::Ndms(_))));
    x.f.clear_rules();
    x.conf("disabled");
    x.ev(Event::KmodLoaded);
    x.sync().await;
    assert_eq!(x.ups().last(), Some(&true), "{:?}", x.posts());
    assert_eq!(x.reason(), None);
}

// GAP (Go Delete_ListError_KeepsDevice, Stop_ListError_*): список не прочитан — «Стоп» и
// удаление ни одной команды не шлют; устройство, `link` и намерение-удаление на месте.
// Мутация: проверка записи по карте вместо свежего списка / снос при ошибке списка →
// команды, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_list_error_stop_and_delete_keep_device() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
        x.go();
        x.sync().await;
        x.f.rule("", Reply::FailList);
        x.intent(false).await;
        x.ev(Event::Disable);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{be:?}: {:?}", x.reason());
        let (tx, rx) = oneshot::channel();
        x.ev(Event::Delete(tx));
        assert!(matches!(rx.await.unwrap(), Err(Reason::Ndms(_))), "{be:?}");
        x.sync().await;
        assert_eq!(x.sent(), (0, 0), "{be:?}: {:?} {:?}", x.posts(), x.lines());
        assert!(x.t().link().is_some(), "{be:?}");
        assert!(!x.closed(), "{be:?}");
        if be == Be::K {
            assert_eq!(netdev::kind(&x.w.sysfs, be.kernel()), DevKind::Amneziawg);
        }
    }
}
