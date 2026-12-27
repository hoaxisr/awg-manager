//! Тесты захвата модуля установщиком.

use super::*;

/// Опросить будущее один раз и бросить: вызвавший ушёл, не дождавшись.
pub(super) async fn drop_after_poll<T>(f: impl Future<Output = T>) {
    tokio::select! {
        biased;
        _ = f => panic!("готово с первого опроса"),
        () = std::future::ready(()) => {}
    }
}

// Review Focus 2. Мутации: `start` не смотрит на занятость → `Ok`; `reset` — то же;
// `startable` в списке без занятости → `true`; `Drop` не отпускает → `Conflict` в конце;
// `Drop` не публикует → красный.
#[tokio::test]
async fn claim_refuses_start_until_released() {
    let mut x = mx(|d| vec![module(d, "aa", UP_SLEEP)]).await;
    x.expect("aa", Starting).await;
    let pid = x.up("aa").await;
    x.ready("aa").await;
    x.expect("aa", Running).await;
    std::fs::write(x.d.join("data/aa.json"), "{}").unwrap();
    let c = x.m.claim("aa").await.unwrap();
    assert!(!alive(pid));
    assert_eq!((x.m.state("aa"), x.m.pid("aa"), x.info("aa").startable), (Some(Stopped), None, false));
    assert_eq!(x.m.claim("aa").await.err(), Some(ActionError::Conflict(Stopped)));
    assert_eq!(x.m.start("aa").await, Err(ActionError::Conflict(Stopped)));
    assert_eq!(x.m.reset("aa").await, Err(ActionError::Conflict(Stopped)));
    x.m.sync().await;
    assert_eq!((x.count("aa"), x.d.join("data/aa.json").exists()), (1, true));
    x.expect("aa", Stopped).await;
    drop(c);
    // Состояние прежнее, `module.changed` нет: о применимости действий говорит инвалидация.
    assert_eq!(*x.tap.try_recv().unwrap(), released());
    x.m.sync().await;
    assert_eq!((x.count("aa"), x.info("aa").startable), (1, true));
    x.m.start("aa").await.unwrap();
    x.expect("aa", Starting).await;
    x.up("aa").await;
    assert_eq!(x.count("aa"), 2);
    assert_eq!(x.m.claim("zz").await.err(), Some(ActionError::NotFound));
    x.fin().await;
}

// П14, R009. `Boot::Held`: прежний процесс снят, запуска нет ни на старте, ни по просьбе, ни после
// отпущенного занятия, а хук удаления идёт. Мутации: `begin()` на старте;
// `claimed` не смотрит на `held`; `Held` пропускает `oust` → красный.
#[tokio::test]
async fn held_ousts_but_never_starts() {
    let x = mx(|_| Vec::new()).await;
    let (mut old, _) = stray(&x.d, "echo 0; exec sleep 1000");
    std::fs::create_dir_all(x.d.join("run/mod-hello")).unwrap();
    let hello = module(&x.d, "hello", "exit 0");
    let dep = |m: &mut Manifest| m.requires.modules = vec!["hello".parse().unwrap()];
    let reg = Registry::of(vec![hello, edit(module(&x.d, "aa", "exit 0"), dep)]);
    let m = crate::module::spawn(reg, paths(&x.d), x.w.bus.clone(), None, Boot::Held);
    m.sync().await;
    assert_eq!(orphan::holder(&x.d.join("run/mod-hello.lock")).unwrap(), None, "процесс не снят");
    old.wait().unwrap();
    for n in ["hello", "aa"] {
        assert_eq!(m.state(n), Some(Stopped));
        assert_eq!(m.start(n).await, Err(ActionError::Conflict(Stopped)));
    }
    let c = m.claim("hello").await.unwrap();
    c.hook().await.unwrap();
    drop(c);
    m.sync().await;
    // Одна строка — хук удаления.
    assert_eq!((m.start("hello").await, x.count("hello"), x.count("aa")), (Err(ActionError::Conflict(Stopped)), 1, 0));
    m.shutdown().await;
    x.fin().await;
}

// То же событие, что запускает ждущий модуль, при `Held` его не запускает. Мутация:
// `launch_after` не смотрит на `held` → процесс есть, красный.
#[tokio::test]
async fn held_event_does_not_launch() {
    let x = mx(|_| Vec::new()).await;
    let me = module(&x.d, "hello", "exit 0");
    for boot in [Boot::Run, Boot::Held] {
        let slot = Arc::new(Slot::new(Found::Ok(me.clone())));
        let (_tx, rx) = mpsc::unbounded_channel();
        let env = Env { paths: Arc::new(paths(&x.d)), bus: x.w.bus.clone(), tunnels: None, boot };
        let mut o = Owner::new(me.clone(), slot, x.reg.clone(), &env, rx);
        o.wait = Some(Wait::Blocked(Dep { kind: DepKind::Iface, id: "Wireguard2".into() }));
        o.on_event(&Event::Core(CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: HookName::IfCreated }));
        assert_eq!((o.run.is_some(), o.wait.is_some()), (boot == Boot::Run, false));
        if let Some(mut r) = o.run.take() {
            r.child.wait().unwrap();
        }
    }
    x.fin().await;
}

// Мутация: `claim` не снимает ожидание → событие о зависимости меняет состояние, красный.
#[tokio::test]
async fn claim_dependency_event_does_not_launch() {
    let mut x = mx(|d| vec![module(d, "hello", WAIT_CMD)]).await;
    x.expect("hello", Starting).await;
    blocked_exit(&x, DepKind::Iface, "Wireguard2").await;
    x.expect("hello", Waiting).await;
    let c = x.m.claim("hello").await.unwrap();
    x.expect("hello", Stopped).await;
    x.publish(CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: HookName::IfCreated });
    x.m.sync().await;
    assert_eq!((changes(&mut x, "hello"), x.count("hello")), (vec![], 1));
    drop(c);
    x.fin().await;
}

// Мутации: `retire` не убирает запись → `Conflict` у `adopt`; не кончает владельца → `retire`
// висит; не публикует `removed` → красный; `claim` не смотрит на «закрыт» → не `Closed`.
#[tokio::test]
async fn claim_retire_removes_entry_and_owner() {
    let mut x = mx(|d| vec![module(d, "aa", UP_SLEEP)]).await;
    x.expect("aa", Starting).await;
    let pid = x.up("aa").await;
    let c = x.m.claim("aa").await.unwrap();
    x.expect("aa", Stopped).await;
    c.retire().await.unwrap();
    let removed = Event::Invalidated { resource: Resource::Modules.into(), reason: "removed".into() };
    assert!(std::iter::from_fn(|| x.tap.try_recv().ok()).any(|e| *e == removed));
    assert!(!alive(pid) && x.m.list().is_empty() && x.reg.manifest("aa").is_none());
    assert_eq!(x.m.start("aa").await, Err(ActionError::NotFound));
    // Имя свободно, файлы сокета, замка и рабочего каталога — уже новой записи.
    let i = edit(module(&x.d, "bb", UP_SLEEP), |m| m.name = "aa".parse().unwrap());
    x.adopt(i).unwrap();
    x.expect("aa", Starting).await;
    let pid = x.up("bb").await;
    assert_eq!(x.m.pid("aa"), Some(pid));
    assert_eq!(orphan::holder(&x.d.join("run/mod-aa.lock")).unwrap(), Some(pid));
    // Остановка ядра: занять и убрать запись нельзя.
    let c = x.m.claim("aa").await.unwrap();
    let down = x.m.clone().shutdown();
    assert_eq!(x.m.claim("aa").await.err(), Some(ActionError::Closed));
    assert_eq!(c.hook().await, Err(HookError::Closed));
    assert_eq!(c.retire().await, Err(ActionError::Closed));
    down.await;
    assert!(x.reg.manifest("aa").is_some());
}

// B14. Мутация: хук повреждённого — отказ → красный.
#[tokio::test]
async fn claim_broken_entry_hook_skipped_retire_removes() {
    let x = mx(|_| Vec::new()).await;
    x.m.adopt(Found::Broken(Broken { name: "aa".parse().unwrap(), version: None, reason: "r".into() })).unwrap();
    let c = x.m.claim("aa").await.unwrap();
    assert_eq!(x.m.claim("aa").await.err(), Some(ActionError::Conflict(Failed)));
    crate::log::take_lines();
    assert_eq!(c.hook().await, Ok(()));
    assert_eq!(crate::log::take_lines(), ["W модуль aa: хук удаления пропущен: файлы компонента повреждены"]);
    assert_eq!((x.m.state("aa"), x.reason("aa").as_str()), (Some(Failed), "r"));
    c.retire().await.unwrap();
    assert!(x.m.list().is_empty());
    x.fin().await;
}

// Файлы сокета и замка у прежнего и нового владельца общие: новый ждёт конца прежнего. После
// `shutdown` запись не меняется. Мутации: не ждать → запуск при живом прежнем; не смотреть на
// «закрыт» → `Ok` — красный.
#[tokio::test(start_paused = true)]
async fn claim_replace_starts_after_old_owner() {
    let h = hold();
    let mut x = mx(|d| vec![module(d, "aa", "exit 0")]).await;
    x.expect("aa", Starting).await;
    x.expect("aa", Stopped).await;
    let i = edit(module(&x.d, "bb", "exit 0"), |m| m.name = "aa".parse().unwrap());
    let c = x.m.claim("aa").await.unwrap();
    let held = x.m.hold("aa");
    c.replace(Found::Ok(i.clone())).await.unwrap();
    // Часы сами двинутся, когда всем задачам нечего делать.
    drop(h);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!((changes(&mut x, "aa"), x.count("bb")), (vec![], 0));
    let h = hold();
    drop(held);
    x.expect("aa", Starting).await;
    x.expect("aa", Stopped).await;
    assert_eq!(x.count("bb"), 1);
    let c = x.m.claim("aa").await.unwrap();
    let down = x.m.clone().shutdown();
    assert_eq!(c.replace(Found::Ok(i)).await, Err(ActionError::Closed));
    down.await;
    assert_eq!((changes(&mut x, "aa"), x.count("bb")), (vec![], 1));
    drop(h);
}

// Без процесса занятие состояния не меняет: причина `failed` и `outdated` нужны панели, если
// удаление не вышло. Мутация: всегда `Stopped` → красный.
#[tokio::test]
async fn claim_keeps_failed_and_outdated() {
    let mut x = mx(|d| vec![module(d, "aa", "exit 1"), edit(module(d, "bb", "exit 0"), |m| m.version = "0.1".into())]).await;
    x.expect("aa", Starting).await;
    x.expect("aa", Failed).await;
    x.expect("bb", Outdated).await;
    for (n, want) in [("aa", Failed), ("bb", Outdated)] {
        drop(x.m.claim(n).await.unwrap());
        assert_eq!(x.m.state(n), Some(want), "{n}");
        assert_eq!(changes(&mut x, n), [], "{n}");
    }
    assert_eq!(x.reason("aa"), "код 1");
    x.fin().await;
}

// Процесс модуля, который не снять, держит замок: «процесса нет» неправда. Мутация: без
// проверки держателя → `Ok`, красный.
#[tokio::test]
async fn claim_refused_while_old_process_holds_lock() {
    let mut x = mx(|d| vec![module(d, "hello", "exit 0")]).await;
    x.expect("hello", Starting).await;
    x.expect("hello", Stopped).await;
    let (mut old, _) = stray(&x.d, "echo 0; exec sleep 1000");
    assert_eq!(x.m.claim("hello").await.err(), Some(ActionError::Prior(Stopped, survived(old.id() as i32))));
    old.kill().unwrap();
    old.wait().unwrap();
    // Отказ занятым не оставил.
    drop(x.m.claim("hello").await.unwrap());
    x.fin().await;
}

// Занят, пока снимается процесс прежнего ядра: ответ — когда его нет, запуска нет. Мутация:
// запуск после `oust` без оглядки на команды → `Starting` вторично, красный.
#[tokio::test]
async fn claim_during_oust_launches_nothing() {
    let mut old = None;
    let mut x = mx(|d| {
        let m = module(d, "hello", UP_SLEEP);
        // На SIGTERM выходит, только когда занятие уже в очереди владельца (`say`).
        let body = r#"trap 'read c < "$AWGM_MODULE_DIR/cmd"; exit "$c"' TERM
sleep 1000 >/dev/null & echo 0
while :; do wait; done"#;
        old = Some(stray(d, body).0);
        vec![m]
    })
    .await;
    x.expect("hello", Starting).await;
    let (c, ()) = tokio::join!(x.m.claim("hello"), x.say("hello", "7"));
    let c = c.unwrap();
    assert_eq!(old.unwrap().wait().unwrap().code(), Some(7));
    x.m.sync().await;
    assert_eq!((changes(&mut x, "hello"), x.count("hello")), (vec![Stopped], 0));
    drop(c);
    x.fin().await;
}

// Занят раньше, чем владелец начал: запуска нет. Мутация: запуск без проверки занятости →
// `Starting`, красный.
#[tokio::test]
async fn claim_before_first_poll_launches_nothing() {
    let mut x = mx(|_| Vec::new()).await;
    let i = module(&x.d, "aa", UP_SLEEP);
    x.adopt(i).unwrap();
    let c = x.m.claim("aa").await.unwrap();
    assert_eq!((changes(&mut x, "aa"), x.count("aa")), (vec![Stopped], 0));
    drop(c);
    x.m.sync().await;
    assert_eq!((changes(&mut x, "aa"), x.count("aa")), (vec![], 0));
    x.fin().await;
}

// Отмена раньше, чем просьбу взял владелец: модуль работает как работал — упавший
// перезапущен. Мутация: брошенная просьба исполняется → `Stopped`, красный.
#[tokio::test]
async fn claim_cancelled_before_owner_changes_nothing() {
    let body = format!(r#"echo $$ > "$AWGM_MODULE_DIR/up"; {WAIT_CMD}"#);
    let mut x = mx(|d| vec![module(d, "aa", &body)]).await;
    x.expect("aa", Starting).await;
    x.up("aa").await;
    x.ready("aa").await;
    x.expect("aa", Running).await;
    drop_after_poll(x.m.claim("aa")).await;
    x.m.sync().await;
    x.say("aa", "3").await;
    x.expect("aa", Starting).await;
    x.up("aa").await;
    x.fin().await;
}

// Остановка ядра, вызванная, пока ждали владельца, — «закрыт», а не занятый модуль и не
// убранная запись. Мутации: `claim` без проверки после ожидания → `Ok`; `retire` без
// проверки под замком реестра → `Ok`, записи нет — красный.
#[tokio::test]
async fn claim_and_retire_see_shutdown_after_wait() {
    for retire in [false, true] {
        let mut x = mx(|d| vec![module(d, "aa", "exit 0")]).await;
        x.expect("aa", Starting).await;
        x.expect("aa", Stopped).await;
        let m = x.m.clone();
        let mut f: std::pin::Pin<Box<dyn Future<Output = Result<(), ActionError>>>> = if retire {
            Box::pin(m.claim("aa").await.unwrap().retire())
        } else {
            Box::pin(async move { m.claim("aa").await.map(drop) })
        };
        drop_after_poll(&mut f).await;
        // Владелец ответил, ответ ещё не прочитан.
        x.m.sync().await;
        let down = x.m.clone().shutdown();
        assert_eq!(f.await, Err(ActionError::Closed), "retire: {retire}");
        down.await;
        assert_eq!(x.m.state("aa"), Some(Stopped));
    }
}

// Имя освобождается, когда прежнего процесса нет: иначе его уборка снесла бы сокет и замок
// новой записи. Мутация: `retire` не ждёт брошенного хука → `adopt` проходит, красный.
#[tokio::test]
async fn claim_retire_keeps_name_until_hook_gone() {
    let hook = r#"trap 'read c < "$AWGM_MODULE_DIR/cmd"; exit "$c"' TERM
echo $$ > "$AWGM_MODULE_DIR/up"
while :; do sleep 1000 & wait; done"#;
    let mut x = mx(|d| vec![module(d, "aa", &with_hook("exit 0", hook))]).await;
    x.expect("aa", Starting).await;
    x.expect("aa", Stopped).await;
    let c = x.m.claim("aa").await.unwrap();
    let pid = tokio::select! {
        r = c.hook() => panic!("{r:?}"),
        pid = x.up("aa") => pid,
    };
    let i = module(&x.d, "bb", "exit 0");
    let i = edit(i, |m| m.name = "aa".parse().unwrap());
    let (r, ()) = tokio::join!(c.retire(), async {
        x.m.sync().await;
        assert_eq!(x.m.adopt(Found::Ok(i.clone())), Err(ActionError::Conflict(Stopped)));
        assert!(alive(pid));
        x.say("aa", "0").await;
    });
    assert_eq!((r, alive(pid), x.m.list().len()), (Ok(()), false, 0));
    x.m.adopt(Found::Ok(i)).unwrap();
    x.fin().await;
}

// Отмена посреди остановки: она доводится до конца, занятым модуль не остаётся. Мутация:
// занятость снимает только выданный `Claim` → `Conflict` у `start`, красный.
#[tokio::test(start_paused = true)]
async fn claim_cancelled_midway_stops_and_frees() {
    let h = hold();
    let mut x = mx_term(DEAF).await;
    x.expect("hello", Starting).await;
    let pid = x.up("hello").await;
    x.ready("hello").await;
    x.expect("hello", Running).await;
    let term = read_fifo(x.d.join("hello/term"));
    let m = x.m.clone();
    let t = tokio::spawn(async move { m.claim("hello").await.map(drop) });
    assert_eq!(term.await, "t\n");
    t.abort();
    assert!(t.await.unwrap_err().is_cancelled());
    tokio::time::advance(STOP_BOUND).await;
    x.expect("hello", Stopped).await;
    assert!(!alive(pid));
    x.m.start("hello").await.unwrap();
    x.expect("hello", Starting).await;
    x.up("hello").await;
    kill(x.m.pid("hello").unwrap(), libc::SIGKILL);
    x.expect("hello", Failed).await;
    drop(h);
    x.fin().await;
}

// Отмена. `retire`, брошенный до владельца, ничего не убрал и модуль отпустил. Мутация:
// `Drop` не отпускает после отменённого `retire` → `Conflict`, красный.
#[tokio::test]
async fn claim_retire_cancelled_keeps_entry() {
    let mut x = mx(|d| vec![module(d, "aa", "exit 0")]).await;
    x.expect("aa", Starting).await;
    x.expect("aa", Stopped).await;
    let c = x.m.claim("aa").await.unwrap();
    drop_after_poll(c.retire()).await;
    assert_eq!(x.m.state("aa"), Some(Stopped));
    x.m.start("aa").await.unwrap();
    x.expect("aa", Starting).await;
    x.expect("aa", Stopped).await;
    x.fin().await;
}
