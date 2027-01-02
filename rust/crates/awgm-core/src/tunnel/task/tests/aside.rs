//! Поднятый обычный nativewg и его маршрут мимо туннелей (B54): WAN, DNS, старт ядра, правки, занятая строка.

use super::*;
use super::reroute::{SwapDns, live};
use super::stale::peer_edit;

const NO_ROUTE: &str = "маршрут до сервера мимо туннелей не поставлен";

/// Поднятый «Авто» к серверу `HOST` (192.0.2.1), на котором стоит и пир в устройстве; задача не запущена.
async fn plain() -> (Fx, Arc<SwapDns>) {
    let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
    let dns = x.swap_dns();
    dns.set(Ok("192.0.2.1"));
    x.wg.set("nwg2", vec![live("192.0.2.1:51820", true)]);
    (x, dns)
}

async fn adopted() -> (Fx, Arc<SwapDns>) {
    let (mut x, dns) = plain().await;
    x.adopted().await;
    assert_eq!(x.route(), at("192.0.2.1", "PPPoE0"));
    (x, dns)
}

fn at(ip: &str, wan: &str) -> Option<(String, String)> {
    Some((ip.into(), wan.into()))
}

impl Fx {
    /// Записанный маршрут: адрес и WAN.
    fn route(&self) -> Option<(String, String)> {
        self.t().endpoint_route().map(|r| (r.ip.to_string(), r.wan.clone().unwrap()))
    }

    async fn active_wan(&self) -> Option<String> {
        observe(&self.w, &self.t(), &self.mem()).await.active_wan
    }

    fn fresh(&mut self) {
        self.f.clear();
        self.lines_from = self.rec.lines().len();
        crate::log::take_lines();
    }
}

fn wan(up: bool, id: &str) -> Event {
    Event::Wan(if up { WanChange::Up(id.into()) } else { WanChange::Down(id.into()) })
}

// Ядро обновили под работающим туннелем: маршрут встаёт со стартом ядра, роутеру — ничего; не встал — туннель работает
// без ошибки. Мутации: на старте ядра не ставить; отказ — причиной → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_boot_puts_route_of_running_one() {
    for ok in [true, false] {
        let (mut x, _) = plain().await;
        if !ok {
            x.rec.rule("route replace", Run::Fail);
        }
        crate::log::take_lines();
        x.go();
        x.on(Event::Boot).await;
        assert_eq!((x.route(), x.reason(), x.posts()), (at("192.0.2.1", "PPPoE0").filter(|_| ok), None, vec![]));
        assert_eq!(logged("W ", NO_ROUTE).len(), usize::from(!ok));
        assert!(!matches!(x.observed().await, State::Error(_)));
    }
}

// Модель WAN выход знает, а устройства у него в списке роутера нет: старт идёт без маршрута. Мутация: ждать WAN →
// причина вместо `up`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_unnamed_wan_does_not_hold_start() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.f.drop_iface("PPPoE0");
    x.w.ndms.ifaces().mark_dirty();
    crate::log::take_lines();
    x.go();
    x.on(Event::Enable).await;
    assert_eq!((x.reason(), x.ups(), x.route(), logged("W ", NO_ROUTE).len()), (None, vec![true], None, 1));
}

// Упал свой WAN — маршрут сразу на другой, без DNS и без единой команды роутеру; другого нет — строка снята, ошибки нет;
// вернулся — стоит снова. Чужой WAN — ничего. Мутации: `Down` не разбирать; спрашивать DNS; строку на упавшем оставить;
// причина `WanDown`; переставлять и на чужой; WAN в ответе — прежний → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_route_follows_wan() {
    for other in [true, false] {
        let (mut x, dns) = adopted().await;
        x.on(wan(false, "ISP9")).await;
        assert_eq!(x.sent(), (0, 0), "{:?}", x.lines());
        if other { x.isp2(false) } else { x.no_wan() };
        dns.set(Err("нет ответа"));
        let calls = || dns.calls.load(std::sync::atomic::Ordering::SeqCst);
        let before = calls();
        x.on(wan(false, "PPPoE0")).await;
        assert!(has(&x.lines(), "route del 192.0.2.1/32 dev ppp0 proto boot"), "{:?}", x.lines());
        assert_eq!((x.route(), x.reason(), calls()), (at("192.0.2.1", "ISP2").filter(|_| other), None, before));
        assert_eq!(has(&x.lines(), "route replace 192.0.2.1/32 via 10.1.1.1 dev eth4"), other, "{:?}", x.lines());
        if other {
            assert_eq!(x.active_wan().await.as_deref(), Some("ISP2"));
        }
        assert_eq!(x.posts(), Vec::<Value>::new());
        x.wan.lock().unwrap().update(&map_from_fixture(KN1810), &BTreeSet::new(), &|_| Some("eth3".into()));
        x.fresh();
        x.on(wan(true, "PPPoE0")).await;
        assert_eq!((x.route(), x.reason(), x.posts()), (at("192.0.2.1", "PPPoE0"), None, vec![]), "{other}");
        assert!(has(&x.lines(), "route replace 192.0.2.1/32"), "{:?}", x.lines());
    }
}

// Имя сменило адрес: строка до нового раньше, чем он уйдёт пиру, прежняя снята. Мутации: маршрут после пира; не
// переставлять → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_new_address_gets_route_before_peer() {
    let (x, dns) = adopted().await;
    let seen = Arc::new(std::sync::Mutex::new(None));
    let (at_route, f) = (seen.clone(), x.f.clone());
    x.rec.rule("route replace 192.0.2.9/32", Run::Call(Box::new(move || *at_route.lock().unwrap() = Some(f.posts().len()))));
    dns.set(Ok("192.0.2.9"));
    x.on(Event::Wan(WanChange::Addr("PPPoE0".into()))).await;
    assert_eq!((*seen.lock().unwrap(), x.route(), x.reason()), (Some(0), at("192.0.2.9", "PPPoE0"), None));
    assert!(x.batch_text().contains("192.0.2.9:51820"), "{}", x.batch_text());
    assert!(has(&x.lines(), "route del 192.0.2.1/32 dev ppp0"), "{:?}", x.lines());
}

// Роутер отверг новый сервер — маршрут вернулся к прежнему, вместе с пиром. Выбор WAN строку снимает, «Авто» возвращает.
// Мутации: возврат без маршрута; путь правки не по новой записи → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_edits_keep_route_with_peer() {
    let (x, _) = adopted().await;
    x.f.rule("192.0.2.9", Reply::Status("nope"));
    x.edit(peer_edit(&x.t(), |p| p.endpoint = "192.0.2.9:51820".into())).await;
    assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());
    assert_eq!(x.route(), at("192.0.2.1", "PPPoE0"));
    assert!(has(&x.lines(), "route del 192.0.2.9/32"), "{:?}", x.lines());

    let (x, _) = adopted().await;
    for (to, route) in [(WanRef::Iface("PPPoE0".into()), None), (WanRef::Auto, at("192.0.2.1", "PPPoE0"))] {
        x.edit(record::TunnelEdit { wan: Some(to.clone()), ..Default::default() }).await;
        assert_eq!((x.route(), x.reason()), (route, None), "{to:?}");
    }
}

// Строку держит тот, кому она нужна: предупреждение; отпустил — ставится без ошибки и команд роутеру. Поставленной и
// туннелю с привязкой чужая свобода ни к чему. Мутации: `RouteFreed` не разбирать; ставить при каждом; и привязанному;
// занятая строка — помеха перезапуску → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_freed_line_is_taken() {
    let (mut x, _) = plain().await;
    x.add_parent(&PARENT.parse().unwrap(), "disabled").await;
    x.hold_route("192.0.2.1", true).await;
    crate::log::take_lines();
    x.adopted().await;
    assert_eq!((x.route(), logged("W ", NO_ROUTE).len()), (None, 1));
    x.on(Event::Restart).await;
    assert_eq!((x.ups(), x.reason(), x.route()), (vec![false, true], None, None));
    x.fresh();
    x.hold_route("192.0.2.1", false).await;
    x.on(Event::RouteFreed).await;
    assert_eq!((x.route(), x.reason(), x.posts()), (at("192.0.2.1", "PPPoE0"), None, vec![]));
    x.fresh();
    x.on(Event::RouteFreed).await;
    assert_eq!(x.sent(), (0, 0), "{:?}", x.lines());

    let (mut x, _) = plain().await;
    x.owned(|d, id| record::edit(d, id, record::TunnelEdit { wan: Some(WanRef::Iface("PPPoE0".into())), ..Default::default() }, None)).await;
    x.adopted().await;
    for ev in [Event::RouteFreed, wan(true, "PPPoE0"), wan(false, "PPPoE0")] {
        x.on(ev).await;
        assert_eq!(x.sent(), (0, 0), "{:?}", x.lines());
    }
}

// Выключен в веб-интерфейсе и включён там же, а WAN за это время пересоздал устройство: маршрут ставится заново, без
// второго `up`. Мутация: приём без маршрута → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_router_toggle_restores_route() {
    let (mut x, _) = adopted().await;
    for (level, on) in [("disabled", false), ("running", true)] {
        x.fresh();
        x.hooks(x.conf_hook(level), true).await;
        tokio::time::sleep(CONF_SETTLE * 2).await;
        x.sync().await;
        assert_eq!((x.t().enabled(), x.ups(), x.reason()), (on, vec![], None), "{level}");
        assert_eq!(has(&x.lines(), "route replace 192.0.2.1/32"), on, "{:?}", x.lines());
    }
}
