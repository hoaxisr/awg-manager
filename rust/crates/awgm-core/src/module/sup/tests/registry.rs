//! Тесты реестра: приём записей, requires, остановка до первого опроса.

use super::*;

// Модуль, принятый при работающем ядре, живёт как поставленный до старта; занятое имя —
// отказ, второго процесса нет; панель узнаёт о новом. Мутации: `run` без `begin` → `Starting`
// не приходит, тест висит; без проверки имени → вторая запись, `Ok`; без публикации — красный.
#[tokio::test]
async fn registry_adopt_starts_module_like_boot() {
    let mut x = mx(|_| Vec::new()).await;
    let i = module(&x.d, "aa", UP_SLEEP);
    x.adopt(i.clone()).unwrap();
    let added = Event::Invalidated { resource: Resource::Modules.into(), reason: "added".into() };
    assert!(std::iter::from_fn(|| x.tap.try_recv().ok()).any(|e| *e == added));
    x.expect("aa", Starting).await;
    let pid = x.up("aa").await;
    assert_eq!((x.m.pid("aa"), x.count("aa")), (Some(pid), 1));
    assert_eq!(x.adopt(i), Err(ActionError::Conflict(Starting)));
    let bad = |n: &str| Found::Broken(Broken { name: n.parse().unwrap(), version: None, reason: "r".into() });
    assert_eq!(x.m.adopt(bad("aa")), Err(ActionError::Conflict(Starting)));
    assert_eq!((x.m.pid("aa"), x.count("aa")), (Some(pid), 1));
    x.m.adopt(bad("bb")).unwrap();
    let i = module(&x.d, "bb", UP_SLEEP);
    assert_eq!(x.adopt(i), Err(ActionError::Conflict(Failed)));
    x.fin().await;
    assert!(!alive(pid));
}

// Review Focus 3. Остановка объявлена, но ещё не ожидалась: нового процесса уже не будет.
// Мутация: признак ставится после ожидания задач → `Ok`, красный.
#[tokio::test]
async fn registry_closed_refuses_adopt() {
    let mut x = mx(|d| vec![module(d, "hello", UP_SLEEP)]).await;
    x.expect("hello", Starting).await;
    let down = x.m.clone().shutdown();
    let i = module(&x.d, "aa", UP_SLEEP);
    assert_eq!(x.adopt(i), Err(ActionError::Closed));
    down.await;
    assert_eq!((x.count("aa"), x.m.state("aa"), x.m.state("hello")), (0, None, Some(Stopped)));
    assert_eq!(x.m.start("hello").await, Err(ActionError::Closed));
}

/// Смены состояния модуля `name`, уже пришедшие на шину.
pub(super) fn changes(x: &mut Mx, name: &str) -> Vec<ModuleState> {
    std::iter::from_fn(|| x.tap.try_recv().ok())
        .filter_map(|e| match &*e {
            Event::Core(CoreEvent::ModuleChanged { name: n, state }) if n.as_str() == name => Some(*state),
            _ => None,
        })
        .collect()
}

// Остановка вызвана раньше, чем владелец начал: процесса нет и `Starting` нет; процесс от
// прежнего ядра не трогаем — его снимет следующий старт. Мутации: `begin` без проверки
// «закрыт» → запуск; `oust` без неё → `Starting` и SIGTERM прежнему — красный.
#[tokio::test]
async fn shutdown_before_first_poll_starts_nothing() {
    for orphan in [false, true] {
        let mut x = mx(|_| Vec::new()).await;
        let i = module(&x.d, "hello", UP_SLEEP);
        let old = orphan.then(|| stray(&x.d, "echo 0; exec sleep 1000").0);
        x.adopt(i).unwrap();
        x.m.clone().shutdown().await;
        let survived = old.map(|mut c| {
            let alive = c.try_wait().unwrap().is_none();
            c.kill().unwrap();
            c.wait().unwrap();
            alive
        });
        assert_eq!(changes(&mut x, "hello"), [Stopped]);
        assert_eq!((x.count("hello"), survived.unwrap_or(true)), (0, true));
    }
}

// «Запустить» в очереди раньше `Shutdown`, а остановка уже вызвана: отказ, запуска нет.
// Мутация: `start` смотрит только на `closing` → `Ok` и `Starting`, красный.
#[tokio::test]
async fn start_queued_before_shutdown_starts_nothing() {
    let mut x = mx(|d| vec![module(d, "hello", "exit 0")]).await;
    x.expect("hello", Starting).await;
    x.expect("hello", Stopped).await;
    let (tx, rx) = oneshot::channel();
    x.m.tx("hello").unwrap().send(Cmd::Start(tx)).ok().unwrap();
    x.m.clone().shutdown().await;
    assert_eq!(rx.await, Ok(Err(ActionError::Closed)));
    assert_eq!((changes(&mut x, "hello"), x.count("hello")), (vec![], 1));
}

// Мутация: `peer_state` по снимку на момент `spawn` → «нет модуля aa» и после `adopt`, красный.
#[tokio::test]
async fn requires_sees_adopted_peer() {
    let mut x = mx(|d| vec![edit(module(d, "bb", UP_SLEEP), |m| m.requires.modules = req("aa"))]).await;
    x.expect("bb", Failed).await;
    assert_eq!(x.reason("bb"), "нет компонента aa");
    let i = module(&x.d, "aa", UP_SLEEP);
    x.adopt(i).unwrap();
    x.expect("aa", Starting).await;
    x.m.sync().await;
    assert_eq!(x.info("bb").state, Waiting);
    x.expect("bb", Waiting).await;
    assert_eq!(x.info("bb").waiting_for, Some(Dep { kind: DepKind::Module, id: "aa".into() }));
    x.ready("aa").await;
    x.expect("bb", Starting).await;
    x.up("bb").await;
    assert_eq!(x.count("bb"), 1);
    x.fin().await;
}

// Требуемое появилось — модуль встаёт сам, без «Запустить». Мутации: не ждать появления; ждать
// любой модуль, а не названного в причине → лишняя строка; занятый не пропускать → красный.
#[tokio::test]
async fn missing_requires_adopted_wakes() {
    let two = || vec!["aa".parse().unwrap(), "cc".parse().unwrap()];
    let mut x = mx(|d| vec![edit(module(d, "bb", UP_SLEEP), |m| m.requires.modules = two())]).await;
    x.expect("bb", Failed).await;
    assert_eq!((x.reason("bb").as_str(), x.info("bb").startable), ("нет компонента aa", true));
    // Занятый не трогается: идёт его удаление или замена.
    let c = x.m.claim("bb").await.unwrap();
    let i = module(&x.d, "zz", UP_SLEEP);
    x.adopt(i).unwrap();
    x.expect("zz", Starting).await;
    let i = module(&x.d, "aa", UP_SLEEP);
    x.adopt(i).unwrap();
    x.expect("aa", Starting).await;
    x.m.sync().await;
    assert_eq!((x.reason("bb").as_str(), changes(&mut x, "bb")), ("нет компонента aa", vec![]));
    drop(c);
    // Одно появилось, другого всё ещё нет.
    x.ready("aa").await;
    x.m.sync().await;
    assert_eq!((x.info("bb").state, x.reason("bb").as_str()), (Failed, "нет компонента cc"));
    changes(&mut x, "bb");
    x.ready("zz").await;
    x.m.sync().await;
    assert_eq!(changes(&mut x, "bb"), vec![]);
    let i = module(&x.d, "cc", UP_SLEEP);
    x.adopt(i).unwrap();
    x.expect("cc", Starting).await;
    x.m.sync().await;
    assert_eq!(x.info("bb").state, Waiting);
    x.ready("cc").await;
    x.m.sync().await;
    assert_eq!(x.info("bb").state, Starting);
    x.fin().await;
}

// B14. Причина — одной строкой журнала, при вводе записи: отвергнутый повтор её не печатает.
// Мутации: `Stopped` у повреждённой записи; её владелец отвечает `Ok`; `adopt` не
// печатает; печать до проверки имени → красный.
#[tokio::test]
async fn broken_entry_listed_failed() {
    let x = mx(|_| Vec::new()).await;
    let bad = || Found::Broken(Broken { name: "aa".parse().unwrap(), version: None, reason: "файлы компонента повреждены: x".into() });
    crate::log::take_lines();
    x.m.adopt(bad()).unwrap();
    assert_eq!(x.m.adopt(bad()), Err(ActionError::Conflict(Failed)));
    assert_eq!(crate::log::take_lines(), ["E модуль aa: файлы компонента повреждены: x"]);
    let i = x.info("aa");
    assert_eq!((i.state, i.reason.as_deref(), i.startable), (Failed, Some("файлы компонента повреждены: x"), false));
    assert!(i.manifest.is_none() && x.m.manifest("aa").is_none());
    for r in [x.m.start("aa").await, x.m.stop("aa").await, x.m.reset("aa").await] {
        assert_eq!(r, Err(ActionError::Conflict(Failed)));
    }
    assert_eq!(x.m.start("bb").await, Err(ActionError::NotFound));
    x.fin().await;
}

// Мутация: повтор молча заменяет запись → `Ok`, красный.
#[test]
fn registry_repeated_name_refused() {
    let broken = || Found::Broken(Broken { name: "aa".parse().unwrap(), version: None, reason: String::new() });
    let e = Registry::new(vec![broken(), broken()]).err().unwrap();
    assert!(e.contains("aa") && e.contains("дважды"), "{e}");
}

// Право группы читает тот же реестр. Мутация: `Exclusive` со своей копией манифестов на
// момент `new` → `Undeclared` и после `adopt`, красный.
#[tokio::test]
async fn exclusive_reads_registry() {
    let mut x = mx(|_| Vec::new()).await;
    let ex = crate::module::exclusive::Exclusive::new(x.w.store.clone(), x.w.bus.clone(), x.d.join("root"), x.reg.clone());
    let aa: ModuleName = "aa".parse().unwrap();
    assert_eq!(ex.take(&aa).await, Err(crate::module::exclusive::Refusal::Undeclared));
    let decl = awgm_proto::manifest::Exclusive { group: "routing".into(), locks: vec![] };
    let i = edit(module(&x.d, "aa", "exit 0"), |m| m.exclusive = Some(decl));
    x.adopt(i).unwrap();
    ex.take(&aa).await.unwrap();
    assert_eq!(x.w.store.get().exclusive.get("routing"), Some(&aa));
    x.fin().await;
}
