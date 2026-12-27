//! Тесты менеджера FIRC.

use super::super::*;
use super::fixture::*;

// B11: ненулевой код внешнего завершения — тоже падение, а не штатный стоп.
// Модуль о своём `ready` менеджеру не сообщает: падение до него ждёт в канале (CI 27.12.2026 терял).
#[tokio::test]
async fn b11_crash_nonzero_exit_notifies_core() {
    let mut fx = Fx::new("crash-code").await;
    fx.custom_fircd(
        "trap 'exit 7' TERM\nprintf '1' >&3\nexec 3>&-\nwhile :; do sleep 0.05; done",
    );
    fx.adopt().await.unwrap();
    signal(fx.last_pid(), libc::SIGTERM);
    let info = fx.crash.recv().await.expect("сигнал аварии");
    assert_eq!(info.code, Some(7));
    assert!(fx.manager.snapshot().last_error.unwrap().contains("код 7"));
}

// B11/B37: ожидаемая остановка с ненулевым кодом — не авария и не повод
// для перезапуска.
#[tokio::test]
async fn b11_expected_stop_with_nonzero_code_is_not_crash() {
    let mut fx = Fx::new("expected-nonzero").await;
    let start = format!(
        "printf '1' >&3\nexec 3>&-\n\
         trap 'printf \"%s\\n\" \"term $$\" >> \"{}\"; exit 7' TERM\n\
         while :; do sleep 0.05; done",
        fx.proc_log.display()
    );
    fx.custom_fircd(&start);
    fx.adopt().await.unwrap();
    fx.disable().await.expect("disable");
    assert!(fx.crash.try_recv().is_err());
    assert_eq!(fx.manager.snapshot().phase, Phase::Stopped);
}

// B33/B35/B6: остановка модуля отменяет ожидание готовности, добивает и
// перехватывает запускавшийся fircd; второй экземпляр не остаётся.
#[tokio::test]
async fn b33_b35_shutdown_cancels_readiness_wait_and_reaps_child() {
    let fx = Fx::new("cancel-ready").await;
    let armed = fx.d.join("armed");
    {
        use std::os::unix::ffi::OsStrExt;
        let raw = std::ffi::CString::new(armed.as_os_str().as_bytes()).unwrap();
        // SAFETY: валидный C-путь, память не сохраняется.
        assert_eq!(0, unsafe { libc::mkfifo(raw.as_ptr(), 0o600) });
    }
    let start = format!(
        "trap 'exit 0' TERM\nprintf x > '{}'\nwhile :; do sleep 0.05; done",
        armed.display()
    );
    fx.custom_fircd(&start);
    let m = fx.manager.clone();
    let adopt = tokio::spawn(async move {
        tokio::task::spawn_blocking(move || m.adopt()).await.unwrap()
    });
    let armed_path = armed.clone();
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut byte = [0u8; 1];
        std::fs::File::open(&armed_path)
            .unwrap()
            .read_exact(&mut byte)
            .unwrap();
    })
    .await
    .unwrap();
    fx.shutdown().await;
    let error = adopt.await.unwrap().unwrap_err();
    assert_eq!(error.code, "firc.launch_failed", "{error:?}");
    awgm_devkit::assert_reaped(fx.last_pid());
    // Передача уже запускала managed fircd: до подтверждённого --release право не
    // освобождается, а отменённая команда --release не запускается. Маркер остаётся
    // для восстановления на следующем старте (B25/B40).
    assert!(fx.flag());
    assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()));
    assert_eq!(fx.pending(), Some(Pending::AdoptStarted));
    let mut fx = fx;
    fx.restart_manager().await;
    fx.block(|m| m.converge_on_start()).await.expect("восстановление");
    assert_eq!(fx.manager.owner(), Owner::User);
    assert_eq!(fx.pending(), None);
    assert!(!fx.flag());
    assert_eq!(*fx.holder.lock().unwrap(), None);
    assert!(fx.s99().iter().any(|l| l.ends_with(" restart")));
    assert_eq!(fx.s99_service().last().map(String::as_str), Some("started"));
}

// B35/B40: production-бюджеты: готовность операции 65 с, единый старт 50 с
// с резервом cleanup, штатная остановка 60 с, shutdown 5 с с резервом release,
// S99 stop 75 с, S99 start/restart 70 с.
#[test]
fn b35_b40_default_budgets_are_separate_and_match_contract() {
    let timings = Timings::default();
    assert_eq!(timings.ready_operation, Duration::from_secs(65));
    assert_eq!(timings.start_budget, Duration::from_secs(50));
    assert_eq!(timings.start_cleanup_reserve, Duration::from_secs(5));
    assert_eq!(timings.stop_start_grace, Duration::from_secs(2));
    assert_eq!(timings.stop_operation, Duration::from_secs(60));
    assert_eq!(timings.stop_shutdown, Duration::from_secs(5));
    assert_eq!(timings.shutdown_release_reserve, Duration::from_secs(2));
    assert_eq!(timings.shutdown_stop_grace, Duration::from_secs(2));
    assert_eq!(timings.release, Duration::from_secs(60));
    assert_eq!(timings.stop_standalone, MIN_STOP_STANDALONE_TIMEOUT);
    assert_eq!(timings.start_standalone, MIN_START_STANDALONE_TIMEOUT);
    assert!(timings.stop_standalone >= Duration::from_secs(75));
    assert!(timings.start_standalone >= Duration::from_secs(70));
    assert!(timings.start_budget < Duration::from_secs(60));
    assert!(timings.start_cleanup_reserve < timings.start_budget);
    assert!(timings.stop_shutdown <= Duration::from_secs(5));
    assert!(timings.shutdown_release_reserve < timings.stop_shutdown);
}

// B35/B11/B33: отказ создать поток перехвата fircd не теряет владение:
// процесс убивается и перехватывается синхронно, второй экземпляр не
// остаётся, операция откатывается, повторная остановка не находит процесса.
#[tokio::test]
async fn b35_b11_reaper_thread_failure_kills_reaps_and_preserves_ownership() {
    let fx = Fx::new("reaper-fail").await;
    fx.manager
        .inner
        .fail_reaper_spawn
        .store(true, std::sync::atomic::Ordering::Release);
    let error = fx.adopt().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (502, "firc.launch_failed"), "{error:?}");
    assert!(error.message.contains("поток перехвата fircd"), "{}", error.message);
    let pid = fx.last_pid();
    awgm_devkit::assert_reaped(pid);
    assert!(!fx.manager.snapshot().running());
    assert_eq!(fx.manager.owner(), Owner::User);
    assert!(!fx.flag());
    assert_eq!(*fx.holder.lock().unwrap(), None);
    assert_eq!(fx.start_pids().len(), 1, "второй fircd не запущен");
    assert_eq!(fx.block(|m| m.stop_owned_inner(Duration::from_secs(1))).await, Ok(false));
    assert!(fx.wait_for_publish("adopt").await);
}
