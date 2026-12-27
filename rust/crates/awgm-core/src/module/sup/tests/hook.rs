//! Тесты uninstall-хука.

use super::*;

// Q3. Мутации: запуск без аргумента → сценарий `run`; хук через `set(Starting)` →
// `module.changed` — красный.
#[tokio::test]
async fn hook_runs_bin_with_uninstall_and_env() {
    let hook = r#"echo "$# $1 $AWGM_DATA_FILE" > "$AWGM_MODULE_DIR/args""#;
    let mut x = mx(|d| vec![module(d, "aa", &with_hook("exit 0", hook))]).await;
    x.expect("aa", Starting).await;
    x.expect("aa", Stopped).await;
    let c = x.m.claim("aa").await.unwrap();
    assert_eq!(c.hook().await, Ok(()));
    let want = format!("1 uninstall {}\n", x.d.join("data/aa.json").display());
    assert_eq!(std::fs::read_to_string(x.d.join("aa/args")).unwrap(), want);
    x.m.sync().await;
    assert_eq!((changes(&mut x, "aa"), x.count("aa")), (vec![], 2));
    assert!(!x.d.join("run/mod-aa").exists() && !x.d.join("run/mod-aa.lock").exists());
    drop(c);
    x.fin().await;
}

// Хук опознаётся на `core.sock` как модуль, но состояния не ведёт: ни `ready`, ни `blocked`,
// ни «Остановить» его не касаются, код 69 — обычный отказ. Мутации: pid хука не в реестре;
// `on_ready` без проверки хука; «Остановить» шлёт хуку SIGTERM; код 69 хука разбирается как у
// модуля → красный.
#[tokio::test]
async fn hook_pid_passes_core_sock_identity() {
    let hook = format!(r#"echo $$ > "$AWGM_MODULE_DIR/up"; {WAIT_CMD}"#);
    let mut x = mx(|d| vec![module(d, "aa", &with_hook("exit 0", &hook))]).await;
    x.expect("aa", Starting).await;
    x.expect("aa", Stopped).await;
    let c = x.m.claim("aa").await.unwrap();
    let (r, ()) = tokio::join!(c.hook(), async {
        let pid = x.up("aa").await;
        assert_eq!(x.m.pid("aa"), Some(pid));
        x.ready("aa").await;
        x.blocked("aa", DepKind::Iface, "Wireguard2").await;
        assert_eq!(x.m.stop("aa").await, Err(ActionError::Conflict(Stopped)));
        assert_eq!(x.m.pid("aa"), Some(pid));
        x.say("aa", "69").await;
    });
    assert_eq!(r, Err(HookError::Failed("код 69".into())));
    assert_eq!(x.m.pid("aa"), None);
    assert_eq!((x.m.state("aa"), x.info("aa").waiting_for, changes(&mut x, "aa")), (Some(Stopped), None, vec![]));
    drop(c);
    x.fin().await;
}

// Review Focus 6. Отказ хука состояние не меняет и пишется в журнал. Мутации: причина — всегда
// код; строка `E ` прежнего запуска не забыта; отказ запуска оставляет замок и каталог →
// красный.
#[tokio::test]
async fn hook_nonzero_reports_last_e_line() {
    let hook = r#"[ -e "$AWGM_MODULE_DIR/loud" ] || exit 3
echo "E первая" >&2; echo "E не снял правило" >&2; exit 3"#;
    let mut x = mx(|d| vec![module(d, "aa", &with_hook("echo 'E порт занят' >&2; exit 1", hook))]).await;
    x.expect("aa", Starting).await;
    x.expect("aa", Failed).await;
    let c = x.m.claim("aa").await.unwrap();
    assert_eq!(c.hook().await, Err(HookError::Failed("код 3".into())));
    std::fs::write(x.d.join("aa/loud"), "").unwrap();
    crate::log::take_lines();
    assert_eq!(c.hook().await, Err(HookError::Failed("не снял правило".into())));
    assert!(crate::log::take_lines().contains(&"E модуль aa: хук удаления: не снял правило".to_owned()));
    std::fs::remove_file(x.d.join("aa/run.sh")).unwrap();
    let Err(HookError::Failed(why)) = c.hook().await else { panic!() };
    assert!(why.contains(&x.d.join("aa/run.sh").display().to_string()), "{why}");
    assert!(!x.d.join("run/mod-aa").exists() && !x.d.join("run/mod-aa.lock").exists());
    assert_eq!((x.m.state("aa"), x.reason("aa").as_str(), changes(&mut x, "aa")), (Some(Failed), "код 1", vec![]));
    drop(c);
    x.fin().await;
}

// Мутации: срок не взведён → тест висит; без SIGKILL группе (оба места) → `wait_dead` висит;
// SIGKILL сразу → `term` не прочитать, тест висит.
#[tokio::test(start_paused = true)]
async fn hook_bound_60s_then_group_kill() {
    let h = hold();
    let hook = r#"trap 'echo t > "$AWGM_MODULE_DIR/term"' TERM
sleep 1000 &
echo $! > "$AWGM_MODULE_DIR/up"
while :; do wait; done"#;
    let mut x = mx(|d| {
        let m = module(d, "aa", &with_hook("exit 0", hook));
        fifo(&d.join("aa/term"));
        vec![m]
    })
    .await;
    x.expect("aa", Starting).await;
    x.expect("aa", Stopped).await;
    let c = x.m.claim("aa").await.unwrap();
    let t0 = Instant::now();
    let (r, kid) = tokio::join!(c.hook(), async {
        let kid = x.up("aa").await;
        let pid = x.m.pid("aa").unwrap();
        let term = read_fifo(x.d.join("aa/term"));
        tokio::time::advance(HOOK_BOUND - Duration::from_millis(1)).await;
        x.m.sync().await;
        assert!(!crate::log::take_lines().iter().any(|l| l.contains("не закончил")));
        tokio::time::advance(Duration::from_millis(1)).await;
        assert_eq!(term.await, "t\n");
        assert!(alive(pid) && alive(kid));
        tokio::time::advance(STOP_BOUND).await;
        kid
    });
    assert_eq!(r, Err(HookError::Failed("не закончил за 60 с".into())));
    assert_eq!(t0.elapsed(), HOOK_BOUND + STOP_BOUND);
    wait_dead(kid).await;
    drop((c, h));
    x.fin().await;
}

// Мутация: без границы длины строки → 1 МиБ в хвосте, красный.
#[tokio::test]
async fn hook_stderr_flood_is_bounded() {
    let hook = r"head -c 1048576 /dev/zero | tr '\0' a >&2";
    let mut x = mx(|d| vec![module(d, "aa", &with_hook("echo 'I запуск' >&2", hook))]).await;
    x.expect("aa", Starting).await;
    x.expect("aa", Stopped).await;
    let c = x.m.claim("aa").await.unwrap();
    assert_eq!(c.hook().await, Ok(()));
    assert_eq!(x.info("aa").stderr_tail, ["I запуск".to_owned(), "--- хук удаления ---".to_owned(), "a".repeat(STDERR_LINE_MAX)]);
    drop(c);
    x.fin().await;
}

// Мутации: `Shutdown` не останавливает хук → `shutdown` висит; итог по коду выхода → `Failed`.
#[tokio::test]
async fn hook_shutdown_returns_closed() {
    let mut x = mx(|d| vec![module(d, "aa", &with_hook("exit 0", UP_SLEEP))]).await;
    x.expect("aa", Starting).await;
    x.expect("aa", Stopped).await;
    let c = x.m.claim("aa").await.unwrap();
    let (r, pid) = tokio::join!(c.hook(), async {
        let pid = x.up("aa").await;
        x.m.clone().shutdown().await;
        pid
    });
    assert_eq!((r, alive(pid)), (Err(HookError::Closed), false));
    assert_eq!(c.hook().await, Err(HookError::Closed));
    assert_eq!(x.count("aa"), 2);
}

// Отмена. Брошенный хук остаётся под надзором владельца: до его конца модуль не
// запускается, повторный вызов ждёт тот же процесс, новое занятие его снимает.
// Мутации: `start` без проверки процесса → второй экземпляр или `Failed`; повторный `hook`
// запускает заново → `Failed`; `startable` без оглядки на процесс → `true` при идущем хуке;
// конец брошенного хука без события → `recv` висит — красный.
#[tokio::test]
async fn hook_cancelled_stays_supervised() {
    let hook = format!(r#"echo $$ > "$AWGM_MODULE_DIR/up"; {WAIT_CMD}"#);
    let mut x = mx(|d| vec![module(d, "aa", &with_hook("exit 0", &hook))]).await;
    x.expect("aa", Starting).await;
    x.expect("aa", Stopped).await;
    // Брошен до владельца: не запускался.
    let c = x.m.claim("aa").await.unwrap();
    drop_after_poll(c.hook()).await;
    x.m.sync().await;
    assert_eq!((x.m.pid("aa"), x.count("aa")), (None, 1));
    // Брошен на ходу, вызван снова: итог того же процесса.
    let pid = tokio::select! {
        r = c.hook() => panic!("{r:?}"),
        pid = x.up("aa") => pid,
    };
    assert_eq!(x.m.pid("aa"), Some(pid));
    let (r, ()) = tokio::join!(c.hook(), x.say("aa", "0"));
    assert_eq!((r, x.count("aa")), (Ok(()), 2));
    // Брошены и хук, и занятие.
    let pid = tokio::select! {
        r = c.hook() => panic!("{r:?}"),
        pid = x.up("aa") => pid,
    };
    drop(c);
    assert_eq!(x.m.start("aa").await, Err(ActionError::Conflict(Stopped)));
    assert_eq!((x.m.pid("aa"), alive(pid), x.info("aa").startable), (Some(pid), true, false));
    let c = x.m.claim("aa").await.unwrap();
    assert!(!alive(pid));
    // Брошенный хук кончился сам: панель узнаёт, что модуль снова можно запустить.
    let pid = tokio::select! {
        r = c.hook() => panic!("{r:?}"),
        pid = x.up("aa") => pid,
    };
    drop(c);
    assert_eq!(changes(&mut x, "aa"), []);
    x.say("aa", "0").await;
    let e = x.tap.recv().await.unwrap();
    assert_eq!((&*e, alive(pid), x.info("aa").startable), (&released(), false, true));
    x.fin().await;
}
