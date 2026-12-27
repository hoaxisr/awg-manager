//! Откат неудачных adopt и return при чужом праве и неперехваченном процессе.

use awgm_devkit::assert_reaped;
use super::super::*;
use super::fixture::*;

// B36/B40: откат неудачного return снимает маркер return даже если managed
// fircd не удалось восстановить; следующий enable не отдаёт FIRC пользователю.
#[tokio::test]
async fn b36_return_rollback_failed_process_still_clears_marker_and_enable_works() {
    let fx = Fx::new("return-restore-process-fail").await;
    let count = fx.d.join("start-count");
    let start = format!(
        "n=0; [ -f '{}' ] && n=$(cat '{}'); n=$((n+1)); echo \"$n\" > '{}'\n\
         [ \"$n\" -eq 2 ] && exit 7\n\
         trap 'exit 0' TERM\n\
         printf '1' >&3\n\
         exec 3>&-\n\
         while :; do sleep 0.05; done",
        count.display(),
        count.display(),
        count.display()
    );
    fx.custom_fircd(&start);
    fx.adopt().await.unwrap();
    let old = fx.last_pid();
    fx.release_mode(1);
    let (result, logs) = fx.block_capture(|m| m.return_to_user()).await;
    let error = result.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (409, "firc.not_released"), "{error:?}");
    assert!(error.message.contains("восстановить fircd"), "{}", error.message);
    assert_eq!(
        logs.iter().filter(|l| l.starts_with("E ") && l.contains("return")).count(),
        1,
        "реальная ошибка пишется один раз: {logs:?}"
    );
    assert_eq!(fx.manager.owner(), Owner::Awgm);
    assert_eq!(fx.pending(), None, "метка и право восстановлены — маркер снят");
    assert_eq!(fx.pending_disabled(), None);
    assert!(fx.flag());
    assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()));
    assert_reaped(old);
    assert!(!fx.manager.snapshot().running());
    assert_eq!(fx.start_pids().len(), 2, "вторая попытка запуска была и провалилась");
    assert_reaped(fx.start_pids()[1]);

    fx.enable().await.expect("enable после отката return не должен возвращать FIRC пользователю");
    assert_eq!(fx.manager.owner(), Owner::Awgm);
    assert_eq!(fx.pending(), None);
    assert!(fx.flag());
    assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()));
    assert!(fx.manager.snapshot().running());
    assert_eq!(fx.start_pids().len(), 3);
}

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
