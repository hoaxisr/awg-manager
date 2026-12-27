//! Аварийное завершение на каждом шаге adopt/return и повторное — при восстановлении (B40).

use super::super::*;
use super::fixture::*;
use awgm_devkit::assert_reaped;
use std::fs;

// B40: гибель после каждого значимого шага adopt. До запуска managed fircd
// (Pending::Adopt) право освобождается без --release; после (AdoptStarted) —
// только после подтверждённого --release. Владелец при откате — user.
#[tokio::test]
async fn b40_adopt_crash_after_each_step_recovers_to_user() {
    let points = [
        "adopt:pending",
        "adopt:right",
        "adopt:flag",
        "adopt:stop",
        "adopt:launch-marker",
        "adopt:start",
        "adopt:owner",
    ];
    for (i, point) in points.into_iter().enumerate() {
        let mut fx = Fx::new(&format!("adopt-crash-{i}")).await;
        fx.crash_after(point, |m| m.adopt()).await;
        let managed = fx.start_pids().last().copied();
        fx.restart_manager().await;
        if let Some(pid) = managed {
            assert_reaped(pid);
        }
        fx.block(|m| m.converge_on_start()).await.unwrap_or_else(|e| panic!("{point}: {e}"));

        let released = fx.released();
        if point == "adopt:owner" {
            assert_eq!(fx.manager.owner(), Owner::Awgm, "{point}");
            assert_eq!(fx.pending(), None, "{point}");
            assert!(fx.flag(), "{point}");
            assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()), "{point}");
            assert!(fx.manager.snapshot().running(), "{point}");
            assert_eq!(fx.start_pids().len(), 2, "{point}");
            assert!(!released, "{point}: {:?}", fx.args());
            fx.assert_no_s99_start(point);
            continue;
        }
        fx.assert_user_recovered(point);
        fx.assert_adopt_crash_result(point);
        if let Some(pid) = fx.start_pids().last() {
            assert_reaped(*pid);
        }
    }
}

// B40: повторная гибель во время восстановления не теряет маркер и не мешает
// следующему запуску довести откат до конца.
#[tokio::test]
async fn b40_adopt_repeated_crash_during_recovery_completes() {
    let mut fx = Fx::new("adopt-recover-crash").await;
    fx.crash_after("adopt:flag", |m| m.adopt()).await;
    assert_eq!(fx.pending(), Some(Pending::Adopt));
    fx.restart_manager().await;
    fx.manager.set_crash_after(Some("recover-adopt:free"));
    let m = fx.manager.clone();
    let panic = tokio::task::spawn_blocking(move || m.converge_on_start())
        .await
        .expect_err("гибель восстановления");
    assert!(panic.is_panic());
    assert_eq!(fx.pending(), Some(Pending::Adopt));
    assert_eq!(*fx.holder.lock().unwrap(), None, "право уже освобождено до гибели");
    assert!(fx.flag(), "метка ещё не снята");
    fx.restart_manager().await;
    fx.block(|m| m.converge_on_start()).await.unwrap();
    fx.assert_user_recovered("recover-crash");
}

// B40: повторная гибель на каждом шаге восстановления adopt (Adopt и
// AdoptStarted) не теряет маркер; следующий запуск доводит откат до user.
#[tokio::test]
async fn b40_adopt_recovery_crash_at_every_step_completes() {
    let cases = [
        ("adopt:stop", "recover-adopt:free", false),
        ("adopt:stop", "recover-adopt:flag", false),
        ("adopt:stop", "recover-adopt:start", false),
        ("adopt:stop", "recover-adopt:clear", false),
        ("adopt:start", "recover-adopt:release", true),
        ("adopt:start", "recover-adopt:free", true),
        ("adopt:start", "recover-adopt:flag", true),
        ("adopt:start", "recover-adopt:start", true),
        ("adopt:start", "recover-adopt:clear", true),
    ];
    for (i, (initial, recovery, released)) in cases.into_iter().enumerate() {
        let mut fx = Fx::new(&format!("recover-step-crash-{i}")).await;
        fx.crash_after(initial, |m| m.adopt()).await;
        fx.restart_manager().await;
        fx.crash_converge(recovery).await;
        if recovery != "recover-adopt:clear" {
            assert!(fx.pending().is_some(), "{recovery}: маркер сохранён");
        }
        fx.restart_manager().await;
        fx.block(|m| m.converge_on_start()).await.unwrap_or_else(|e| panic!("{recovery}: {e}"));
        fx.assert_user_recovered(recovery);
        assert_eq!(fx.released(), released, "{recovery}: {:?}", fx.args());
    }
}

// B40: повторная гибель на каждом шаге восстановления return также доводится
// до user и не возвращает владельца AWGM.
#[tokio::test]
async fn b40_return_recovery_crash_at_every_step_completes() {
    let checkpoints = [
        "return:release",
        "return:flag",
        "return:free",
        "return:owner",
        "return:start",
        "return:clear",
    ];
    for (i, recovery) in checkpoints.into_iter().enumerate() {
        let mut fx = Fx::new(&format!("return-step-crash-{i}")).await;
        fx.adopt().await.unwrap();
        let old = fx.last_pid();
        fx.crash_after("return:pending", |m| m.return_to_user()).await;
        fx.restart_manager().await;
        assert_reaped(old);
        fx.crash_converge(recovery).await;
        fx.restart_manager().await;
        fx.block(|m| m.converge_on_start()).await.unwrap_or_else(|e| panic!("{recovery}: {e}"));
        fx.assert_user_recovered(recovery);
        assert!(fx.released(), "{recovery}");
    }
}

// B40: неудавшееся восстановление (отказ --release) сохраняет маркер; после
// устранения причины повторное восстановление завершается.
#[tokio::test]
async fn b40_adopt_recovery_failure_keeps_marker_and_retries() {
    let mut fx = Fx::new("adopt-recover-fail").await;
    fx.crash_after("adopt:start", |m| m.adopt()).await;
    let pid = fx.last_pid();
    fx.restart_manager().await;
    assert_reaped(pid);
    fx.release_mode(1);
    let error = fx.block(|m| m.converge_on_start()).await.unwrap_err();
    assert!(error.message.contains("release failed [url]"), "{error}");
    fx.assert_failed_recovery_and_retry(Owner::User, Pending::AdoptStarted).await;
}

// B40: гибель после каждого значимого шага return; восстановление всегда
// доводит возврат до user и не пытается вернуть владельца AWGM.
#[tokio::test]
async fn b40_return_crash_after_each_step_completes_return_to_user() {
    let points = [
        "return:pending",
        "return:stop",
        "return:release",
        "return:flag",
        "return:free",
        "return:owner",
        "return:start",
        "return:clear",
    ];
    for (i, point) in points.into_iter().enumerate() {
        let mut fx = Fx::new(&format!("return-crash-{i}")).await;
        fx.adopt().await.unwrap();
        let old = fx.last_pid();
        fx.crash_after(point, |m| m.return_to_user()).await;
        fx.restart_manager().await;
        assert_reaped(old);
        fx.block(|m| m.converge_on_start()).await.unwrap_or_else(|e| panic!("{point}: {e}"));
        fx.assert_user_recovered(point);
        assert!(fx.released(), "{point}: {:?}", fx.args());
        assert!(!fx.args().iter().any(|a| a.contains("--purge")), "{point}");
    }
}

// B40: неудачное восстановление return не теряет маркер и owner=awgm; повтор
// после устранения отказа завершает возврат.
#[tokio::test]
async fn b40_return_recovery_failure_keeps_marker_and_retries() {
    let mut fx = Fx::new("return-recover-fail").await;
    fx.adopt().await.unwrap();
    fx.crash_after("return:pending", |m| m.return_to_user()).await;
    fx.restart_manager().await;
    fx.release_mode(1);
    let error = fx.block(|m| m.converge_on_start()).await.unwrap_err();
    assert!(error.message.contains("release failed [url]"), "{error}");
    let raw: serde_json::Value = serde_json::from_slice(&fs::read(&fx.data_file).unwrap()).unwrap();
    assert_eq!(raw, serde_json::json!({"schema": 1, "owner": "awgm", "pending": "return"}));
    fx.assert_failed_recovery_and_retry(Owner::Awgm, Pending::Return).await;
}

// B40: если disabled стоял до adopt, crash recovery восстанавливает метку и не
// запускает standalone; исходное состояние хранится в durable-маркере.
#[tokio::test]
async fn b40_adopt_crash_restores_initial_disabled_without_restart() {
    let points = [
        ("adopt:pending", Some(Pending::Adopt)),
        ("adopt:right", Some(Pending::Adopt)),
        ("adopt:flag", Some(Pending::Adopt)),
        ("adopt:stop", Some(Pending::Adopt)),
        ("adopt:launch-marker", Some(Pending::AdoptStarted)),
        ("adopt:start", Some(Pending::AdoptStarted)),
        ("adopt:owner", None),
    ];
    for (i, (point, pending)) in points.into_iter().enumerate() {
        let mut fx = Fx::new(&format!("adopt-disabled-crash-{i}")).await;
        crate::system::set_disabled(&fx.root).unwrap();
        fx.crash_after(point, |m| m.adopt()).await;
        let managed = fx.start_pids().last().copied();
        if point == "adopt:owner" {
            assert_eq!(fx.manager.owner(), Owner::Awgm, "{point}");
            assert_eq!(fx.pending(), None, "{point}");
            assert_eq!(fx.pending_disabled(), None, "{point}");
            assert!(fx.flag(), "{point}");
            fx.restart_manager().await;
            assert_reaped(managed.expect("managed fircd запускался"));
            fx.block(|m| m.converge_on_start()).await.unwrap();
            assert_eq!(fx.manager.owner(), Owner::Awgm, "{point}");
            assert!(fx.flag(), "{point}");
            assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()), "{point}");
            assert!(fx.manager.snapshot().running(), "{point}");
            assert!(!fx.released(), "{point}: {:?}", fx.args());
            continue;
        }
        assert_eq!(fx.pending(), pending, "{point}");
        assert_eq!(fx.pending_disabled(), Some(true), "{point}");
        fx.restart_manager().await;
        if let Some(pid) = managed {
            assert_reaped(pid);
        }
        fx.converge_ok(point).await;
        fx.assert_user_disabled_restored(point);
        assert!(!fx.manager.snapshot().running(), "{point}");
        fx.assert_adopt_crash_result(point);
        fx.assert_no_s99_start(point);
    }
}

// B40: повторные падения внутри recovery с исходно установленной disabled
// сохраняют маркер до успешного повторного восстановления и не запускают службу.
#[tokio::test]
async fn b40_adopt_recovery_crash_with_initial_disabled_keeps_flag_and_marker() {
    for (i, point) in [
        "recover-adopt:release",
        "recover-adopt:free",
        "recover-adopt:flag",
        "recover-adopt:clear",
    ]
    .into_iter()
    .enumerate()
    {
        let mut fx = Fx::new(&format!("recover-disabled-crash-{i}")).await;
        crate::system::set_disabled(&fx.root).unwrap();
        fx.crash_after("adopt:start", |m| m.adopt()).await;
        let pid = fx.last_pid();
        assert_eq!(fx.pending(), Some(Pending::AdoptStarted));
        assert_eq!(fx.pending_disabled(), Some(true));
        fx.restart_manager().await;
        assert_reaped(pid);
        fx.crash_converge(point).await;
        if point != "recover-adopt:clear" {
            assert_eq!(fx.pending(), Some(Pending::AdoptStarted), "{point}");
        }
        fx.restart_manager().await;
        fx.converge_ok(point).await;
        fx.assert_user_disabled_restored(point);
        assert!(fx.released(), "{point}: {:?}", fx.args());
        fx.assert_no_s99_start(point);
    }
}
