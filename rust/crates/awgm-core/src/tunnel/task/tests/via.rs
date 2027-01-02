//! «Авто» у обычного nativewg (B54): к какому WAN привязан пир на роутере после каждого события и сколько это стоило
//! команд.

use super::*;
use super::convert::kernel_tunnel;
use super::reroute::live;
use super::stale::peer_edit;
use super::swap::OLD;

fn wan(w: WanRef) -> record::TunnelEdit {
    record::TunnelEdit { wan: Some(w), ..Default::default() }
}

fn to(server: &str, x: &Fx) -> record::TunnelEdit {
    peer_edit(&x.t(), |p| p.endpoint = server.into())
}

/// Поднятый «Авто» к серверу `HOST`; пир на роутере привязан к `at` (`None` — ни к чему). Ядро ещё не стартовало, DNS
/// молчит: адрес пира уже известен устройству.
async fn up(at: Option<&str>) -> Fx {
    let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
    x.dns(&[]);
    x.wg.set("nwg2", vec![live(OLD, true)]);
    x.peer_at(at);
    x.go();
    x
}

/// То же после старта ядра, с верной привязкой.
async fn led() -> Fx {
    let x = up(Some("PPPoE0")).await;
    x.on(Event::Boot).await;
    assert_eq!((x.sent(), x.at().await), ((0, 0), some("PPPoE0")));
    x
}

fn some(w: &str) -> (Option<String>, Option<String>) {
    (Some(w.into()), Some(w.into()))
}

impl Fx {
    fn peer_at(&self, at: Option<&str>) {
        self.f.drop_peers("Wireguard2");
        self.f.set_peer("Wireguard2", KEY, "192.0.2.1");
        if let Some(at) = at {
            self.f.bind_peers("Wireguard2", at);
        }
    }

    /// Привязка пира на роутере и WAN в ответе.
    async fn at(&self) -> (Option<String>, Option<String>) {
        let wan = observe(&self.w, &self.t(), &self.mem()).await.active_wan;
        (self.w.ndms.peer_via("Wireguard2", KEY).await.unwrap(), wan)
    }

    /// WAN роутера — ровно эти: id, `ip global`, приоритет; меньше нуля — лежит. Перемены разобраны задачей.
    async fn wans(&self, all: &[(&str, bool, i64)]) {
        let mut map = map_from_fixture(KN1810);
        let sample = map.remove("PPPoE0").unwrap();
        for (id, global, priority) in all {
            let mut i = sample.clone();
            (i.id, i.global, i.priority) = ((*id).into(), *global, *priority);
            if *priority < 0 {
                i.ipv4 = "pending".into();
            }
            map.insert(i.id.clone(), i);
        }
        let changes = self.wan.lock().unwrap().update(&map, &BTreeSet::new(), &|_| Some("eth3".into()));
        for c in changes {
            self.on(Event::Wan(c)).await;
        }
    }
}

// Старт и запись, заведённая без старта (включить её могут и в веб-морде): привязка — к выбранному WAN. Мутации: `via` у
// «Авто» пуст; запись без привязки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_start_and_new_record_name_wan() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.peer_at(None);
    x.go();
    x.on(Event::Enable).await;
    assert_eq!((x.ups(), x.reason(), x.at().await), (vec![true], None, some("PPPoE0")));

    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.intent(false).await;
    x.go();
    x.unlink().await;
    x.ev(Event::Created);
    x.import_seen().await;
    x.sync().await;
    assert_eq!(x.reason(), None);
    assert!(x.batch_text().contains(r#""connect":{"via":"PPPoE0"}"#), "{}", x.batch_text());
}

// Старт ядра под работающим туннелем: без привязки или с чужой пир перевешивается один раз, с верной роутеру не уходит
// ничего. Привязка не прочитана — как неверная. Мутации: привязку не читать; верить любой → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_boot_binds_running_peer_once() {
    for (at, silent) in [(None, false), (Some("ISP2"), false), (Some("PPPoE0"), true)] {
        let x = up(at).await;
        if silent {
            x.f.get_rule("/rci/show/rc/interface/", Reply::Http { status: 500, detail: "" });
        }
        x.on(Event::Boot).await;
        x.f.clear_rules();
        assert_eq!((x.posts().len(), x.ups(), x.reason(), x.at().await), (1, vec![], None, some("PPPoE0")), "{at:?}");
        x.on(Event::Wan(WanChange::Up("PPPoE0".into()))).await;
        assert_eq!(x.posts().len(), 1, "{at:?}");
    }
    led().await;
}

// Выключенный при старте ядра не трогается; включили в веб-морде — привязка к нынешнему WAN. Мутация: приём без
// привязки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_web_enable_binds_to_current_wan() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.intent(false).await;
    x.go();
    x.on(Event::Boot).await;
    x.wans(&[("ISP2", true, 0)]).await;
    assert_eq!(x.sent(), (0, 0), "{:?}", x.posts());
    x.hooks(x.conf_hook("running"), true).await;
    tokio::time::sleep(CONF_SETTLE * 2).await;
    x.sync().await;
    assert_eq!((x.t().enabled(), x.ups(), x.at().await), (true, vec![], some("ISP2")));
}

// Упал WAN, другой поднят: пир — сразу на другом, одной командой и при молчащем DNS; вернулся — обратно. Чужое падение —
// ничего. Мутации: `Down` не разбирать; ждать DNS; при возврате сравнивать с выбором, а не с привязкой → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_peer_follows_main_wan() {
    let x = led().await;
    for isp2 in [5, -1, 5] {
        x.wans(&[("PPPoE0", true, 10), ("ISP2", true, isp2)]).await;
    }
    assert_eq!(x.sent(), (0, 0), "{:?}", x.posts());
    for (pppoe, to) in [(-1, "ISP2"), (10, "PPPoE0")] {
        x.f.clear();
        x.wans(&[("PPPoE0", true, pppoe), ("ISP2", true, 5)]).await;
        assert_eq!((x.posts().len(), x.ups(), x.reason(), x.at().await), (1, vec![], None, some(to)), "{to}");
    }
}

// Сменили приоритеты, ни один WAN не падал: пир — на новом основном. Мутация: модель о смене основного молчит → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_priority_change_moves_peer() {
    let x = led().await;
    x.wans(&[("PPPoE0", true, 10), ("ISP2", true, 5)]).await;
    x.wans(&[("PPPoE0", true, 10), ("ISP2", true, 20)]).await;
    assert_eq!((x.posts().len(), x.at().await), (1, some("ISP2")));
}

// Единственный WAN упал и вернулся, остался лишь интерфейс без `ip global`, WAN удалили: роутеру ничего, прежнюю
// привязку возвращает прошивка. С ней же уходят правка и перезапуск, и в ответе — она. Удалённый WAN роутер в `via`
// отверг бы. Мутации: выход — любой `public`; упал — привязка ни к чему; называть и удалённый; в ответе — выбор модели
// → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_only_wan_down_sends_nothing() {
    let x = led().await;
    for all in [&[("PPPoE0", true, -1)][..], &[("PPPoE0", true, 0)], &[], &[("PPPoE0", true, 0)], &[("PPPoE0", true, -1), ("ISP2", false, 9)]] {
        x.wans(all).await;
        assert_eq!((x.sent(), x.reason(), x.at().await), ((0, 0), None, some("PPPoE0")), "{all:?}");
    }
    x.edit(to("192.0.2.9:51820", &x)).await;
    assert_eq!((x.reason(), x.at().await), (None, some("PPPoE0")));
    x.on(Event::Restart).await;
    assert_eq!((x.ups(), x.reason(), x.at().await), (vec![false, true], None, some("PPPoE0")));
    x.wans(&[]).await;
    x.edit(to("192.0.2.10:51820", &x)).await;
    assert_eq!((x.reason(), x.at().await.0), (None, None));
}

// Выход не определён — у поднятого WAN нет `ip global` — или сервер может стоять в своей сети: выбирает прошивка, как
// раньше, и со сменой WAN. Мутации: назвать WAN без `ip global`; не смотреть на адрес сервера → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_unknown_way_is_left_to_firmware() {
    for (global, server) in [(false, "192.0.2.1"), (true, "192.168.1.5"), (true, "100.64.0.1")] {
        let mut x = fx(Be::N, "disabled", None, |c| c.peer.endpoint = format!("{server}:51820")).await;
        x.peer_at(None);
        x.go();
        x.wans(&[("ISP2", global, 9)]).await;
        x.on(Event::Enable).await;
        assert_eq!((x.reason(), x.at().await), (None, (None, Some("ISP2".into()))), "{server}");
        assert!(x.batch_text().contains(r#""connect":true"#), "{}", x.batch_text());
        x.f.clear();
        x.wans(&[("ISP2", global, 9), ("PPPoE0", global, 10)]).await;
        assert_eq!(x.posts(), Vec::<Value>::new(), "{server}");
    }
}

// Роутер не ответил на переход: следующий повод повторяет его, и при молчащем DNS. Мутация: без известного адреса
// → `Dns`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_silent_router_is_asked_again() {
    let x = led().await;
    x.f.rule("\"connect\"", Reply::Transport);
    x.wans(&[("ISP2", true, 0)]).await;
    x.router_speaks().await;
    assert_eq!((x.reason(), x.at().await), (None, some("ISP2")));
}

// Правка сервера, отвергнутая правка с возвратом, «Авто» ↔ выбранный WAN. Мутации: правка, возврат — без выбранного WAN;
// привязку после правки не запоминать → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_edits_keep_peer_on_wan() {
    for refused in [false, true] {
        let x = led().await;
        if refused {
            x.f.rule("192.0.2.9", Reply::Status("nope"));
        }
        x.edit(to("192.0.2.9:51820", &x)).await;
        assert_eq!(x.reason().is_some(), refused, "{:?}", x.reason());
        assert!(!x.batch_text().contains(r#""connect":true"#), "{}", x.batch_text());
        assert_eq!(x.at().await, some("PPPoE0"), "{refused}");
    }
    let x = led().await;
    x.wans(&[("PPPoE0", true, 10), ("ISP2", true, 5)]).await;
    for (to, at) in [(WanRef::Iface("ISP2".into()), "ISP2"), (WanRef::Auto, "PPPoE0")] {
        x.edit(wan(to)).await;
        assert_eq!((x.reason(), x.at().await), (None, some(at)));
        x.f.clear();
        x.on(Event::Wan(WanChange::Up("PPPoE0".into()))).await;
        assert_eq!(x.posts(), Vec::<Value>::new(), "{at}");
    }
}

// Полное применение записи и перевод выключенного с модуля ядра: включить потом могут и в веб-морде. Мутации: каждое —
// без выбранного WAN → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_whole_record_names_wan() {
    let x = up(None).await;
    x.intent(false).await;
    x.stale(true).await;
    x.conf("disabled");
    x.w.ndms.ifaces().mark_dirty();
    x.on(Event::Boot).await;
    assert_eq!((x.t().stale(), x.reason(), x.at().await.0.as_deref()), (false, None, Some("PPPoE0")));

    let x = kernel_tunnel("disabled", None, |_| {}).await;
    x.intent(false).await;
    assert_eq!(x.convert().await, Ok(()));
    assert!(x.batch_text().contains(r#""connect":{"via":"PPPoE0"}"#), "{}", x.batch_text());
}

// Сервер был в своей сети, стал внешним: правка называет WAN, и следующий его подъём роутеру ничего не шлёт. Мутация:
// привязку нового пира не запомнить → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_server_moved_outside_gets_wan() {
    let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = "192.168.1.5:51820".into()).await;
    x.peer_at(None);
    x.adopted().await;
    x.edit(to("192.0.2.9:51820", &x)).await;
    assert_eq!((x.reason(), x.at().await), (None, some("PPPoE0")));
    x.f.clear();
    x.on(Event::Wan(WanChange::Up("PPPoE0".into()))).await;
    assert_eq!(x.posts(), Vec::<Value>::new());
}

// Выбранный WAN упал — ждёт его же, хотя другой поднят. Мутация: перевешивать и выбранный → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_chosen_wan_is_not_left() {
    let x = led().await;
    x.edit(wan(WanRef::Iface("PPPoE0".into()))).await;
    x.f.clear();
    x.wans(&[("ISP2", true, 0)]).await;
    assert_eq!((x.posts(), x.at().await.0.as_deref()), (vec![], Some("PPPoE0")));
}

// Строка до сервера от сборки с #1759 снимается со стартом ядра — и у выключенного, — а туннель этого не замечает; ждавшим
// её адреса об этом сказано. Не снялась — строка в журнале, ошибки у туннеля нет. Мутации: не снимать; только у
// включённого; отказ — без журнала → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_old_line_is_dropped_on_boot() {
    let line = || record::EndpointRoute { ip: "192.0.2.1".parse().unwrap(), dev: "ppp0".into(), wan: Some("PPPoE0".into()), guard: false, parent: None };
    for (on, ok) in [(true, true), (false, true), (true, false)] {
        let mut x = up(Some("PPPoE0")).await;
        x.owned(move |d, id| {
            record::set_enabled(d, id, on)?;
            record::set_endpoint_route(d, id, Some(line()))
        })
        .await;
        if !on {
            x.conf("disabled");
            x.w.ndms.ifaces().mark_dirty();
        }
        if !ok {
            x.rec.rule("route del 192.0.2.1/32", Run::FailWith("RTNETLINK answers: Operation not permitted"));
        }
        crate::log::take_lines();
        x.on(Event::Boot).await;
        assert!(has(&x.lines(), "route del 192.0.2.1/32 dev ppp0"), "{on}: {:?}", x.lines());
        assert_eq!((x.t().endpoint_route().is_none(), x.posts(), x.reason()), (ok, vec![], None), "{on}");
        assert_eq!(logged("W ", "прежний маршрут до сервера не снят").len(), usize::from(!ok));
        let freed = std::iter::from_fn(|| x.notices.as_mut().unwrap().try_recv().ok()).any(|n| matches!(n, Notice::RouteFreed(_)));
        assert_eq!(freed, ok, "{on}");
    }
}
