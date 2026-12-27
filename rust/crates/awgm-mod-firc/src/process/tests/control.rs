//! Сигналы, ожидание выхода, перехват и аварийный `Drop`.

use super::*;
use crate::process::control::spawn_reaper;
use awgm_devkit::assert_reaped;
use std::os::unix::process::ExitStatusExt;
use std::thread;

// B35: нормальный exit status сохраняется, процесс перехватывается.
#[test]
fn b35_wait_returns_exit_code_and_reaps() {
    let dir = TmpDir::new("firc");
    let script = script(&dir, "exit42.sh", "exit 42");
    let process = spawn_process(&dir, &script).expect("запуск");
    let pid = process.id();
    let (_ctrl, watcher) = process.into_tracked();
    let status = watcher.wait().expect("ожидание");
    assert_eq!(status.code(), Some(42));
    assert_reaped(pid);
}

// B35: аварийный сигнал виден в exit status, процесс перехватывается.
#[test]
fn b35_wait_reports_signal_exit() {
    let dir = TmpDir::new("firc");
    let script = script(&dir, "signal.sh", "kill -KILL $$");
    let process = spawn_process(&dir, &script).expect("запуск");
    let pid = process.id();
    let (_ctrl, watcher) = process.into_tracked();
    let status = watcher.wait().expect("ожидание");
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    assert_eq!(status.code(), None);
    assert_reaped(pid);
}

// B35: SIGTERM завершает процесс, ExitWatcher ждёт и перехватывает.
#[test]
fn b35_shutdown_sends_sigterm_and_reaps() {
    let dir = TmpDir::new("firc");
    let ready = dir.fifo("ready");
    let script = script(
        &dir,
        "sleep.sh",
        &format!("printf x > '{}'\nexec /bin/sleep 30", ready.display()),
    );
    let process = spawn_process(&dir, &script).expect("запуск");
    let pid = process.id();
    read_byte(&ready);
    let (ctrl, watcher) = process.into_tracked();
    ctrl.terminate().expect("SIGTERM");
    let status = watcher.wait().expect("остановка");
    assert_eq!(status.signal(), Some(libc::SIGTERM));
    assert_reaped(pid);
}

// B35: terminate отделён от wait; обработчик SIGTERM может вернуть свой код.
#[test]
fn b35_terminate_is_separate_from_wait() {
    let dir = TmpDir::new("firc");
    let ready = dir.fifo("ready");
    let script = script(
        &dir,
        "trap.sh",
        &format!(
            "trap 'exit 7' TERM\nprintf x > '{}'\nwhile :; do :; done",
            ready.display()
        ),
    );
    let process = spawn_process(&dir, &script).expect("запуск");
    let pid = process.id();
    read_byte(&ready);
    let (ctrl, watcher) = process.into_tracked();
    ctrl.terminate().expect("SIGTERM");
    let status = watcher.wait().expect("ожидание");
    assert_eq!(status.code(), Some(7));
    assert_reaped(pid);
}

// B35: фоновый сборщик аварийного Drop ждёт и перехватывает процесс.
#[test]
fn b35_drop_reaper_waits_and_reaps() {
    let dir = TmpDir::new("firc");
    let ready = dir.fifo("ready");
    let script = script(
        &dir,
        "reap.sh",
        &format!("printf x > '{}'\nexec /bin/sleep 30", ready.display()),
    );
    let mut process = spawn_process(&dir, &script).expect("запуск");
    let pid = process.id();
    read_byte(&ready);
    let child = process
        .child
        .take()
        .expect("Child ещё принадлежит процессу");
    drop(process);
    // SAFETY: pid принадлежит нашему ещё не перехваченному Child.
    assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) });
    let reaper = spawn_reaper(child).expect("поток сборщика создаётся");
    reaper.join().expect("сборщик завершается без паники");
    assert_reaped(pid);
}

// B35: Drop не блокируется на ребёнке и best-effort посылает SIGTERM.
#[test]
fn b35_drop_does_not_wait_and_signals_running_child() {
    let dir = TmpDir::new("firc");
    let ready = dir.fifo("ready");
    let terminated = dir.fifo("terminated");
    let script = script(
        &dir,
        "drop.sh",
        &format!(
            "trap 'printf x > \"{}\"; exit 0' TERM\nprintf x > '{}'\nwhile :; do :; done",
            terminated.display(),
            ready.display()
        ),
    );
    let process = spawn_process(&dir, &script).expect("запуск");
    read_byte(&ready);
    // Ребёнок заблокирован на записи в terminated до чтения ниже; значит,
    // Drop обязан вернуться, не дожидаясь его завершения.
    drop(process);
    read_byte(&terminated);
}

// B35: send_with держит мьютекс child на всём вызове сигнала; kill() добивает trap '' TERM.
#[test]
fn b35_process_control_holds_child_mutex_during_signal_send() {
    let dir = TmpDir::new("firc");
    let armed = dir.fifo("armed");
    let script = script(
        &dir,
        "ignore-term.sh",
        &format!(
            "trap '' TERM\nprintf x > '{}'\nexec /bin/sleep 30",
            armed.display()
        ),
    );
    let process = spawn_process(&dir, &script).expect("запуск");
    let pid = process.id();
    read_byte(&armed);
    let (ctrl, watcher) = process.into_tracked();

    for sig in [libc::SIGTERM, libc::SIGKILL] {
        let mut called = false;
        ctrl.send_with(sig, |got_pid, got_sig| {
            called = true;
            assert_eq!(got_pid, pid as libc::pid_t);
            assert_eq!(got_sig, sig);
            assert!(
                matches!(ctrl.inner.child.try_lock(), Err(std::sync::TryLockError::WouldBlock)),
                "мьютекс child обязан удерживаться во время kill(2)"
            );
            0
        })
        .expect("send_with");
        assert!(called);
    }

    ctrl.kill().expect("SIGKILL");
    let status = watcher.wait().expect("перехват");
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    assert!(ctrl.is_reaped());
    assert!(matches!(ctrl.kill(), Err(TerminateError::NotRunning)));
    assert!(matches!(ctrl.terminate(), Err(TerminateError::NotRunning)));
    assert_reaped(pid);
}

// B35: конкурентные terminate() и wait() через into_tracked не допускают гонки PID и зомби.
#[test]
fn b35_tracked_terminate_and_wait_are_race_free() {
    let dir = TmpDir::new("firc");
    let fast = script(&dir, "fast.sh", "exit 0");
    let trapped = script(&dir, "trapped.sh", "trap 'exit 9' TERM\nwhile :; do :; done");
    for i in 0..40 {
        let script = if i % 2 == 0 { &fast } else { &trapped };
        let process = spawn_process(&dir, script).expect("запуск");
        let pid = process.id();
        let (ctrl, watcher) = process.into_tracked();
        let ctrl_bg = ctrl.clone();
        let killer = thread::spawn(move || {
            match ctrl_bg.terminate() {
                Ok(()) | Err(TerminateError::NotRunning) => {}
                Err(e) => panic!("неожиданная ошибка terminate: {e}"),
            }
        });
        let status = watcher.wait().expect("перехват");
        killer.join().expect("поток terminate");
        assert!(ctrl.is_reaped());
        assert!(matches!(ctrl.terminate(), Err(TerminateError::NotRunning)));
        if i % 2 == 0 {
            assert!(
                status.code() == Some(0) || status.signal() == Some(libc::SIGTERM),
                "{status:?}"
            );
        } else {
            assert!(
                status.code() == Some(9) || status.signal() == Some(libc::SIGTERM),
                "{status:?}"
            );
        }
        assert_reaped(pid);
    }
}
