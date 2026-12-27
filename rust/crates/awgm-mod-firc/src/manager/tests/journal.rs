//! Уровни журнала и публикация `firc.status`.

use awgm_devkit::assert_reaped;
use super::super::*;
use super::fixture::*;
use crate::Action;

// B40/B25: принудительное снятие зависшего fircd пишется как W, а не E.
#[tokio::test]
async fn b40_forced_kill_is_warn_and_successful_disable_has_no_error_log() {
    let fx = Fx::build_custom("forced-kill-warn", Some(Owner::Awgm), |t| {
        t.stop_operation = Duration::from_millis(100);
        t.kill_grace = Duration::from_millis(50);
    })
    .await;
    fx.custom_fircd(
        "printf '1' >&3\nexec 3>&-\ntrap '' TERM\nwhile :; do sleep 0.02; done",
    );
    fx.enable().await.unwrap();
    let pid = fx.last_pid();
    let (result, lines) = fx.block_capture(|m| m.disable()).await;
    result.expect("disable убивает зависший fircd");
    assert_reaped(pid);
    assert_eq!(
        lines.iter().filter(|l| l.starts_with("W ") && l.contains("SIGKILL")).count(),
        1,
        "{lines:?}"
    );
    assert!(!lines.iter().any(|l| l.starts_with("E ")), "{lines:?}");

    let fx = Fx::build_custom("forced-kill-return-warn", Some(Owner::Awgm), |t| {
        t.stop_operation = Duration::from_millis(100);
        t.kill_grace = Duration::from_millis(50);
    })
    .await;
    crate::system::set_disabled(&fx.root).unwrap();
    fx.custom_fircd(
        "printf '1' >&3\nexec 3>&-\ntrap '' TERM\nwhile :; do sleep 0.02; done",
    );
    fx.enable().await.unwrap();
    let pid = fx.last_pid();
    let (result, lines) = fx.block_capture(|m| m.return_to_user()).await;
    result.expect("return убивает зависший fircd");
    assert_reaped(pid);
    fx.assert_user_marker_cleared("forced-kill-return");
    assert_eq!(
        lines.iter().filter(|l| l.starts_with("W ") && l.contains("SIGKILL")).count(),
        1,
        "{lines:?}"
    );
    assert_eq!(lines.iter().filter(|l| l.starts_with("W ")).count(), 1, "{lines:?}");
    assert!(!lines.iter().any(|l| l.starts_with("E ")), "{lines:?}");
}

// B7/B33/B40: штатный отказ firc.not_enabled на запрос пользователя — W, не E.
#[tokio::test]
async fn b40_not_enabled_refusal_is_not_error_log() {
    let fx = Fx::owner_awgm("not-enabled-log").await;
    fx.set_holder(Some("shoes"));
    let (result, lines) = fx.block_capture(|m| m.restart()).await;
    assert_eq!(result.unwrap_err().code, "firc.not_enabled");
    assert!(!lines.iter().any(|l| l.starts_with("E ")), "{lines:?}");
    assert!(
        lines.iter().any(|l| l.starts_with("W ") && l.contains("FIRC не выбран")),
        "{lines:?}"
    );
    assert_eq!(*fx.holder.lock().unwrap(), Some("shoes".to_owned()));
    assert_eq!(fx.manager.snapshot().last_error, None);
    assert!(fx.publish_reasons().is_empty());
}

// B40/B33: OwnedOpGuard можно отпустить в асинхронной задаче: публикация не
// паникует через block_on, все отложенные события доставляются по порядку уже
// с busy=false и сохранённым op.error.
#[tokio::test]
async fn b40_owned_guard_drop_in_async_task_publishes_deferred_events() {
    let fx = Fx::new("async-drop-publish").await;
    let lock = fx.manager.op_lock();
    let (tx, mut rx) =
        tokio::sync::mpsc::unbounded_channel::<(String, bool, Option<String>)>();
    let seen_lock = std::sync::Arc::clone(&lock);
    fx.fake.on("POST", "/events", move |r| {
        if r.body["resource"] == RESOURCE_STATUS {
            let status = seen_lock.status();
            let _ = tx.send((
                r.body["reason"].as_str().unwrap_or_default().to_owned(),
                status.busy,
                status.error,
            ));
        }
    });
    let mut guard = lock.begin_owned(crate::Action::Adopt).expect("замок свободен");
    fx.manager.publish_status("owner");
    fx.manager.publish_status("adopt");
    guard.fail("отказ операции".to_owned());
    tokio::spawn(async move { drop(guard); }).await.unwrap();
    let final_status = crate::OpStatus {
        busy: false,
        action: None,
        error: Some("отказ операции".to_owned()),
    };
    assert_eq!(lock.status(), final_status);
    let first = awgm_devkit::within("первое событие", rx.recv())
        .await
        .expect("событие");
    let second = awgm_devkit::within("второе событие", rx.recv())
        .await
        .expect("событие");
    assert_eq!(
        first,
        ("owner".to_owned(), false, Some("отказ операции".to_owned()))
    );
    assert_eq!(
        second,
        ("adopt".to_owned(), false, Some("отказ операции".to_owned()))
    );
    assert_eq!(lock.status(), final_status);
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
