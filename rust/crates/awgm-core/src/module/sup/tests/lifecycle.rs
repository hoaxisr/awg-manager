//! Тесты прогона модуля: окружение, готовность, падение, остановка.

use super::*;

// П6, §0. Мутации: без `env_clear` → в файле `HOME`; не чистить каталог перед запуском →
// `stale` в списке; не снимать после выхода → каталог на месте — красный.
#[tokio::test]
async fn module_env_and_run_dir() {
    let mut x = mx(|d| {
        std::fs::create_dir_all(d.join("run/mod-hello")).unwrap();
        std::fs::write(d.join("run/mod-hello/stale"), "x").unwrap();
        // Каталог после выхода снят: что в нём было при запуске — в каталог модуля.
        let body = r#"env > "$AWGM_MODULE_DIR/env"
stat -c %a "$AWGM_RUN_DIR" > "$AWGM_MODULE_DIR/mode"
ls -A "$AWGM_RUN_DIR" > "$AWGM_MODULE_DIR/ls"
echo secret > "$AWGM_RUN_DIR/conf""#;
        vec![module(d, "hello", body)]
    })
    .await;
    x.expect("hello", Starting).await;
    x.expect("hello", Stopped).await;
    let d = &x.d;
    let run = d.join("run/mod-hello");
    let s = |p: PathBuf| p.display().to_string();
    let want: BTreeMap<&str, String> = [
        (env::CORE_SOCK, s(d.join("run/core.sock"))),
        (env::MODULE_SOCK, s(d.join("run/mod-hello.sock"))),
        (env::RUN_DIR, s(run.clone())),
        (env::DATA_FILE, s(d.join("data/hello.json"))),
        (env::MODULE_DIR, s(d.join("hello"))),
        (env::CORE_VERSION, crate::VERSION.to_owned()),
        (env::FETCH, s(d.join("awgm-fetch"))),
        ("PATH", std::env::var("PATH").unwrap()),
    ]
    .into();
    let text = std::fs::read_to_string(d.join("hello/env")).unwrap();
    let got: BTreeMap<&str, &str> = text.lines().filter_map(|l| l.split_once('=')).collect();
    for (k, v) in &want {
        assert_eq!(got.get(k), Some(&v.as_str()), "{k}: {text}");
    }
    // Остальное — то, что ставит сам `sh`.
    let extra: Vec<&&str> = got.keys().filter(|k| !want.contains_key(*k) && !["PWD", "SHLVL", "_"].contains(*k)).collect();
    assert!(extra.is_empty(), "{extra:?}");
    assert_eq!(std::fs::read_to_string(d.join("hello/mode")).unwrap(), "700\n");
    assert_eq!(std::fs::read_to_string(d.join("hello/ls")).unwrap(), "");
    assert!(!run.exists());
    x.fin().await;
}

// Мутация: не снимать pid после конца → красный.
#[tokio::test]
async fn module_pid_registered_while_alive() {
    let mut x = mx(|d| vec![module(d, "hello", &format!(r#"echo $$ > "$AWGM_MODULE_DIR/up"; {WAIT_CMD}"#))]).await;
    x.expect("hello", Starting).await;
    let pid = x.up("hello").await;
    assert_eq!(x.m.pid("hello"), Some(pid));
    x.say("hello", "0").await;
    x.expect("hello", Stopped).await;
    assert_eq!(x.m.pid("hello"), None);
    assert!(!alive(pid));
    x.fin().await;
}

// Повторно выданный номер не пройдёт опознание: pid снимается под тем же замком, что и
// подбор, а до подбора номер держит зомби. Мутация: не снимать pid в `reap` → красный.
#[test]
fn module_pid_cleared_with_reap() {
    let mut child = Command::new("sh").args(["-c", "exit 3"]).spawn().unwrap();
    let pid = child.id() as i32;
    let sh = Mutex::new(Shared::new(Some(pid)));
    // SAFETY: `siginfo_t` — POD; waitid с WNOWAIT ждёт выхода, не подбирая.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        assert_eq!(libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT), 0);
    }
    assert!(exited(pid));
    assert!(alive(pid), "зомби держит номер");
    assert_eq!(lock(&sh).pid, Some(pid));
    assert_eq!(reap(&mut child, &sh).and_then(|s| s.code()), Some(3));
    assert_eq!(lock(&sh).pid, None);
    assert!(!alive(pid));
    let mut live = Command::new("sleep").arg("1000").spawn().unwrap();
    assert!(!exited(live.id() as i32));
    live.kill().unwrap();
    live.wait().unwrap();
}

// Мутация: принимать любую версию → `ready("0.0.0")` даёт `Running`, красный.
#[tokio::test]
async fn module_ready_moves_to_running() {
    let mut x = mx(|d| vec![module(d, "hello", WAIT_CMD)]).await;
    x.expect("hello", Starting).await;
    assert_eq!(x.m.ready(&"hello".parse().unwrap(), "0.0.0", CONTRACT).await, Err(ReadyError::VersionMismatch));
    assert_eq!(x.m.state("hello"), Some(Starting));
    x.ready("hello").await;
    assert_eq!(x.m.state("hello"), Some(Running));
    x.expect("hello", Running).await;
    x.fin().await;
}

// Мутация: перезапуск на 78 → после `Starting` снова `Starting`, а не `Failed`; красный.
#[tokio::test]
async fn module_exit_codes() {
    let body = r#"c=$(cat "$AWGM_MODULE_DIR/code")
[ "$c" = 78 ] && echo "E порт 443 занят" >&2
exit "$c""#;
    let mut x = mx(|d| {
        let m = module(d, "hello", body);
        std::fs::write(d.join("hello/code"), "0").unwrap();
        vec![m]
    })
    .await;
    x.expect("hello", Starting).await;
    x.expect("hello", Stopped).await;
    assert_eq!(x.count("hello"), 1);
    let cases = [("78", "порт 443 занят"), ("69", "код 69 без /blocked"), ("75", "компонент потерял поток событий")];
    for (n, (code, reason)) in cases.into_iter().enumerate() {
        std::fs::write(x.d.join("hello/code"), code).unwrap();
        x.m.start("hello").await.unwrap();
        x.expect("hello", Starting).await;
        x.expect("hello", Failed).await;
        assert_eq!(x.reason("hello"), reason);
        assert_eq!(x.count("hello"), n + 2, "{code}: второй запуск");
    }
    x.fin().await;
}

// Мутация: перезапуск без условия `ready` → после второго `kill -9` снова `Starting`
// (3 строки), красный.
#[tokio::test]
async fn module_crash_after_ready_restarts_once() {
    let mut x = mx(|d| vec![module(d, "hello", UP_SLEEP)]).await;
    x.expect("hello", Starting).await;
    let p1 = x.up("hello").await;
    x.ready("hello").await;
    x.expect("hello", Running).await;
    kill(p1, libc::SIGKILL);
    x.expect("hello", Starting).await;
    let p2 = x.up("hello").await;
    assert_eq!(x.count("hello"), 2);
    kill(p2, libc::SIGKILL);
    x.expect("hello", Failed).await;
    assert_eq!(x.reason("hello"), "сигнал 9");
    assert_eq!(x.count("hello"), 2);
    // `ready` нового запуска возвращает кредит.
    x.m.start("hello").await.unwrap();
    x.expect("hello", Starting).await;
    let p3 = x.up("hello").await;
    x.ready("hello").await;
    x.expect("hello", Running).await;
    kill(p3, libc::SIGKILL);
    x.expect("hello", Starting).await;
    x.up("hello").await;
    assert_eq!(x.count("hello"), 4);
    x.fin().await;
}

// Мутация: перезапуск при любом падении → `Starting`, красный.
#[tokio::test]
async fn module_crash_before_ready_fails() {
    let mut x = mx(|d| vec![module(d, "hello", "exit 1")]).await;
    x.expect("hello", Starting).await;
    x.expect("hello", Failed).await;
    assert_eq!(x.reason("hello"), "код 1");
    assert_eq!(x.count("hello"), 1);
    x.fin().await;
}

// Мутации: без срока или срок длиннее → `Failed` не приходит (часы удержаны), тест висит;
// срок короче → строка «не готов» раньше `READY_BOUND`, красный.
#[tokio::test(start_paused = true)]
async fn module_ready_bound_60s() {
    let mut x = mx(|d| vec![module(d, "hello", "exec sleep 1000")]).await;
    x.expect("hello", Starting).await;
    let t0 = Instant::now();
    let pid = x.m.pid("hello").unwrap();
    crate::log::take_lines();
    let h = hold();
    tokio::time::advance(READY_BOUND - Duration::from_millis(1)).await;
    tokio::task::yield_now().await;
    assert!(!crate::log::take_lines().iter().any(|l| l.contains("не готов")));
    tokio::time::advance(Duration::from_millis(1)).await;
    x.expect("hello", Failed).await;
    assert_eq!(t0.elapsed(), READY_BOUND);
    assert_eq!(x.reason("hello"), "не готов за 60 с");
    assert!(!alive(pid));
    drop(h);
    x.fin().await;
}

// Мутация: `kill(pid)` вместо `kill(-pid)` (оба места) → ребёнок жив, `wait_dead` висит.
#[tokio::test(start_paused = true)]
async fn module_stop_sigterm_then_group_kill_after_5s() {
    let body = r#"trap 'echo t > "$AWGM_MODULE_DIR/term"' TERM
sleep 1000 &
echo $! > "$AWGM_MODULE_DIR/up"
while :; do wait; done"#;
    let mut x = mx_term(body).await;
    x.expect("hello", Starting).await;
    // Сразу: иначе `READY_BOUND` истечёт на автопереводе часов.
    x.ready("hello").await;
    x.expect("hello", Running).await;
    let kid = x.up("hello").await;
    let pid = x.m.pid("hello").unwrap();
    // Чтение `term` держит часы до SIGTERM; к его приходу владелец уже взвёл границу.
    let term = read_fifo(x.d.join("hello/term"));
    let t0 = Instant::now();
    let sd = tokio::spawn(x.m.clone().shutdown());
    assert_eq!(term.await, "t\n");
    let h = hold();
    tokio::time::advance(STOP_BOUND).await;
    sd.await.unwrap();
    assert_eq!(t0.elapsed(), STOP_BOUND);
    drop(h);
    assert!(!alive(pid));
    wait_dead(kid).await;
    x.expect("hello", Stopped).await;
}

// Лидер ушёл из своей группы (группу завёл потомок, уже вышедший) и глух к SIGTERM: SIGKILL
// только группе до него не дошёл бы. Мутация: снять `kill(r.pid, SIGKILL)` → остановка не
// кончается, тест висит.
#[tokio::test(start_paused = true)]
async fn module_leader_outside_its_group_killed_by_pid() {
    // SIGTERM закрыт вне `sigsuspend`: иначе он пришёл бы между `up` и ожиданием и пропал.
    let body = r#"exec perl -MPOSIX -e '
my $term = POSIX::SigSet->new(SIGTERM); sigprocmask(SIG_BLOCK, $term);
sub put { open my $f, ">", "$ENV{AWGM_MODULE_DIR}/$_[0]" or die; print $f "$_[1]\n"; close $f }
$SIG{TERM} = sub { put("term", "t") };
my $k = fork; if (!$k) { sleep 1000; exit }
setpgrp($k, $k) and setpgrp(0, $k) or die "setpgrp: $!";
kill 9, $k; waitpid $k, 0;
put("up", $$);
sigsuspend(POSIX::SigSet->new) while 1'"#;
    let mut x = mx_term(body).await;
    x.expect("hello", Starting).await;
    x.ready("hello").await;
    x.expect("hello", Running).await;
    let pid = x.up("hello").await;
    // SAFETY: getpgid(2) без указателей.
    assert_ne!(unsafe { libc::getpgid(pid) }, pid);
    let term = read_fifo(x.d.join("hello/term"));
    let sd = tokio::spawn(x.m.clone().shutdown());
    assert_eq!(term.await, "t\n");
    let h = hold();
    tokio::time::advance(STOP_BOUND).await;
    sd.await.unwrap();
    drop(h);
    assert!(!alive(pid));
    x.expect("hello", Stopped).await;
}

// Остановка ядра: `Shutdown` в очереди владельца раньше, чем модуль, увидевший конец
// потока событий, выходит с 75. Владелец держится (`hold`), пока оба события не готовы.
// Мутация: без `biased;` в цикле владельца выбор случаен — `failed` «потерял поток» в одном
// из 8 прогонов (на замере — красный каждый раз из 3 запусков).
#[tokio::test]
async fn module_core_gone_after_shutdown_is_stopped() {
    let body = r#"echo $$ > "$AWGM_MODULE_DIR/up"; read c < "$AWGM_MODULE_DIR/cmd"; exit "$c""#;
    for _ in 0..8 {
        let mut x = mx(|d| vec![module(d, "hello", body)]).await;
        x.expect("hello", Starting).await;
        x.ready("hello").await;
        x.expect("hello", Running).await;
        let pid = x.up("hello").await;
        let h = x.m.hold("hello");
        let down = x.m.clone().shutdown();
        x.say("hello", "75").await;
        wait_dead(pid).await;
        // Отложенная задача ждёт оборота драйвера: SIGCHLD разослан, у владельца готовы оба.
        tokio::task::yield_now().await;
        drop(h);
        down.await;
        x.expect("hello", Stopped).await;
        assert_eq!(x.info("hello").reason, None);
    }
}

// Review Focus 1, П5. Мутация: группе SIGKILL только по границе → ребёнок жив,
// `wait_dead` висит.
#[tokio::test]
async fn module_group_killed_after_exit() {
    let body = r#"sleep 1000 &
echo $! > "$AWGM_MODULE_DIR/up"
[ -e "$AWGM_MODULE_DIR/stay" ] && while :; do wait; done
exit 0"#;
    let mut x = mx(|d| vec![module(d, "hello", body)]).await;
    x.expect("hello", Starting).await;
    let kid = x.up("hello").await;
    x.expect("hello", Stopped).await;
    wait_dead(kid).await;
    // Упавший после `ready` модуль — то же.
    std::fs::write(x.d.join("hello/stay"), "").unwrap();
    x.m.start("hello").await.unwrap();
    x.expect("hello", Starting).await;
    let kid = x.up("hello").await;
    x.ready("hello").await;
    x.expect("hello", Running).await;
    kill(x.m.pid("hello").unwrap(), libc::SIGKILL);
    x.expect("hello", Starting).await;
    x.up("hello").await;
    wait_dead(kid).await;
    x.fin().await;
}

// R017. Ответ — после конца процесса; код выхода не важен, перезапуска нет. Мутации: ответ
// сразу → процесс жив; `why` не `User` в `on_exit` (общий разбор кода) → `Starting` вместо
// `Stopped` — красный.
#[tokio::test]
async fn module_stop_running_no_restart() {
    let body = r#"trap 'exit 3' TERM
echo $$ > "$AWGM_MODULE_DIR/up"
while :; do sleep 1000 & wait; done"#;
    let mut x = mx(|d| vec![module(d, "hello", body)]).await;
    x.expect("hello", Starting).await;
    let pid = x.up("hello").await;
    x.ready("hello").await;
    x.expect("hello", Running).await;
    assert_eq!(x.m.stop("hello").await, Ok(()));
    assert!(!alive(pid));
    assert_eq!(x.m.state("hello"), Some(Stopped));
    x.expect("hello", Stopped).await;
    assert_eq!(x.count("hello"), 1);
    assert_eq!(x.m.stop("hello").await, Err(ActionError::Conflict(Stopped)));
    assert_eq!(x.m.stop("zz").await, Err(ActionError::NotFound));
    x.m.start("hello").await.unwrap();
    x.expect("hello", Starting).await;
    x.up("hello").await;
    x.fin().await;
}

// R017. Ожидание снято: событие о зависимости модуль не запускает. Мутация: не снимать
// `wait` → второй запуск, красный.
#[tokio::test]
async fn module_stop_waiting_forgets_dependency() {
    let mut x = mx(|d| {
        vec![
            module(d, "base", WAIT_CMD),
            module(d, "hello", WAIT_CMD),
            edit(module(d, "user", WAIT_CMD), |m| m.requires.modules = vec!["base".parse().unwrap()]),
        ]
    })
    .await;
    x.expect("user", Waiting).await;
    x.expect("hello", Starting).await;
    blocked_exit(&x, DepKind::Iface, "Wireguard2").await;
    x.expect("hello", Waiting).await;
    for n in ["hello", "user"] {
        assert_eq!(x.m.stop(n).await, Ok(()));
        x.expect(n, Stopped).await;
    }
    x.ready("base").await;
    x.publish(CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: HookName::IfCreated });
    x.m.sync().await;
    for (n, runs) in [("hello", 1), ("user", 0)] {
        assert_eq!((x.m.state(n), x.count(n)), (Some(Stopped), runs), "{n}");
        assert_eq!(x.info(n).waiting_for, None);
    }
    x.fin().await;
}

// R017. Глухой к SIGTERM, не готов за срок: «Остановить» во время этой остановки — итог
// `stopped`, ответ получают оба просивших. Мутации: не менять `why` → `Failed`; ответ
// только первому → `Closed` у второго — красный.
#[tokio::test(start_paused = true)]
async fn module_stop_joins_running_stop() {
    let h = hold();
    let mut x = mx_term(DEAF).await;
    x.expect("hello", Starting).await;
    x.up("hello").await;
    let term = read_fifo(x.d.join("hello/term"));
    tokio::time::advance(READY_BOUND).await;
    assert_eq!(term.await, "t\n");
    let ask = || {
        let m = x.m.clone();
        tokio::spawn(async move { m.stop("hello").await })
    };
    let (a, b) = (ask(), ask());
    // Обе просьбы у владельца: `sync` встаёт в очередь за ними.
    tokio::task::yield_now().await;
    x.m.sync().await;
    assert!(!a.is_finished() && !b.is_finished());
    tokio::time::advance(STOP_BOUND).await;
    assert_eq!((a.await.unwrap(), b.await.unwrap()), (Ok(()), Ok(())));
    assert_eq!(x.m.state("hello"), Some(Stopped));
    drop(h);
    x.fin().await;
}

// R017. Не готов и глух к SIGTERM: на выход — 5 с от первой просьбы, вторая их не продлевает,
// срок готовности больше не действует. Мутации: `Conflict` из `starting`; SIGKILL сразу →
// `term` не прочитать, тест висит; вторая просьба сдвигает `kill_at` → тест висит; `stop`
// не снимает `deadline` → строка «не готов» — красный.
#[tokio::test(start_paused = true)]
async fn module_stop_starting_bound_5s() {
    let h = hold();
    let mut x = mx_term(DEAF).await;
    x.expect("hello", Starting).await;
    let pid = x.up("hello").await;
    tokio::time::advance(READY_BOUND - Duration::from_millis(1)).await;
    crate::log::take_lines();
    let ask = || {
        let m = x.m.clone();
        tokio::spawn(async move { m.stop("hello").await })
    };
    let term = read_fifo(x.d.join("hello/term"));
    let a = ask();
    assert_eq!(term.await, "t\n");
    tokio::time::advance(STOP_BOUND - Duration::from_millis(1)).await;
    let b = ask();
    tokio::task::yield_now().await;
    x.m.sync().await;
    assert!(alive(pid) && !a.is_finished() && !b.is_finished());
    tokio::time::advance(Duration::from_millis(1)).await;
    assert_eq!((a.await.unwrap(), b.await.unwrap()), (Ok(()), Ok(())));
    assert!(!crate::log::take_lines().iter().any(|l| l.contains("не готов")));
    drop(h);
    x.fin().await;
}

// R017 + R009. «Остановить», пока ждём прежний процесс: новый не запускается, а «Запустить»
// следом запускает один. Мутации: `oust` всегда `true` → лишний запуск; вторая просьба общим путём →
// `Conflict` — красный.
#[tokio::test(start_paused = true)]
async fn module_stop_while_orphan_dies() {
    for again in [false, true] {
        let h = hold();
        let mut old = None;
        let mut x = mx(|d| {
            let m = module(d, "hello", UP_SLEEP);
            fifo(&d.join("hello/term"));
            old = Some(stray(d, r#"trap 'echo t > "$AWGM_MODULE_DIR/term"' TERM; echo 0; while :; do sleep 1000 & wait; done"#));
            vec![m]
        })
        .await;
        let term = read_fifo(x.d.join("hello/term"));
        x.expect("hello", Starting).await;
        assert_eq!(term.await, "t\n");
        let m = x.m.clone();
        let asked = tokio::spawn(async move {
            let stopped = async { tokio::join!(m.stop("hello"), m.stop("hello")) };
            if again { tokio::join!(stopped, m.start("hello")) } else { (stopped.await, Ok(())) }
        });
        tokio::task::yield_now().await;
        tokio::time::advance(STOP_BOUND).await;
        assert_eq!(asked.await.unwrap(), ((Ok(()), Ok(())), Ok(())));
        old.unwrap().0.wait().unwrap();
        x.m.sync().await;
        if again {
            x.up("hello").await;
        }
        assert_eq!(x.count("hello"), usize::from(again));
        assert_eq!(x.m.state("hello"), Some(if again { Starting } else { Stopped }));
        drop(h);
        x.fin().await;
    }
}
