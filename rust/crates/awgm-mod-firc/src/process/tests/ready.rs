//! Готовность по readiness-FD и протокол сообщения.

use super::*;
use crate::process::ready::{ReadyMessage, ReadyOutcome};
use awgm_devkit::assert_reaped;
use std::fs::File;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::time::{Duration, Instant};

// B35: один байт '1' и закрытие FD дают готовность; read-end закрывается.
#[test]
fn b35_wait_ready_accepts_single_byte_then_shutdown_reaps() {
    let dir = TmpDir::new("firc");
    let script = ready_script(
        &dir,
        "ready.sh",
        "eval \"printf '1' >&$ready_fd\"\neval \"exec $ready_fd>&-\"\nexec /bin/sleep 30",
    );
    let cancel = ReadyCancel::new().expect("cancel");
    let process = spawn_process(&dir, &script).expect("запуск");
    let pid = process.id();
    let deadline = Instant::now() + Duration::from_secs(30);
    let process = process.wait_ready(deadline, &cancel).expect("готовая служба");
    assert!(process.ready.is_none(), "read-end должен быть закрыт");
    let (ctrl, watcher) = process.into_tracked();
    ctrl.terminate().expect("SIGTERM");
    let status = watcher.wait().expect("остановка");
    assert_eq!(status.signal(), Some(libc::SIGTERM));
    assert_reaped(pid);
}

// B35: после '1' wait_ready ждёт EOF до исходного deadline и возвращает живой процесс.
#[test]
fn b35_wait_ready_requires_eof_after_ready_byte_until_deadline() {
    let dir = TmpDir::new("firc");
    let armed = dir.fifo("armed");
    let script = ready_script(
        &dir,
        "ready-open.sh",
        &format!(
            "trap '' TERM\neval \"printf '1' >&$ready_fd\"\nprintf x > '{}'\nexec /bin/sleep 30",
            armed.display()
        ),
    );
    let cancel = ReadyCancel::new().expect("cancel");
    let process = spawn_process(&dir, &script).expect("запуск");
    let pid = process.id();
    let _guard = KillGuard::new(pid);
    read_byte(&armed);
    let err = process
        .wait_ready(Instant::now() + Duration::from_millis(200), &cancel)
        .expect_err("EOF не получен");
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

// B35: протокол читается до EOF; лишний байт отдельным чтением после '1' — ошибка.
#[test]
fn b35_ready_message_requires_single_one_then_eof() {
    let mut message = ReadyMessage::default();
    assert!(message.observe(b"1").is_none());
    assert!(matches!(
        message.observe(b"2"),
        Some(ReadyOutcome::Protocol)
    ));
    assert!(matches!(
        ReadyMessage::default().finish(),
        ReadyOutcome::Closed
    ));

    let mut message = ReadyMessage::default();
    assert!(message.observe(b"1").is_none());
    assert!(matches!(message.finish(), ReadyOutcome::Ready));

    for bytes in [
        b"2".as_slice(),
        b"11".as_slice(),
        b"12".as_slice(),
        b"1\0".as_slice(),
    ] {
        assert!(
            matches!(
                ReadyMessage::default().observe(bytes),
                Some(ReadyOutcome::Protocol)
            ),
            "{bytes:?}"
        );
    }
}

// B35: повторный wait_ready после готовности не паникует.
#[test]
fn b35_wait_ready_repeat_after_ready_is_safe() {
    let dir = TmpDir::new("firc");
    let script = ready_script(
        &dir,
        "ready-repeat.sh",
        "eval \"printf '1' >&$ready_fd\"\neval \"exec $ready_fd>&-\"\nexec /bin/sleep 30",
    );
    let cancel = ReadyCancel::new().expect("cancel");
    let process = spawn_process(&dir, &script).expect("запуск");
    let pid = process.id();
    let deadline = Instant::now() + Duration::from_secs(30);
    let process = process.wait_ready(deadline, &cancel).expect("готовая служба");
    let process = process
        .wait_ready(deadline, &cancel)
        .expect("повторный wait_ready после готовности безопасен");
    assert!(process.ready.is_none());
    let (ctrl, watcher) = process.into_tracked();
    ctrl.terminate().expect("SIGTERM");
    assert_eq!(
        watcher.wait().expect("остановка").signal(),
        Some(libc::SIGTERM)
    );
    assert_reaped(pid);
}

// B35: при неуспехе wait_ready наблюдаемо доставляет SIGTERM только fircd.
#[test]
fn b35_wait_ready_failure_delivers_sigterm() {
    let dir = TmpDir::new("firc");
    let got_term = dir.fifo("got_term");
    let go = dir.fifo("go");
    // Без SIGTERM скрипт дождётся `go` и ответит `N`: тест краснеет, а не висит.
    let script = ready_script(
        &dir,
        "term-on-fail.sh",
        &format!(
            "trap 'printf T > \"{got}\"; exit 0' TERM\neval \"printf '2' >&$ready_fd\"\neval \"exec $ready_fd>&-\"\nread -r _ < '{go}' || :\nprintf N > '{got}'",
            got = got_term.display(),
            go = go.display()
        ),
    );
    // Открыт и на чтение: ни открытие в скрипте, ни запись ниже не повиснут.
    let mut go = File::options().read(true).write(true).open(&go).expect("go");
    let cancel = ReadyCancel::new().expect("cancel");
    let process = spawn_process(&dir, &script).expect("запуск");
    let pid = process.id();
    let _guard = KillGuard::new(pid);
    let err = process
        .wait_ready(Instant::now() + Duration::from_secs(30), &cancel)
        .expect_err("неверный байт готовности");
    assert!(
        matches!(err.error, ReadyError::Protocol { exit: None }),
        "{err}"
    );
    let leftover = err.process.expect("процесс заблокирован на FIFO до чтения T");
    io::Write::write_all(&mut go, b"x\n").expect("go");
    assert_eq!(read_byte(&got_term), b'T', "SIGTERM не доставлен");
    let (_ctrl, watcher) = leftover.into_tracked();
    assert_eq!(watcher.wait().expect("перехват").code(), Some(0));
    assert_reaped(pid);
}

// B35: неверный байт и лишние байты — ошибка протокола без блокирующего wait.
#[test]
fn b35_wait_ready_rejects_wrong_and_extra_bytes_without_blocking() {
    for (name, bytes) in [("wrong.sh", "2"), ("extra.sh", "11")] {
        let dir = TmpDir::new("firc");
        let script = ready_script(
            &dir,
            name,
            &format!(
                "trap '' TERM\neval \"printf '{bytes}' >&$ready_fd\"\neval \"exec $ready_fd>&-\"\nexec /bin/sleep 30"
            ),
        );
        let cancel = ReadyCancel::new().expect("cancel");
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        let _guard = KillGuard::new(pid);
        let err = process
            .wait_ready(Instant::now() + Duration::from_secs(30), &cancel)
            .expect_err("протокол нарушен");
        assert!(
            matches!(err.error, ReadyError::Protocol { .. }),
            "{name}: {err}"
        );
        let leftover = err.process.expect("живой процесс не должен теряться");
        let (ctrl, watcher) = leftover.into_tracked();
        // Ребёнок игнорирует SIGTERM и ещё жив: wait_ready не заблокировался.
        // SAFETY: kill с сигналом 0 проверяет существование процесса.
        assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, 0) });
        ctrl.kill().expect("SIGKILL");
        assert_eq!(watcher.wait().expect("перехват").signal(), Some(libc::SIGKILL));
        assert_reaped(pid);
    }
}
