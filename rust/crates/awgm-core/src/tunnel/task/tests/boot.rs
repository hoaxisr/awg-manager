//! Правка endpoint, старт ядра и матрица правок.

use super::*;
use super::reroute::V6_EP;
use super::reroute::PEER_KEY;
use super::window::NOT_US_UP;
use super::window::logged;
use super::reroute::live;
use super::refusals::child_with;

// Финальное ревью (minor): правка endpoint nativewg — новый адрес в памяти задачи, и
// перерезолв на тот же новый адрес команд не шлёт. Мутация: память не обновлена →
// `endpoint` прежний, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_native_endpoint_edit_updates_mem() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.converge().await;
    let p = x.t().peer().clone();
    let e = record::PeerEdit {
        public_key: p.public_key,
        preshared_key: None,
        endpoint: "192.0.2.9:51820".into(),
        allowed_ips: p.allowed_ips,
        persistent_keepalive: p.persistent_keepalive,
    };
    x.edit(record::TunnelEdit { peer: Some(e), ..record::TunnelEdit::default() }).await;
    assert_eq!(x.reason(), None);
    assert_eq!(x.mem().endpoint, Some("192.0.2.9:51820".parse().unwrap()));
    x.f.clear();
    x.ev(Event::Wan(WanChange::Addr("PPPoE0".into())));
    x.sync().await;
    assert_eq!(x.posts(), Vec::<Value>::new());
}

#[tokio::test(start_paused = true)]
async fn tunnels_b18_parent_up_reroutes_child() {
    let parent: TunnelId = PARENT.parse().unwrap();
    let x = child_with(&parent, "disabled", "running", Some("amneziawg")).await;
    x.ev(Event::ParentUp);
    x.sync().await;
    let lines = x.lines();
    assert!(has(&lines, "set opkgtun3 peer"), "{lines:?}");
    assert!(has(&lines, "route replace 192.0.2.1/32 dev opkgtun4"), "{lines:?}");
    assert!(has(&lines, "route replace unreachable 192.0.2.1/32"), "{lines:?}");
    assert_eq!(x.posts(), Vec::<Value>::new());
    assert_eq!(x.reason(), None);
}

// Мутация: `Boot` у поднятого — холодный старт / обычный шаг → `link del`/POST, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b6_boot_adopt_syncs_without_recreate() {
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    x.go();
    x.ev(Event::Boot);
    x.sync().await;
    let lines = x.lines();
    assert!(has(&lines, &format!("{AWG} syncconf")), "{lines:?}");
    assert!(!has(&lines, "link del") && !has(&lines, "link add"), "{lines:?}");
    assert_eq!(x.posts(), Vec::<Value>::new());
    assert_eq!(x.reason(), None);
    // nativewg: перерезолв на адрес пира в ядре — тот же, команд нет; другой (DDNS
    // сменился, пока ядро стояло) — перенацеливание. Мутация: `Boot` без перерезолва →
    // второй случай без POST, красный.
    for (at, moved) in [("192.0.2.1:51820", false), ("192.0.2.200:51820", true)] {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.wg.set("nwg2", vec![live(at, true)]);
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        assert_eq!(x.posts().iter().any(|p| p.to_string().contains("192.0.2.1:51820")), moved, "{:?}", x.posts());
        assert_eq!(x.ups(), Vec::<bool>::new());
        assert_eq!(x.reason(), None);
    }
}

// Ре-ревью: nativewg после рестарта ядра — активный WAN из текущего выбора, failback
// работает. Мутация: `Boot` без заполнения → активный неизвестен, `connect` нет, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_boot_native_fills_active_wan_failback_works() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.wg.set("nwg2", vec![live("192.0.2.1:51820", true)]);
    x.isp2(false);
    x.go();
    x.ev(Event::Boot);
    x.sync().await;
    assert_eq!(x.mem().active_wan.as_deref(), Some("ISP2"));
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    let mut map = map_from_fixture(KN1810);
    let mut i = map["PPPoE0"].clone();
    i.id = "ISP2".into();
    map.insert("ISP2".into(), i);
    map.get_mut("PPPoE0").unwrap().priority = 10;
    let ch = x.wan.lock().unwrap().update(&map, &BTreeSet::new(), &|_| Some("eth3".into()));
    assert_eq!(ch, [WanChange::Up("PPPoE0".into())]);
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    assert_eq!(x.mem().active_wan.as_deref(), Some("PPPoE0"));
    assert!(x.posts().iter().any(|p| p.to_string().contains("\"connect\":true")), "{:?}", x.posts());
}

// Ре-ревью: kernel, привязанный к другому WAN, на `Wan(Up|Addr)` чужого WAN не трогается;
// привязанный к этому — маршрут заново. Мутация: перерезолв на любой WAN → команды, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_kernel_reresolve_only_own_or_auto_wan() {
    for (bound, touched) in [("ISP2", false), ("PPPoE0", true)] {
        let mut x = fx(Be::K, "disabled", None, |c| c.wan = WanRef::Iface(bound.into())).await;
        x.isp2(true);
        x.converge().await;
        x.f.clear();
        x.lines_from = x.rec.lines().len();
        x.ev(Event::Wan(WanChange::Addr("PPPoE0".into())));
        x.sync().await;
        assert_eq!(has(&x.lines(), "route replace"), touched, "{bound}: {:?}", x.lines());
    }
}

#[tokio::test(start_paused = true)]
async fn tunnels_r20_boot_enabled_but_disabled_starts_with_info_line() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "disabled", None, |_| {}).await;
        crate::log::take_lines();
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        assert_eq!(x.ups(), [true], "{be:?}");
        assert_eq!(x.reason(), None);
        assert_eq!(logged("I ", "интерфейс выключен — поднимаю").len(), 1, "{be:?}");
    }
}

// Финальное ревью (declined#2): запись NDMS по `link` пропала, пока ядро не работало, —
// `Boot` её не пересоздаёт. Мутация: без проверки записи на `Boot` → создание/импорт,
// красный.
#[tokio::test(start_paused = true)]
async fn tunnels_boot_link_record_gone_removed_externally() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "disabled", None, |_| {}).await;
        x.f.drop_iface(be.ndms());
        x.w.ndms.ifaces().mark_dirty();
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        assert_eq!(x.reason(), Some(Reason::RemovedExternally), "{be:?}");
        assert_eq!(x.posts(), Vec::<Value>::new(), "{be:?}");
        assert!(x.t().link().is_none(), "{be:?}");
        assert!(x.t().enabled(), "{be:?}");
    }
}

// Мутация: `Boot` при `!enabled` без W / со стопом → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r5_boot_disabled_but_up_untouched_one_w() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
        x.intent(false).await;
        crate::log::take_lines();
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        assert_eq!(x.sent(), (0, 0), "{be:?}: {:?}", x.posts());
        assert_eq!(logged("W ", NOT_US_UP).len(), 1, "{be:?}");
        assert_eq!(x.observed().await, State::External);
    }
}

// Мутации: имя — стоп/старт; `default_route` не шлётся; `interface` у kernel без
// перезапуска; у выключенного kernel — команды → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_edit_matrix() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
        x.adopted().await;
        x.edit(x.rename()).await;
        let posts = x.posts();
        assert_eq!(posts.len(), 1, "{be:?}: {posts:?}");
        assert!(posts[0].to_string().contains("\"description\":\"renamed [awgm:t-aaaaaa]\""), "{posts:?}");
        assert!(x.ups().is_empty() && x.lines().is_empty(), "{be:?}: {:?}", x.lines());
        assert_eq!(x.reason(), None);
    }
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    x.adopted().await;
    x.edit(record::TunnelEdit { default_route: Some(true), ..record::TunnelEdit::default() }).await;
    let posts = x.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0], json!({"ip": {"route": posts[0]["ip"]["route"].clone()}}));
    assert!(x.lines().is_empty(), "{:?}", x.lines());

    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    x.adopted().await;
    x.edit(x.new_mtu()).await;
    let lines = x.lines();
    assert_eq!(x.ups(), [false, true], "{:?}", x.posts());
    assert!(has(&lines, &format!("{AWG} setconf")) && !has(&lines, "syncconf"), "{lines:?}");
    assert_eq!(x.reason(), None);

    let mut x = fx(Be::K, "disabled", Some("tun"), |_| {}).await;
    x.intent(false).await;
    x.go();
    x.edit(x.new_mtu()).await;
    assert_eq!(x.sent(), (0, 0), "{:?}", x.posts());
    assert_eq!(x.reason(), None);
}

// Мутация: команда до `prove` → POST, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i4_rename_of_unlabelled_record_sends_nothing() {
    for (be, dev) in [(Be::N, None), (Be::K, Some("tun"))] {
        let mut x = fx(be, "running", dev, |_| {}).await;
        x.iface(be.ndms(), "tun", "running");
        x.go();
        x.edit(x.rename()).await;
        assert_eq!(x.sent(), (0, 0), "{be:?}: {:?}", x.posts());
        assert_eq!(x.reason(), Some(Reason::Foreign(be.ndms().into())), "{be:?}");
    }
}

// Мутация: без `confirm` (запись по карте) → POST по отсутствующей, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i4_edit_when_record_absent_sends_nothing() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
        x.go();
        // Карта видела запись: решение по ней прошло бы мимо сноса.
        x.w.ndms.ifaces().snapshot(Duration::MAX).await.unwrap();
        x.f.drop_iface(be.ndms());
        x.edit(x.rename()).await;
        assert_eq!(x.sent(), (0, 0), "{be:?}: {:?}", x.posts());
        assert_eq!(x.reason(), Some(Reason::RemovedExternally), "{be:?}");
    }
}

// Мутация: страж без сравнения / и в своём окне / и для IPv4 → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_native_v6_endpoint_guard_resets_on_hook() {
    let stat = |ep: &str| vec![PeerStat { public_key: PEER_KEY, endpoint: Some(ep.parse().unwrap()), last_handshake: None, rx: 0, tx: 0, allowed_ips: vec![] }];
    let guard = format!("{WG} set nwg2 peer AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= endpoint {V6_EP}");
    // Иной endpoint — одна команда `wg set`, в NDMS ничего.
    let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = V6_EP.into()).await;
    x.wg.set("nwg2", stat("[2001:db8::9]:51820"));
    x.go();
    x.ev(Event::Hook(x.own_hook()));
    x.sync().await;
    assert_eq!(x.lines(), std::slice::from_ref(&guard));
    assert_eq!(x.posts(), Vec::<Value>::new());
    // Тот же — команд нет.
    let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = V6_EP.into()).await;
    x.wg.set("nwg2", stat(V6_EP));
    x.go();
    x.ev(Event::Hook(x.own_hook()));
    x.sync().await;
    assert_eq!(x.sent(), (0, 0));
    // IPv4 — тоже: его адрес ведёт сам NDMS.
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.wg.set("nwg2", stat("192.0.2.9:51820"));
    x.go();
    x.ev(Event::Hook(x.own_hook()));
    x.sync().await;
    assert_eq!(x.sent(), (0, 0));
    // В своём окне — команд нет; после него — есть.
    let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = V6_EP.into()).await;
    x.wg.set("nwg2", stat("[2001:db8::9]:51820"));
    x.go();
    x.edit(x.rename()).await;
    assert_eq!(x.posts().len(), 1);
    x.ev(Event::Hook(x.own_hook()));
    x.sync().await;
    assert!(x.lines().is_empty(), "{:?}", x.lines());
    x.after_window().await;
    x.ev(Event::Hook(x.own_hook()));
    x.sync().await;
    assert_eq!(x.lines(), [guard]);
}

// CARRY задачи 13 (t2): выключение в веб-морде в окне правки имени — без `up`/`down` —
// разбирается пробой через `CONF_SETTLE` (стенд 21.12 08:41). Мутация: поглощение в
// любом своём окне → проба только в конце окна, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_t2_window_after_name_edit_still_settles() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "disabled", None, |_| {}).await;
        x.settled().await;
        x.edit(x.rename()).await;
        let t0 = Instant::now();
        let posts = x.posts().len();
        assert!(x.posts()[posts - 1].to_string().contains("renamed"), "{be:?}: {:?}", x.posts());
        tokio::time::sleep(Duration::from_secs(10)).await;
        x.disabled_burst().await;
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(!x.t().enabled(), "{be:?}");
        assert!(Instant::now() < t0 + OWN_WINDOW);
        assert_eq!(x.posts().len(), posts, "{be:?}");
    }
}
