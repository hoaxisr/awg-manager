//! Маркер незавершённой операции: снятие после попытки и отказы его записи.

use super::super::*;
use super::fixture::*;

// B40: попытка запуска службы после owner=user сделана — маркер снимается при
// любом её исходе; ошибка сохраняется, но последующий старт модуля не
// запускает FIRC самовольно. То же для отката adopt.
#[tokio::test]
async fn b40_start_failure_clears_marker_and_later_start_does_not_retry_service() {
    let mut fx = Fx::new("marker-return-fail").await;
    fx.adopt().await.unwrap();
    fx.assert_return_start_failure().await;
    fx.assert_user_marker_cleared("marker-return-fail");
    fx.assert_restart_count(1, "marker-return-fail");
    fx.assert_no_s99_service("marker-return-fail");
    let last_error = fx.manager.snapshot().last_error.clone().expect("ошибка сохранена");
    assert!(last_error.contains("start failed [url]"), "{last_error}");
    fx.assert_service_not_retried("marker-return-fail", &last_error).await;

    let mut fx = Fx::new("marker-adopt-fail").await;
    fx.manager.fail_next_write("owner_clear");
    fx.s99_mode("start-fail");
    let error = fx.adopt().await.unwrap_err();
    assert!(error.message.contains("start failed [url]"), "{}", error.message);
    fx.assert_user_marker_cleared("marker-adopt-fail");
    fx.assert_restart_count(1, "marker-adopt-fail");
    fx.assert_no_s99_service("marker-adopt-fail");
    let last_error = fx.manager.snapshot().last_error.clone().expect("ошибка сохранена");
    assert!(last_error.contains("start failed [url]"), "{last_error}");
    fx.assert_service_not_retried("marker-adopt-fail", &last_error).await;
}

// B40: ошибка запуска службы при восстановлении pending также снимает маркер
// при любом исходе (adopt и return), чтобы последующий старт не повторял запуск.
#[tokio::test]
async fn b40_recovery_start_failure_clears_marker_and_keeps_error() {
    let cases = [
        ("recover-adopt-start-fail", Owner::User, Pending::Adopt),
        ("recover-adopt-started-start-fail", Owner::User, Pending::AdoptStarted),
        ("recover-return-start-fail", Owner::Awgm, Pending::Return),
    ];
    for (name, owner, pending) in cases {
        let mut fx = Fx::new(name).await;
        fx.prepare_pending(owner, pending, false).await;
        crate::system::set_disabled(&fx.root).unwrap();
        fx.s99_mode("start-fail");
        let error = fx.block(|m| m.converge_on_start()).await.unwrap_err();
        assert!(error.message.contains("start failed [url]"), "{name}: {error}");
        fx.assert_user_marker_cleared(name);
        fx.assert_restart_count(1, name);
        fx.assert_no_s99_service(name);
        let last_error = fx.manager.snapshot().last_error.clone().expect(name);
        assert!(last_error.contains("start failed [url]"), "{name}: {last_error}");
        fx.assert_service_not_retried(name, &last_error).await;
    }
}

// B13/B40: ошибка персистентной записи при снятии маркера не скрывается и не
// объявляет транзакцию завершённой: маркер остаётся, ошибка в lastError и ответе.
#[tokio::test]
async fn b40_clear_marker_write_failure_is_reported_and_marker_kept() {
    let fx = Fx::new("clear-return-fail").await;
    fx.prepare_pending(Owner::User, Pending::Return, false).await;
    fx.manager.fail_next_write("pending");
    let error = fx.return_to_user().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (500, "internal"), "{error:?}");
    assert!(error.message.contains("снять маркер"), "{}", error.message);
    assert_eq!(fx.manager.owner(), Owner::User);
    assert_eq!(fx.pending(), Some(Pending::Return));
    assert_eq!(fx.pending_disabled(), None);
    assert!(fx.s99_service().iter().any(|l| l == "started"));
    assert_eq!(
        fx.manager.snapshot().last_error.as_deref(),
        Some(error.message.as_str())
    );
    assert!(fx.wait_for_publish("return").await);
    fx.block(|m| m.converge_on_start()).await.unwrap();
    assert_eq!(fx.pending(), None);
    assert_eq!(fx.manager.owner(), Owner::User);
}

// B40: ошибка снятия маркера при откате adopt также сохраняет маркер и видна.
#[tokio::test]
async fn b40_clear_marker_write_failure_on_adopt_rollback_keeps_marker() {
    let mut fx = Fx::new("clear-adopt-fail").await;
    fx.crash_after("adopt:start", |m| m.adopt()).await;
    fx.restart_manager().await;
    fx.manager.fail_next_write("pending");
    let error = fx.block(|m| m.converge_on_start()).await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (500, "internal"), "{error:?}");
    assert!(error.message.contains("снять маркер"), "{}", error.message);
    assert_eq!(fx.manager.owner(), Owner::User);
    assert_eq!(fx.pending(), Some(Pending::AdoptStarted));
    assert_eq!(fx.pending_disabled(), Some(false));
    assert!(!fx.flag());
    assert_eq!(*fx.holder.lock().unwrap(), None);
    assert!(fx.s99_service().iter().any(|l| l == "started"));
    fx.block(|m| m.converge_on_start()).await.unwrap();
    assert_eq!(fx.pending(), None);
}
