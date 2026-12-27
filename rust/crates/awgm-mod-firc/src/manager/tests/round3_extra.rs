//! Восстановление незавершённой смены владельца на старте: сроки службы и метка.

use super::super::*;
use super::fixture::*;
use awgm_devkit::assert_reaped;
use std::fs;
use std::time::Duration;

// B40/B36: единый стартовый дедлайн ограничивает и восстановление
// standalone-службы; попытка сделана — маркер снят при таймауте. Мутация:
// не передавать deadline в recover_standalone_attempt → тест ждёт до 5 с и падает.
#[tokio::test]
async fn b40_startup_deadline_caps_pending_service_restart() {
    let fx = Fx::build_custom("start-restart-deadline", None, |t| {
        t.start_budget = Duration::from_millis(200);
        t.start_cleanup_reserve = Duration::from_millis(60);
        t.start_standalone = Duration::from_secs(5);
        t.stop_standalone = Duration::from_millis(800);
    })
    .await;
    fx.prepare_pending(Owner::User, Pending::Return, false).await;
    let pid_file = fx.d.join("s99.pid");
    fx.script(
        "opt/etc/init.d/S99firc",
        &format!(
            "printf '%s' $$ > '{}'\ncase \"$1\" in restart) exec /bin/sleep 30 ;; esac\nexit 0",
            pid_file.display()
        ),
    );
    fx.manager.clear_observed_budgets();
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        fx.block(|m| m.converge_on_start()),
    )
    .await
    .expect("восстановление службы обязано уложиться в стартовый дедлайн");
    let error = result.expect_err("restart не успел");
    assert!(
        error.message.contains("S99firc restart не завершился до срока"),
        "{error:?}"
    );
    assert!(error.message.contains("продолжает запуск"), "{error:?}");
    let pid: u32 = fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    signal(pid, libc::SIGKILL);
    awgm_devkit::within("reap S99firc", async {
        while std::path::Path::new(&format!("/proc/{pid}")).exists() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    assert_reaped(pid);
    assert_eq!(fx.pending(), None, "попытка restart сделана — маркер снят");
    assert_eq!(fx.pending_disabled(), None);
    assert_eq!(fx.manager.owner(), Owner::User);
    assert!(!fx.flag());
    let budgets = fx.manager.observed_budgets();
    let start = budgets
        .iter()
        .filter_map(|(kind, d)| (*kind == "start_standalone").then_some(*d))
        .next()
        .expect("бюджет start_standalone");
    assert!(
        start > Duration::ZERO && start <= fx.timings.start_budget,
        "{start:?} при стартовом дедлайне {:?}",
        fx.timings.start_budget
    );
    assert!(start < fx.timings.start_standalone, "{start:?}");
}

// B40: смену владельца на старте видно в журнале, обычный старт о ней молчит. Мутация: убрать строку;
// писать её и без маркера → красный.
#[tokio::test]
async fn b40_recovery_on_start_is_logged() {
    for (pending, want) in [
        (Some(Pending::Adopt), Some("прерванная передача FIRC отменена")),
        (Some(Pending::Return), Some("прерванный возврат FIRC пользователю доведён до конца")),
        (None, None),
    ] {
        let fx = Fx::build_custom("start-recovery-log", None, |_| {}).await;
        if let Some(pending) = pending.clone() {
            fx.prepare_pending(Owner::User, pending, false).await;
        }
        let (result, lines) = fx.block_capture(|m| m.converge_on_start()).await;
        result.unwrap();
        let said: Vec<_> = lines.iter().filter(|l| l.contains("прерванн")).collect();
        assert_eq!(said.len(), usize::from(want.is_some()), "{pending:?}: {lines:?}");
        assert!(want.is_none_or(|w| said[0].starts_with("I ") && said[0].contains(w)), "{lines:?}");
    }
}

// B40: S99firc stop дольше срока старта (настоящий ждёт зависший fircd 60 с):
// старт отказывает, сохраняет маркер и право и отсылает в панель, а действие из
// панели доводит смену владельца до конца.
#[tokio::test]
async fn b40_slow_standalone_stop_fails_start_and_completes_from_panel() {
    for (name, owner, pending) in [
        ("slow-stop-return", Owner::Awgm, Pending::Return),
        ("slow-stop-adopt", Owner::User, Pending::AdoptStarted),
    ] {
        let fx = Fx::build_custom(name, None, |t| {
            t.start_budget = Duration::from_millis(300);
            t.ready_operation = Duration::from_secs(10);
            t.release = Duration::from_secs(10);
            t.stop_standalone = Duration::from_secs(10);
            t.start_standalone = Duration::from_secs(10);
        })
        .await;
        fx.prepare_pending(owner, pending, false).await;
        fx.set_holder(Some("firc"));
        fx.script(
            "opt/etc/init.d/S99firc",
            "case \"$1\" in stop) exec /bin/sleep 1 ;; esac\nexit 0",
        );
        let error = fx.block(|m| m.converge_on_start()).await.unwrap_err();
        assert!(error.message.contains("повторите действие с FIRC из панели"), "{name}: {error:?}");
        assert_eq!(fx.pending(), Some(pending), "{name}");
        assert_eq!(fx.holder.lock().unwrap().as_deref(), Some("firc"), "{name}");
        assert!(!fx.released(), "{name}: {:?}", fx.args());

        if owner == Owner::Awgm {
            fx.return_to_user().await.unwrap_or_else(|e| panic!("{name}: {e}"));
            fx.assert_user_marker_cleared(name);
        } else {
            fx.adopt().await.unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(fx.manager.owner(), Owner::Awgm, "{name}");
            assert_eq!(fx.pending(), None, "{name}");
        }
        assert!(fx.released(), "{name}: {:?}", fx.args());
    }
}

// B40: метка disabled стояла до передачи, а после обрыва её нет — её снял человек:
// восстановление метку не возвращает и оставляет службу запущенной.
#[tokio::test]
async fn b40_disabled_removed_by_user_after_crash_is_not_restored() {
    for point in ["adopt:pending", "adopt:stop", "adopt:start"] {
        let mut fx = Fx::new("flag-removed-by-user").await;
        crate::system::set_disabled(&fx.root).unwrap();
        fx.crash_after(point, |m| m.adopt()).await;
        assert_eq!(fx.pending_disabled(), Some(true), "{point}");
        fx.restart_manager().await;
        crate::system::remove_disabled(&fx.root).unwrap();
        fx.converge_ok(point).await;
        fx.assert_user_recovered(point);
    }
}
