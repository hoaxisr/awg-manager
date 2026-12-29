//! Хук родителя в задаче ребёнка (B18): кому он не повод. Сам путь хука — в тестах супервизора.

use super::*;
use super::refusals::{child_with, via};
use super::swap::{native, server};

fn parent() -> TunnelId {
    PARENT.parse().unwrap()
}

impl Fx {
    /// Посторонний туннель kernel на `OpkgTun5` с `conf`.
    async fn other(&self, conf: &str) -> TunnelId {
        self.iface("OpkgTun5", "other [awgm:t-cccccc]", conf);
        self.dev("opkgtun5", "amneziawg");
        self.w.ndms.ifaces().mark_dirty();
        let other: TunnelId = "t-cccccc".parse().unwrap();
        let (o, l) = (other.clone(), Link::from_system(Backend::Kernel, "OpkgTun5".into(), "opkgtun5".into()));
        self.owned(move |d, _| enrol(d, &o, sample("other"), Some(l))).await;
        other
    }

    /// Вид устройства родителя.
    fn parent_dev(&self, kind: &str) {
        std::fs::remove_dir_all(self.w.sysfs.join("opkgtun4")).unwrap();
        self.dev("opkgtun4", kind);
    }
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

// nativewg, правка ждёт родителя, а показан уже отказ пути: подъём родителя её применяет. Мутация: смотреть
// только показанную причину → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_parent_hook_applies_edit_behind_other_reason() {
    let (x, _) = native("running", |_| {}).await;
    x.add_parent(&parent(), "disabled").await;
    x.edit(via(&parent())).await;
    assert_eq!(x.reason(), Some(Reason::ParentDown));
    x.isp2(false);
    x.f.rule("\"connect\"", Reply::Status("nope"));
    x.on(Event::Wan(WanChange::Up("ISP2".into()))).await;
    assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());
    x.f.clear_rules();
    x.iface("Wireguard4", "par [awgm:t-bbbbbb]", "running");
    x.w.ndms.ifaces().mark_dirty();
    x.on(Event::Parent(parent(), true)).await;
    assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
}

// Правка сервера уже в записи, а её событие ещё в очереди: подъём родителя ставит и её, и путь — причина
// снята. Мутация: путь считается непоставленным → причина остаётся, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_parent_hook_with_unseen_edit_clears_reason() {
    let (x, _) = native("running", |_| {}).await;
    x.add_parent(&parent(), "running").await;
    x.edit(via(&parent())).await;
    x.on(Event::Parent(parent(), false)).await;
    assert_eq!(x.reason(), Some(Reason::ParentDown));
    let e = server(&x.t());
    x.owned(move |d, id| record::edit(d, id, e, None)).await;
    x.on(Event::Parent(parent(), true)).await;
    assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
}

/// Работающий через `parent()`, чья правка ждёт лежащего `t-cccccc`.
async fn waits_for_next() -> Fx {
    let (x, _) = native("running", |_| {}).await;
    x.add_parent(&parent(), "running").await;
    x.edit(via(&parent())).await;
    x.owned(|d, _| record::create(d, "t-cccccc".parse().unwrap(), TunnelCreate { backend: Backend::NativeWg, ..sample("next") }, None, 1))
        .await;
    x.edit(via(&"t-cccccc".parse().unwrap())).await;
    x.f.clear();
    assert_eq!((x.reason(), x.t().restart_pending()), (Some(Reason::ParentDown), true));
    x
}

// Прежний родитель поднялся: роутер отказал — в журнал, причина правки прежняя, а следующий подъём пробует
// снова. Не действующему родителю, опущенному ребёнку и неизвестной записи на роутере — ничего. Мутация: отказ
// — в причину / отказ забывает падение / снять любое из условий → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_rejoin_keeps_waiting_edit() {
    let x = waits_for_next().await;
    x.f.rule("\"connect\"", Reply::Status("nope"));
    x.on(Event::Parent(parent(), false)).await;
    crate::log::take_lines();
    x.on(Event::Parent(parent(), true)).await;
    assert_eq!(logged("W ", "путь через прежнего родителя").len(), 1);
    assert_eq!((x.reason(), x.t().restart_pending()), (Some(Reason::ParentDown), true));
    x.f.clear_rules();
    x.f.clear();
    x.on(Event::Parent(parent(), true)).await;
    x.on(Event::Parent(parent(), true)).await;
    assert_eq!((x.posts().len(), x.reason()), (1, Some(Reason::ParentDown)));

    // Карта подъёма ещё не видит: его доказала задача родителя.
    let up = || Event::OldParentUp(parent());
    x.iface("Wireguard4", "par [awgm:t-bbbbbb]", "disabled");
    x.w.ndms.ifaces().mark_dirty();
    x.on(up()).await;
    assert_eq!(x.posts().len(), 2);
    x.f.clear();
    x.owned(|d, id| record::set_stale(d, id, true)).await;
    x.on(up()).await;
    x.owned(|d, id| record::set_stale(d, id, false)).await;
    x.conf("disabled");
    x.w.ndms.ifaces().mark_dirty();
    x.on(up()).await;
    x.conf("running");
    x.w.ndms.ifaces().mark_dirty();
    x.owned(|d, id| {
        let now = d.tunnels.get(id).unwrap().config();
        record::set_working(d, id, Some(now))
    })
    .await;
    x.on(up()).await;
    assert_eq!(x.posts(), Vec::<Value>::new());
}

// kernel: туннель, через который ребёнок не идёт, пути не меняет. Падение прежнего родителя, пережитое до
// правки, повтором хука не вспоминается; после нового нужно и устройство родителя. Мутация: действующего не
// сверять / подъём забывать не сразу / принять по одному хуку → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_rejoin_only_through_acting_raised_parent() {
    let mut x = running().await;
    let other = x.other("disabled").await;
    x.on(Event::OldParentUp(other.clone())).await;
    assert_eq!(x.sent(), (0, 0));
    let hook = |up| Event::Parent(parent(), up);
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
