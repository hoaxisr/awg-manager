//! Тесты процесса, оставшегося от прошлого запуска ядра.

use super::*;

/// Процесс модуля `hello` от прежнего ядра: `body` под замком, в своей группе; ждёт `up`.
pub(super) fn stray(d: &Path, body: &str) -> (Child, i32) {
    std::fs::create_dir_all(d.join("run")).unwrap();
    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(body).env("AWGM_MODULE_DIR", d.join("hello")).process_group(0).stdout(Stdio::piped());
    let hold = flock::hold(&d.join("run/mod-hello.lock")).unwrap();
    // SAFETY: замыкание пригодно между `fork` и `exec` (см. `hold`).
    unsafe { cmd.pre_exec(hold) };
    let mut c = cmd.spawn().unwrap();
    let mut s = String::new();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(c.stdout.take().unwrap()), &mut s).unwrap();
    (c, s.trim().parse().unwrap())
}

// R009. Исполнитель без окружения и дескриптора замка снят вместе с лидером, глухим к
// SIGTERM. Мутации: без `oust` → SIGTERM не приходит, чтение `term` висит; без SIGKILL по
// границе → тест висит; не снимать файл замка после выхода → красный.
#[tokio::test(start_paused = true)]
async fn module_orphan_killed_before_start() {
    let h = hold();
    let mut old = None;
    let mut x = mx(|d| {
        let m = module(d, "hello", UP_SLEEP);
        let body = r#"trap 'echo t > "$AWGM_MODULE_DIR/term"' TERM
env -i sleep 1000 3>&- 4>&- 5>&- 6>&- 7>&- 8>&- 9>&- >/dev/null & echo $!
while :; do wait; done"#;
        fifo(&d.join("hello/term"));
        old = Some(stray(d, body));
        vec![m]
    })
    .await;
    let (mut old, kid) = old.unwrap();
    let term = read_fifo(x.d.join("hello/term"));
    x.expect("hello", Starting).await;
    assert_eq!(x.m.pid("hello"), None);
    assert_eq!(term.await, "t\n");
    assert_eq!(x.count("hello"), 0, "второй экземпляр при живом первом");
    tokio::time::advance(STOP_BOUND).await;
    x.expect("hello", Starting).await;
    drop(h);
    assert_eq!(old.wait().unwrap().signal(), Some(libc::SIGKILL));
    wait_dead(kid).await;
    let pid = x.up("hello").await;
    assert_eq!(flock::holder(&x.d.join("run/mod-hello.lock")).unwrap(), Some(pid));
    let f = x.d.join("run/mod-hello.lock");
    x.m.clone().shutdown().await;
    assert!(!f.exists(), "каталог ядра не опустеет");
}

// R009: исполнитель остался в группе, лидер вышел сам до старта ядра или по SIGTERM.
// Мутации: без SIGKILL группе в `sweep` или после ожидания в `oust` → `wait_dead` висит.
#[tokio::test]
async fn module_orphan_group_killed_after_leader() {
    for tail in ["", "; wait"] {
        let mut kid = 0;
        let mut old = None;
        let mut x = mx(|d| {
            let m = module(d, "hello", UP_SLEEP);
            let (mut c, k) = stray(d, &format!("sleep 1000 >/dev/null & echo $!{tail}"));
            if tail.is_empty() {
                c.wait().unwrap();
            }
            assert!(alive(k));
            (kid, old) = (k, Some(c));
            vec![m]
        })
        .await;
        x.expect("hello", Starting).await;
        wait_dead(kid).await;
        x.up("hello").await;
        old.unwrap().wait().unwrap();
        x.fin().await;
    }
}

// R009: прежний процесс не снять — второй экземпляр не запускается, файл данных не
// удаляется. Мутации: без `holder` в `spawn_proc` → причина другая; в `reset` → файла нет.
#[tokio::test]
async fn module_held_lock_refuses_start_and_reset() {
    let mut x = mx_stopped("hello", "exit 0").await;
    let (mut old, _) = stray(&x.d, "echo 0; exec sleep 1000");
    std::fs::write(x.d.join("data/hello.json"), "{}").unwrap();
    x.m.start("hello").await.unwrap();
    x.expect("hello", Failed).await;
    assert_eq!(x.reason("hello"), format!("прежний процесс компонента (pid {}) не завершился", old.id()));
    assert_eq!(x.m.reset("hello").await, Err(ActionError::Prior(Failed, survived(old.id() as i32))));
    assert_eq!(x.m.stop("hello").await, Err(ActionError::Conflict(Failed)));
    assert!(x.d.join("data/hello.json").exists());
    old.kill().unwrap();
    old.wait().unwrap();
    x.m.start("hello").await.unwrap();
    x.expect("hello", Starting).await;
    x.expect("hello", Stopped).await;
    x.fin().await;
}

// R009: прежний лидер вне своей группы и глух к SIGTERM. Мутация: без SIGKILL по pid в
// `oust` → тест висит.
#[tokio::test(start_paused = true)]
async fn module_orphan_leader_outside_its_group_killed() {
    let h = hold();
    let mut old = None;
    let mut x = mx(|d| {
        let m = module(d, "hello", UP_SLEEP);
        let body = r#"exec perl -e '
$SIG{TERM} = "IGNORE"; my $k = fork; if (!$k) { sleep 1000; exit }
setpgrp($k, $k) and setpgrp(0, $k) or die "setpgrp: $!";
kill 9, $k; waitpid $k, 0; $| = 1; print "$$\n"; sleep 1000 while 1'"#;
        old = Some(stray(d, body).0);
        vec![m]
    })
    .await;
    x.expect("hello", Starting).await;
    let mut old = old.unwrap();
    tokio::time::advance(STOP_BOUND).await;
    wait_dead(old.id() as i32).await;
    let got = x.next("hello").await;
    old.kill().unwrap();
    old.wait().unwrap();
    assert_eq!(got, Starting, "{}", x.reason("hello"));
    drop(h);
    x.fin().await;
}

// R009 + R017. Прежний процесс не выходит и от SIGKILL: замок держит потомок с общей
// таблицей дескрипторов, вне группы. «Остановить» честно отказывает, файл замка цел, второй
// экземпляр не запускается. Мутации: `tidy` без проверки держателя → файла нет, запуск;
// без `failed` → «Остановить» отвечает `Ok` — красный.
#[tokio::test(start_paused = true)]
async fn module_orphan_unkillable_fails_and_keeps_lock() {
    let h = hold();
    let mut old = None;
    let mut x = mx(|d| {
        let m = module(d, "hello", UP_SLEEP);
        old = Some(stray(d, &unkillable()));
        vec![m]
    })
    .await;
    let (mut old, kid) = old.unwrap();
    let f = x.d.join("run/mod-hello.lock");
    x.expect("hello", Starting).await;
    let m = x.m.clone();
    let asked = tokio::spawn(async move { m.stop("hello").await });
    tokio::task::yield_now().await;
    tokio::time::advance(STOP_BOUND).await;
    // SIGKILL отправлен — вторая граница уже взведена.
    wait_dead(old.id() as i32).await;
    tokio::time::advance(STOP_BOUND).await;
    let got = (x.next("hello").await, asked.await.unwrap(), f.exists(), x.m.start("hello").await, x.next("hello").await);
    kill(kid, libc::SIGKILL);
    wait_dead(kid).await;
    old.wait().unwrap();
    assert_eq!(got, (Failed, Err(ActionError::Conflict(Failed)), true, Ok(()), Failed));
    // Процесс вышел сам: причина сменилась, модуль не запущен.
    x.expect("hello", Failed).await;
    assert_eq!(x.count("hello"), 0);
    x.m.start("hello").await.unwrap();
    x.expect("hello", Starting).await;
    x.up("hello").await;
    drop(h);
    x.fin().await;
}

/// Прежний процесс `hello` не снялся на старте ядра: `failed` с его pid.
async fn stuck_hello(edits: impl FnOnce(&mut Manifest)) -> (Mx, Child, i32) {
    let mut old = None;
    let mut x = mx(|d| {
        let m = edit(module(d, "hello", UP_SLEEP), edits);
        old = Some(stray(d, &unkillable()));
        vec![m]
    })
    .await;
    let (old, kid) = old.unwrap();
    x.expect("hello", Starting).await;
    tokio::task::yield_now().await;
    tokio::time::advance(STOP_BOUND).await;
    wait_dead(old.id() as i32).await;
    tokio::time::advance(STOP_BOUND).await;
    x.expect("hello", Failed).await;
    (x, old, kid)
}

// Прежний процесс не снялся: пока он жив, запуск и занятие отказывают сразу, файл замка не
// трогают и второго ожидания не заводят. Вышел сам — `failed` остаётся, причина говорит, что
// процесса нет, файлов его нет; узнаёт об этом владелец сам, на занятии или на запуске.
// Запущенный процесс держит замок, хотя прежний файл у ядра ещё открыт (здесь — тестом, в
// жизни — потоком `released`). Мутации: `hold` без удаления файла → копия дескриптора,
// закрытая `exec`, сняла замок; `spawn_proc` без проверки держателя → запуск, файл другой;
// `vacate` с `holder` → файлы и причина остались; `spawn_proc` заводит ожидание каждый раз →
// лишний дескриптор; владелец не ждёт конца, смена причины без события → красный или висит.
#[tokio::test(start_paused = true)]
async fn module_after_unkillable_exits_on_its_own() {
    for first in ["event", "claim", "start"] {
        let h = hold();
        let (mut x, mut old, kid) = stuck_hello(|_| {}).await;
        let run = x.d.join("run");
        let f = run.join("mod-hello.lock");
        std::fs::create_dir(run.join("mod-hello")).unwrap();
        std::fs::write(run.join("mod-hello/conf"), "secret").unwrap();
        std::fs::write(run.join("mod-hello.sock"), "").unwrap();
        let prev = std::fs::File::open(&f).unwrap();
        let t0 = Instant::now();
        let started = (x.m.start("hello").await, x.next("hello").await, x.reason("hello"));
        let claimed = x.m.claim("hello").await.map(drop);
        let same = std::fs::metadata(&f).is_ok_and(|m| m.ino() == prev.metadata().unwrap().ino());
        let fds = opened(&f);
        // Просьба — в очереди раньше, чем владелец узнает о конце процесса.
        let held = x.m.hold("hello");
        let m = x.m.clone();
        let asked = tokio::spawn(async move {
            match first {
                "claim" => m.claim("hello").await.map(Some),
                "start" => m.start("hello").await.map(|()| None),
                _ => Ok(None),
            }
        });
        tokio::task::yield_now().await;
        // Ответ на просьбу проверяется до следующего шага владельца.
        let after = x.m.hold("hello");
        kill(kid, libc::SIGKILL);
        wait_dead(kid).await;
        old.wait().unwrap();
        drop(held);
        let asked = asked.await.unwrap();
        assert_eq!(started, (Ok(()), Failed, survived(old.id() as i32)));
        assert_eq!((claimed, same, fds), (Err(ActionError::Prior(Failed, survived(old.id() as i32))), true, 2));
        if first == "event" {
            drop(after);
            x.expect("hello", Failed).await;
        } else if first == "claim" {
            assert_eq!(changes(&mut x, "hello"), [Failed]);
            drop((asked.unwrap(), after));
        } else {
            asked.unwrap();
            x.expect("hello", Starting).await;
            drop(after);
            let pid = x.up("hello").await;
            x.m.sync().await;
            assert_eq!((flock::holder(&f).unwrap(), changes(&mut x, "hello")), (Some(pid), vec![]));
            drop((h, prev));
            x.fin().await;
            continue;
        }
        x.m.sync().await;
        let i = x.info("hello");
        assert_eq!((i.state, x.reason("hello").as_str(), x.code("hello").0, i.startable), (Failed, PRIOR_GONE, ReasonCode::PriorGone, true));
        let left = std::fs::read_dir(&run).unwrap().map(|e| e.unwrap().file_name()).filter(|n| n.to_string_lossy().starts_with("mod-"));
        assert_eq!(left.collect::<Vec<_>>(), Vec::<std::ffi::OsString>::new());
        assert_eq!((x.count("hello"), changes(&mut x, "hello")), (0, vec![]));
        x.m.start("hello").await.unwrap();
        x.expect("hello", Starting).await;
        x.up("hello").await;
        assert_eq!(t0.elapsed(), Duration::ZERO);
        drop((h, prev));
        x.fin().await;
    }
}

// Конец прежнего процесса чужую причину `failed` не меняет. Мутация: `prior` владельца не
// сверяет причину → красный.
#[tokio::test(start_paused = true)]
async fn module_prior_exit_keeps_other_reason() {
    let h = hold();
    let (mut x, mut old, kid) = stuck_hello(|m| m.requires.modules = req("nosuch")).await;
    assert_eq!((x.reason("hello"), x.code("hello")), (survived(old.id() as i32), (ReasonCode::PriorAlive, json!({ "pid": old.id() }))));
    x.m.start("hello").await.unwrap();
    x.expect("hello", Failed).await;
    kill(kid, libc::SIGKILL);
    wait_dead(kid).await;
    old.wait().unwrap();
    drop(x.m.claim("hello").await.unwrap());
    x.m.sync().await;
    assert!(!x.d.join("run/mod-hello.lock").exists());
    assert_eq!((x.reason("hello").as_str(), changes(&mut x, "hello")), ("нет компонента nosuch", vec![]));
    drop(h);
    x.fin().await;
}

/// Файлы прежнего процесса `hello`: сокет и рабочий каталог.
pub(super) fn leave(d: &Path) {
    std::fs::create_dir_all(d.join("run/mod-hello")).unwrap();
    std::fs::write(d.join("run/mod-hello/conf"), "secret").unwrap();
    std::fs::write(d.join("run/mod-hello.sock"), "").unwrap();
}

/// Сколько из них и файла замка на месте.
pub(super) fn kept(d: &Path) -> usize {
    ["mod-hello/conf", "mod-hello.sock", "mod-hello.lock"].iter().filter(|f| d.join("run").join(f).symlink_metadata().is_ok()).count()
}

/// Файл замка не открыть и от root (`ELOOP`): по его пути — ссылка на саму себя. `false` —
/// вернуть прежний.
pub(super) fn hide(d: &Path, on: bool) {
    let (f, aside) = (d.join("run/mod-hello.lock"), d.join("run/aside"));
    if on {
        std::fs::rename(&f, &aside).unwrap();
        std::os::unix::fs::symlink(&f, &f).unwrap();
    } else {
        std::fs::remove_file(&f).unwrap();
        std::fs::rename(&aside, &f).unwrap();
    }
}

/// Причина «не проверить» с путём замка и ответом системы.
pub(super) fn unknown(d: &Path, errno: i32) -> String {
    Left::unknown(&d.join("run/mod-hello.lock"), std::io::Error::from_raw_os_error(errno)).reason().message
}

// Замок с чужим номером (здесь — OFD, `l_pid` = -1): сигнал слать некому, но конца держателя
// ждут и исправный, и повреждённый. Проверка после его конца отказала — файлы целы, причина —
// отказ системы, и следующее занятие её снимает. Мутации: ожидание не заведено (у каждого) или
// причина при отказе не сменилась либо `prior` её не запомнил → висит; `holder` на отказ —
// «нет», а `sweep` отказ глотает → красный или висит.
#[tokio::test]
async fn module_foreign_lock_released_updates_reason() {
    for (sound, hidden) in [(true, false), (true, true), (false, false), (false, true)] {
        let mut own = None;
        let mut x = mx(|d| {
            leave(d);
            let f = std::fs::File::create(d.join("run/mod-hello.lock")).unwrap();
            // SAFETY: `flock` — POD; указатель на живую переменную, дескриптор открыт.
            let rc = unsafe {
                let mut l: libc::flock = std::mem::zeroed();
                l.l_type = libc::F_WRLCK as _;
                libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(&f), libc::F_OFD_SETLK, &mut l)
            };
            assert_eq!(rc, 0);
            own = Some(f);
            if sound { vec![module(d, "hello", UP_SLEEP)] } else { Vec::new() }
        })
        .await;
        if !sound {
            x.m.adopt(broken_hello()).unwrap();
        }
        let text = |why: String| if sound { why } else { format!("r; {why}") };
        x.expect("hello", Failed).await;
        assert_eq!((x.reason("hello"), kept(&x.d)), (text(survived(-1)), 3));
        if hidden {
            hide(&x.d, true);
        }
        drop(own);
        x.expect("hello", Failed).await;
        if hidden {
            let why = unknown(&x.d, libc::ELOOP);
            assert_eq!((x.reason("hello"), kept(&x.d)), (text(why), 3));
            hide(&x.d, false);
            drop(x.m.claim("hello").await.unwrap());
            x.expect("hello", Failed).await;
        }
        assert_eq!((x.reason("hello").as_str(), kept(&x.d)), (if sound { PRIOR_GONE } else { "r" }, 0));
        x.fin().await;
    }
}
