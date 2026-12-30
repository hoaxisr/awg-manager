//! Хуки (Q2, Р27) и родитель (B18).

use super::*;

// --- Хуки (Q2, Р27) ---

impl Sx {
    /// kernel `A` на `OpkgTun3` поднят до старта и принят; endpoint по имени `HOST`.
    async fn adopted_by_host(&mut self) {
        self.dns(&[(HOST, Ok(vec!["192.0.2.1".parse().unwrap()]))]);
        self.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        self.go();
        self.sync().await;
        assert!(has(&self.lines(), "syncconf"), "{:?}", self.lines());
        self.reset();
    }
}

// Мутация: `Wan` на каждый хук (без модели) → перерезолв, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_q2_wan_event_only_on_transition_and_only_for_wan() {
    let mut x = sx().await;
    x.adopted_by_host().await;
    let calls = x.dns_calls();
    for (layer_, level) in [("ctrl", "running"), ("link", "running"), ("ipv4", "running"), ("conf", "running"), ("ipv4", "pending")]
        .iter()
        .cycle()
        .take(10)
    {
        x.hook(layer("Bridge0", "br0", layer_, level)).await;
    }
    x.hook(layer("PPPoE0", "ppp0", "ipv4", "running")).await;
    x.sync().await;
    assert_eq!(x.dns_calls(), calls);
    assert_eq!(x.sent(), (0, 0), "{:?} {:?}", x.posts(), x.lines());
}

#[tokio::test(start_paused = true)]
async fn tunnels_q2_repeated_ifipchanged_same_address_one_resolve() {
    let mut x = sx().await;
    x.adopted_by_host().await;
    let calls = x.dns_calls();
    for (_, h) in hookcap(8..=10, Some(("Wireguard2", "PPPoE0", "ppp0"))) {
        x.hook(h).await;
    }
    x.sync().await;
    assert_eq!(x.dns_calls(), calls + 1);
}

#[tokio::test(start_paused = true)]
async fn tunnels_q2_hooks_routed_by_link_only() {
    const V6: &str = "[2001:db8::1]:51820";
    let stat = |ep: &str| vec![PeerStat { public_key: [0; 32], endpoint: Some(ep.parse().unwrap()), last_handshake: None, rx: 0, tx: 0, allowed_ips: vec![("0.0.0.0".parse().unwrap(), 0)] }];
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "running", None, |c| c.peer.endpoint = V6.into()).await;
    // На `Boot` адрес в ядре верный (перерезолв молчит); затем его сбивает NDMS (B12).
    x.wg.set("nwg2", stat(V6));
    x.go();
    x.sync().await;
    x.wg.set("nwg2", stat("[2001:db8::9]:51820"));
    x.reset();
    // Чужая запись того же типа — задаче ничего: страж endpoint молчит.
    x.hook(layer("Wireguard0", "nwg0", "link", "running")).await;
    x.sync().await;
    assert_eq!(x.sent(), (0, 0), "{:?}", x.lines());
    // Своя — задаче: страж ставит адрес.
    x.hook(layer("Wireguard2", "nwg2", "link", "running")).await;
    x.sync().await;
    assert_eq!(x.lines(), [format!("{WG} set nwg2 peer AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= endpoint {V6}")]);
}

#[tokio::test(start_paused = true)]
async fn tunnels_r27_world_only_to_tasks_with_dns_or_ndms_reason() {
    let mut x = sx().await;
    x.dns(&[]);
    x.add(A, Backend::Kernel, 3, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
    x.add(B, Backend::NativeWg, 2, "running", None, |_| {}).await;
    x.go();
    tokio::time::sleep(GATEWAY_STABLE + OWN_WINDOW + Duration::from_secs(1)).await;
    x.sync().await;
    assert!(matches!(x.state(A).await, State::Error(Reason::Dns(_))), "{:?}", x.state(A).await);
    assert_eq!(x.dns_calls(), 1);
    x.reset();
    x.hook(layer("Bridge0", "br0", "link", "running")).await;
    x.sync().await;
    assert_eq!(x.dns_calls(), 2);
    assert_eq!(x.sent(), (0, 0), "{:?} {:?}", x.posts(), x.lines());
}

// Правка nativewg ждёт DNS, а туннель выключили в веб-морде: причина снята, но повод повторить до него доходит —
// включить могут там же, и сервер у записи должен быть уже новый. Мутация: ждёт лишь включённый → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r27_world_reaches_waiting_edit_of_off_tunnel() {
    let mut x = sx().await;
    x.dns(&[]);
    x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
    x.go();
    x.sync().await;
    x.server(A, &format!("{HOST}:51820")).await;
    x.sync().await;
    tokio::time::sleep(OWN_WINDOW * 2).await;
    x.iface("Wireguard2", &format!("tun [awgm:{A}]"), "disabled");
    x.hook(layer("Wireguard2", "nwg2", "conf", "disabled")).await;
    x.sync().await;
    tokio::time::sleep(CONF_SETTLE * 2).await;
    x.sync().await;
    assert_eq!((x.rec_of(A).unwrap().enabled(), x.t().x.mem(&id(A)).reason), (false, None));
    let calls = x.dns_calls();
    x.hook(layer("Bridge0", "br0", "link", "running")).await;
    x.sync().await;
    assert_eq!(x.dns_calls(), calls + 1);
}

// --- Родитель (B18) ---

// Запись родителя поднята, а устройства под ней нет: старт хуков не даёт, и детей будит только слово его задачи.
// Мутация: `Notice::Up` детям не шлётся → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_children_rerouted_after_parent_up() {
    let mut x = sx().await;
    x.add(B, Backend::Kernel, 4, "running", None, |_| {}).await;
    x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |c| {
        c.wan = WanRef::Tunnel(id(B));
        c.peer.endpoint = "192.0.2.9:51820".into();
    })
    .await;
    x.go();
    x.sync().await;
    assert_eq!(x.state(A).await, State::Error(Reason::ParentDown));
    tokio::time::sleep(GATEWAY_STABLE + Duration::from_secs(1)).await;
    x.sync().await;
    // Уведомление родителя разбирается после его шага — второй проход.
    x.sync().await;
    let lines = x.lines();
    assert!(has(&lines, "link add dev opkgtun4"), "{lines:?}");
    assert!(has(&lines, "route replace 192.0.2.9/32 dev opkgtun4"), "{lines:?}");
    assert!(!matches!(x.state(A).await, State::Error(_)), "{:?}", x.state(A).await);
}

// nativewg: подъём родителя из списка супервизора доходит до ребёнка, и тот привязан к его записи. Мутация:
// детей nativewg не будить → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_child_bound_after_parent_up() {
    let mut x = sx().await;
    x.add(B, Backend::NativeWg, 4, "disabled", None, |_| {}).await;
    x.add(A, Backend::NativeWg, 3, "disabled", None, |c| {
        c.wan = WanRef::Tunnel(id(B));
        c.interface.addresses = vec!["10.0.0.3/32".into()];
    })
    .await;
    for n in ["Wireguard3", "Wireguard4"] {
        x.f.set_peer(n, KEY, "192.0.2.1");
    }
    x.go();
    x.sync().await;
    tokio::time::sleep(GATEWAY_STABLE + Duration::from_secs(1)).await;
    x.sync().await;
    x.iface("Wireguard4", &format!("tun [awgm:{B}]"), "running");
    x.hook(layer("Wireguard4", "nwg4", "conf", "running")).await;
    x.sync().await;
    let bound = |p: &Value| p.to_string().contains(r#""connect":{"via":"Wireguard4"}"#) && p.to_string().contains("Wireguard3");
    assert!(x.posts().iter().any(bound), "{:?}", x.posts());
    assert_eq!((x.ups(), x.t().x.mem(&id(A)).reason), (vec![true, true], None));
}

// Ревью I1, M7/M8: пачка хуков при «грязной» карте и отказе списка — один список у
// супервизора и один повтор задачи с причиной `Ndms`. Мутация: снимок на каждый хук →
// красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i1_hook_batch_one_list() {
    let mut x = sx().await;
    x.add(A, Backend::Kernel, 3, "disabled", None, |_| {}).await;
    x.go();
    x.sync().await;
    x.f.rule("", Reply::FailList);
    x.w.ndms.ifaces().mark_dirty();
    tokio::time::sleep(GATEWAY_STABLE + Duration::from_secs(1)).await;
    x.sync().await;
    assert!(matches!(x.t().x.mem(&id(A)).reason, Some(Reason::Ndms(_))), "{:?}", x.t().x.mem(&id(A)));
    x.reset();
    for i in 0..10 {
        let h = layer("Bridge0", "br0", "link", if i % 2 == 0 { "pending" } else { "running" });
        x.w.ndms.ifaces().apply(h.clone());
        x.hooks.try_send(h).unwrap();
    }
    x.sync().await;
    // Супервизор карту не спрашивает (финальное ревью I2); один список — повтор `Ndms`
    // задачи по `World`.
    assert_eq!(x.f.gets("/rci/show/interface"), 1, "{:?}", x.f.requests());
    assert_eq!(x.sent(), (0, 0));
}

// Р14, Р27: хук — повод и ждущей правке без показанной причины; остальным — нет. Мутация: повод
// только по причине → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_hook_reaches_waiting_edit_without_reason() {
    let mut x = sx().await;
    x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |_| {}).await;
    x.go();
    x.sync().await;
    tokio::time::sleep(OWN_WINDOW * 2).await;
    x.owned(A, |d, id| {
        let i = d.tunnels.get(id).unwrap().interface().clone();
        let e = record::InterfaceEdit { private_key: None, addresses: i.addresses, mtu: 1380, dns: i.dns, awg: i.awg };
        record::edit(d, id, TunnelEdit { interface: Some(e), ..TunnelEdit::default() }, None)
    })
    .await;
    assert_eq!(x.t().x.mem(&id(A)).reason, None);
    x.reset();
    x.hook(layer("Bridge0", "br0", "link", "running")).await;
    x.sync().await;
    assert_eq!(x.ups(), [false, true], "{:?}", x.posts());
    assert!(!x.rec_of(A).unwrap().restart_pending());
}

// Финальное ревью I2: карта «грязная» от своей записи — пачки хуков чужих слоёв списков
// не порождают; хук существования — один список. Мутация: `snapshot` на каждую пачку →
// GET на пачку, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i2_hook_storm_dirty_map_no_list_per_batch() {
    let mut x = sx().await;
    x.go();
    x.sync().await;
    x.w.ndms.ifaces().mark_dirty();
    let gets = x.f.gets("/rci/show/interface");
    for i in 0..5 {
        x.hook(layer("Bridge0", "br0", "link", if i % 2 == 0 { "pending" } else { "running" })).await;
        x.sync().await;
    }
    assert_eq!(x.f.gets("/rci/show/interface"), gets);
    let created = Hook { kind: HookKind::IfCreated, ..layer("UsbLte0", "usb0", "", "") };
    x.hook(created).await;
    x.sync().await;
    assert_eq!(x.f.gets("/rci/show/interface"), gets + 1);
}
