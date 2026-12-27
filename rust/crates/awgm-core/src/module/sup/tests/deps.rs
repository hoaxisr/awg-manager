//! Тесты ожидания зависимостей (blocked).

use super::*;

fn create_body(name: &str) -> Value {
    json!({
        "name": name, "backend": "nativewg", "defaultRoute": false, "wan": "auto",
        "interface": {"privateKey": "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=", "addresses": ["10.0.0.2/32"], "mtu": 1420, "dns": [],
            "awg": {"qlen": 0, "jc": 0, "jmin": 0, "jmax": 0, "s1": 0, "s2": 0, "s3": 0, "s4": 0,
                    "h1": "", "h2": "", "h3": "", "h4": ""}},
        "peer": {"publicKey": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=", "endpoint": "192.0.2.1:51820", "allowedIps": ["0.0.0.0/0"]}
    })
}

const A: &str = "t-aaaaaa";

/// `conf` интерфейса туннеля `A` (`Wireguard2`): в фейке и хуком в карте.
fn conf(x: &Mx, level: &str) {
    let state = if level == "running" { "up" } else { "down" };
    x.f.set_iface("Wireguard2", json!({"state": state, "summary": {"layer": {"conf": level}}, "conf-layer": level}));
    let h = Hook {
        kind: HookKind::IfLayerChanged,
        id: "Wireguard2".into(),
        system_name: "nwg2".into(),
        layer: "conf".into(),
        level: level.into(),
        address: String::new(),
    };
    x.w.ndms.ifaces().apply(h);
}

/// `mx` с модулями `names` и выключенным nativewg-туннелем `A`, чей интерфейс поднят.
async fn mx_tunnel(names: &[&str]) -> Mx {
    let f = FakeNdms::start(KN1810).await;
    f.set_iface("Wireguard2", json!({"description": "tun [awgm:t-aaaaaa]", "state": "up", "summary": {"layer": {"conf": "running"}}, "conf-layer": "running"}));
    let mut data = CoreData::default();
    record::create(&mut data, A.parse().unwrap(), serde_json::from_value::<TunnelCreate>(create_body("tun")).unwrap(), None, 1).unwrap();
    let mut seed = serde_json::to_value(&data).unwrap();
    seed["tunnels"][A]["owned"] = json!({"link": {"backend": "nativewg", "ndms": "Wireguard2", "kernel": "nwg2"}});
    let d = TmpDir::new("mod");
    let mods = names.iter().map(|n| module(&d, n, WAIT_CMD)).collect();
    let p = paths(&d);
    mx_on(f, d, Some(seed), p, mods).await
}

/// Ждёт и запускается: `iface` — только свой хук; `module` — его `running`; `tunnel` —
/// включён и `conf: running` без рукопожатия; события о неизвестном и удалённом туннеле
/// не ломают ожидание. Мутации: запуск на любой хук → красный; `tunnel` по
/// `state == running` → последний случай висит.
#[tokio::test]
async fn module_blocked_then_dependency_event_starts() {
    let id: TunnelId = A.parse().unwrap();
    let mut x = mx_tunnel(&["hello"]).await;
    let changed = |n: &str, h| CoreEvent::IfaceChanged { id: n.into(), hook: h };

    x.expect("hello", Starting).await;
    x.blocked("hello", DepKind::Iface, "Wireguard2").await;
    x.say("hello", "69").await;
    x.expect("hello", Waiting).await;
    let i = x.info("hello");
    assert_eq!(i.waiting_for, Some(Dep { kind: DepKind::Iface, id: "Wireguard2".into() }));
    assert!(i.startable);
    x.publish(changed("Wireguard3", HookName::IfLayerChanged));
    x.m.sync().await;
    assert_eq!((x.m.state("hello"), x.count("hello")), (Some(Waiting), 1));
    x.publish(changed("Wireguard2", HookName::IfLayerChanged));
    x.expect("hello", Starting).await;

    x.blocked("hello", DepKind::Module, "ro").await;
    x.say("hello", "69").await;
    x.expect("hello", Waiting).await;
    x.publish(CoreEvent::ModuleChanged { name: "ro".parse().unwrap(), state: Stopped });
    x.publish(CoreEvent::ModuleChanged { name: "other".parse().unwrap(), state: Running });
    x.m.sync().await;
    assert_eq!((x.m.state("hello"), x.count("hello")), (Some(Waiting), 2));
    x.publish(CoreEvent::ModuleChanged { name: "ro".parse().unwrap(), state: Running });
    x.expect("hello", Starting).await;

    // Туннель выключен (интерфейс поднят).
    x.blocked("hello", DepKind::Tunnel, A).await;
    x.say("hello", "69").await;
    x.expect("hello", Waiting).await;
    x.publish(CoreEvent::TunnelChanged { id: id.clone() });
    x.publish(CoreEvent::TunnelChanged { id: "t-zzzzzz".parse().unwrap() });
    x.publish(CoreEvent::TunnelDeleted { id: id.clone() });
    x.m.sync().await;
    assert_eq!((x.m.state("hello"), x.count("hello")), (Some(Waiting), 3));
    // Включён, запись NDMS `disabled`.
    conf(&x, "disabled");
    let rid = id.clone();
    x.w.store.update(move |d| record::set_enabled(d, &rid, true)).await.unwrap();
    x.publish(CoreEvent::TunnelChanged { id: id.clone() });
    x.m.sync().await;
    assert_eq!((x.m.state("hello"), x.count("hello")), (Some(Waiting), 3));
    // Включён и `conf: running`, рукопожатия нет.
    conf(&x, "running");
    assert_eq!(x.t.view(&id).await.unwrap().observed.state, State::Starting);
    x.publish(CoreEvent::TunnelChanged { id: id.clone() });
    x.expect("hello", Starting).await;
    x.say("hello", "0").await;
    x.expect("hello", Stopped).await;
    assert_eq!(x.count("hello"), 4);
    x.fin().await;
}

/// `/blocked` о зависимости; ответ проверки разобран до выхода с 69.
pub(super) async fn blocked_exit(x: &Mx, kind: DepKind, id: &str) {
    x.blocked("hello", kind, id).await;
    x.m.sync().await;
    x.say("hello", "69").await;
}

// Туннель поднят, но модулю мало (ждёт рукопожатия): запуск по состоянию — один, дальше —
// по событию о туннеле, по одному на событие. Право на него возвращают `ready`, «Запустить»
// и событие между запуском и `/blocked`; другая зависимость — нет. Мутации: не помечать
// `spent` → `Starting` вместо `Waiting` (горячий цикл); не снимать его в `on_ready`,
// `start`, `renew` → `Waiting` вместо `Starting`; снимать при другой зависимости, по
// событию в `waiting` или после `/blocked` → `Starting` вместо `Waiting` — красный; считать событие состоянием →
// запуска по событию нет, тест висит.
#[tokio::test]
async fn module_blocked_on_met_tunnel_starts_once_then_by_event() {
    let mut x = mx_tunnel(&["hello"]).await;
    x.t.sync().await;
    let id: TunnelId = A.parse().unwrap();
    x.w.store.update(move |d| record::set_enabled(d, &id, true)).await.unwrap();
    let changed = || CoreEvent::TunnelChanged { id: A.parse().unwrap() };
    x.expect("hello", Starting).await;
    blocked_exit(&x, DepKind::Tunnel, A).await;
    x.expect("hello", Starting).await;
    blocked_exit(&x, DepKind::Tunnel, A).await;
    x.expect("hello", Waiting).await;
    x.m.sync().await;
    assert_eq!((x.m.state("hello"), x.count("hello")), (Some(Waiting), 2));
    // Событие — ещё один запуск; права на запуск по состоянию оно не возвращает.
    x.publish(changed());
    x.expect("hello", Starting).await;
    blocked_exit(&x, DepKind::Tunnel, A).await;
    x.expect("hello", Waiting).await;
    x.m.sync().await;
    assert_eq!((x.m.state("hello"), x.count("hello")), (Some(Waiting), 3));
    // Событие после `/blocked`, до выхода.
    x.publish(changed());
    x.expect("hello", Starting).await;
    x.blocked("hello", DepKind::Tunnel, A).await;
    x.m.sync().await;
    x.publish(changed());
    x.m.sync().await;
    x.say("hello", "69").await;
    x.expect("hello", Starting).await;
    // Такое событие уже запустило модуль: права на запуск по состоянию не возвращает.
    blocked_exit(&x, DepKind::Tunnel, A).await;
    x.expect("hello", Waiting).await;
    x.publish(changed());
    x.expect("hello", Starting).await;
    // `ready`.
    x.ready("hello").await;
    x.expect("hello", Running).await;
    blocked_exit(&x, DepKind::Tunnel, A).await;
    x.expect("hello", Starting).await;
    // Другая зависимость права не возвращает.
    blocked_exit(&x, DepKind::Iface, "Wireguard9").await;
    x.expect("hello", Waiting).await;
    x.publish(CoreEvent::IfaceChanged { id: "Wireguard9".into(), hook: HookName::IfCreated });
    x.expect("hello", Starting).await;
    blocked_exit(&x, DepKind::Tunnel, A).await;
    x.expect("hello", Waiting).await;
    // «Запустить».
    x.m.start("hello").await.unwrap();
    x.expect("hello", Starting).await;
    blocked_exit(&x, DepKind::Tunnel, A).await;
    x.expect("hello", Starting).await;
    // Событие между запуском и `/blocked` — ещё один немедленный запуск, один.
    x.publish(changed());
    x.m.sync().await;
    blocked_exit(&x, DepKind::Tunnel, A).await;
    x.expect("hello", Starting).await;
    blocked_exit(&x, DepKind::Tunnel, A).await;
    x.expect("hello", Waiting).await;
    assert_eq!(x.count("hello"), 11);
    x.fin().await;
}

// Модуль чередует две выполненные зависимости: немедленный запуск — один на каждую.
// Мутация: помнить только последнюю (`spent.clear()` перед `push`) → `Starting` вместо
// `Waiting`, красный.
#[tokio::test]
async fn module_blocked_alternating_met_dependencies_is_finite() {
    let mut x = mx_tunnel(&["hello", "ro"]).await;
    x.t.sync().await;
    let id: TunnelId = A.parse().unwrap();
    x.w.store.update(move |d| record::set_enabled(d, &id, true)).await.unwrap();
    x.expect("ro", Starting).await;
    x.ready("ro").await;
    x.expect("ro", Running).await;
    x.expect("hello", Starting).await;
    x.m.sync().await;
    blocked_exit(&x, DepKind::Tunnel, A).await;
    x.expect("hello", Starting).await;
    blocked_exit(&x, DepKind::Module, "ro").await;
    x.expect("hello", Starting).await;
    blocked_exit(&x, DepKind::Tunnel, A).await;
    x.expect("hello", Waiting).await;
    // Событие запускает один раз; вторая зависимость тоже уже потрачена.
    x.publish(CoreEvent::TunnelChanged { id: A.parse().unwrap() });
    x.expect("hello", Starting).await;
    blocked_exit(&x, DepKind::Module, "ro").await;
    x.expect("hello", Waiting).await;
    // `running` модуля между запуском и `/blocked` право возвращает — как у туннеля.
    x.m.start("hello").await.unwrap();
    x.expect("hello", Starting).await;
    blocked_exit(&x, DepKind::Module, "ro").await;
    x.expect("hello", Starting).await;
    x.publish(CoreEvent::ModuleChanged { name: "ro".parse().unwrap(), state: Running });
    x.expect("ro", Running).await;
    x.m.sync().await;
    blocked_exit(&x, DepKind::Module, "ro").await;
    x.expect("hello", Starting).await;
    x.say("hello", "0").await;
    x.expect("hello", Stopped).await;
    assert_eq!(x.count("hello"), 7);
    x.fin().await;
}

// Зависимость потрачена, её проверка по состоянию в полёте, приходит событие: запуск — по
// проверке события. Мутация: `again` всегда `State` → запуска нет, красный.
#[tokio::test]
async fn module_event_during_state_check_starts() {
    let x = mx_tunnel(&[]).await;
    let id: TunnelId = A.parse().unwrap();
    x.w.store.update(move |d| record::set_enabled(d, &id, true)).await.unwrap();
    let me = module(&x.d, "hello", "exit 0");
    let slot = Arc::new(Slot::new(Found::Ok(me.clone())));
    let (_tx, rx) = mpsc::unbounded_channel();
    let env = Env { paths: Arc::new(paths(&x.d)), bus: x.w.bus.clone(), tunnels: Some(x.t.clone()), boot: Boot::Run };
    let mut o = Owner::new(me, slot, x.reg.clone(), &env, rx);
    let dep = Dep { kind: DepKind::Tunnel, id: A.into() };
    o.spent.push(dep.clone());
    o.wait = Some(Wait::Blocked(dep.clone()));
    o.check(dep, Met::State);
    o.on_event(&Event::Core(CoreEvent::TunnelChanged { id: A.parse().unwrap() }));
    for started in [false, true] {
        assert!(o.run.is_none());
        let (dep, up) = o.checks.join_next().await.unwrap().unwrap();
        assert!(up);
        o.checked(&dep, up);
        assert_eq!(o.run.is_some(), started);
    }
    o.run.take().unwrap().child.wait().unwrap();
    x.fin().await;
}

// Пока проверка туннеля в полёте, события о нём новых не заводят, но и не теряются: после
// ответа — ещё одна. Мутации: без поиска в `flying` → 100 задач; без `again` → второй
// проверки нет — красный.
#[tokio::test]
async fn module_tunnel_checks_do_not_pile_up() {
    let x = mx(|_| Vec::new()).await;
    let me = module(&x.d, "hello", "exit 0");
    let slot = Arc::new(Slot::new(Found::Ok(me.clone())));
    let (_tx, rx) = mpsc::unbounded_channel();
    let env = Env { paths: Arc::new(paths(&x.d)), bus: x.w.bus.clone(), tunnels: Some(x.t.clone()), boot: Boot::Run };
    let mut o = Owner::new(me, slot, x.reg.clone(), &env, rx);
    // Такого туннеля нет: ответ — «не поднят».
    o.wait = Some(Wait::Blocked(Dep { kind: DepKind::Tunnel, id: A.into() }));
    let e = Event::Core(CoreEvent::TunnelChanged { id: A.parse().unwrap() });
    (0..100).for_each(|_| o.on_event(&e));
    assert_eq!(o.checks.len(), 1);
    for left in [1, 0] {
        let (dep, up) = o.checks.join_next().await.unwrap().unwrap();
        assert!(!up);
        o.checked(&dep, up);
        assert_eq!(o.checks.len(), left);
    }
    x.fin().await;
}

// П7. Мутации: не читать состояние `module` при `/blocked` → `Waiting`; не помечать `spent`
// → второй выход снова даёт `Starting` — красный.
#[tokio::test]
async fn module_blocked_dependency_already_running_starts_at_exit() {
    let mut x = mx(|d| vec![module(d, "hello", WAIT_CMD), module(d, "ro", WAIT_CMD)]).await;
    x.expect("ro", Starting).await;
    x.ready("ro").await;
    x.expect("ro", Running).await;
    x.expect("hello", Starting).await;
    // `running` модуля `ro` разобран владельцем: дальше — только прочитанное состояние.
    x.m.sync().await;
    x.blocked("hello", DepKind::Module, "ro").await;
    x.say("hello", "69").await;
    x.expect("hello", Starting).await;
    x.blocked("hello", DepKind::Module, "ro").await;
    x.say("hello", "69").await;
    x.expect("hello", Waiting).await;
    assert_eq!(x.count("hello"), 2);
    x.publish(CoreEvent::ModuleChanged { name: "ro".parse().unwrap(), state: Running });
    x.expect("hello", Starting).await;
    x.say("hello", "0").await;
    x.expect("hello", Stopped).await;
    assert_eq!(x.count("hello"), 3);
    x.fin().await;
}

// П16. Мутация: запускать `user` сразу → первое событие `user` — `Starting`, красный.
#[tokio::test]
async fn module_requires_order() {
    let mut x = mx(|d| {
        vec![
            module(d, "base", WAIT_CMD),
            edit(module(d, "user", WAIT_CMD), |m| m.requires.modules = req("base")),
            edit(module(d, "lost", WAIT_CMD), |m| m.requires.modules = req("nosuch")),
        ]
    })
    .await;
    x.expect("base", Starting).await;
    x.expect("user", Waiting).await;
    let i = x.info("user");
    assert_eq!(i.state, Waiting);
    assert_eq!(i.waiting_for, Some(Dep { kind: DepKind::Module, id: "base".into() }));
    assert!(!i.startable);
    assert_eq!(x.m.start("user").await, Err(ActionError::Conflict(Waiting)));
    assert_eq!(x.count("user"), 0);
    x.expect("lost", Failed).await;
    assert_eq!(x.reason("lost"), "нет компонента nosuch");
    x.ready("base").await;
    x.expect("base", Running).await;
    x.expect("user", Starting).await;
    // Счётчик записан до чтения `cmd`: после ответа на `say`.
    x.say("user", "0").await;
    x.expect("user", Stopped).await;
    assert_eq!(x.count("user"), 1);
    x.fin().await;
}
