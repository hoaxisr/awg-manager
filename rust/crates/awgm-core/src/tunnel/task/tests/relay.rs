//! Поднятый туннель через локальное реле: WAN, адрес сервера и правки (B35–B38, B45а, B47, B49).

use super::*;
use super::reroute::SwapDns;
use super::stale::peer_edit;
use crate::tunnel::checks;
use awgm_proto::check::{CheckEdit, TunnelCheck};
use awgm_proto::events::CoreEvent;

const LOCAL: &str = "127.0.0.1:13255";
const NEW_PORT: &str = "127.0.0.1:13256";

/// Туннель через реле к серверу `HOST` (192.0.2.1), `conf`; пир в устройстве стоит на реле.
async fn relay(conf: &str, edit: impl FnOnce(&mut TunnelCreate)) -> (Fx, Arc<SwapDns>) {
    let mut x = fx(Be::N, conf, None, |c| {
        c.relay_port = Some(13255);
        c.peer.endpoint = format!("{HOST}:4500");
        edit(c);
    })
    .await;
    let dns = x.swap_dns();
    dns.set(Ok("192.0.2.1"));
    if conf == "running" {
        x.wg.set("nwg2", vec![super::reroute::live(LOCAL, true)]);
        x.listed_link(true);
    }
    (x, dns)
}

/// То же, поднятый, принятый и на связи: маршрут стоит через `PPPoE0`, обещанный стартом ядра повтор пиру уже был
/// (`tunnels_b35_boot_returns_lost_peer`), своё окно прошло.
async fn adopted(edit: impl FnOnce(&mut TunnelCreate)) -> (Fx, Arc<SwapDns>) {
    let (mut x, dns) = relay("running", edit).await;
    x.adopted().await;
    assert_eq!(x.server().await, at("192.0.2.1:4500", "PPPoE0"));
    x.link(false).await;
    x.link(true).await;
    x.after_window().await;
    x.count_from_here();
    (x, dns)
}

fn port_edit() -> record::TunnelEdit {
    record::TunnelEdit { relay_port: Some(13256), ..Default::default() }
}

fn at(ep: &str, wan: &str) -> Option<(String, String)> {
    Some((ep.into(), wan.into()))
}

/// Пиру повторены адрес реле и привязка.
fn nudged() -> Vec<Value> {
    let peer = |p: Value| json!({"interface": {"Wireguard2": {"wireguard": {"peer": [p]}}}});
    vec![json!([peer(json!({"key": KEY, "endpoint": {"address": LOCAL}})), peer(json!({"key": KEY, "connect": true}))])]
}

impl Fx {
    /// `endpoint` и `activeWan` ответа — ядром, у которого памяти нет: только по записи (B38).
    async fn server(&self) -> Option<(String, String)> {
        let o = observe(&self.w, &self.t(), &Mem::default()).await;
        let shown = observe(&self.w, &self.t(), &self.mem()).await;
        assert_eq!((&o.endpoint, &o.active_wan), (&shown.endpoint, &shown.active_wan));
        assert!(!has(&self.rec.lines(), "wg set"), "{:?}", self.rec.lines());
        o.endpoint.map(|e| e.to_string()).zip(o.active_wan)
    }

    fn listed_link(&self, up: bool) {
        let mut v = crate::tunnel::tests::kit::iface_of(LABEL, "running");
        v["conf-layer"] = json!("running");
        v["link"] = json!(if up { "up" } else { "down" });
        self.f.set_iface(self.be.ndms(), v);
        self.w.ndms.ifaces().mark_dirty();
    }

    /// Связь появилась или пропала: в списке роутера и хуком слоя `link`.
    async fn link(&self, up: bool) {
        self.listed_link(up);
        let level = if up { "running" } else { "pending" };
        self.hooks(vec![(Duration::ZERO, Hook { level: level.into(), ..self.own_hook() })], false).await;
    }

    /// `PPPoE0` снова поднят, как был.
    fn pppoe_back(&self) {
        self.wan.lock().unwrap().update(&map_from_fixture(KN1810), &BTreeSet::new(), &|_| Some("eth3".into()));
    }
}

fn pppoe_down() -> WanChange {
    WanChange::Down("PPPoE0".into())
}

// Старт из ядра: маршрут через устройство WAN по имени ядра, а не NDMS. «Стоп» и удаление маршрут снимают.
// Мутация: `target` без устройства у реле / `dev` — имя NDMS → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b32_b34_start_and_stop_lead_the_route() {
    for delete in [false, true] {
        let (mut x, _) = relay("disabled", |_| {}).await;
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!((x.reason(), x.ups(), x.server().await), (None, vec![true], at("192.0.2.1:4500", "PPPoE0")));
        assert!(has(&x.lines(), "route replace 192.0.2.1/32 via 10.1.1.1 dev ppp0"), "{:?}", x.lines());
        x.hooks(x.conf_hook("running"), true).await;
        if delete {
            assert_eq!(x.delete().await, Ok(()));
        } else {
            x.intent(false).await;
            x.ev(Event::Disable);
            x.sync().await;
        }
        assert!(has(&x.lines(), "route del 192.0.2.1/32 dev ppp0"), "{:?}", x.lines());
        assert_eq!(x.server().await, None);
    }
}

// Активный WAN упал — маршрут на другой; пиру без связи повторены адрес и привязка, пиру на связи — ничего, пока она
// есть: пропала — повторены, один раз. Мутация: падение WAN — дело только kernel / пира не трогать / трогать и на
// связи / пропавшую позже связь не замечать / повторять на каждый хук / падение любого WAN — повод → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b35_failover_moves_route_and_nudges_lost_peer() {
    for linked in [false, true] {
        let (x, _) = adopted(|_| {}).await;
        x.link(linked).await;
        x.on(Event::Wan(WanChange::Down("ISP9".into()))).await;
        assert_eq!((x.posts(), x.lines()), (vec![], vec![]), "чужой WAN");
        x.isp2(false);
        x.on(Event::Wan(pppoe_down())).await;
        assert_eq!((x.reason(), x.server().await), (None, at("192.0.2.1:4500", "ISP2")));
        assert!(has(&x.lines(), "route del 192.0.2.1/32 dev ppp0"), "{:?}", x.lines());
        assert!(has(&x.lines(), "route replace 192.0.2.1/32 via 10.1.1.1 dev eth4"), "{:?}", x.lines());
        if linked {
            assert_eq!(x.posts(), Vec::<Value>::new());
            x.link(false).await;
        }
        assert_eq!(x.posts(), nudged(), "{linked}");
        x.after_window().await;
        x.link(false).await;
        assert_eq!(x.posts(), nudged(), "{linked}");
    }
}

// Старт ядра: что было с WAN без него, неизвестно. Пиру без связи — повтор сразу, на связи — когда её не станет.
// Мутация: `Boot` пира не касается / трогать и на связи / потом не заметить → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b35_boot_returns_lost_peer() {
    for linked in [false, true] {
        let (mut x, _) = relay("running", |_| {}).await;
        x.listed_link(linked);
        x.rebooted().await;
        assert_eq!(x.server().await, at("192.0.2.1:4500", "PPPoE0"));
        assert_eq!(x.posts(), if linked { vec![] } else { nudged() }, "{linked}");
        x.link(false).await;
        assert_eq!(x.posts(), nudged(), "{linked}");
    }
}

// Связь пропала внутри своего окна: второго хука не будет — повтор сразу, и только один. Мутация: в окне хук не
// смотреть → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b35_link_lost_in_own_window_is_nudged() {
    let (x, _) = adopted(|_| {}).await;
    x.edit(x.rename()).await;
    assert_ne!(x.posts(), Vec::<Value>::new());
    x.f.clear();
    x.isp2(false);
    x.on(Event::Wan(pppoe_down())).await;
    assert_eq!(x.posts(), Vec::<Value>::new());
    for _ in 0..3 {
        x.link(false).await;
        assert_eq!(x.posts(), nudged());
    }
}

// Поднялся посторонний WAN — пиру ничего, и потом тоже; событие своего WAN или смена выхода — повтор. Мутация: повторять
// на подъём любого / своего WAN не замечать / смены выхода не замечать / `Addr` не обещает повтора → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b35_only_own_wan_touches_peer() {
    for linked in [false, true] {
        let (x, _) = adopted(|_| {}).await;
        x.link(linked).await;
        x.on(Event::Wan(WanChange::Up("ISP9".into()))).await;
        assert_eq!(x.server().await, at("192.0.2.1:4500", "PPPoE0"));
        x.link(false).await;
        assert_eq!(x.posts(), Vec::<Value>::new(), "чужой WAN {linked}");
        x.link(linked).await;
        x.on(Event::Wan(WanChange::Addr("PPPoE0".into()))).await;
        assert_eq!(x.posts(), if linked { vec![] } else { nudged() }, "свой WAN {linked}");
        x.link(false).await;
        assert_eq!(x.posts(), nudged(), "свой WAN {linked}");
        x.after_window().await;
        x.f.clear();
        // Предпочтительным стал `ISP2`, а событие — о другом: о смене выхода говорит сам выход.
        x.isp2(true);
        x.on(Event::Wan(WanChange::Addr("ISP9".into()))).await;
        assert_eq!((x.server().await, x.posts()), (at("192.0.2.1:4500", "ISP2"), nudged()), "выход {linked}");
    }
}

// Упал WAN — DNS не ждём: адрес известен. Маршрут до него держит другой — и тогда, хотя своей строки уже нет. Мутация:
// разрешать имя на `Down` / на освободившийся маршрут / адрес снятой строки забыт → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b35_failover_goes_without_dns() {
    for held in [false, true] {
        let (mut x, dns) = relay("running", |_| {}).await;
        x.add_parent(&PARENT.parse().unwrap(), "disabled").await;
        x.adopted().await;
        dns.set(Err("нет ответа"));
        let calls = || dns.calls.load(std::sync::atomic::Ordering::SeqCst);
        let before = calls();
        x.isp2(false);
        x.hold_route("192.0.2.1", held).await;
        x.on(Event::Wan(pppoe_down())).await;
        if held {
            assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
            assert_eq!(x.server().await, None);
            x.hold_route("192.0.2.1", false).await;
            x.on(Event::RouteFreed).await;
        }
        assert_eq!((x.reason(), x.server().await, calls()), (None, at("192.0.2.1:4500", "ISP2"), before), "{held}");
    }
}

// Другого WAN нет, или привязка явная, — причина, команд нет; поднялся — маршрут заново, пиру без связи —
// повтор. Мутация: явную привязку вести через другой WAN / повтор пиру на связи → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b35_b36_waits_for_wan() {
    for (bound, linked) in [(false, false), (false, true), (true, false)] {
        let (mut x, _) = adopted(|c| if bound { c.wan = WanRef::Iface("PPPoE0".into()) }).await;
        x.link(linked).await;
        if bound { x.isp2(false) } else { x.no_wan() };
        x.on(Event::Wan(pppoe_down())).await;
        assert_eq!((x.reason(), x.sent()), (Some(Reason::WanDown), (0, 0)), "{bound} {linked}");
        x.pppoe_back();
        x.on(Event::Wan(WanChange::Up("PPPoE0".into()))).await;
        assert_eq!((x.reason(), x.server().await), (None, at("192.0.2.1:4500", "PPPoE0")), "{bound} {linked}");
        assert!(has(&x.lines(), "route replace 192.0.2.1/32 via 10.1.1.1 dev ppp0"), "{:?}", x.lines());
        assert_eq!((x.posts().is_empty(), x.ups()), (linked, vec![]), "{bound} {linked}: {:?}", x.posts());
        x.lines_from = x.rec.lines().len();
        x.link(true).await;
    }
}

// Новый адрес имени: маршрут переехал, модулям сказано, в NDMS — ничего. DNS молчит или отдал один IPv6 — всё прежнее.
// Мутация: молчание — отказ / IPv6 принят / адрес уходит в NDMS / маршрут не переставлен → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b37_new_address_moves_route_only() {
    let (x, dns) = adopted(|_| {}).await;
    x.link(true).await;
    for silent in [Err("нет ответа"), Ok("2001:db8::1")] {
        dns.set(silent);
        x.on(Event::Wan(WanChange::Addr("PPPoE0".into()))).await;
        assert_eq!((x.reason(), x.server().await), (None, at("192.0.2.1:4500", "PPPoE0")), "{silent:?}");
    }
    let _told = crate::tunnel::events::spawn(x.w.store.subscribe(), x.w.bus.clone());
    let mut tap = x.w.bus.tap();
    dns.set(Ok("192.0.2.9"));
    x.on(Event::Wan(WanChange::Addr("PPPoE0".into()))).await;
    assert_eq!((x.reason(), x.server().await), (None, at("192.0.2.9:4500", "PPPoE0")));
    assert!(has(&x.lines(), "route del 192.0.2.1/32"), "{:?}", x.lines());
    assert!(has(&x.lines(), "route replace 192.0.2.9/32"), "{:?}", x.lines());
    assert_eq!(x.posts(), Vec::<Value>::new());
    let e = tap.recv().await.unwrap();
    assert!(matches!(&*e, crate::bus::Event::Core(CoreEvent::TunnelChanged { id }) if *id == x.id), "{e:?}");
}

// Имя с несколькими адресами: порядок в ответах меняется, маршрут — нет. Мутация: прежний адрес не удерживать → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b37_address_order_moves_nothing() {
    let (x, dns) = adopted(|_| {}).await;
    dns.set_all(&["192.0.2.9", "192.0.2.1"]);
    for _ in 0..3 {
        x.on(Event::Wan(WanChange::Addr("PPPoE0".into()))).await;
        assert_eq!(x.server().await, at("192.0.2.1:4500", "PPPoE0"));
    }
    assert!(!has(&x.lines(), "route del") && !has(&x.lines(), "192.0.2.9"), "{:?}", x.lines());
}

// Повтор пиру отвергла связь с NDMS: что из него дошло, неизвестно — следующая попытка его шлёт и пиру на связи.
// Мутация: щадить пира при любой причине → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b35_cut_nudge_is_sent_again() {
    let (x, _) = adopted(|_| {}).await;
    x.link(false).await;
    x.f.rule(LOCAL, Reply::Transport);
    x.on(Event::Wan(WanChange::Addr("PPPoE0".into()))).await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    x.link(true).await;
    x.after_window().await;
    x.f.clear_rules();
    x.f.clear();
    x.on(Event::World).await;
    assert_eq!((x.reason(), x.posts()), (None, nudged()));
}

// Ядро перезапущено, DNS молчит: адрес и WAN — из записанного маршрута, хотя в устройстве 127.0.0.1. Мутация: адрес из
// памяти или устройства → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b38_restart_keeps_server_from_route() {
    let (mut x, dns) = adopted(|_| {}).await;
    dns.set(Err("нет ответа"));
    x.rebooted().await;
    assert_eq!((x.reason(), x.server().await), (None, at("192.0.2.1:4500", "PPPoE0")));
    assert_eq!(x.posts(), Vec::<Value>::new());
}

// Сменили один сервер: в NDMS ничего, маршрут — к новому. Имя не разрешилось — туннель работает на прежнем, правка
// ждёт. Мутация: пир ставится заново / правка принята без адреса / маршрут остался → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b47_server_edit_moves_route_only() {
    let (x, dns) = adopted(|_| {}).await;
    dns.set(Err("нет ответа"));
    x.edit(peer_edit(&x.t(), |p| p.endpoint = "new.example:4600".into())).await;
    assert_eq!((x.t().restart_pending(), x.server().await), (true, at("192.0.2.1:4500", "PPPoE0")));
    assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
    dns.set(Ok("192.0.2.9"));
    x.on(Event::World).await;
    assert_eq!((x.reason(), x.t().restart_pending(), x.server().await), (None, false, at("192.0.2.9:4600", "PPPoE0")));
    assert!(has(&x.lines(), "route del 192.0.2.1/32"), "{:?}", x.lines());
    assert_eq!(x.posts(), Vec::<Value>::new());
}

// Сменили порт реле — новый пир на новом порту, маршрут тот же; и вместе с настройками проверки. Мутация: порт — не
// повод для правки / правка принята за правку одной проверки / счёт проверки остаётся от прежнего порта → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b47_port_edit_renews_peer() {
    let (x, _) = adopted(|_| {}).await;
    let shown = || checks::shown(&x.t(), "", x.w.checks.view(&x.id).as_ref().map(|(p, c)| (p, c.clone())));
    x.w.checks.set(&x.id, x.t().probe(), TunnelCheck { fails: 3, ..shown() });
    assert_eq!(shown().fails, 3);
    // До `Edited`: счёт прежнего порта о новом не говорит.
    x.owned(|d, id| record::edit(d, id, record::TunnelEdit { relay_port: Some(13257), ..Default::default() }, None)).await;
    assert_eq!(shown().fails, 0);
    x.f.clear();
    let check = Some(CheckEdit { interval_sec: Some(60), ..CheckEdit::default() });
    x.edit(record::TunnelEdit { check, ..port_edit() }).await;
    let text = x.batch_text();
    assert!(text.contains(r#""no":true"#) && text.contains(NEW_PORT) && !text.contains("192.0.2."), "{text}");
    assert_eq!((x.reason(), x.t().restart_pending(), x.server().await), (None, false, at("192.0.2.1:4500", "PPPoE0")));
}

// Выключен и включён в веб-морде: маршрут остался, а с включением ставится заново, без второго `up`. Мутация: приём без
// маршрута → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b49_router_toggle_restores_route() {
    let (mut x, _) = adopted(|_| {}).await;
    for (level, on) in [("disabled", false), ("running", true)] {
        x.lines_from = x.rec.lines().len();
        x.hooks(x.conf_hook(level), true).await;
        tokio::time::sleep(CONF_SETTLE * 2).await;
        x.sync().await;
        assert_eq!((x.t().enabled(), x.ups(), x.server().await), (on, vec![], at("192.0.2.1:4500", "PPPoE0")), "{level}");
        assert_eq!(has(&x.lines(), "route replace 192.0.2.1/32"), on, "{:?}", x.lines());
    }
}

// Новый порт отвергнут: пиру возвращён прежний, а не адрес сервера; маршрут на месте. Мутация: прежний адрес — сервер
// записи / возврат с новым портом → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b47_refused_port_returns_old_one() {
    let (x, _) = adopted(|c| c.peer.endpoint = "192.0.2.1:4500".into()).await;
    x.f.rule(NEW_PORT, Reply::Status("nope"));
    x.edit(port_edit()).await;
    let last = x.posts().iter().map(Value::to_string).rfind(|p| p.contains(r#""endpoint""#)).unwrap();
    assert!(last.contains(LOCAL) && !last.contains("192.0.2."), "{last}");
    assert!(matches!(x.reason(), Some(Reason::Rejected(_))) && x.t().restart_pending(), "{:?}", x.reason());
    assert_eq!(x.server().await, at("192.0.2.1:4500", "PPPoE0"));
}

// Реле добавляют туннелю, а DNS молчит: на реле без маршрута пир не переводится. В устройстве от прерванной правки уже
// 127.0.0.1 — это не адрес прежнего сервера. Мутация: принять правку без адреса / сравнивать `peer.endpoint` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b47_relay_is_not_old_server() {
    let (mut x, dns) = relay("running", |c| c.relay_port = None).await;
    x.owned(|d, id| record::set_stale(d, id, true)).await;
    dns.set(Err("нет ответа"));
    x.go();
    x.edit(port_edit()).await;
    assert!(!x.posts().iter().any(|p| p.to_string().contains("127.0.0.1")), "{:?}", x.posts());
    let waits = (x.t().restart_pending(), x.reason());
    assert!(matches!(waits, (true, Some(Reason::Dns(_)))), "{waits:?}");
}

// Маршрут до того же сервера держит другой туннель: «Перезапустить» работающего не гасит. Мутация: путь реле свободен
// всегда / смотреть адрес реле → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_restart_keeps_relayed_one_without_route() {
    let (mut x, _) = relay("running", |_| {}).await;
    x.add_parent(&PARENT.parse().unwrap(), "disabled").await;
    x.adopted().await;
    x.hold_route("192.0.2.1", true).await;
    x.on(Event::Restart).await;
    assert_eq!((x.ups(), x.lines()), (vec![], vec![]), "{:?}", x.posts());
    assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
}

// «Стоп», чей ответ потерян: за `down` идёт снятие маршрута, и хук `down` причину не гасит — повтор доснимает. Мутация:
// `down` — последняя команда → маршрут остался, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b34_cut_stop_releases_route_later() {
    let (x, _) = adopted(|_| {}).await;
    x.f.rule("\"up\":false", Reply::Transport);
    x.intent(false).await;
    x.on(Event::Disable).await;
    x.hooks(x.conf_hook("disabled"), true).await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    assert!(x.t().endpoint_route().is_some());
    x.after_window().await;
    x.on(Event::World).await;
    assert_eq!((x.reason(), x.t().endpoint_route().is_none()), (None, true), "{:?}", x.lines());
}

// Правка ведёт к занятому маршруту — сменой сервера, добавлением реле или сменой WAN: в роутер ничего, маршрут и пир
// прежние, правка ждёт; маршрут освободился — применена, без DNS. Мутация: применять без проверки / проверять и
// лежащего / после отказа разрешать имя заново → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b47_taken_route_refuses_edit() {
    for case in ["сервер", "реле", "WAN"] {
        let (mut x, dns) = relay("running", |c| c.relay_port = c.relay_port.filter(|_| case != "реле")).await;
        x.add_parent(&PARENT.parse().unwrap(), "disabled").await;
        x.adopted().await;
        if case == "WAN" {
            x.isp2(true);
        }
        let was = x.t().endpoint_route().cloned();
        let (ip, e, want) = match case {
            "сервер" => ("192.0.2.9", peer_edit(&x.t(), |p| p.endpoint = "new.example:4600".into()), at("192.0.2.9:4600", "PPPoE0")),
            "реле" => ("192.0.2.1", port_edit(), at("192.0.2.1:4500", "PPPoE0")),
            _ => ("192.0.2.1", record::TunnelEdit { wan: Some(WanRef::Iface("ISP2".into())), ..Default::default() }, at("192.0.2.1:4500", "ISP2")),
        };
        dns.set(Ok(ip));
        x.hold_route(ip, true).await;
        x.edit(e).await;
        assert_eq!((x.posts(), x.lines(), x.t().endpoint_route().cloned()), (vec![], vec![], was), "{case}");
        let waits = (x.t().restart_pending(), x.reason());
        assert!(matches!(waits, (true, Some(Reason::Kernel(_)))), "{case}: {waits:?}");
        dns.set(Err("нет ответа"));
        x.hold_route(ip, false).await;
        x.on(Event::RouteFreed).await;
        assert_eq!((x.reason(), x.t().restart_pending(), x.server().await), (None, false, want), "{case}");
    }
}

// Сервер сменили при лежащем WAN: правка применена, путь ждёт. WAN вернулся, а DNS молчит — маршрут к новому, а не к
// прежнему. Мутация: адрес, до которого маршрут не встал, забыт / помнится и после → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b47_server_edited_without_wan() {
    let (x, dns) = adopted(|_| {}).await;
    x.no_wan();
    x.on(Event::Wan(pppoe_down())).await;
    dns.set(Ok("192.0.2.9"));
    x.edit(peer_edit(&x.t(), |p| p.endpoint = "new.example:4600".into())).await;
    assert_eq!((x.reason(), x.t().restart_pending()), (Some(Reason::WanDown), false));
    dns.set(Err("нет ответа"));
    x.pppoe_back();
    x.on(Event::Wan(WanChange::Up("PPPoE0".into()))).await;
    assert_eq!((x.reason(), x.server().await), (None, at("192.0.2.9:4600", "PPPoE0")));
    // Дальше прежний адрес — у маршрута, а не этот.
    for answer in [Ok("192.0.2.50"), Err("нет ответа")] {
        dns.set(answer);
        x.on(Event::Wan(WanChange::Addr("PPPoE0".into()))).await;
        assert_eq!(x.server().await, at("192.0.2.50:4600", "PPPoE0"), "{answer:?}");
    }
}

// Правка лежащего — включённого, которому не подняться, и выключенного, но поднятого не нами: маршрут ставит старт, а не
// она, и занятость ей не помеха. Мутация: ставить без проверки «поднят» / «включён» / проверять занятость → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b47_edit_of_lying_one_sets_no_route() {
    for (enabled, held) in [(true, true), (true, false), (false, true), (false, false)] {
        let (mut x, dns) = relay(if enabled { "disabled" } else { "running" }, |_| {}).await;
        x.add_parent(&PARENT.parse().unwrap(), "disabled").await;
        x.intent(enabled).await;
        x.f.set_iface("Wireguard9", json!({"address": "10.0.0.2", "state": "up"}));
        x.w.ndms.ifaces().mark_dirty();
        dns.set(Ok("192.0.2.9"));
        x.hold_route("192.0.2.9", held).await;
        x.go();
        x.edit(peer_edit(&x.t(), |p| p.endpoint = "new.example:4600".into())).await;
        assert_eq!((x.t().on_router().is_some(), x.t().endpoint_route(), x.lines()), (false, None, vec![]), "{enabled} {held}: {:?}", x.reason());
    }
}
