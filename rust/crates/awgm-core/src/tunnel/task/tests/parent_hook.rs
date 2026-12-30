//! Хук родителя в задаче ребёнка (B18): кому он не повод. Сам путь хука — в тестах супервизора.

use super::*;
use super::refusals::{child_with, via};

fn parent() -> TunnelId {
    PARENT.parse().unwrap()
}

/// Работающий kernel под поднятым родителем.
async fn running() -> Fx {
    let mut x = child_with(&parent(), "running", "running", Some("amneziawg")).await;
    x.adopted().await;
    x
}

// Падение: чужой туннель, выключенный, ещё не поднятый и туннель со своей причиной его не замечают — иначе
// причина осталась бы без снявшего её события либо скрыла бы повод повтора. Мутация: снять любое из условий →
// красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_parent_fall_only_for_running_child() {
    let fell = |p: &str| Event::Parent(p.parse().unwrap(), false);
    let x = running().await;
    x.on(fell("t-cccccc")).await;
    assert_eq!(x.reason(), None);
    x.intent(false).await;
    x.on(fell(PARENT)).await;
    assert_eq!(x.reason(), None);

    let x = child_with(&parent(), "running", "disabled", None).await;
    x.on(fell(PARENT)).await;
    assert_eq!(x.reason(), None);

    let mut x = running().await;
    let dns = x.swap_dns();
    dns.set(Err("нет ответа"));
    x.edit(x.new_server()).await;
    let was = x.reason();
    assert!(matches!(was, Some(Reason::Dns(_))), "{was:?}");
    x.on(fell(PARENT)).await;
    assert_eq!(x.reason(), was);
}

// Старт ушёл, а его хука ещё нет: падение родителя видно и у такого. Мутация: смотреть только карту → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_parent_fall_shown_while_child_starts() {
    let x = child_with(&parent(), "running", "disabled", None).await;
    x.on(Event::Enable).await;
    assert_eq!((x.reason(), x.ups()), (None, vec![true]));
    x.on(Event::Parent(parent(), false)).await;
    assert_eq!(x.reason(), Some(Reason::ParentDown));
}

// Запись родителя поднята, а устройство под ней не наше (`tun` после «Стоп»): ребёнок ждёт дальше. Устройство
// на месте — работает. Мутация: подъём принят по одному хуку → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_parent_hook_needs_kernel_device() {
    let x = child_with(&parent(), "running", "disabled", None).await;
    x.parent_dev("tun");
    x.on(Event::Enable).await;
    for (kind, want) in [("tun", Some(Reason::ParentDown)), ("amneziawg", None)] {
        x.parent_dev(kind);
        x.on(Event::Parent(parent(), true)).await;
        assert_eq!(x.reason(), want, "{kind}");
    }
}

// Подъём другого туннеля, чем ждёт ребёнок, его не будит. Карта не прочиталась — причина «NDMS не ответил», её
// повторят хуки, а не вечное ожидание родителя. Мутация: родителя не сверять / без карты молчать → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_parent_hook_wakes_only_own_child() {
    let x = child_with(&parent(), "disabled", "disabled", None).await;
    let other = x.other("running").await;
    x.on(Event::Enable).await;
    x.on(Event::Parent(other, true)).await;
    assert_eq!((x.reason(), x.sent()), (Some(Reason::ParentDown), (0, 0)));
    x.f.rule("", Reply::FailList);
    x.w.ndms.ifaces().mark_dirty();
    x.on(Event::Parent(parent(), true)).await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
}

// Старт ядра застал родителя лежащим: после его подъёма ребёнок принимается целиком (`syncconf`), а не одним
// маршрутом. Мутация: приём пропущен → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_unadopted_child_adopted_after_parent_hook() {
    let mut x = child_with(&parent(), "disabled", "running", Some("amneziawg")).await;
    x.on(Event::Boot).await;
    assert_eq!((x.reason(), x.lines().len()), (Some(Reason::ParentDown), 0));
    x.iface("OpkgTun4", "par [awgm:t-bbbbbb]", "running");
    x.w.ndms.ifaces().mark_dirty();
    x.on(Event::Parent(parent(), true)).await;
    assert_eq!(x.reason(), None);
    assert!(has(&x.lines(), &format!("{AWG} syncconf")), "{:?}", x.lines());
    assert!(x.notice_up());
}

// Прежний родитель поднялся: маршрут не встал — в журнал, причина правки прежняя, а следующий подъём пробует
// снова. Опущенному ребёнку и неизвестной записи на роутере — ничего. Мутация: отказ — в причину / отказ забывает
// падение / снять любое из условий → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_rejoin_keeps_waiting_edit() {
    const REPLACE: &str = "route replace 192.0.2.1/32 dev";
    let mut x = running().await;
    x.edit(via(&x.other("disabled").await)).await;
    assert_eq!(x.reason(), Some(Reason::ParentDown));
    x.rec.rule(REPLACE, Run::FailWith("RTNETLINK answers: Network is down"));
    x.on(parent_hook(false)).await;
    crate::log::take_lines();
    x.on(parent_hook(true)).await;
    assert_eq!(logged("W ", "путь через прежнего родителя").len(), 1);
    assert_eq!(x.reason(), Some(Reason::ParentDown));
    x.rec.unrule(REPLACE);
    x.count_from_here();
    x.on(parent_hook(true)).await;
    x.on(parent_hook(true)).await;
    assert_eq!((x.paths(4), x.reason()), (1, Some(Reason::ParentDown)));

    // Карта подъёма ещё не видит: путь ставит его хук, а не слово задачи родителя.
    x.parent_conf_is("disabled");
    x.parent_restarted().await;
    assert_eq!(x.paths(4), 1);
    x.parent_conf_is("running");
    x.on(parent_hook(true)).await;
    assert_eq!(x.paths(4), 2);
    x.owned(|d, id| record::set_stale(d, id, true)).await;
    x.parent_restarted().await;
    x.owned(|d, id| record::set_stale(d, id, false)).await;
    x.conf("disabled");
    x.w.ndms.ifaces().mark_dirty();
    x.parent_restarted().await;
    assert_eq!(x.paths(4), 2);
}

// kernel: туннель, через который ребёнок не идёт, пути не меняет. Падение прежнего родителя, пережитое до
// правки, повтором хука не вспоминается; после нового нужно и устройство родителя. Мутация: действующего не
// сверять / подъём забывать не сразу / принять по одному хуку → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_rejoin_only_through_acting_raised_parent() {
    let mut x = running().await;
    let other = x.other("disabled").await;
    x.on(Event::Parent(other.clone(), false)).await;
    x.on(Event::ParentUp(other.clone())).await;
    assert_eq!(x.sent(), (0, 0));
    let hook = parent_hook;
    x.on(hook(false)).await;
    x.on(hook(true)).await;
    x.edit(via(&other)).await;
    assert_eq!(x.reason(), Some(Reason::ParentDown));
    x.lines_from = x.rec.lines().len();
    x.on(hook(true)).await;
    x.on(hook(false)).await;
    x.parent_dev("tun");
    x.on(hook(true)).await;
    assert_eq!(x.sent(), (0, 0), "{:?}", x.lines());
    x.parent_dev("amneziawg");
    x.on(hook(true)).await;
    assert!(has(&x.lines(), "route replace 192.0.2.1/32 dev opkgtun4"), "{:?}", x.lines());
    assert_eq!(x.reason(), Some(Reason::ParentDown));
}
