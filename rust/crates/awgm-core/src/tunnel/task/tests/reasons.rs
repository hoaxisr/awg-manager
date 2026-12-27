//! Режим старта kernel, B21 и таблица причин (Q3).

use super::*;

// --- Режим старта kernel (ревью I3) ---

// Мутация: всегда `Adopt` / всегда `Cold` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i3_start_mode_table() {
    let up_map = map_from_fixture(KN1810);
    let wan_up = |x: &Fx| x.wan.lock().unwrap().update(&up_map, &BTreeSet::new(), &|_| Some("eth3".into()));
    let wan_none = |x: &Fx| *x.wan.lock().unwrap() = WanModel::default();
    let link = |verb: &str| format!("{IP} link {verb} dev opkgtun3");

    // Живое amneziawg, причина `WanDown`, `Wan(Up)` → сверка без пересоздания.
    let mut x = fx(Be::K, "disabled", Some("amneziawg"), |_| {}).await;
    wan_none(&x);
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    assert_eq!((x.reason(), x.sent()), (Some(Reason::WanDown), (0, 0)));
    wan_up(&x);
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    let lines = x.lines();
    assert!(has(&lines, &format!("{AWG} syncconf")), "{lines:?}");
    assert!(!has(&lines, &link("del")) && !has(&lines, &link("add")), "{lines:?}");
    assert_eq!(x.reason(), None);

    // Живое amneziawg, `Enable` → пересоздание и `setconf`.
    let mut x = fx(Be::K, "disabled", Some("amneziawg"), |_| {}).await;
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    let lines = x.lines();
    assert!(has(&lines, &link("del")) && has(&lines, &link("add")) && has(&lines, &format!("{AWG} setconf")), "{lines:?}");

    // Устройства нет, `Wan(Up)` → `add`, `setconf`.
    let mut x = fx(Be::K, "disabled", None, |_| {}).await;
    wan_none(&x);
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    wan_up(&x);
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    let lines = x.lines();
    assert!(has(&lines, &link("add")) && has(&lines, &format!("{AWG} setconf")), "{lines:?}");
    assert!(!has(&lines, "syncconf"), "{lines:?}");
}

// --- B21 ---

// Мутация: `link` не снимается → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b21_external_destroy_no_recreate() {
    let destroyed = |be: Be| Hook {
        kind: HookKind::IfDestroyed,
        id: be.ndms().into(),
        system_name: be.kernel().into(),
        layer: String::new(),
        level: String::new(),
        address: String::new(),
    };
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.go();
    x.f.drop_iface(Be::N.ndms());
    x.ev(Event::Hook(destroyed(Be::N)));
    x.sync().await;
    assert!(x.t().link().is_none());
    assert_eq!(x.reason(), Some(Reason::RemovedExternally));
    assert_eq!(x.posts(), Vec::<Value>::new());
    // Хуки и время — пересоздания нет.
    x.ev(Event::World);
    x.ev(Event::Boot);
    tokio::time::sleep(Duration::from_secs(3600)).await;
    x.sync().await;
    assert_eq!(x.posts(), Vec::<Value>::new());

    // Список не прочитан — `link` на месте, состояние прежнее.
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    x.go();
    x.f.rule("", Reply::FailList);
    x.ev(Event::Hook(destroyed(Be::K)));
    x.sync().await;
    assert!(x.t().link().is_some());
    assert_eq!(x.reason(), None);
    assert_eq!(x.sent(), (0, 0));
}

// --- Таблица причин (Q3) ---

fn sample_events() -> Vec<(&'static str, Event)> {
    let hook = hookcap(11..=11, None).remove(0).1;
    vec![
        ("Enable", Event::Enable),
        ("Disable", Event::Disable),
        ("Edited", Event::Edited(Box::new(sample_tunnel()))),
        ("Created", Event::Created),
        ("Boot", Event::Boot),
        ("Hook", Event::Hook(hook)),
        ("World", Event::World),
        ("WanUp", Event::Wan(WanChange::Up("PPPoE0".into()))),
        ("WanDown", Event::Wan(WanChange::Down("PPPoE0".into()))),
        ("WanAddr", Event::Wan(WanChange::Addr("PPPoE0".into()))),
        ("ParentUp", Event::ParentUp),
        ("KmodLoaded", Event::KmodLoaded),
        ("Suspend", Event::Suspend(oneshot::channel().0)),
        ("Settle", Event::Settle(1)),
        ("Delete", Event::Delete(oneshot::channel().0)),
    ]
}

fn sample_tunnel() -> Tunnel {
    let mut d = CoreData::default();
    let id: TunnelId = "t-aaaaaa".parse().unwrap();
    record::create(&mut d, id.clone(), sample("tun"), None, 1).unwrap();
    d.tunnels.get(&id).unwrap().clone()
}

// Мутация: любая клетка таблицы (лишнее событие, пропущенное, `busy` не учтён) → красный.
#[test]
fn tunnels_q3_retry_table() {
    // Таблица брифа дословно; `World`/`Hook` — только вне своего окна.
    let table: [(Reason, &[&str]); 12] = [
        (Reason::NoModule(String::new()), &["KmodLoaded", "Enable"]),
        (Reason::Dns(String::new()), &["World", "Hook", "WanUp", "WanAddr", "Enable", "Edited"]),
        (Reason::Ndms(String::new()), &["World", "Hook", "WanUp", "WanDown", "WanAddr", "Boot", "Enable", "Disable", "Edited", "KmodLoaded"]),
        (Reason::NdmsSilent, &["World", "Hook", "WanUp", "WanDown", "WanAddr", "Boot", "Enable", "Disable", "Edited", "KmodLoaded"]),
        (Reason::Rejected(String::new()), &["Enable", "Disable", "Edited"]),
        (Reason::WanDown, &["WanUp", "Boot", "Edited"]),
        (Reason::ParentDown, &["ParentUp", "Edited"]),
        (Reason::Kernel(String::new()), &["WanUp", "WanDown", "WanAddr", "Enable", "Disable", "Edited"]),
        (Reason::AddressConflict(String::new()), &["Enable", "Edited"]),
        (Reason::Foreign(String::new()), &["Enable", "Edited"]),
        (Reason::RemovedExternally, &["Enable", "Edited"]),
        (Reason::Unsupported(String::new()), &["Enable", "Edited"]),
    ];
    for (r, on) in &table {
        for (name, ev) in sample_events() {
            for busy in [false, true] {
                let want = on.contains(&name) && !(busy && matches!(name, "World" | "Hook"));
                assert_eq!(r.retry_on(&ev, busy), want, "{r:?} × {name} busy={busy}");
            }
        }
    }
}

// Мутация: повтор отказа по сроку (событие заново через `OWN_WINDOW`) → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_q3_no_timer_retry() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        x.dns(&[]);
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
        let (reqs, lines, calls) = (x.f.requests().len(), x.lines().len(), x.dns_calls());
        tokio::time::sleep(Duration::from_secs(24 * 3600)).await;
        x.sync().await;
        assert_eq!((x.f.requests().len(), x.lines().len(), x.dns_calls()), (reqs, lines, calls), "{be:?}");
    }
}

// Мутация: `World` не схлопываются → пять резолвов, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r27_dns_retried_on_world_outside_own_window() {
    let mut x = fx(Be::N, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
    x.dns(&[]);
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Dns(_))));
    assert_eq!((x.dns_calls(), x.sent()), (1, (0, 0)));
    x.ev(Event::World);
    x.sync().await;
    assert_eq!(x.dns_calls(), 2);
    for _ in 0..5 {
        x.ev(Event::World);
    }
    x.sync().await;
    assert_eq!(x.dns_calls(), 3);
    assert_eq!(x.sent(), (0, 0));
}

// Мутация: `busy` не учтён → повтор по `World` в окне, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_q2_own_commands_do_not_retry_themselves() {
    let mut x = fx(Be::K, "disabled", None, |_| {}).await;
    // Обрыв на батче настроек: создание и устройство уже ушли.
    x.f.rule("\"global\"", Reply::Transport);
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    let done = Instant::now();
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    let before = x.posts().len();
    assert!(before > 0);
    tokio::time::sleep(Duration::from_secs(1)).await;
    x.ev(Event::World);
    x.hooks(Be::K.burst(110..=113, 110..=113), false).await;
    tokio::time::sleep_until(done + Duration::from_secs(44)).await;
    x.ev(Event::World);
    x.sync().await;
    assert_eq!(x.posts().len(), before, "{:?}", x.posts());
    tokio::time::sleep_until(done + Duration::from_secs(46)).await;
    x.ev(Event::World);
    x.sync().await;
    assert!(x.posts().len() > before, "повтора вне окна нет");
}

// Мутация: шаг по причине у поднятого — `Cold` → `link del`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_t6_reason_on_up_tunnel_retried_by_table() {
    let mut x = fx(Be::K, "disabled", None, |_| {}).await;
    // Тот же IP endpoint у другого туннеля в другое устройство — маршрут не встаёт (Р16).
    let other: TunnelId = PARENT.parse().unwrap();
    let o = other.clone();
    x.owned(move |d, _| {
        record::create(d, o.clone(), sample("other"), None, 1)?;
        let r = EndpointRoute { ip: "192.0.2.1".parse().unwrap(), dev: "eth9".into(), wan: None, guard: false };
        record::set_endpoint_route(d, &o, Some(r))
    })
    .await;
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
    assert_eq!(x.ups(), [true], "интерфейс поднят");
    let o = other.clone();
    x.owned(move |d, _| record::set_endpoint_route(d, &o, None)).await;
    let (posts, lines) = x.sent();
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    assert_eq!(x.posts().len(), posts, "{:?}", x.posts());
    let new = x.lines()[lines..].to_vec();
    assert!(has(&new, "route replace 192.0.2.1/32 via 10.1.1.1 dev ppp0"), "{new:?}");
    assert!(!has(&new, "link del") && !has(&new, "link add"), "{new:?}");
    assert_eq!(x.reason(), None);
    // Хук своего интерфейса — ничего.
    let before = x.sent();
    x.hooks(Be::K.burst(110..=113, 110..=113), false).await;
    assert_eq!(x.sent(), before);
}

#[tokio::test(start_paused = true)]
async fn tunnels_rejected_not_retried_on_hooks() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.f.rule("\"up\":true", Reply::Status("nope"));
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Rejected(_))));
    let before = x.posts().len();
    let quiet = || {
        [
            Event::World,
            Event::Hook(hookcap(11..=11, None).remove(0).1),
            Event::Wan(WanChange::Up("PPPoE0".into())),
            Event::Wan(WanChange::Down("PPPoE0".into())),
            Event::Wan(WanChange::Addr("PPPoE0".into())),
        ]
    };
    for e in quiet() {
        x.ev(e);
    }
    x.sync().await;
    tokio::time::sleep(OWN_WINDOW + Duration::from_secs(5)).await;
    for e in quiet() {
        x.ev(e);
    }
    x.sync().await;
    assert_eq!(x.posts().len(), before);
    x.ev(Event::Enable);
    x.sync().await;
    assert!(x.posts().len() > before);
}
