use super::*;
use crate::process::{ExitInfo, ReadyCancel};
use crate::system::release::CONF_PATH;
use std::thread;

// B25: отсутствие /opt/bin/fircd не подтверждает очистку (fail-closed BinaryMissing).
#[test]
fn b25_run_release_fails_closed_without_binary() {
    let root = TmpDir::new("firc");
    let cancel = ReadyCancel::new().expect("cancel");
    let err = run_release(&root, &root, NEVER, &cancel)
        .expect_err("нет бинаря — отказ");
    assert!(matches!(err, ReleaseError::BinaryMissing(_)), "{err}");
}

// B25: run_release проверяет точный argv (--config <conf> --output-floor warn --release), наследует группу
// модуля, различает коды 0/1/2/сигнал и возвращает очищенный хвост вывода.
#[test]
fn b25_run_release_checks_exact_argv_maps_codes_and_captures_reason() {
    let root = TmpDir::new("firc");
    let args_file = root.join("argv");
    let pgid_file = root.join("pgid");
    let cancel = ReadyCancel::new().expect("cancel");
    let want_conf = root.join(CONF_PATH).to_string_lossy().into_owned();
    // SAFETY: getpgid(0) возвращает группу текущего процесса.
    let own_pgid = unsafe { libc::getpgid(0) };

    // Код 0 + точный argv + pgid.
    script(
        &root,
        "opt/bin/fircd",
        &format!(
            "printf '%s\\n' \"$@\" > '{}'\nsed 's/.*) //' /proc/$$/stat | cut -d' ' -f3 > '{}'\nexit 0",
            args_file.display(),
            pgid_file.display()
        ),
    );
    assert_eq!(
        run_release(&root, &root, NEVER, &cancel).expect("exit 0"),
        ReleaseOutcome::Released
    );
    assert_eq!(
        read_lines(&args_file),
        ["--config", &want_conf, "--output-floor", "warn", "--release"]
    );
    let child_pgid: libc::pid_t = fs::read_to_string(&pgid_file)
        .expect("pgid")
        .trim()
        .parse()
        .expect("число");
    assert_eq!(child_pgid, own_pgid);

    // Код 1: stderr важнее stdout, URL заменён на [url].
    script(
        &root,
        "opt/bin/fircd",
        "echo 'stdout info'\necho 'stderr fail http://user:pass@example.com/sub' >&2\nexit 1",
    );
    assert_eq!(
        run_release(&root, &root, NEVER, &cancel).expect("exit 1"),
        ReleaseOutcome::NotReleased {
            reason: "stderr fail [url]".to_owned(),
        }
    );

    // Код 2: при пустом stderr берётся stdout с очисткой URL.
    script(
        &root,
        "opt/bin/fircd",
        "echo 'old binary https://example.com/docs'\nexit 2",
    );
    assert_eq!(
        run_release(&root, &root, NEVER, &cancel).expect("exit 2"),
        ReleaseOutcome::Unsupported {
            reason: "old binary [url]".to_owned(),
        }
    );

    // Код 1 без вывода → причина из статуса.
    script(&root, "opt/bin/fircd", "exit 1");
    assert_eq!(
        run_release(&root, &root, NEVER, &cancel)
            .expect("exit 1 empty"),
        ReleaseOutcome::NotReleased {
            reason: "код 1".to_owned(),
        }
    );

    // Сигнал.
    script(&root, "opt/bin/fircd", "kill -KILL $$");
    assert_eq!(
        run_release(&root, &root, NEVER, &cancel).expect("signal"),
        ReleaseOutcome::Failed {
            exit: ExitInfo {
                code: None,
                signal: Some(libc::SIGKILL),
            },
            reason: "сигнал 9".to_owned(),
        }
    );
}

// B25: закрытие write-end без флага будит poll(2) и отменяет run_release.
#[test]
fn b25_run_release_cancel_wakes_poll_via_pipe_only() {
    let root = TmpDir::new("firc");
    let armed = root.fifo("armed");
    script(
        &root,
        "opt/bin/fircd",
        &format!("printf x > '{}'\nexec /bin/sleep 30", armed.display()),
    );
    let cancel = ReadyCancel::new().expect("cancel");
    let trigger = cancel.clone();
    let root_path = root.to_path_buf();
    let runner = thread::spawn(move || {
        run_release(&root_path, &root_path, NEVER, &cancel)
    });
    read_byte(&armed);
    trigger.close_write_without_flag();
    let res = runner.join().expect("поток").expect("запуск");
    assert!(!trigger.is_cancelled());
    assert_eq!(res, ReleaseOutcome::Cancelled);
}
