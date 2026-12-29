//! Уровни журнала и публикация `firc.status`.

use awgm_devkit::assert_reaped;
use super::super::*;
use super::fixture::*;
use crate::Action;
use std::time::Duration;

// B40/B25: принудительное снятие зависшего fircd пишется как W, а не E.
#[tokio::test]
async fn b40_forced_kill_is_warn_and_successful_disable_has_no_error_log() {
    let fx = Fx::build_custom("forced-kill-warn", Some(Owner::Awgm), |t| {
        t.stop_operation = Duration::from_millis(100);
    })
    .await;
    fx.custom_fircd(
        "trap '' TERM\nprintf '1' >&3\nexec 3>&-\nwhile :; do sleep 0.02; done",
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
    })
    .await;
    crate::system::set_disabled(&fx.root).unwrap();
    fx.custom_fircd(
        "trap '' TERM\nprintf '1' >&3\nexec 3>&-\nwhile :; do sleep 0.02; done",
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
}

// B40/B33: OwnedOpGuard можно отпустить в асинхронной задаче: публикация не паникует через block_on,
// события о начале и конце доходят до ядра по порядку, конец — уже с busy=false и op.error.
#[tokio::test]
async fn b40_owned_guard_drop_in_async_task_publishes_both_ends() {
    let fx = Fx::new("async-drop-publish").await;
    let lock = fx.manager.op_lock();
    let mut events = fx.fake_status_events();
    let mut guard = lock.begin_owned(Action::Adopt).expect("замок свободен");
    let started = awgm_devkit::within("начало", events.recv()).await.unwrap();
    assert_eq!(started, ("op_started".to_owned(), crate::OpStatus { busy: true, action: Some(Action::Adopt), error: None }));
    fx.manager.publish_status("exit");
    guard.fail("отказ операции".to_owned());
    tokio::spawn(async move { drop(guard) }).await.unwrap();
    let ended = awgm_devkit::within("конец", events.recv()).await.unwrap();
    assert_eq!(ended, ("adopt".to_owned(), crate::OpStatus { error: Some("отказ операции".to_owned()), ..Default::default() }));
}
