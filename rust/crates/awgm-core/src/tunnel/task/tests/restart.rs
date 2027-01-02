//! «Перезапустить»: стоп и старт одним событием, намерение прежнее.

use super::*;
use crate::tunnel::record::EndpointRoute;

impl Fx {
    /// Маршрут до `ip` держит (или отпустил) другой туннель — тот, что в родителях, — через WAN.
    pub(super) async fn hold_route(&self, ip: &str, on: bool) {
        let r = EndpointRoute { ip: ip.parse().unwrap(), dev: "eth9".into(), wan: Some("ISP9".into()), guard: false, parent: None };
        // Уступает строку только обычный nativewg.
        let relay = Some(20000).filter(|_| self.be == Be::N);
        self.owned(move |d, _| {
            record::edit(d, &PARENT.parse().unwrap(), record::TunnelEdit { relay_port: relay, ..Default::default() }, None)?;
            record::set_endpoint_route(d, &PARENT.parse().unwrap(), on.then_some(r))
        })
        .await;
    }
}

// Мутации: без `stop`, без шага `Enable` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_restart_downs_and_raises() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "disabled", None, |_| {}).await;
        x.converge().await;
        x.f.clear();
        let rev = x.t().intent_rev();
        x.ev(Event::Restart);
        x.sync().await;
        assert_eq!(x.ups(), [false, true], "{be:?}: {:?}", x.posts());
        assert_eq!((x.reason(), x.t().enabled(), x.t().intent_rev()), (None, true, rev), "{be:?}");
        assert!(x.notice_up(), "{be:?}");
    }
}

// Выключенный поднят не нами: чужое не роняем (Р5). Мутация: без проверки намерения → `up:false`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_restart_of_disabled_is_nothing() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.go();
    x.intent(false).await;
    x.ev(Event::Restart);
    x.sync().await;
    assert_eq!(x.sent(), (0, 0));
}

// Отказ остановки — причина состояния, вслепую не поднимаем; доводит следующий хук. Мутация: старт и
// после отказа → `up` в том же шаге, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_restart_stops_at_refused_down() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "disabled", None, |_| {}).await;
        x.converge().await;
        x.f.clear();
        x.f.rule("\"up\":false", Reply::Transport);
        x.ev(Event::Restart);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{be:?}: {:?}", x.reason());
        assert!(!x.ups().contains(&true), "{be:?}: {:?}", x.posts());
    }
}

// «Перезапустить» работающего, которому подняться не с чем: родитель лежит — записанный или из ждущей правки, —
// адрес занят, маршрут до сервера держит другой. Причина видна, туннель работает; препятствие ушло — работает
// команда. Мутация: `stop` без проверки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_restart_keeps_working_one_without_path() {
    for be in [Be::K, Be::N] {
        for case in ["родитель", "правка", "адрес", "маршрут"] {
            let conf = if case == "родитель" { "running" } else { "disabled" };
            // Путь nativewg ведёт прошивка.
            if be == Be::N && case != "адрес" {
                continue;
            }
            let at = format!("{be:?} {case}");
            let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
            x.wg.set(be.kernel(), vec![super::reroute::live(super::swap::OLD, true)]);
            let parent: TunnelId = PARENT.parse().unwrap();
            x.dev("opkgtun4", "amneziawg");
            if case == "родитель" { x.under(&parent, conf).await } else { x.add_parent(&parent, conf).await }
            x.adopted().await;
            tokio::time::sleep(OWN_WINDOW * 2).await;
            match case {
                "родитель" => {
                    x.parent_conf_is("disabled");
                    x.on(parent_hook(false)).await;
                }
                "правка" => x.edit(super::refusals::via(&parent)).await,
                "адрес" => {
                    x.f.set_iface("Wireguard9", json!({"address": "10.0.0.2", "state": "up"}));
                    x.w.ndms.ifaces().mark_dirty();
                }
                _ => x.hold_route("192.0.2.1", true).await,
            }
            x.count_from_here();
            x.on(Event::Restart).await;
            assert_eq!((x.ups(), x.lines()), (vec![], vec![]), "{at}: {:?}", x.posts());
            let r = x.reason();
            let want = match case {
                "адрес" => matches!(r, Some(Reason::AddressConflict(_))),
                "маршрут" => matches!(r, Some(Reason::Kernel(_))),
                _ => r == Some(Reason::ParentDown),
            };
            assert!(want, "{at}: {r:?}");
            match case {
                "адрес" => {
                    x.f.set_iface("Wireguard9", json!({"state": "down"}));
                    x.w.ndms.ifaces().mark_dirty();
                }
                "маршрут" => x.hold_route("192.0.2.1", false).await,
                _ => {
                    x.parent_conf_is("running");
                    x.on(parent_up()).await;
                    assert_eq!(x.reason(), None, "{at}");
                    x.count_from_here();
                }
            }
            tokio::time::sleep(OWN_WINDOW * 2).await;
            x.on(Event::Restart).await;
            assert_eq!((x.ups(), x.reason()), (vec![false, true], None), "{at}: {:?}", x.posts());
        }
    }
}

// DNS молчит: он бывает и за самим туннелем, поэтому перезапуску не помеха. Причина видна, вернулся — туннель
// поднялся. Мутация: DNS — отказ до остановки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r27_restart_goes_without_dns() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "running", Some("amneziawg"), |c| c.peer.endpoint = "vpn.example.net:51820".into()).await;
        let dns = x.swap_dns();
        dns.set(Ok("192.0.2.1"));
        x.adopted().await;
        dns.set(Err("SERVFAIL"));
        x.on(Event::Restart).await;
        assert_eq!(x.ups(), vec![false], "{be:?}: {:?}", x.posts());
        assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{be:?}: {:?}", x.reason());
        dns.set(Ok("192.0.2.1"));
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.on(Event::World).await;
        assert_eq!((x.ups(), x.reason()), (vec![false, true], None), "{be:?}: {:?}", x.posts());
    }
}

// Правка ведёт на сервер, маршрут до которого держит другой туннель: прежний работает, пока адрес не свободен.
// Смена WAN до него доходит. Мутация: занятость смотреть после `stop` / повода «маршрут освободился» нет → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_kernel_works_while_edit_route_taken() {
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    x.add_parent(&PARENT.parse().unwrap(), "running").await;
    x.adopted().await;
    x.hold_route("192.0.2.77", true).await;
    x.edit(super::stale::peer_edit(&x.t(), |p| p.endpoint = "192.0.2.77:443".into())).await;
    assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
    assert_eq!((x.ups(), x.t().restart_pending()), (vec![], true));
    assert_eq!(x.t().endpoint_route().unwrap().ip.to_string(), "192.0.2.1");
    x.hold_route("192.0.2.77", false).await;
    x.on(Event::Enable).await;
    assert_eq!((x.ups(), x.t().restart_pending(), x.reason()), (vec![false, true], false, None), "{:?}", x.posts());
}
