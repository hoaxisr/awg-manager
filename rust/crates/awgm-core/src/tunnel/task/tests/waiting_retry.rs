//! Ждущая правка: отказ маршрута, поздние хуки, молчащий NDMS.

use super::*;
use super::stale::peer_edit;
use super::window::logged;
use super::refusals::child_with;
use super::waiting::waiting;

pub(super) const LINK_DEL: &str = "link del dev opkgtun3";

impl Fx {
    /// NDMS снова отдаёт список.
    pub(super) fn list_back(&self) {
        self.f.clear_rules();
        self.f.rule("\"name\":\"PPPoE0\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"ppp0"}}}"#));
        self.w.ndms.ifaces().mark_dirty();
    }

    /// Переключение в веб-морде: слои — в порядке захвата (`hookcap`, `OpkgTun0` 00:18:18), после
    /// каждого хука — `World` ждущему, как шлёт супервизор; список уже показывает новое.
    pub(super) async fn web(&self, on: bool) {
        tokio::time::sleep(OWN_WINDOW * 2).await;
        self.f.clear();
        let level = if on { "running" } else { "disabled" };
        self.conf(level);
        self.w.ndms.ifaces().mark_dirty();
        let layers = if on { ["conf", "link", "ipv4", "ctrl"] } else { ["ctrl", "ipv4", "link", "conf"] };
        for layer in layers {
            let h = Hook { layer: layer.into(), level: level.into(), ..self.own_hook() };
            self.w.ndms.ifaces().apply(h.clone());
            self.ev(Event::Hook(h));
            self.ev(Event::World);
            self.sync().await;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::sleep(CONF_SETTLE * 2).await;
        self.sync().await;
    }
}

// Маршрут ждущего снят, новый не встал: видна причина маршрута, а не `dns`. По хукам она не
// повторяется (таблица причин), по WAN, правке и `KmodLoaded` — одна попытка на повод; встал —
// возвращается `dns`. Мутация: нет маршрута — не повод / попытка на каждый `World` / две на повод →
// красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_failed_route_of_waiting_is_shown_and_retried() {
    const REPLACE: &str = "route replace";
    let (x, _) = waiting().await;
    let wan = |w: &str| record::TunnelEdit { wan: Some(WanRef::Iface(w.into())), ..record::TunnelEdit::default() };
    let tries = |x: &Fx| x.lines().iter().filter(|l| l.contains(REPLACE)).count();
    x.isp2(true);
    x.rec.rule(REPLACE, Run::Fail);
    x.edit(wan("ISP2")).await;
    assert_eq!(tries(&x), 1, "{:?}", x.lines());
    assert!(x.t().endpoint_route().is_none());
    for (case, (ev, n)) in [
        (Event::World, 0),
        (Event::World, 0),
        (Event::Wan(WanChange::Up("ISP2".into())), 1),
        (Event::World, 0),
        (Event::KmodLoaded, 1),
    ]
    .into_iter()
    .enumerate()
    {
        assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
        let (was, all) = (tries(&x), x.lines().len());
        x.ev(ev);
        x.sync().await;
        assert_eq!(tries(&x) - was, n, "{case}: {:?}", x.lines());
        assert!(n > 0 || x.lines().len() == all, "{case}: {:?}", x.lines());
    }
    let was = tries(&x);
    x.edit(record::TunnelEdit { name: Some("renamed".into()), ..record::TunnelEdit::default() }).await;
    assert_eq!(tries(&x) - was, 1);
    x.rec.unrule(REPLACE);
    x.ev(Event::Wan(WanChange::Addr("ISP2".into())));
    x.sync().await;
    assert_eq!(x.t().endpoint_route().unwrap().wan.as_deref(), Some("ISP2"));
    assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
}

// То же, но маршрут не встал на прежнем месте (WAN или родитель тот же): запись о нём осталась и с
// WAN сходится, а попытка на повод всё равно одна, и причина — маршрута; встал — `dns`. Мутация:
// повод — только расхождение с записью / попытка и после своей в этом же событии → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_failed_route_in_place_is_retried() {
    const REPLACE: &str = "route replace";
    let tries = |x: &Fx| x.lines().iter().filter(|l| l.contains(REPLACE) && !l.contains("unreachable")).count();
    for child in [false, true] {
        let (x, own) = if child {
            let mut x = child_with(&PARENT.parse().unwrap(), "running", "running", Some("amneziawg")).await;
            x.swap_dns().set(Err("нет ответа"));
            x.adopted().await;
            x.edit(x.new_server()).await;
            (x, Event::ParentUp)
        } else {
            let (x, _) = waiting().await;
            x.isp2(true);
            x.edit(record::TunnelEdit { wan: Some(WanRef::Iface("ISP2".into())), ..record::TunnelEdit::default() }).await;
            (x, Event::Wan(WanChange::Up("ISP2".into())))
        };
        assert!(x.t().endpoint_route().is_some() && matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
        x.rec.rule(REPLACE, Run::Fail);
        let other = || Event::Wan(WanChange::Up("PPPoE0".into()));
        for (case, (ev, n)) in [(own, 1), (Event::World, 0), (Event::Enable, 1), (other(), 1), (Event::KmodLoaded, 1)].into_iter().enumerate() {
            tokio::time::sleep(OWN_WINDOW * 2).await;
            let was = tries(&x);
            x.ev(ev);
            x.sync().await;
            assert_eq!(tries(&x) - was, n, "{child} {case}: {:?}", x.lines());
            assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{child} {case}: {:?}", x.reason());
            assert!(x.t().endpoint_route().is_some());
        }
        x.rec.unrule(REPLACE);
        let was = tries(&x);
        x.ev(other());
        x.sync().await;
        assert_eq!(tries(&x) - was, 1, "{child}: {:?}", x.lines());
        assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{child}: {:?}", x.reason());
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!(tries(&x) - was, 1, "{child}: {:?}", x.lines());
    }
}

// Р14, Р25: наш `down` прошёл, снос упал, а его хук ещё в пути — карта хуков показывает «поднят».
// Просьба включить, сорвавшаяся на списке, помнится: туннель поднимает следующий повод. Мутация: карте
// верят и при неподтверждённом `down` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_cut_enable_after_our_down_is_finished() {
    let (x, dns) = waiting().await;
    dns.set(Ok("192.0.2.77"));
    x.rec.rule(LINK_DEL, Run::Fail);
    x.ev(Event::Suspend(tokio::sync::oneshot::channel().0));
    x.sync().await;
    assert_eq!(x.ups(), [false], "{:?}", x.posts());
    x.f.rule("", Reply::FailList);
    x.w.ndms.ifaces().mark_dirty();
    x.ev(Event::KmodLoaded);
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    x.rec.unrule(LINK_DEL);
    x.list_back();
    x.hooks(x.conf_hook("disabled"), true).await;
    tokio::time::sleep(OWN_WINDOW * 2).await;
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    assert!(x.t().enabled());
    assert_eq!((x.ups().last(), x.reason(), x.t().restart_pending()), (Some(&true), None, false), "{:?}", x.posts());
}

// Р25: две правки подряд, старт второй упал, а хуки всех трёх наших команд пришли после — ни один не
// «выключение не нами»: намерение и причина на месте, повод поднимает. Мутация: `running` закрывает нашу
// команду и в своём окне → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r25_late_own_hooks_are_not_external() {
    for at in ["setconf", "link add", "wan"] {
        let (x, dns) = waiting().await;
        dns.set(Ok("192.0.2.77"));
        x.ev(Event::World);
        x.sync().await;
        if at == "wan" {
            x.no_wan();
        } else {
            x.rec.rule(at, Run::Fail);
        }
        let mut e = x.new_mtu();
        e.interface.as_mut().unwrap().mtu = 1300;
        x.edit(e).await;
        assert_eq!(x.ups(), [false, true, false], "{at}: {:?}", x.posts());
        let reason = x.reason();
        assert!(reason.is_some(), "{at}");
        for level in ["disabled", "running", "disabled"] {
            x.hooks(x.conf_hook(level), true).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        tokio::time::sleep(CONF_SETTLE * 2).await;
        x.sync().await;
        assert_eq!((x.t().enabled(), x.reason()), (true, reason), "{at}");
        x.rec.unrule(at);
        x.isp2(true);
        x.ev(Event::Wan(WanChange::Up("ISP2".into())));
        x.sync().await;
        assert_eq!((x.ups().last(), x.reason()), (Some(&true), None), "{at}: {:?}", x.posts());
    }
}

// WAN сменили у ждущего, когда NDMS молчал: ожил — маршрут переезжает, хотя DNS всё ещё нет; дальше
// команд нет. Мутация: маршрут с записью не сверяется / переставляется каждый раз → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_wan_change_of_waiting_survives_silent_ndms() {
    let (x, _) = waiting().await;
    x.isp2(true);
    x.f.rule("", Reply::FailList);
    x.edit(record::TunnelEdit { wan: Some(WanRef::Iface("ISP2".into())), ..record::TunnelEdit::default() }).await;
    assert!(x.t().stale() && matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    assert_eq!(x.t().endpoint_route().unwrap().wan.as_deref(), Some("PPPoE0"));
    x.f.clear_rules();
    // Правила имён WAN снялись вместе с отказом.
    x.isp2(true);
    x.f.rule("\"name\":\"PPPoE0\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"ppp0"}}}"#));
    x.w.ndms.ifaces().mark_dirty();
    x.ev(Event::World);
    x.sync().await;
    assert_eq!(x.t().endpoint_route().unwrap().wan.as_deref(), Some("ISP2"), "{:?}", x.lines());
    assert_eq!(x.mem().active_wan.as_deref(), Some("ISP2"));
    assert!(matches!(x.reason(), Some(Reason::Dns(_))) && !x.t().stale(), "{:?}", x.reason());
    tokio::time::sleep(OWN_WINDOW * 2).await;
    let n = x.lines().len();
    x.ev(Event::World);
    x.sync().await;
    assert!(x.lines()[n..].is_empty(), "{:?}", &x.lines()[n..]);
}

// То же — смена родителя на другого: у обоих WAN в маршруте нет. Мутация: сверка только по WAN →
// красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_parent_change_of_waiting_survives_silent_ndms() {
    let (first, second): (TunnelId, TunnelId) = (PARENT.parse().unwrap(), "t-cccccc".parse().unwrap());
    let mut x = child_with(&first, "running", "running", Some("amneziawg")).await;
    x.iface("OpkgTun5", "par2 [awgm:t-cccccc]", "running");
    x.dev("opkgtun5", "amneziawg");
    let p = second.clone();
    x.owned(move |d, _| {
        record::create(d, p.clone(), sample("par2"), None, 1)?;
        record::set_enabled(d, &p, true)?;
        record::set_link(d, &p, Some(Link::from_system(Backend::Kernel, "OpkgTun5".into(), "opkgtun5".into())))
    })
    .await;
    x.swap_dns().set(Err("нет ответа"));
    x.adopted().await;
    x.edit(x.new_server()).await;
    x.f.rule("", Reply::FailList);
    x.edit(record::TunnelEdit { wan: Some(WanRef::Tunnel(second)), ..record::TunnelEdit::default() }).await;
    assert_eq!(x.t().endpoint_route().unwrap().dev, "opkgtun4");
    x.f.clear_rules();
    x.w.ndms.ifaces().mark_dirty();
    tokio::time::sleep(OWN_WINDOW * 2).await;
    x.ev(Event::World);
    x.sync().await;
    assert_eq!(x.t().endpoint_route().unwrap().dev, "opkgtun5", "{:?}", x.lines());
    assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
}

// Р28, Р25: NDMS отверг остановку ради правки — по хукам она не повторяется; туннель работает, и
// выключение из веб-морды — не наше. «Старт» — повод. Мутация: повтор по признаку без отказа /
// отвергнутая остановка — «наша» → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r28_rejected_stop_of_waiting_edit() {
    for web in [false, true] {
        let (x, dns) = waiting().await;
        dns.set(Ok("192.0.2.77"));
        x.f.rule("\"up\":false", Reply::Status("busy"));
        for _ in 0..3 {
            x.ev(Event::World);
            x.sync().await;
            tokio::time::sleep(OWN_WINDOW * 2).await;
        }
        assert_eq!(x.ups(), [false], "{:?}", x.posts());
        assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());
        x.f.clear_rules();
        x.f.clear();
        if web {
            // Отказ сменился на `Dns`: повод повтора — снова любой хук.
            dns.set(Err("нет ответа"));
            x.ev(Event::Enable);
            x.sync().await;
            assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
            dns.set(Ok("192.0.2.77"));
            x.web(false).await;
            assert!(!x.t().enabled() && x.posts().is_empty(), "{:?}", x.posts());
        } else {
            x.ev(Event::Enable);
            x.sync().await;
            x.assert_restarted("192.0.2.77:443");
        }
    }
}

// Новое имя не разрешается никогда: в журнале одна строка, а не на каждую пачку хуков. Мутация: W на
// каждую попытку / отказ прежней правки глушит строку новой → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_unresolvable_name_logged_once() {
    crate::log::take_lines();
    let (x, dns) = waiting().await;
    for _ in 0..5 {
        x.ev(Event::World);
        x.sync().await;
    }
    assert_eq!(logged("W ", "правка не применена").len(), 1);
    // Правка применена; позже то же имя не разрешилось снова — новая строка.
    dns.set(Ok("192.0.2.77"));
    x.ev(Event::World);
    x.sync().await;
    dns.set(Err("нет ответа"));
    x.edit(peer_edit(&x.t(), |p| p.endpoint = "192.0.2.9:1".into())).await;
    assert!(!x.t().restart_pending(), "{:?}", x.reason());
    x.edit(x.new_server()).await;
    assert_eq!(logged("W ", "правка не применена").len(), 1);
}

// Ядро убито между нашим `down` и сносом устройства: конфигурация прежняя, интерфейс выключен,
// намерение «включён» — `Boot` поднимает со всей правкой. Мутация: `Boot` — не повод поднять →
// красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_boot_raises_waiting_with_live_device() {
    let (mut x, dns) = waiting().await;
    dns.set(Ok("192.0.2.77"));
    x.conf("disabled");
    x.w.ndms.ifaces().mark_dirty();
    x.rebooted().await;
    assert_eq!(x.ups(), [true], "{:?}", x.posts());
    assert_eq!(x.setconf_endpoint(), "192.0.2.77:443");
    assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
}

// Запись ждущего снесли, пока ядро не работало: как у любого — своё убрано, `link` снят, без
// пересоздания. «Старт» создаёт заново. Мутация: снос — отказ правки → `link`
// остаётся, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_removed_while_waiting() {
    let (mut x, dns) = waiting().await;
    dns.set(Ok("192.0.2.77"));
    x.f.drop_iface(Be::K.ndms());
    x.w.ndms.ifaces().mark_dirty();
    x.rebooted().await;
    assert_eq!(x.reason(), Some(Reason::RemovedExternally));
    assert!(x.posts().is_empty() && x.t().link().is_none(), "{:?}", x.posts());
    x.ev(Event::Enable);
    x.sync().await;
    assert!(!x.posts().is_empty(), "создание записи");
}
