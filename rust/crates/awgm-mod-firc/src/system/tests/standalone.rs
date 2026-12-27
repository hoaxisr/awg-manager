use super::*;
use crate::process::{ExitInfo, ReadyCancel};
use std::thread;

// B32: stop_standalone проверяет argv, наследует группу модуля, возвращает причину с
// очисткой URL, отменяется через трубу и завершается по таймауту.
#[test]
fn b32_stop_standalone_missing_ok_fail_reason_and_cancel() {
    let root = TmpDir::new("firc");
    let cancel = ReadyCancel::new().expect("cancel");
    assert!(matches!(
        stop_standalone(&root, &root, NEVER, &cancel),
        Err(InitError::ScriptMissing(_))
    ));

    let args_file = root.join("argv");
    let pgid_file = root.join("pgid");
    // SAFETY: getpgid(0) без указателей.
    let own_pgid = unsafe { libc::getpgid(0) };
    script(
        &root,
        "opt/etc/init.d/S99firc",
        &format!(
            "printf '%s\\n' \"$@\" > '{}'\nsed 's/.*) //' /proc/$$/stat | cut -d' ' -f3 > '{}'\nexit 0",
            args_file.display(),
            pgid_file.display()
        ),
    );
    assert_eq!(
        stop_standalone(&root, &root, NEVER, &cancel)
            .expect("stop ok"),
        StopOutcome::Ok
    );
    assert_eq!(read_lines(&args_file), vec!["stop".to_owned()]);
    let child_pgid: libc::pid_t = fs::read_to_string(&pgid_file)
        .expect("pgid")
        .trim()
        .parse()
        .expect("число");
    assert_eq!(child_pgid, own_pgid);

    // Ошибка с причиной и очисткой URL.
    script(
        &root,
        "opt/etc/init.d/S99firc",
        "echo 'stop failed http://secret.example/x' >&2\nexit 255",
    );
    assert_eq!(
        stop_standalone(&root, &root, NEVER, &cancel)
            .expect("stop fail"),
        StopOutcome::Failed {
            exit: ExitInfo {
                code: Some(255),
                signal: None,
            },
            reason: "stop failed [url]".to_owned(),
        }
    );

    // Отмена только через закрытие трубы (без флага).
    let armed_cancel = root.fifo("armed_cancel");
    script(
        &root,
        "opt/etc/init.d/S99firc",
        &format!("printf x > '{}'\nexec /bin/sleep 30", armed_cancel.display()),
    );
    let cancel_run = ReadyCancel::new().expect("cancel");
    let trigger = cancel_run.clone();
    let root_path = root.to_path_buf();
    let runner = thread::spawn(move || {
        stop_standalone(&root_path, &root_path, NEVER, &cancel_run)
    });
    read_byte(&armed_cancel);
    trigger.close_write_without_flag();
    let res = runner.join().expect("поток").expect("stop cancel");
    assert!(!trigger.is_cancelled());
    assert_eq!(res, StopOutcome::Cancelled);

    // Таймаут.
    script(&root, "opt/etc/init.d/S99firc", "exec /bin/sleep 30");
    let res = stop_standalone(
        &root,
        &root,
        Duration::from_millis(200),
        &ReadyCancel::new().expect("cancel"),
    )
    .expect("stop timeout");
    assert!(matches!(res, StopOutcome::Timeout { .. }), "{res:?}");
}

// B36: start_standalone никогда не шлёт сигналы отдельной сессии (код 0, код 255,
// таймаут, отмена через трубу). Подбор без зомби — `b36_reaper_leaves_no_zombie`.
#[test]
fn b36_start_standalone_never_kills_session() {
    let root = TmpDir::new("firc");
    // SAFETY: getsid(0) без указателей.
    let own_sid = unsafe { libc::getsid(0) };

    // Скрипт вышел сам, с кодом 0 и 255: потомок жив, причина отказа сохранена.
    for (name, end, want) in [
        ("ok", "exit 0", StartOutcome::Ok),
        (
            "fail",
            "echo 'startup boom http://secret.example/k' >&2\nexit 255",
            StartOutcome::Failed {
                exit: ExitInfo {
                    code: Some(255),
                    signal: None,
                },
                reason: "startup boom [url]".to_owned(),
            },
        ),
    ] {
        let finish = root.fifo(&format!("{name}.finish"));
        let spawn = Descendant::script(&root, name);
        script(
            &root,
            "opt/etc/init.d/S99firc",
            &format!("[ \"$1\" = start ]\n{spawn}\nread -r _ < '{}'\n{end}", finish.display()),
        );
        let root_path = root.to_path_buf();
        let cancel = ReadyCancel::new().expect("cancel");
        let runner = thread::spawn(move || {
            start_standalone(&root_path, &root_path, NEVER, &cancel)
        });
        let mut child = Descendant::attach(&root, name);
        fs::write(&finish, b"x\n").expect("разблокировка");
        assert_eq!(runner.join().expect("поток").expect(name), want);
        child.assert_alive();
        // SAFETY: getsid и kill без указателей; pid потомка, который только что ответил.
        let sid = unsafe { libc::getsid(child.pid) };
        assert_ne!(sid, own_sid);
        unsafe { libc::kill(-sid, libc::SIGKILL) };
    }

    // Срок и отмена через трубу: и S99firc, и потомок живы; S99firc доходит до конца.
    for (name, timeout, want) in [
        ("timeout", Duration::from_millis(500), StartOutcome::StillStarting),
        ("cancel", NEVER, StartOutcome::Cancelled),
    ] {
        let finish = root.fifo(&format!("{name}.finish"));
        let done = root.fifo(&format!("{name}.done"));
        let spawn = Descendant::script(&root, name);
        script(
            &root,
            "opt/etc/init.d/S99firc",
            &format!(
                "{spawn}\nexec 5>'{}'\nread -r _ < '{}'\necho >&5\nexit 0",
                done.display(),
                finish.display()
            ),
        );
        let root_path = root.to_path_buf();
        let cancel = ReadyCancel::new().expect("cancel");
        let trigger = cancel.clone();
        let runner =
            thread::spawn(move || start_standalone(&root_path, &root_path, timeout, &cancel));
        let mut child = Descendant::attach(&root, name);
        // Потомок дескриптора 5 не держит: конец файла — это конец самого S99firc.
        let mut done = File::open(&done).expect("done");
        if want == StartOutcome::Cancelled {
            trigger.close_write_without_flag();
        }
        assert_eq!(runner.join().expect("поток").expect(name), want);
        assert!(!trigger.is_cancelled());
        child.assert_alive();
        // Открыт и на чтение: запись не повиснет, если S99firc убит.
        let mut finish = OpenOptions::new().read(true).write(true).open(&finish).expect("finish");
        finish.write_all(b"x\n").expect("завершение S99firc");
        let mut end = Vec::new();
        done.read_to_end(&mut end).expect("конец S99firc");
        assert_eq!(end, b"\n", "{name}: S99firc обязан дойти до конца сам");
        // SAFETY: как выше.
        let sid = unsafe { libc::getsid(child.pid) };
        assert_ne!(sid, own_sid);
        unsafe { libc::kill(-sid, libc::SIGKILL) };
    }
}
