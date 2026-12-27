//! Сохранность намерения: дёрганье интерфейса, окно, ревью задачи 13.

use super::*;
use super::window::NOT_US_ENABLE;
use super::window::NOT_US_DOWN;
use super::window::NOT_US_UP;
use super::window::logged;
use super::window::cap;

// Мутация: выключение по хуку без пробы → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b20_interface_bounce_keeps_intent() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
        x.go();
        // Строки 20–34: NDMS поднял сам.
        x.hooks(cap(20..=34, "Wireguard2", be), true).await;
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(x.t().enabled(), "{be:?}");
        assert_eq!(x.sent(), (0, 0));
    }
}

#[tokio::test(start_paused = true)]
async fn tunnels_b20_bounce_inside_own_window_absorbed() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.converge().await;
    let t0 = Instant::now();
    let gets = x.gets();
    // Наш `up` подтверждён: отскок решают хуки, без списка — ни в окне, ни в его конце
    // (П2, решение владельца 21.12).
    x.hooks(cap(23..=27, "Wireguard2", Be::N), true).await;
    tokio::time::sleep_until(t0 + OWN_WINDOW - Duration::from_secs(1)).await;
    x.sync().await;
    assert_eq!(x.gets(), gets);
    x.after_window().await;
    assert_eq!(x.gets(), gets);
    assert!(x.t().enabled());
    assert_eq!(x.reason(), None);
}

// Мутация: `Rejected` отказанной остановки заменяется пробой / `up:true` от нас → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_c2_failed_stop_plus_window_keeps_intent_off() {
    for (reply, not_stopped) in [(Reply::Status("busy"), false), (Reply::Transport, true)] {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.settled().await;
        x.f.rule("\"up\":false", reply);
        x.intent(false).await;
        crate::log::take_lines();
        x.ev(Event::Disable);
        x.sync().await;
        x.after_window().await;
        assert!(!x.t().enabled());
        let r = x.observed().await;
        if not_stopped {
            assert!(matches!(&r, State::Error(Reason::Ndms(m)) if m.contains("не остановился")), "{r:?}");
        } else {
            assert!(matches!(r, State::Error(Reason::Rejected(_))), "{r:?}");
        }
        assert_eq!(x.ups(), [true, false]);
        assert!(logged("W ", NOT_US_UP).is_empty());
    }
}

// Мутация: `NotApplied` не ставит причину → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_c2_up_not_applied_is_error_intent_on() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.f.rule("\"up\":true", Reply::Raw("{}"));
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    assert_eq!(x.reason(), None);
    x.after_window().await;
    assert!(x.t().enabled());
    assert!(matches!(x.reason(), Some(Reason::Ndms(ref m)) if m.contains("не поднялся")), "{:?}", x.reason());
}

#[tokio::test(start_paused = true)]
async fn tunnels_c2_stop_not_applied_is_error() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.f.rule("\"up\":false", Reply::Raw("{}"));
    x.go();
    x.intent(false).await;
    crate::log::take_lines();
    x.ev(Event::Disable);
    x.sync().await;
    x.after_window().await;
    assert!(!x.t().enabled());
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    assert!(logged("W ", NOT_US_UP).is_empty());
}

#[tokio::test(start_paused = true)]
async fn tunnels_b20_probe_error_edge_stands_only_for_confirmed_down() {
    // Подтверждённый подъём + встречный хук, проба упала → «грань в силе».
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.settled().await;
    x.f.rule("", Reply::FailList);
    x.disabled_burst().await;
    tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
    x.sync().await;
    assert!(!x.t().enabled());
    // Без встречного хука — ничего.
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.converge().await;
    x.hooks(cap(11..=11, "Wireguard2", Be::N), true).await;
    x.f.rule("", Reply::FailList);
    x.after_window().await;
    assert!(x.t().enabled());
    // Намерение «выключен» — ничего.
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.go();
    x.intent(false).await;
    x.ev(Event::Disable);
    x.sync().await;
    x.disabled_burst().await;
    x.f.rule("", Reply::FailList);
    crate::log::take_lines();
    x.after_window().await;
    assert!(!x.t().enabled());
    // Только W отказа пробы (ревью I2): ни «не нами», ни записи намерения.
    let lines = logged("", "t-aaaaaa");
    assert!(lines.iter().all(|l| l.starts_with("W ") && l.contains("проба")), "{lines:?}");
}

#[tokio::test(start_paused = true)]
async fn tunnels_b20_stale_settle_generation_dropped() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.converge().await;
    let t0 = Instant::now();
    tokio::time::sleep(Duration::from_secs(10)).await;
    x.intent(false).await;
    x.ev(Event::Disable);
    // Намерение задача читает при разборе события: `Disable` — раньше следующей записи.
    x.sync().await;
    x.intent(true).await;
    x.ev(Event::Enable);
    x.sync().await;
    assert_eq!(x.ups(), [true, false, true]);
    let gets = x.gets();
    tokio::time::sleep_until(t0 + OWN_WINDOW + Duration::from_secs(5)).await;
    x.sync().await;
    assert_eq!(x.gets(), gets);
    tokio::time::sleep_until(t0 + Duration::from_secs(10) + OWN_WINDOW + Duration::from_secs(1)).await;
    x.sync().await;
    assert_eq!(x.gets(), gets + 1);
}

#[tokio::test(start_paused = true)]
async fn tunnels_intent_write_failure_keeps_intent() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.go();
    std::fs::create_dir(x._d.join("core.json.part")).unwrap();
    crate::log::take_lines();
    x.disabled_burst().await;
    tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
    x.sync().await;
    assert!(x.t().enabled());
    assert_eq!(logged("W ", "намерение").len(), 1);
    tokio::time::sleep(Duration::from_secs(3600)).await;
    x.ev(Event::World);
    x.sync().await;
    assert!(logged("W ", "").is_empty());
    assert_eq!(x.sent(), (0, 0));
}

// Отступления от брифа (`window.rs`, строка 6 `settle`; `external_down`): отказ старта
// до `up` после выключения не нами — не новое выключение не нами. Мутации: без них
// по старому встречному хуку / по пробе без `cmd` намерение снова снимается → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_reenable_after_external_down_failed_start_keeps_intent() {
    let mut x = fx(Be::K, "disabled", None, |_| {}).await;
    x.settled().await;
    x.disabled_burst().await;
    tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
    x.sync().await;
    assert!(!x.t().enabled());
    x.intent(true).await;
    x.f.rule("\"global\"", Reply::Transport);
    x.ev(Event::Enable);
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    assert_eq!(x.ups(), [true]);
    x.after_window().await;
    assert!(x.t().enabled());
    // Проба не удалась — по старому встречному хуку тоже ничего.
    x.ev(Event::Enable);
    x.sync().await;
    x.f.rule("", Reply::FailList);
    x.after_window().await;
    assert!(x.t().enabled());
}

// Отступление от брифа (`external_down`): причина снимается вместе с намерением — её
// повтор по таблице послал бы «Стоп» с командами (Р25). Мутация: причина остаётся →
// `Wan` даёт команды, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_external_down_clears_reason_no_commands() {
    let mut x = fx(Be::K, "disabled", None, |_| {}).await;
    // Маршрут не встаёт (Р16): интерфейс поднят, причина `Kernel`.
    let other: TunnelId = PARENT.parse().unwrap();
    x.owned(move |d, _| {
        record::create(d, other.clone(), sample("other"), None, 1)?;
        let r = EndpointRoute { ip: "192.0.2.1".parse().unwrap(), dev: "eth9".into(), wan: None, guard: false };
        record::set_endpoint_route(d, &other, Some(r))
    })
    .await;
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
    x.hooks(cap(110..=110, "OpkgTun0", Be::K), true).await;
    x.after_window().await;
    x.disabled_burst().await;
    tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
    x.sync().await;
    assert!(!x.t().enabled());
    assert_eq!(x.reason(), None);
    let before = x.sent();
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    assert_eq!(x.sent(), before, "{:?}", x.lines());
}

// --- Ревью задачи 13 ---

// I1: у kernel за `down` идут подмена устройства и снятие своего — обрыв `down` и хук
// его подтверждения причину не снимают, повтор по таблице доснимает маршрут и DNS.
// Мутация: `lost` по любому обрыву `updown` → причина снята, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i1_kernel_cut_down_keeps_reason_and_owned() {
    let mut x = fx(Be::K, "disabled", None, |c| c.interface.dns = vec!["1.1.1.1".parse().unwrap()]).await;
    x.settled().await;
    assert!(x.t().endpoint_route().is_some() && !x.t().dns_set().is_empty());
    x.f.rule("\"up\":false", Reply::Transport);
    x.intent(false).await;
    x.ev(Event::Disable);
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    x.disabled_burst().await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    assert!(x.t().endpoint_route().is_some() && !x.t().dns_set().is_empty());
    x.after_window().await;
    x.ev(Event::World);
    x.sync().await;
    assert_eq!(x.reason(), None);
    let t = x.t();
    assert!(t.endpoint_route().is_none() && t.dns_set().is_empty(), "{:?}", x.lines());
}

// I1: за `up` kernel ставит маршрут (шаг 10) — обрыв `up` и хук `conf running` причину
// не снимают; повтор по таблице ставит маршрут. Мутация: `lost` у kernel → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i1_kernel_cut_up_keeps_reason() {
    let mut x = fx(Be::K, "disabled", None, |_| {}).await;
    x.f.rule("\"up\":true", Reply::Transport);
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    x.hooks(Be::K.burst(110..=113, 110..=113), true).await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    assert!(x.t().endpoint_route().is_none());
    x.f.clear_rules();
    x.after_window().await;
    x.ev(Event::World);
    x.sync().await;
    assert_eq!(x.reason(), None);
    assert!(x.t().endpoint_route().is_some(), "{:?}", x.lines());
}

// I2: запись снесена не нами во время ожидания пробы — пробы нет, причина B21 и
// намерение остаются. Мутация: `Ok(None)` / нет `link` → строка 2 → красный. Снос без
// хука не разбирается вовсе: встречные факты решают хуки (решение владельца 21.12).
#[tokio::test(start_paused = true)]
async fn tunnels_i2_destroyed_before_settle_keeps_removed_externally() {
    for hooked in [true] {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.go();
        crate::log::take_lines();
        x.disabled_burst().await;
        x.f.drop_iface(Be::N.ndms());
        if hooked {
            x.ev(Event::Hook(Hook {
                kind: HookKind::IfDestroyed,
                id: Be::N.ndms().into(),
                system_name: Be::N.kernel().into(),
                layer: String::new(),
                level: String::new(),
                address: String::new(),
            }));
            x.sync().await;
            assert_eq!(x.reason(), Some(Reason::RemovedExternally));
        }
        x.after_window().await;
        assert!(x.t().enabled(), "hooked={hooked}");
        assert!(logged("I ", NOT_US_DOWN).is_empty(), "hooked={hooked}");
        if hooked {
            assert_eq!(x.reason(), Some(Reason::RemovedExternally));
        }
    }
}

// I3: намерение сменили после встречного хука — выключение не нами его не затирает.
// Мутация: запись без сверки `intent_rev` → `enabled == false`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i3_enable_after_fact_not_overwritten() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.go();
    crate::log::take_lines();
    x.disabled_burst().await;
    // «Включить» до пробы.
    x.intent(true).await;
    tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
    x.sync().await;
    assert!(x.t().enabled());
    assert!(logged("I ", NOT_US_DOWN).is_empty());
}

// То же для включения не нами: «Выключить» между встречным подъёмом и пробой сильнее.
// Мутация: запись без сверки `intent_rev` → `enabled == true`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i3_disable_after_raise_not_overwritten() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.intent(false).await;
    x.go();
    crate::log::take_lines();
    x.hooks(cap(11..=18, "Wireguard2", Be::N), true).await;
    x.intent(false).await;
    tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
    x.sync().await;
    assert!(!x.t().enabled());
    assert!(logged("I ", NOT_US_ENABLE).is_empty());
}

// M5: проба, чей срок наступил, идёт раньше очереди и под непрерывным потоком событий:
// хуки приходят чаще, чем задача их разбирает (каждый — медленный свежий список), очередь
// не пустеет. Вердикт пробы (`NotApplied`) виден, пока поток ещё идёт. Мутация: проба
// только при пустой очереди (biased `select!` без проверки срока) → причины нет, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_m5_due_settle_runs_under_event_stream() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    // `up` принят, но не применён — проба в конце окна даст `NotApplied`.
    x.f.rule("\"up\":true", Reply::Raw("{}"));
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    assert_eq!(x.reason(), None);
    let t0 = Instant::now();
    x.f.list_delay(Duration::from_secs(3));
    let destroyed = || Hook {
        kind: HookKind::IfDestroyed,
        id: Be::N.ndms().into(),
        system_name: Be::N.kernel().into(),
        layer: String::new(),
        level: String::new(),
        address: String::new(),
    };
    let gets = x.gets();
    for i in 0..30u64 {
        tokio::time::sleep_until(t0 + Duration::from_secs(40 + i)).await;
        // Запись на месте — хук даёт только свежий список (3 с), шага нет.
        x.ev(Event::Hook(destroyed()));
        if i == 20 {
            // Поток идёт: разобрано меньше, чем прислано.
            assert!(x.gets() < gets + 21, "очередь опустела: {}", x.gets() - gets);
            assert!(
                matches!(x.reason(), Some(Reason::Ndms(ref m)) if m.contains("не поднялся")),
                "проба не прошла под потоком: {:?}",
                x.reason()
            );
        }
    }
}
