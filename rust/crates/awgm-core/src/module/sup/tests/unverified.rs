//! Тесты прежнего процесса, которого ядро не может опознать или дождаться.

use super::*;

// На старте ядра не проверить, жив ли прежний процесс (а он жив): файлы целы, второго
// экземпляра и сигнала нет, все действия отказывают с ответом системы. Следующая просьба
// проверяет заново и ждёт конца процесса. Мутации: `holder` на отказ — «нет» (ловит `reset`:
// на остальных путях тот же файл читает и `sweep`); `reset` без проверки; `vacate` или запуск не заводят ожидания; причина не обновлена → красный или висит.
#[tokio::test]
async fn module_unverified_prior_touches_nothing() {
    for by_claim in [false, true] {
        let mut old = None;
        let mut x = mx(|d| {
            let m = module(d, "hello", UP_SLEEP);
            leave(d);
            old = Some(stray(d, "echo 0; exec sleep 1000").0);
            hide(d, true);
            vec![m]
        })
        .await;
        let mut old = old.unwrap();
        let pid = old.id() as i32;
        let why = unknown(&x.d, libc::ELOOP);
        x.expect("hello", Failed).await;
        assert_eq!(x.reason("hello"), why);
        assert_eq!(x.m.claim("hello").await.map(drop), Err(ActionError::Io(why.clone())));
        assert_eq!(x.m.reset("hello").await, Err(ActionError::Io(why.clone())));
        x.m.start("hello").await.unwrap();
        x.expect("hello", Failed).await;
        assert_eq!((x.reason("hello"), kept(&x.d), x.count("hello"), alive(pid)), (why, 3, 0, true));
        assert!(old.try_wait().unwrap().is_none());
        hide(&x.d, false);
        if by_claim {
            assert_eq!(x.m.claim("hello").await.map(drop), Err(ActionError::Prior(Failed, survived(pid))));
        } else {
            x.m.start("hello").await.unwrap();
        }
        x.expect("hello", Failed).await;
        assert_eq!((x.reason("hello"), kept(&x.d)), (survived(pid), 3));
        old.kill().unwrap();
        old.wait().unwrap();
        x.expect("hello", Failed).await;
        assert_eq!((x.reason("hello").as_str(), kept(&x.d)), (PRIOR_GONE, 0));
        x.fin().await;
    }
}

// То же у повреждённого: занятие отказывает, а когда проверка проходит — снимает процесс.
// Мутация: `holder` на отказ — «нет», а `sweep` отказ глотает → висит.
#[tokio::test]
async fn broken_unverified_prior_touches_nothing() {
    let mut x = mx(|_| Vec::new()).await;
    leave(&x.d);
    let (mut old, _) = stray(&x.d, "echo 0; exec sleep 1000");
    hide(&x.d, true);
    x.m.adopt(broken_hello()).unwrap();
    x.expect("hello", Failed).await;
    let why = unknown(&x.d, libc::ELOOP);
    assert_eq!(x.reason("hello"), format!("r; {why}"));
    assert_eq!(x.m.claim("hello").await.map(drop), Err(ActionError::Io(why)));
    assert_eq!((kept(&x.d), old.try_wait().unwrap()), (3, None));
    hide(&x.d, false);
    drop(x.m.claim("hello").await.unwrap());
    assert_eq!(old.wait().unwrap().signal(), Some(libc::SIGTERM));
    assert_eq!((x.reason("hello").as_str(), kept(&x.d)), ("r", 0));
    x.fin().await;
}

// Прежний процесс вышел по SIGTERM, но проверить это не вышло: файлы целы, модуль не запущен.
// Мутация: в `evict` отказ проверки — как «держателя нет» → красный.
#[tokio::test]
async fn module_evicted_unverified_keeps_files() {
    let mut old = None;
    let mut x = mx(|d| {
        let m = module(d, "hello", UP_SLEEP);
        leave(d);
        let body = r#"trap 'read x < "$AWGM_MODULE_DIR/cmd"; exit 7' TERM
echo 0; while :; do sleep 1000 & wait; done"#;
        old = Some(stray(d, body).0);
        vec![m]
    })
    .await;
    x.expect("hello", Starting).await;
    hide(&x.d, true);
    x.say("hello", "0").await;
    x.expect("hello", Failed).await;
    assert_eq!(old.unwrap().wait().unwrap().code(), Some(7));
    assert_eq!((x.reason("hello"), kept(&x.d), x.count("hello")), (unknown(&x.d, libc::ELOOP), 3, 0));
    x.fin().await;
}

// Замок свободен, но запись о группе не прочитать (здесь — `EIO` из `/proc/self/mem`): файл
// остаётся следующей попытке. Мутации: `sweep` глотает отказ; запуск без `sweep` → красный.
#[tokio::test]
async fn module_unread_group_keeps_lock_file() {
    let mut x = mx(|d| {
        let m = module(d, "hello", UP_SLEEP);
        leave(d);
        std::os::unix::fs::symlink("/proc/self/mem", d.join("run/mod-hello.lock")).unwrap();
        vec![m]
    })
    .await;
    let why = unknown(&x.d, libc::EIO);
    x.expect("hello", Failed).await;
    assert_eq!((x.reason("hello"), kept(&x.d)), (why.clone(), 3));
    x.m.start("hello").await.unwrap();
    x.expect("hello", Failed).await;
    assert_eq!(x.m.claim("hello").await.map(drop), Err(ActionError::Io(why)));
    assert_eq!((x.count("hello"), kept(&x.d)), (0, 3));
    std::fs::remove_file(x.d.join("run/mod-hello.lock")).unwrap();
    x.m.start("hello").await.unwrap();
    x.expect("hello", Starting).await;
    x.up("hello").await;
    x.fin().await;
}

// Ждать конца процесса нечем (замок здесь — каталог: на запись не открыть): сигнала нет,
// процесс жив. Мутация: сигнал раньше ожидания либо отказ ожидания — как конец процесса →
// красный.
#[tokio::test]
async fn module_unwaitable_prior_not_signalled() {
    let mut old = None;
    let mut x = mx(|d| {
        let m = module(d, "hello", UP_SLEEP);
        leave(d);
        std::fs::create_dir(d.join("run/mod-hello.lock")).unwrap();
        let f = std::fs::File::open(d.join("run/mod-hello.lock")).unwrap();
        let mut cmd = Command::new("sleep");
        cmd.arg("1000").process_group(0);
        // SAFETY: только системные вызовы; `flock` — POD, указатель на живую переменную.
        unsafe {
            cmd.pre_exec(move || {
                let fd = std::os::fd::AsRawFd::as_raw_fd(&f);
                let mut l: libc::flock = std::mem::zeroed();
                l.l_type = libc::F_RDLCK as _;
                if libc::fcntl(fd, libc::F_SETLK, &mut l) < 0 || libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        old = Some(cmd.spawn().unwrap());
        vec![m]
    })
    .await;
    let mut old = old.unwrap();
    x.expect("hello", Starting).await;
    x.expect("hello", Failed).await;
    assert_eq!((x.reason("hello"), kept(&x.d)), (unknown(&x.d, libc::EISDIR), 3));
    old.kill().unwrap();
    assert_eq!(old.wait().unwrap().signal(), Some(libc::SIGKILL), "был SIGTERM");
    drop(x.m.claim("hello").await.unwrap());
    assert_eq!((x.reason("hello").as_str(), x.count("hello")), (PRIOR_GONE, 0));
    x.fin().await;
}

// Остановка ядра, пока ждём прежний процесс: новый не запускается и по «Запустить»,
// пришедшему раньше неё, файлы прежнего сняты, `Stopped` — один раз. Мутации: `begin` без
// проверки `closing` → остановка не кончается, тест висит; без `tidy` в `oust` → каталог на
// месте; `closing` только в очереди → запуск и лишний `Stopped`; `halt` без `closing` →
// ответ `Ok` — красный.
#[tokio::test(start_paused = true)]
async fn module_shutdown_while_orphan_dies() {
    let h = hold();
    let mut old = None;
    let mut x = mx(|d| {
        let m = module(d, "hello", UP_SLEEP);
        fifo(&d.join("hello/term"));
        std::fs::create_dir_all(d.join("run/mod-hello")).unwrap();
        std::fs::write(d.join("run/mod-hello/conf"), "secret").unwrap();
        old = Some(stray(d, r#"trap 'echo t > "$AWGM_MODULE_DIR/term"' TERM; echo 0; while :; do sleep 1000 & wait; done"#));
        vec![m]
    })
    .await;
    let term = read_fifo(x.d.join("hello/term"));
    x.expect("hello", Starting).await;
    assert_eq!(term.await, "t\n");
    let m = x.m.clone();
    let asked = tokio::spawn(async move { tokio::join!(m.stop("hello"), m.start("hello")) });
    tokio::task::yield_now().await;
    let sd = tokio::spawn(x.m.clone().shutdown());
    tokio::time::advance(STOP_BOUND).await;
    sd.await.unwrap();
    assert_eq!(asked.await.unwrap(), (Err(ActionError::Closed), Err(ActionError::Closed)));
    drop(h);
    old.unwrap().0.wait().unwrap();
    assert_eq!(x.count("hello"), 0);
    assert_eq!(x.m.state("hello"), Some(Stopped));
    x.expect("hello", Stopped).await;
    assert!(x.tap.try_recv().is_err(), "лишняя смена состояния");
    assert_eq!(std::fs::read_dir(x.d.join("run")).unwrap().count(), 0);
}
