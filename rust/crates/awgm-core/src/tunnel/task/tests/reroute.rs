//! Поднятый включённый: WAN, перенацеливание, переразрешение имени.

use super::*;
use super::observe::now_unix;
use super::observe::peer;

// --- Поднятый включённый: WAN, перенацеливание, правка, приём (задача 14) ---

/// Резолвер с подменяемым ответом: задача держит копию мира, ответ меняется по ходу.
#[derive(Default)]
pub(super) struct SwapDns {
    answer: std::sync::Mutex<Option<Result<Vec<IpAddr>, String>>>,
    pub(super) calls: AtomicUsize,
}

impl SwapDns {
    pub(super) fn set(&self, r: Result<&str, &str>) {
        *self.answer.lock().unwrap() = Some(r.map(|a| vec![a.parse().unwrap()]).map_err(str::to_owned));
    }

    /// Несколько адресов; порядок в каждом ответе — следующий по кругу.
    pub(super) fn set_all(&self, ips: &[&str]) {
        *self.answer.lock().unwrap() = Some(Ok(ips.iter().map(|a| a.parse().unwrap()).collect()));
    }
}

impl route::Resolve for SwapDns {
    fn resolve<'a>(
        &'a self,
        host: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<IpAddr>, String>> + Send + 'a>> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut answer = self.answer.lock().unwrap();
        let r = answer.clone().unwrap_or_else(|| Err(format!("{host}: нет ответа")));
        if let Some(Ok(ips)) = &mut *answer {
            ips.rotate_left(1);
        }
        Box::pin(async move { r })
    }
}

pub(super) const V6_EP: &str = "[2001:db8::1]:51820";
/// Ключ пира `sample` — 32 нулевых байта.
pub(super) const PEER_KEY: [u8; 32] = [0; 32];

/// Пир записи в устройстве; `nets` — с сетями: без них `Boot` применяет запись заново.
pub(super) fn live(ep: &str, nets: bool) -> PeerStat {
    let allowed_ips = if nets { vec![("0.0.0.0".parse().unwrap(), 0)] } else { vec![] };
    PeerStat { public_key: PEER_KEY, endpoint: Some(ep.parse().unwrap()), last_handshake: None, rx: 0, tx: 0, allowed_ips }
}

/// Поднятый nativewg, чей сервер задан именем, а имя — IPv6; событий ещё не было.
pub(super) async fn on_v6() -> (Fx, Arc<SwapDns>) {
    let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
    let dns = x.swap_dns();
    dns.set(Ok("2001:db8::1"));
    x.wg.set("nwg2", vec![live(V6_EP, true)]);
    (x, dns)
}

impl Fx {
    /// Поднятый не нами при включённом намерении принят задачей (`Boot`): память шага —
    /// WAN `PPPoE0`, endpoint. Счёт запросов и команд — с нуля после.
    pub(super) async fn adopted(&mut self) {
        self.go();
        self.ev(Event::Boot);
        self.sync().await;
        assert_eq!(self.reason(), None, "{:?}", self.lines());
        self.f.clear();
        self.lines_from = self.rec.lines().len();
    }

    /// Правка записи и событие `Edited` с прежней.
    pub(super) async fn edit(&self, e: record::TunnelEdit) {
        let old = self.t();
        self.owned(move |d, id| record::edit(d, id, e, None)).await;
        self.ev(Event::Edited(Box::new(old)));
        self.sync().await;
    }

    pub(super) fn rename(&self) -> record::TunnelEdit {
        record::TunnelEdit { name: Some("renamed".into()), ..record::TunnelEdit::default() }
    }

    pub(super) fn new_mtu(&self) -> record::TunnelEdit {
        let i = self.t().interface().clone();
        let e = record::InterfaceEdit { private_key: None, addresses: i.addresses, mtu: 1380, dns: i.dns, awg: i.awg };
        record::TunnelEdit { interface: Some(e), ..record::TunnelEdit::default() }
    }

    pub(super) fn swap_dns(&mut self) -> Arc<SwapDns> {
        let r = Arc::new(SwapDns::default());
        self.w.dns = r.clone();
        r
    }

    /// WAN `ISP2` (устройство `eth4`) поднят — в списке NDMS и в модели; `PPPoE0` — по `pppoe_up`.
    pub(super) fn isp2(&self, pppoe_up: bool) -> Vec<WanChange> {
        self.f.set_iface("ISP2", json!({"state": "up", "address": "10.2.2.2"}));
        self.f.rule("\"name\":\"ISP2\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"eth4"}}}"#));
        std::fs::create_dir_all(self.w.sysfs.join("eth4")).unwrap();
        self.w.ndms.ifaces().mark_dirty();
        let mut map = map_from_fixture(KN1810);
        let mut i = map["PPPoE0"].clone();
        i.id = "ISP2".into();
        map.insert("ISP2".into(), i);
        if !pppoe_up {
            map.get_mut("PPPoE0").unwrap().ipv4 = "pending".into();
        }
        self.wan.lock().unwrap().update(&map, &BTreeSet::new(), &|_| Some("eth3".into()))
    }

    pub(super) fn no_wan(&self) -> Vec<WanChange> {
        let mut map = map_from_fixture(KN1810);
        map.get_mut("PPPoE0").unwrap().ipv4 = "pending".into();
        self.wan.lock().unwrap().update(&map, &BTreeSet::new(), &|_| Some("eth3".into()))
    }

    pub(super) fn own_hook(&self) -> Hook {
        Hook {
            kind: HookKind::IfLayerChanged,
            id: self.be.ndms().into(),
            system_name: self.be.kernel().into(),
            layer: "link".into(),
            level: "running".into(),
            address: String::new(),
        }
    }
}

// Мутация: условие `Running` (свежее рукопожатие) вместо `admin_up` → маршрут не
// переезжает, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_q4_failover_moves_route_at_once() {
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    x.wg.set("opkgtun3", vec![peer(Some(now_unix() - 1000), 1, 1)]);
    x.adopted().await;
    assert_eq!(x.mem().active_wan.as_deref(), Some("PPPoE0"));
    let changes = x.isp2(false);
    assert!(changes.contains(&WanChange::Down("PPPoE0".into())), "{changes:?}");
    x.ev(Event::Wan(WanChange::Down("PPPoE0".into())));
    x.sync().await;
    let lines = x.lines();
    assert!(has(&lines, "route del 192.0.2.1/32"), "{lines:?}");
    assert!(has(&lines, "route replace 192.0.2.1/32 via 10.1.1.1 dev eth4"), "{lines:?}");
    assert!(x.ups().is_empty(), "{:?}", x.posts());
    assert_eq!(x.reason(), None);
    assert_eq!(x.mem().active_wan.as_deref(), Some("ISP2"));
}

#[tokio::test(start_paused = true)]
async fn tunnels_q4_no_wan_left_keeps_interface_up() {
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    x.adopted().await;
    x.no_wan();
    x.ev(Event::Wan(WanChange::Down("PPPoE0".into())));
    x.sync().await;
    assert_eq!(x.reason(), Some(Reason::WanDown));
    assert_eq!(x.sent(), (0, 0), "{:?} {:?}", x.posts(), x.lines());
    // Явная привязка ждёт свой WAN, даже при поднятом другом.
    let mut x = fx(Be::K, "running", Some("amneziawg"), |c| c.wan = WanRef::Iface("PPPoE0".into())).await;
    x.adopted().await;
    x.isp2(false);
    x.ev(Event::Wan(WanChange::Down("PPPoE0".into())));
    x.sync().await;
    assert_eq!(x.reason(), Some(Reason::WanDown));
    assert_eq!(x.sent(), (0, 0), "{:?} {:?}", x.posts(), x.lines());
    // nativewg — маршрут ведёт прошивка.
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.adopted().await;
    x.isp2(false);
    x.ev(Event::Wan(WanChange::Down("PPPoE0".into())));
    x.sync().await;
    assert_eq!((x.reason(), x.sent()), (None, (0, 0)));
}

// Финальное ревью C1: PPPoE переподнялся (устройство `ppp0` пересоздано — строка
// маршрута до endpoint ушла с ним), адрес endpoint тот же. Мутации: `place_route` с
// «тот же — команд нет» / перерезолв kernel только на новом IP → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_c1_kernel_wan_recreated_route_replaced() {
    // Поднятый: `Wan(Up)` с тем же IP.
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    x.adopted().await;
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    assert!(has(&x.lines(), "route replace 192.0.2.1/32 via 10.1.1.1 dev ppp0"), "{:?}", x.lines());
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    assert_eq!(x.reason(), None);
    // Повтор `WanDown` по `Wan(Up)` — приём работающего.
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    x.adopted().await;
    x.no_wan();
    x.ev(Event::Wan(WanChange::Down("PPPoE0".into())));
    x.sync().await;
    assert_eq!(x.reason(), Some(Reason::WanDown));
    x.wan.lock().unwrap().update(&map_from_fixture(KN1810), &BTreeSet::new(), &|_| Some("ppp0".into()));
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    assert!(has(&x.lines(), "route replace 192.0.2.1/32 via 10.1.1.1 dev ppp0"), "{:?}", x.lines());
    assert!(x.ups().is_empty(), "{:?}", x.posts());
    assert_eq!(x.reason(), None);
}

// Финальное ревью I4: авто-режим после failover — вернулся предпочтительный WAN, тот же
// адрес endpoint: путь обратно на него. Мутация: без сравнения выбора с активным →
// kernel остаётся на ISP2 (маршрут через eth4), nativewg — без POST, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i4_auto_failback_to_preferred_wan() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "disabled", None, |_| {}).await;
        x.converge().await;
        assert_eq!(x.mem().active_wan.as_deref(), Some("PPPoE0"), "{be:?}");
        x.isp2(false);
        x.ev(Event::Wan(WanChange::Down("PPPoE0".into())));
        x.ev(Event::Wan(WanChange::Up("ISP2".into())));
        x.sync().await;
        assert_eq!(x.mem().active_wan.as_deref(), Some("ISP2"), "{be:?}");
        // PPPoE0 вернулся и предпочтительнее.
        let mut map = map_from_fixture(KN1810);
        let mut i = map["PPPoE0"].clone();
        i.id = "ISP2".into();
        map.insert("ISP2".into(), i);
        map.get_mut("PPPoE0").unwrap().priority = 10;
        let ch = x.wan.lock().unwrap().update(&map, &BTreeSet::new(), &|_| Some("eth3".into()));
        assert_eq!(ch, [WanChange::Up("PPPoE0".into())]);
        x.f.clear();
        x.lines_from = x.rec.lines().len();
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        assert_eq!(x.mem().active_wan.as_deref(), Some("PPPoE0"), "{be:?}");
        assert_eq!(x.reason(), None, "{be:?}");
        assert!(x.ups().is_empty(), "{be:?}: {:?}", x.posts());
        match be {
            Be::K => assert!(has(&x.lines(), "route replace 192.0.2.1/32 via 10.1.1.1 dev ppp0"), "{:?}", x.lines()),
            Be::N => assert!(x.posts().iter().any(|p| p.to_string().contains("\"connect\":true")), "{:?}", x.posts()),
        }
        // Ещё один `Wan(Up)` того же: выбор равен активному — у nativewg команд нет.
        if be == Be::N {
            x.f.clear();
            x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
            x.sync().await;
            assert!(x.posts().is_empty(), "{:?}", x.posts());
        }
    }
}

// Мутация: разбор WAN/родителя/хука до проверки `enabled` → команды, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_n5_external_tunnel_untouched_by_wan_parent_hook() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "running", Some("amneziawg"), |c| {
            if be == Be::N {
                c.peer.endpoint = V6_EP.into();
            }
        })
        .await;
        x.wg.set(be.kernel(), vec![PeerStat { public_key: PEER_KEY, endpoint: Some("[2001:db8::9]:1".parse().unwrap()), last_handshake: None, rx: 0, tx: 0, allowed_ips: vec![] }]);
        let dns = x.swap_dns();
        dns.set(Ok("192.0.2.7"));
        x.intent(false).await;
        x.isp2(false);
        x.go();
        for e in [
            Event::Wan(WanChange::Down("PPPoE0".into())),
            Event::Wan(WanChange::Up("ISP2".into())),
            Event::Wan(WanChange::Addr("ISP2".into())),
            Event::ParentUp,
            Event::Hook(x.own_hook()),
        ] {
            x.ev(e);
        }
        x.sync().await;
        tokio::time::sleep(OWN_WINDOW + Duration::from_secs(1)).await;
        x.ev(Event::Hook(x.own_hook()));
        x.sync().await;
        assert_eq!(x.sent(), (0, 0), "{be:?}: {:?} {:?}", x.posts(), x.lines());
        assert_eq!(dns.calls.load(std::sync::atomic::Ordering::SeqCst), 0, "{be:?}");
    }
}

// Мутация: перенацеливание nativewg на любой смене WAN (без сравнения адреса) / никогда
// → красный. kernel на том же IP маршрут ставит всегда (C1) — его тест выше.
#[tokio::test(start_paused = true)]
async fn tunnels_q8_reresolve_on_wan_change_retargets_only_on_new_ip() {
    let mut x = fx(Be::N, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
    let dns = x.swap_dns();
    dns.set(Ok("192.0.2.1"));
    x.converge().await;
    x.f.clear();
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    assert_eq!(x.posts(), Vec::<Value>::new());
    dns.set(Ok("192.0.2.7"));
    x.ev(Event::Wan(WanChange::Addr("PPPoE0".into())));
    x.sync().await;
    assert!(x.posts().iter().any(|p| p.to_string().contains("192.0.2.7:51820")), "{:?}", x.posts());
    assert_eq!(x.mem().endpoint, Some("192.0.2.7:51820".parse().unwrap()));
    assert_eq!(x.reason(), None);

    let mut x = fx(Be::K, "running", Some("amneziawg"), |c| c.peer.endpoint = format!("{HOST}:51820")).await;
    let dns = x.swap_dns();
    dns.set(Ok("192.0.2.1"));
    x.adopted().await;
    dns.set(Ok("192.0.2.7"));
    x.ev(Event::Wan(WanChange::Addr("PPPoE0".into())));
    x.sync().await;
    let lines = x.lines();
    assert!(has(&lines, "set opkgtun3 peer AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= endpoint 192.0.2.7:51820"), "{lines:?}");
    assert!(has(&lines, "route del 192.0.2.1/32"), "{lines:?}");
    assert!(has(&lines, "route replace 192.0.2.7/32"), "{lines:?}");
    assert_eq!(x.posts(), Vec::<Value>::new());
    assert_eq!(x.mem().endpoint, Some("192.0.2.7:51820".parse().unwrap()));
    assert_eq!(x.reason(), None);
}

// pingcheck B11: адрес держится, пока он среди ответов, а смена WAN kernel перенацеливает и на нём (C1).
// Мутация: первый адрес ответа вместо прежнего → `awg set` и POST с другим, красный.
#[tokio::test(start_paused = true)]
async fn wan_change_keeps_address_still_in_answer() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        let dns = x.swap_dns();
        dns.set_all(&["192.0.2.1", "192.0.2.7"]);
        x.converge().await;
        let ep = x.mem().endpoint.unwrap();
        for _ in 0..3 {
            x.f.clear();
            x.lines_from = x.rec.lines().len();
            x.ev(Event::Wan(WanChange::Addr("PPPoE0".into())));
            x.sync().await;
            assert_eq!(x.mem().endpoint, Some(ep), "{be:?}");
            assert_eq!(x.posts(), Vec::<Value>::new(), "{be:?}");
            let route = format!("route replace {}/32", ep.ip());
            assert_eq!(has(&x.lines(), &route), be == Be::K, "{be:?}: {:?}", x.lines());
            assert!(!has(&x.lines(), "route del"), "{be:?}: {:?}", x.lines());
        }
    }
}

// Перенацеливание nativewg — команды NDMS: их хуки повтором отказа не служат, чужой хук после
// своего окна — служит. Мутация: своё окно не открыто → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_q8_native_retarget_opens_own_window() {
    let mut x = fx(Be::N, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
    let dns = x.swap_dns();
    dns.set(Ok("192.0.2.1"));
    x.converge().await;
    tokio::time::sleep(OWN_WINDOW * 2).await;
    dns.set(Ok("192.0.2.7"));
    x.f.rule("192.0.2.7", Reply::Transport);
    x.ev(Event::Wan(WanChange::Addr("PPPoE0".into())));
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    x.f.clear_rules();
    x.f.clear();
    x.ev(Event::World);
    x.sync().await;
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    tokio::time::sleep(OWN_WINDOW * 2).await;
    x.ev(Event::World);
    x.sync().await;
    assert!(!x.posts().is_empty());
}

// Отказ резолва: nativewg — команд нет; kernel — маршрут на известный адрес (C1).
#[tokio::test(start_paused = true)]
async fn tunnels_q8_resolve_failure_keeps_running() {
    for be in [Be::N, Be::K] {
        let mut x = fx(be, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        let dns = x.swap_dns();
        dns.set(Ok("192.0.2.1"));
        x.converge().await;
        x.f.clear();
        x.lines_from = x.rec.lines().len();
        dns.set(Err("SERVFAIL"));
        crate::log::take_lines();
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        x.sync().await;
        assert_eq!(logged("W ", "SERVFAIL").len(), 1, "{be:?}");
        assert_eq!(x.reason(), None);
        assert_eq!(x.posts(), Vec::<Value>::new(), "{be:?}");
        assert_eq!(has(&x.lines(), "route replace 192.0.2.1/32"), be == Be::K, "{be:?}: {:?}", x.lines());
        assert_eq!(x.mem().endpoint, Some("192.0.2.1:51820".parse().unwrap()));
    }
}
