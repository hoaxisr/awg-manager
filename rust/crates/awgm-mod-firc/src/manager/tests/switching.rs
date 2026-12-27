//! Тесты менеджера FIRC.

use super::super::*;
use super::fixture::*;
use serde_json::json;
use std::fs;
use std::time::Duration;

// B7/B9/B10/B32: enable требует владельца AWGM и готовый пакет, берёт право
// через /exclusive, ставит метку и запускает fircd; повтор не запускает второй.
#[tokio::test]
async fn b7_b9_b10_enable_requires_owner_package_and_takes_right_once() {
    let fx = Fx::new("enable-ok").await;
    assert_eq!(fx.enable().await.unwrap_err().code, "firc.owner_user");
    assert!(fx.args().is_empty() && fx.s99().is_empty());
    assert!(!fx.fake.requests().iter().any(|r| r.path == "/exclusive"));

    fx.set_owner(Owner::Awgm).await;
    fx.control("0.9.2-1");
    assert_eq!(fx.enable().await.unwrap_err().code, "firc.not_ready");
    assert!(fx.args().is_empty());
    assert!(!fx.fake.requests().iter().any(|r| r.method == "POST" && r.path == "/exclusive"));

    fx.control("0.10.0-1");
    fx.enable().await.expect("enable");
    assert!(fx.flag());
    assert_eq!(fx.holder.lock().unwrap().as_deref(), Some("firc"));
    assert_eq!(fx.start_pids().len(), 1);
    assert!(fx.manager.snapshot().running());
    assert!(fx.wait_for_publish("enable").await);

    fx.enable().await.expect("повторный enable идемпотентен");
    assert_eq!(fx.start_pids().len(), 1, "второй экземпляр fircd не запускается");
    assert_eq!(
        fx.fake.requests().iter().filter(|r| r.method == "POST" && r.path == "/exclusive").count(),
        1
    );
}

// B7: право группы у другого модуля — отказ 409 с деталями ядра, fircd не
// запускается и метка не меняется.
#[tokio::test]
async fn b7_enable_refuses_foreign_right_without_changes() {
    let fx = Fx::owner_awgm("enable-foreign").await;
    fx.set_holder(Some("shoes"));
    let error = fx.enable().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (409, "conflict"));
    assert_eq!(error.details, Some(json!({"holder": "shoes"})));
    assert!(fx.args().is_empty());
    assert!(!fx.flag());
    assert_eq!(fx.holder.lock().unwrap().as_deref(), Some("shoes"));
}

// B7/B25: сбой запуска после получения права подтверждает --release и
// возвращает право; второй fircd не остаётся.
#[tokio::test]
async fn b25_enable_launch_failure_releases_traffic_then_right() {
    let fx = Fx::owner_awgm("enable-launch-fail").await;
    fx.custom_fircd("exit 7");
    let error = fx.enable().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (502, "firc.launch_failed"));
    assert_eq!(fx.holder.lock().unwrap().as_deref(), None);
    assert_eq!(fx.args().len(), 2);
    fx.assert_release_arg(1);
    awgm_devkit::assert_reaped(fx.last_pid());
    assert_eq!(fx.manager.owner(), Owner::Awgm);
}

// B25: если подтвердить освобождение не вышло, право остаётся за FIRC
// (другой движок не включается), причина в ответе.
#[tokio::test]
async fn b25_enable_failure_keeps_right_when_release_fails() {
    let fx = Fx::owner_awgm("enable-release-fail").await;
    fx.custom_fircd("exit 7");
    fx.release_mode(1);
    let error = fx.enable().await.unwrap_err();
    assert_eq!(error.code, "firc.launch_failed");
    assert!(error.message.contains("высвобождение трафика"), "{}", error.message);
    assert_eq!(fx.holder.lock().unwrap().as_deref(), Some("firc"));
    assert!(!fx.manager.snapshot().running());
}

// B7/B25: отказ поставить метку после получения права подтверждает
// освобождение трафика (`--release`) и возвращает право; fircd не стартует.
#[tokio::test]
async fn b25_enable_flag_failure_releases_taken_right() {
    let fx = Fx::owner_awgm("enable-flag-fail").await;
    let flag = fx.root.join("opt/etc/firc/disabled");
    std::os::unix::fs::symlink(fx.d.join("nowhere/flag"), &flag).unwrap();
    let error = fx.enable().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (500, "internal"), "{error:?}");
    assert!(error.message.contains("метка"), "{}", error.message);
    assert_eq!(fx.holder.lock().unwrap().as_deref(), None);
    let args = fx.args();
    assert_eq!(args.len(), 1, "{args:?}");
    assert!(args[0].ends_with("--release"), "{args:?}");
    assert_eq!(fx.start_pids().len(), 0);
    assert!(fx.manager.snapshot().last_error.unwrap().contains("метка"));
}

// B8/B25/B32: disable останавливает дочерний fircd, подтверждает --release
// и освобождает право; владелец и метка остаются AWGM, sing-box не трогаем.
#[tokio::test]
async fn b8_b25_disable_stops_child_releases_and_frees_right() {
    let mut fx = Fx::new("disable-ok").await;
    fx.adopt().await.unwrap();
    let pid = fx.last_pid();
    fx.disable().await.expect("disable");
    assert_eq!(fx.manager.owner(), Owner::Awgm);
    assert!(fx.flag());
    assert_eq!(*fx.holder.lock().unwrap(), None);
    assert!(!fx.manager.snapshot().running());
    awgm_devkit::assert_reaped(pid);
    assert_eq!(fx.args().len(), 2);
    fx.assert_release_arg(1);
    assert!(!fx.s99().iter().any(|l| l.ends_with(" start")), "S99firc не используется");
    assert!(fx.wait_for_publish("disable").await);
    assert!(fx.crash.try_recv().is_err());
}

// B25/B33: отказ --release сохраняет право, владельца и метку; работавший
// fircd восстанавливается, а не остаётся молча выключенным.
#[tokio::test]
async fn b25_disable_release_failure_keeps_right_and_restores_process() {
    let fx = Fx::new("disable-release-fail").await;
    fx.adopt().await.unwrap();
    fx.release_mode(2);
    let error = fx.disable().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (409, "firc.release_unsupported"));
    assert!(error.message.contains("обновите FIRC"), "{}", error.message);
    assert_eq!(fx.holder.lock().unwrap().as_deref(), Some("firc"));
    assert_eq!(fx.manager.owner(), Owner::Awgm);
    assert!(fx.flag());
    assert!(fx.manager.snapshot().running());
    assert_eq!(fx.start_pids().len(), 2);
    assert!(fx.wait_for_publish("disable").await);
}

// B32: disable при владельце-пользователе отказывает, не запуская и не
// останавливая S99firc/S99.
#[tokio::test]
async fn b32_disable_refuses_user_owner_without_changes() {
    let fx = Fx::new("disable-user").await;
    fx.set_holder(Some("firc"));
    let error = fx.disable().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (409, "firc.owner_user"));
    assert_eq!(fx.holder.lock().unwrap().as_deref(), Some("firc"));
    assert!(fx.args().is_empty() && fx.s99().is_empty());
    assert!(!fx.flag());
}

// B6/B35: зависший fircd игнорирует SIGTERM — менеджер добивает SIGKILL в
// пределах срока, перехватывает процесс и завершает disable.
#[tokio::test]
async fn b6_disable_kills_hung_managed_process_after_bounded_grace() {
    let fx = Fx::build_custom("disable-hung", None, |t| {
        t.stop_operation = Duration::from_millis(200);
    })
    .await;
    fx.custom_fircd(
        "trap '' TERM\nprintf '1' >&3\nexec 3>&-\nwhile :; do sleep 0.05; done",
    );
    fx.adopt().await.unwrap();
    let pid = fx.last_pid();
    fx.disable().await.expect("disable убивает зависший процесс");
    awgm_devkit::assert_reaped(pid);
    assert!(!fx.manager.snapshot().running());
    assert_eq!(*fx.holder.lock().unwrap(), None);
    assert_eq!(fx.args().len(), 2);
}

// B10/B33: restart останавливает старый fircd и запускает новый, не меняя
// владельца, метку и право; --release не зовётся.
#[tokio::test]
async fn b10_restart_stops_old_and_starts_new_without_release() {
    let fx = Fx::new("restart-ok").await;
    fx.adopt().await.unwrap();
    let old = fx.last_pid();
    fx.restart().await.expect("restart");
    let pids = fx.start_pids();
    assert_eq!(pids.len(), 2, "{pids:?}");
    awgm_devkit::assert_reaped(old);
    assert!(std::path::Path::new(&format!("/proc/{}", pids[1])).exists());
    assert_eq!(fx.holder.lock().unwrap().as_deref(), Some("firc"));
    assert!(fx.flag());
    assert_eq!(fx.manager.owner(), Owner::Awgm);
    assert!(!fx.args().iter().any(|a| a.contains("--release")));
    assert!(fx.manager.snapshot().running());
}

// B7: restart отказывает, когда право группы не у FIRC, и не трогает процесс.
#[tokio::test]
async fn b7_restart_refuses_when_not_selected() {
    let fx = Fx::owner_awgm("restart-not-selected").await;
    let error = fx.restart().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (409, "firc.not_enabled"));
    assert!(fx.args().is_empty());
    assert!(!fx.flag());
}

// B10/B11: сбой запуска при restart не освобождает право и не оставляет
// второй экземпляр; прежний процесс уже остановлен, причина в состоянии.
#[tokio::test]
async fn b10_restart_launch_failure_keeps_right_and_reports_error() {
    let mut fx = Fx::new("restart-launch-fail").await;
    fx.adopt().await.unwrap();
    let old = fx.last_pid();
    let counter = fx.d.join("count");
    let start = format!(
        "n=0\n[ -f '{}' ] && n=$(cat '{}')\nn=$((n+1))\necho \"$n\" > '{}'\n\
         if [ \"$n\" -gt 1 ]; then exit 7; fi\n\
         trap 'exit 0' TERM\n\
         printf '1' >&3\nexec 3>&-\nwhile :; do sleep 0.05; done",
        counter.display(),
        counter.display(),
        counter.display()
    );
    fx.custom_fircd(&start);
    fs::write(&counter, "1").unwrap();
    let error = fx.restart().await.unwrap_err();
    assert_eq!(error.code, "firc.launch_failed");
    awgm_devkit::assert_reaped(old);
    assert_eq!(fx.holder.lock().unwrap().as_deref(), Some("firc"));
    assert!(!fx.manager.snapshot().running());
    assert_eq!(fx.start_pids().len(), 2);
    awgm_devkit::assert_reaped(fx.last_pid());
    assert!(fx.manager.snapshot().last_error.is_some());
    assert!(fx.crash.try_recv().is_err());
}

// B37: штатный внешний выход fircd (код 0) — состояние «остановлен», без
// перезапуска и без аварийного сигнала; событие firc.status уходит.
#[tokio::test]
async fn b37_external_normal_exit_stops_without_restart_or_crash() {
    let mut fx = Fx::new("external-normal").await;
    fx.adopt().await.unwrap();
    let pid = fx.last_pid();
    let (tx, mut rx) = mpsc::unbounded_channel();
    fx.fake.on("POST", "/events", move |r| {
        if r.body["resource"] == RESOURCE_STATUS && r.body["reason"] == "exit" {
            let _ = tx.send(());
        }
    });
    signal(pid, libc::SIGTERM);
    rx.recv().await.expect("firc.status exit");
    assert!(!fx.manager.snapshot().running());
    assert_eq!(fx.manager.snapshot().last_error, None);
    assert_eq!(fx.start_pids().len(), 1, "штатно остановленный извне не перезапускается");
    assert!(fx.crash.try_recv().is_err());
    awgm_devkit::assert_reaped(pid);
}

// B11: аварийный сигнал после готовности модуля — состояние failed с
// причиной, событие firc.status и сигнал ядру на один перезапуск; сам
// модуль второй fircd не поднимает.
#[tokio::test]
async fn b11_crash_signal_notifies_core_and_does_not_restart() {
    let mut fx = Fx::new("crash-signal").await;
    fx.adopt().await.unwrap();
    let pid = fx.last_pid();
    signal(pid, libc::SIGKILL);
    let info = fx.crash.recv().await.expect("сигнал аварии");
    assert_eq!(info.signal, Some(libc::SIGKILL));
    assert_eq!(fx.manager.snapshot().phase, Phase::Failed);
    assert!(!fx.manager.snapshot().running());
    assert!(fx.manager.snapshot().last_error.unwrap().contains("сигнал 9"));
    assert_eq!(fx.start_pids().len(), 1, "менеджер сам не перезапускает");
    assert!(fx.wait_for_publish("crash").await);
    awgm_devkit::assert_reaped(pid);
}
