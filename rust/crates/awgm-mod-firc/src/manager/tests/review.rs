//! Регрессии ревью: отмена, бюджеты, диагностика возврата и проверки мутаций.

use super::super::*;
use super::fixture::*;
use crate::Action;
use std::fs;

// B40: откат adopt не запускает standalone при живом неперехваченном managed fircd.
// Мутация: убрать проверку has_process() в start_standalone_for_rollback → S99 start.
#[tokio::test]
async fn b40_adopt_rollback_never_starts_standalone_with_unmanaged_process() {
    let fx = Fx::new("rollback-process").await;
    fx.adopt().await.unwrap();
    let pid = fx.last_pid();
    let err = fx
        .block(|m| m.restart_standalone_for_rollback(Duration::from_secs(1)))
        .await
        .expect_err("при живом managed fircd standalone не запускается");
    assert_eq!((err.status, err.code.as_str()), (502, "firc.launch_failed"), "{err:?}");
    assert!(
        !fx.s99()
            .iter()
            .any(|l| l.ends_with(" start") || l.ends_with(" restart")),
        "{:?}",
        fx.s99()
    );
    assert!(fx.s99_service().is_empty());
    assert!(std::path::Path::new(&format!("/proc/{pid}")).exists());
}

// B7/B25: enable при неперехваченном fircd и вновь взятом праве подтверждает
// --release до освобождения права; при отказе --release право остаётся FIRC.
// Мутация: освободить право без --release → красный.
#[tokio::test]
async fn b25_enable_unreaped_process_releases_only_after_confirmed_release() {
    let fx = Fx::new("enable-unreaped-ok").await;
    fx.adopt().await.unwrap();
    fx.block(|m| m.lock_state().snapshot.phase = Phase::Stopped).await;
    fx.set_holder(None);
    let before = fx.args().len();
    let err = fx.enable().await.unwrap_err();
    assert_eq!((err.status, err.code.as_str()), (409, "firc.launch_failed"), "{err:?}");
    let args = fx.args();
    assert_eq!(args.len(), before + 1, "{args:?}");
    assert!(args.last().unwrap().ends_with("--release"), "{args:?}");
    assert_eq!(*fx.holder.lock().unwrap(), None, "право возвращено после --release");

    let fx = Fx::new("enable-unreaped-fail").await;
    fx.adopt().await.unwrap();
    fx.block(|m| m.lock_state().snapshot.phase = Phase::Stopped).await;
    fx.set_holder(None);
    fx.release_mode(1);
    let err = fx.enable().await.unwrap_err();
    assert!(err.message.contains("высвобождение трафика перед отказом"), "{err:?}");
    assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()), "право не отдано без --release");
    assert!(
        !fx.fake.requests().iter().any(|r| r.method == "DELETE" && r.path == "/exclusive"),
        "DELETE /exclusive не должен вызываться"
    );
}

// B33/B40: shutdown не завершается, пока идёт активная операция.
// Мутация: убрать ожидание активных операций → тест не получает сигнал ожидания.
#[tokio::test]
async fn b40_shutdown_waits_for_active_operation() {
    let fx = Fx::new("shutdown-active").await;
    let manager = fx.manager.clone();
    let active = manager.enter().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    manager.set_shutdown_waiting_hook(tx);
    let m = manager.clone();
    let shutdown = tokio::task::spawn_blocking(move || m.shutdown());
    tokio::time::timeout(Duration::from_secs(2), rx)
        .await
        .expect("shutdown дошёл до ожидания активной операции")
        .expect("сигнал ожидания");
    assert!(!shutdown.is_finished(), "shutdown не должен обгонять активную операцию");
    drop(active);
    shutdown.await.unwrap();
}

// B40: бюджеты передаются в каждый путь, а не только хранятся в константах.
fn tune_budgets(t: &mut Timings) {
    t.ready_operation = Duration::from_millis(611);
    t.start_budget = Duration::from_millis(511);
    t.start_cleanup_reserve = Duration::from_millis(111);
    t.stop_start_grace = Duration::from_millis(71);
    t.stop_operation = Duration::from_millis(411);
    t.stop_shutdown = Duration::from_millis(311);
    t.shutdown_release_reserve = Duration::from_millis(101);
    t.shutdown_stop_grace = Duration::from_millis(61);
    t.release = Duration::from_millis(211);
    t.stop_standalone = Duration::from_millis(711);
    t.start_standalone = Duration::from_millis(811);
    t.kill_grace = Duration::from_millis(111);
}

#[tokio::test]
async fn b40_budget_paths_pass_selected_values() {
    let fx = Fx::build_custom("budgets", None, tune_budgets).await;
    let check = |kind: &'static str, value: Duration| {
        assert!(
            fx.manager.observed_budgets().contains(&(kind, value)),
            "{kind} {value:?}: {:?}",
            fx.manager.observed_budgets()
        );
    };
    fx.adopt().await.unwrap();
    check("stop_standalone", fx.timings.stop_standalone);
    check("ready", fx.timings.ready_operation);

    fx.manager.clear_observed_budgets();
    fx.disable().await.unwrap();
    check("stop", fx.timings.stop_operation);
    check("release", fx.timings.release);

    fx.manager.clear_observed_budgets();
    fx.enable().await.unwrap();
    check("ready", fx.timings.ready_operation);

    fx.manager.clear_observed_budgets();
    fx.return_to_user().await.unwrap();
    check("stop", fx.timings.stop_operation);
    check("stop_standalone", fx.timings.stop_standalone);
    check("release", fx.timings.release);
    check("start_standalone", fx.timings.start_standalone);

    fx.adopt().await.unwrap();
    fx.manager.clear_observed_budgets();
    fx.restart().await.unwrap();
    check("stop", fx.timings.stop_operation);
    check("ready", fx.timings.ready_operation);

    fx.manager.clear_observed_budgets();
    fx.block(|m| m.shutdown()).await;
    check("stop", fx.timings.shutdown_stop_grace);
    assert!(!fx.manager.observed_budgets().iter().any(|(_, d)| *d == fx.timings.stop_operation));
    let release_budgets: Vec<Duration> = fx
        .manager
        .observed_budgets()
        .into_iter()
        .filter_map(|(kind, d)| (kind == "release").then_some(d))
        .collect();
    assert_eq!(release_budgets.len(), 1, "{release_budgets:?}");
    assert!(
        release_budgets[0] > Duration::ZERO && release_budgets[0] <= fx.timings.stop_shutdown,
        "{release_budgets:?}"
    );

    let startup = Fx::build_custom("budgets-startup", Some(Owner::Awgm), tune_budgets).await;
    startup.set_holder(Some("firc"));
    startup.manager.clear_observed_budgets();
    startup.block(|m| m.converge_on_start()).await.unwrap();
    let ready = startup
        .manager
        .observed_budgets()
        .into_iter()
        .find(|(kind, _)| *kind == "ready")
        .expect("бюджет готовности на старте");
    let ready_cap = startup.timings.start_budget - startup.timings.start_cleanup_reserve;
    assert!(ready.1 > Duration::ZERO && ready.1 <= ready_cap, "{ready:?} > {ready_cap:?}");
    assert!(!startup
        .manager
        .observed_budgets()
        .contains(&("ready", startup.timings.ready_operation)));
}

// B40: отмена S99firc stop запускает восстановление standalone даже при уже
// взведённой отмене (`LeaveRunning` не подавляется кодовой отменой).
#[tokio::test]
async fn b40_cancelled_standalone_stop_restores_standalone_despite_cancel() {
    let fx = Fx::new("cancel-stop").await;
    let armed = fx.d.fifo("armed");
    let (start_path, start_file) = fx.d.pipe("started");
    fx.script(
        "opt/etc/init.d/S99firc",
        &format!(
            "case \"$1\" in\n\
               stop) printf x > '{}'; exec /bin/sleep 30 ;;\n\
               restart) printf 'ok\\n' > '{}' ;;\n\
             esac",
            armed.display(),
            start_path.display()
        ),
    );
    let m = fx.manager.clone();
    let adopt = tokio::spawn(async move { tokio::task::spawn_blocking(move || m.adopt()).await.unwrap() });
    let armed_path = armed.clone();
    let reader = tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut byte = [0u8; 1];
        fs::File::open(&armed_path).unwrap().read_exact(&mut byte).unwrap();
    });
    reader.await.unwrap();
    fx.shutdown().await;
    let error = adopt.await.unwrap().unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (503, "unavailable"), "{error:?}");
    fx.assert_user_unowned("cancel-stop");
    assert_eq!(awgm_devkit::pipe_line(start_file).await, "ok");
}

// B40: просроченный S99firc stop тоже восстанавливает standalone-службу.
#[tokio::test]
async fn b40_timed_out_standalone_stop_restores_standalone() {
    let fx = Fx::build_custom("timeout-stop", None, |t| {
        t.stop_standalone = Duration::from_millis(100);
    })
    .await;
    let (start_path, start_file) = fx.d.pipe("started");
    fx.script(
        "opt/etc/init.d/S99firc",
        &format!(
            "case \"$1\" in\n\
               stop) exec /bin/sleep 30 ;;\n\
               restart) printf 'ok\\n' > '{}' ;;\n\
             esac",
            start_path.display()
        ),
    );
    fx.assert_adopt_stop_timeout().await;
    fx.assert_user_unowned("timeout-stop");
    assert_eq!(awgm_devkit::pipe_line(start_file).await, "ok");
}

// B40: инвалидация firc.status, вызванная операцией, уходит после drop(guard),
// когда OpLock уже не busy.
#[tokio::test]
async fn b40_status_invalidation_published_after_guard_drop() {
    let fx = Fx::new("deferred-status").await;
    let lock = fx.manager.op_lock();
    let guard = lock.begin_owned(Action::Adopt).expect("замок свободен");
    fx.block(|m| m.publish_status("owner")).await;
    assert_eq!(fx.manager.owner(), Owner::User);
    assert!(fx.publish_reasons().is_empty(), "событие не публикуется во время операции");
    assert!(lock.status().busy);
    tokio::task::spawn_blocking(move || drop(guard)).await.unwrap();
    assert!(!lock.status().busy);
    assert!(fx.wait_for_publish("owner").await);
}

// B36/B40: возврат завершён, но S99firc заблокирован другим движком — внятная
// диагностика; владелец уже user, право другого движка не трогается.
#[tokio::test]
async fn b36_return_blocked_by_other_engine_reports_clear_message() {
    let fx = Fx::new("return-engine").await;
    fx.adopt().await.unwrap();
    fx.s99_mode("start-fail");
    fx.set_holder(Some("shoes"));
    let error = fx.return_to_user().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (502, "firc.standalone_failed"), "{error:?}");
    assert!(
        error
            .message
            .contains("FIRC возвращён пользователю, но не запустится, пока включён другой движок shoes"),
        "{}",
        error.message
    );
    assert_eq!(fx.manager.owner(), Owner::User);
    assert!(!fx.flag());
    assert_eq!(fx.pending(), None, "попытка restart сделана — маркер снят");
    assert_eq!(*fx.holder.lock().unwrap(), Some("shoes".to_owned()));
    assert!(fx.wait_for_publish("return").await);
}
