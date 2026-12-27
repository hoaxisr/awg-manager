//! Ожидание без готовности: закрытие, срок, ранний выход, отмена, ошибка `poll`.

use super::*;
use crate::process::ready::{ReadyOutcome, await_ready_inner};
use awgm_devkit::assert_reaped;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::thread;
use std::time::{Duration, Instant};

fn wait_until_exited_unreaped(pid: u32) {
    loop {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: waitid с WNOWAIT ждёт завершения нашего ребёнка, не
        // перехватывая его статус; info — валидная память под siginfo_t.
        let ready = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if ready == 0 {
            return;
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            panic!("waitid: {error}");
        }
    }
}

// B35: EOF без байта при живом процессе — Closed, остановка неблокирующая.
#[test]
fn b35_wait_ready_closed_fd_reports_closed_without_blocking() {
    let dir = TmpDir::new("firc");
    let armed = dir.fifo("armed");
    let script = ready_script(
        &dir,
        "close.sh",
        &format!(
            "trap '' TERM\nprintf x > '{}'\neval \"exec $ready_fd>&-\"\nexec /bin/sleep 30",
            armed.display()
        ),
    );
    let cancel = ReadyCancel::new().expect("cancel");
    let process = spawn_process(&dir, &script).expect("запуск");
    let pid = process.id();
    let _guard = KillGuard::new(pid);
    read_byte(&armed);
    let err = process
        .wait_ready(Instant::now() + Duration::from_secs(30), &cancel)
        .expect_err("готовность не сообщена");
    assert!(
        matches!(err.error, ReadyError::Closed { exit: None }),
        "ожидался Closed без статуса: {err}"
    );
    let leftover = err.process.expect("живой процесс не должен теряться");
    let (ctrl, watcher) = leftover.into_tracked();
    // SAFETY: kill с сигналом 0 проверяет существование процесса.
    assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, 0) });
    ctrl.kill().expect("SIGKILL");
    assert_eq!(watcher.wait().expect("перехват").signal(), Some(libc::SIGKILL));
    assert_reaped(pid);
}

// B35: истёкший deadline — Timeout без poll и без блокирующего teardown.
#[test]
fn b35_wait_ready_timeout_is_nonblocking() {
    let dir = TmpDir::new("firc");
    let armed = dir.fifo("armed");
    let script = ready_script(
        &dir,
        "timeout.sh",
        &format!(
            "trap '' TERM\nprintf x > '{}'\nexec /bin/sleep 30",
            armed.display()
        ),
    );
    let cancel = ReadyCancel::new().expect("cancel");
    let process = spawn_process(&dir, &script).expect("запуск");
    let pid = process.id();
    let _guard = KillGuard::new(pid);
    read_byte(&armed);
    let past = Instant::now()
        .checked_sub(Duration::from_secs(1))
        .unwrap_or_else(Instant::now);
    let err = process.wait_ready(past, &cancel).expect_err("срок истёк");
    assert!(
        matches!(err.error, ReadyError::Timeout { exit: None }),
        "ожидался Timeout без статуса: {err}"
    );
    let leftover = err.process.expect("живой процесс не должен теряться");
    let (ctrl, watcher) = leftover.into_tracked();
    // SAFETY: kill с сигналом 0 проверяет существование процесса.
    assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, 0) });
    ctrl.kill().expect("SIGKILL");
    assert_eq!(watcher.wait().expect("перехват").signal(), Some(libc::SIGKILL));
    assert_reaped(pid);
}

// B35: ранний выход до готовности различает код и сигнал и перехватывается.
#[test]
fn b35_wait_ready_reports_early_exit_code_and_signal() {
    for (name, body, want_code, want_signal) in [
        ("early-code.sh", "exit 7", Some(7), None),
        (
            "early-signal.sh",
            "kill -KILL $$",
            None,
            Some(libc::SIGKILL),
        ),
    ] {
        let dir = TmpDir::new("firc");
        let script = script(&dir, name, body);
        let cancel = ReadyCancel::new().expect("cancel");
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        // Делаем гонку EOF/выхода наблюдаемой: ребёнок уже завершился, но
        // ещё не перехвачен, как при раннем выходе до вызова wait_ready.
        wait_until_exited_unreaped(pid);
        let err = process
            .wait_ready(Instant::now() + Duration::from_secs(30), &cancel)
            .expect_err("процесс завершился до готовности");
        assert!(err.process.is_none());
        match err.error {
            ReadyError::ExitedBeforeReady(info) => {
                assert_eq!(info.code, want_code, "{name}");
                assert_eq!(info.signal, want_signal, "{name}");
            }
            other => panic!("{name}: ожидался ExitedBeforeReady, получено {other}"),
        }
        assert_reaped(pid);
    }
}

// B35: уже отменённый ReadyCancel сразу возвращает Cancelled без ожидания срока.
#[test]
fn b35_wait_ready_pre_cancelled_fails_immediately() {
    let dir = TmpDir::new("firc");
    let armed = dir.fifo("armed");
    let script = ready_script(
        &dir,
        "precancel.sh",
        &format!(
            "trap '' TERM\nprintf x > '{}'\nexec /bin/sleep 30",
            armed.display()
        ),
    );
    let cancel = ReadyCancel::new().expect("cancel pipe");
    cancel.cancel();
    let process = spawn_process(&dir, &script).expect("запуск");
    let pid = process.id();
    let _guard = KillGuard::new(pid);
    read_byte(&armed);
    let err = process
        .wait_ready(Instant::now() + Duration::from_secs(30), &cancel)
        .expect_err("отмена должна сработать сразу");
    assert!(matches!(err.error, ReadyError::Cancelled { exit: None }), "{err}");
    let leftover = err.process.expect("живой процесс не должен теряться");
    assert_eq!(leftover.id(), pid);
    let (ctrl, watcher) = leftover.into_tracked();
    ctrl.kill().expect("SIGKILL");
    assert_eq!(watcher.wait().expect("перехват").signal(), Some(libc::SIGKILL));
    assert_reaped(pid);
}

// B35: закрытие write-end без флага будит poll(2) и сохраняет живой процесс.
#[test]
fn b35_wait_ready_cancel_wakes_poll_via_pipe_only() {
    let dir = TmpDir::new("firc");
    let armed = dir.fifo("armed");
    let script = ready_script(
        &dir,
        "cancel.sh",
        &format!(
            "trap '' TERM\nprintf x > '{}'\nexec /bin/sleep 30",
            armed.display()
        ),
    );
    let cancel = ReadyCancel::new().expect("cancel pipe");
    let process = spawn_process(&dir, &script).expect("запуск");
    let pid = process.id();
    let _guard = KillGuard::new(pid);
    read_byte(&armed);
    let trigger = cancel.clone();
    let trigger_thread = thread::spawn(move || {
        trigger.close_write_without_flag();
    });
    let err = process
        .wait_ready(Instant::now() + Duration::from_secs(30), &cancel)
        .expect_err("ожидание должно быть отменено по трубе");
    trigger_thread.join().expect("поток отмены");
    assert!(!cancel.is_cancelled(), "флаг не выставлялся — разбудить должен poll");
    assert!(matches!(err.error, ReadyError::Cancelled { exit: None }), "{err}");
    let leftover = err.process.expect("процесс должен остаться под контролем");
    let (ctrl, watcher) = leftover.into_tracked();
    assert!(!ctrl.is_reaped());
    ctrl.kill().expect("SIGKILL");
    let status = watcher.wait().expect("перехват");
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    assert!(ctrl.is_reaped());
    assert!(matches!(ctrl.terminate(), Err(TerminateError::NotRunning)));
    assert!(matches!(ctrl.kill(), Err(TerminateError::NotRunning)));
    assert_reaped(pid);
}

// B35: невалидный fd в await_ready_inner даёт Io(EBADF), а не Timeout/Cancelled.
#[test]
fn b35_await_ready_reports_pollnval_as_io_error() {
    match await_ready_inner(999_999, Instant::now() + Duration::from_secs(5), None) {
        ReadyOutcome::Io(err) => assert_eq!(err.raw_os_error(), Some(libc::EBADF)),
        _ => panic!("ожидалась ReadyOutcome::Io(EBADF)"),
    }
}
