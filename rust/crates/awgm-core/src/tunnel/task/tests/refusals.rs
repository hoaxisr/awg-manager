//! Отказы до команд.

use super::*;
use super::reroute::live;

// --- Отказы до команд ---

#[tokio::test(start_paused = true)]
async fn tunnels_b24_address_on_up_iface_refused_on_down_warned() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.f.set_iface("Other0", json!({"state": "up", "address": "10.0.0.2"}));
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    assert_eq!(x.reason(), Some(Reason::AddressConflict("Other0".into())));
    assert_eq!(x.sent(), (0, 0));

    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.f.set_iface("Other0", json!({"state": "down", "address": "10.0.0.2"}));
    crate::log::take_lines();
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    let w: Vec<String> = crate::log::take_lines().into_iter().filter(|l| l.starts_with("W ") && l.contains("10.0.0.2")).collect();
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(x.reason(), None);
    assert_eq!(x.ups(), [true]);
}

/// Правка: адрес `ip` и другой MTU.
fn moved(x: &Fx, ip: &str) -> record::TunnelEdit {
    let e = x.new_mtu();
    let i = e.interface.map(|i| record::InterfaceEdit { addresses: vec![format!("{ip}/32")], ..i });
    record::TunnelEdit { interface: i, ..e }
}

/// Поднятый kernel, чью правку не пускает адрес, занятый `Other0`.
async fn address_refused() -> Fx {
    let mut x = fx(Be::K, "running", Some("amneziawg"), |c| c.interface.addresses = vec!["10.0.0.2/32".into()]).await;
    x.f.set_iface("OpkgTun3", json!({"state": "up", "address": "10.0.0.2"}));
    x.f.set_iface("Other0", json!({"state": "up", "address": "10.0.0.9"}));
    x.w.ndms.ifaces().mark_dirty();
    x.wg.set("opkgtun3", vec![live("192.0.2.1:51820", true)]);
    x.adopted().await;
    x.edit(moved(&x, "10.0.0.9")).await;
    x
}

// Адрес правки занят: работающий kernel не останавливается, правка ждёт с причиной. Следующая правка — на
// свободный адрес или на свой же прежний, который роутер показывает у самого туннеля, — применена. Мутация:
// адрес проверен после остановки / свой адрес — конфликт → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b24_kernel_works_while_edit_address_taken() {
    for next in ["10.0.0.10", "10.0.0.2"] {
        let x = address_refused().await;
        assert_eq!((x.ups(), x.reason()), (vec![], Some(Reason::AddressConflict("Other0".into()))));
        assert!(x.t().restart_pending());
        x.edit(moved(&x, next)).await;
        assert_eq!((x.ups(), x.reason(), x.t().restart_pending()), (vec![false, true], None, false), "{next}");
    }
}

// Ядро перезапустилось, пока правка ждёт адреса, а WAN тем временем сменился: туннель работает на прежней
// конфигурации, маршрут — через новый WAN, причина на месте. Мутация: событие не доходит до работающего →
// красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b24_path_followed_while_edit_address_taken() {
    let mut x = address_refused().await;
    x.isp2(false);
    x.rebooted().await;
    assert_eq!((x.ups(), x.reason()), (vec![], Some(Reason::AddressConflict("Other0".into()))));
    assert_eq!(x.t().endpoint_route().unwrap().dev, "eth4", "{:?}", x.lines());
}

// Интерфейс выключен, а устройство живо: на занятом адресе он не поднимается.
// Мутация: после остановки адрес не проверен → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b24_down_kernel_not_raised_on_taken_address() {
    let x = address_refused().await;
    x.conf("disabled");
    x.w.ndms.ifaces().mark_dirty();
    x.on(Event::Enable).await;
    assert_eq!(x.reason(), Some(Reason::AddressConflict("Other0".into())));
    assert!(!x.ups().contains(&true), "{:?}", x.posts());
}

#[tokio::test(start_paused = true)]
async fn tunnels_b27_bound_wan_down_waits() {
    let mut map = map_from_fixture(KN1810);
    map.get_mut("PPPoE0").unwrap().ipv4 = "pending".into();
    let mut x = fx(Be::N, "disabled", None, |c| c.wan = WanRef::Iface("PPPoE0".into())).await;
    x.wan.lock().unwrap().update(&map, &BTreeSet::new(), &|_| Some("eth3".into()));
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    assert_eq!((x.reason(), x.sent()), (Some(Reason::WanDown), (0, 0)));
    map.get_mut("PPPoE0").unwrap().ipv4 = "running".into();
    let changes = x.wan.lock().unwrap().update(&map, &BTreeSet::new(), &|_| Some("eth3".into()));
    assert_eq!(changes, [WanChange::Up("PPPoE0".into())]);
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    assert_eq!(x.reason(), None);
    assert_eq!(x.ups(), [true]);
    assert!(x.posts().iter().any(|p| p.to_string().contains(r#""connect":{"via":"PPPoE0"}"#)), "{:?}", x.posts());
}

// Мутация: условие «родитель `Running`» (нужно рукопожатие) → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_child_starts_after_parent_up_without_handshake() {
    let parent: TunnelId = PARENT.parse().unwrap();
    // Родитель лежал — `ParentDown`; поднялся, и карта это видит.
    let x = child(&parent, "disabled").await;
    x.ev(Event::Enable);
    x.sync().await;
    assert_eq!((x.reason(), x.sent()), (Some(Reason::ParentDown), (0, 0)));
    x.parent_conf_is("running");
    x.ev(parent_up());
    x.sync().await;
    assert_child_started(&x);
    // Родитель поднят (`admin_up`), рукопожатия нет, повод — `Enable`.
    let x = child(&parent, "running").await;
    x.ev(Event::Enable);
    x.sync().await;
    assert_child_started(&x);
}

/// Ребёнок `t-aaaaaa` через поднятое устройство родителя `OpkgTun4` с `conf`.
async fn child(parent: &TunnelId, parent_conf: &str) -> Fx {
    child_with(parent, parent_conf, "disabled", None).await
}

/// Ребёнок со своим `conf` и устройством.
pub(super) async fn child_with(parent: &TunnelId, parent_conf: &str, conf: &str, dev: Option<&str>) -> Fx {
    let mut x = fx(Be::K, conf, dev, |_| {}).await;
    x.dev("opkgtun4", "amneziawg");
    x.under(parent, parent_conf).await;
    x.go();
    x
}

impl Fx {
    /// Родитель того же вида с `conf`, и туннель идёт через него.
    pub(super) async fn under(&self, parent: &TunnelId, conf: &str) {
        self.add_parent(parent, conf).await;
        self.lead(&self.id, parent).await;
    }

    /// `id` идёт через `p`: записи уже есть, `wan` — правкой. На роутере он такой же.
    pub(super) async fn lead(&self, id: &TunnelId, p: &TunnelId) {
        let (i, e) = (id.clone(), via(p));
        self.owned(move |d, _| {
            record::edit(d, &i, e, None)?;
            let now = d.tunnels.get(&i).unwrap().config();
            record::set_working(d, &i, Some(now))
        })
        .await;
        if self.be == Be::N {
            let snap = self.w.store.get();
            let ndms = |i| snap.tunnels.get(i).unwrap().link().unwrap().ndms();
            self.f.bind_peers(ndms(id), ndms(p));
        }
    }

    pub(super) async fn add_parent(&self, parent: &TunnelId, conf: &str) {
        self.add_tunnel(parent, 4, conf).await;
    }

    /// Ещё один туннель того же вида, включённый, на записи NDMS номер `n`.
    pub(super) async fn add_tunnel(&self, id: &TunnelId, n: u8, conf: &str) {
        let be = self.be.backend();
        let (ndms, kernel) = names(be, n);
        self.iface(&ndms, &format!("par [awgm:{id}]"), conf);
        self.w.ndms.ifaces().mark_dirty();
        let id = id.clone();
        self.owned(move |d, _| enrol(d, &id, TunnelCreate { backend: be, ..sample("par") }, Some(Link::from_system(be, ndms, kernel)))).await;
    }
}

/// Правка «идти через `p`».
pub(super) fn via(p: &TunnelId) -> record::TunnelEdit {
    record::TunnelEdit { wan: Some(WanRef::Tunnel(p.clone())), ..record::TunnelEdit::default() }
}

fn assert_child_started(x: &Fx) {
    assert_eq!(x.reason(), None, "{:?}", x.lines());
    assert_eq!(x.ups(), [true]);
    assert!(has(&x.lines(), "route replace 192.0.2.1/32 dev opkgtun4"), "{:?}", x.lines());
    assert_eq!(x.mem().active_wan, None);
}
