//! Родитель (B18) вперемешку с правкой и DNS: чужая причина, смена родителя в очереди, правка к лежащему.

use super::*;
use super::refusals::{child_with, via};
use super::reroute::live;
use super::stale::peer_edit;
use super::swap::OLD;

impl Fx {
    /// Ещё один туннель того же вида — на пятой записи с `conf`.
    pub(super) async fn other(&self, conf: &str) -> TunnelId {
        let (ndms, kernel) = match self.be {
            Be::K => ("OpkgTun5", "opkgtun5"),
            Be::N => ("Wireguard5", "nwg5"),
        };
        self.iface(ndms, "other [awgm:t-cccccc]", conf);
        self.dev(kernel, "amneziawg");
        self.w.ndms.ifaces().mark_dirty();
        let other: TunnelId = "t-cccccc".parse().unwrap();
        let (o, be) = (other.clone(), self.be.backend());
        let l = Link::from_system(be, ndms.into(), kernel.into());
        self.owned(move |d, _| enrol(d, &o, TunnelCreate { backend: be, ..sample("other") }, Some(l))).await;
        other
    }

    /// Вид устройства родителя.
    pub(super) fn parent_dev(&self, kind: &str) {
        std::fs::remove_dir_all(self.w.sysfs.join("opkgtun4")).unwrap();
        self.dev("opkgtun4", kind);
    }

    pub(super) fn parent_conf_is(&self, conf: &str) {
        self.iface(if self.be == Be::K { "OpkgTun4" } else { "Wireguard4" }, "par [awgm:t-bbbbbb]", conf);
        self.w.ndms.ifaces().mark_dirty();
    }

    /// `other` в карте — с `conf`.
    pub(super) fn other_conf_is(&self, conf: &str) {
        self.iface(if self.be == Be::K { "OpkgTun5" } else { "Wireguard5" }, "other [awgm:t-cccccc]", conf);
        self.w.ndms.ifaces().mark_dirty();
    }

    pub(super) fn count_from_here(&mut self) {
        self.f.clear();
        self.lines_from = self.rec.lines().len();
    }

    /// Сколько раз путь ставили через запись `n`.
    pub(super) fn paths(&self, n: u8) -> usize {
        match self.be {
            Be::K => self.lines().iter().filter(|l| l.contains("route replace 192.0.2") && l.contains(&format!("dev opkgtun{n}"))).count(),
            Be::N => self.posts().iter().filter(|p| p.to_string().contains(&format!(r#""connect":{{"via":"Wireguard{n}"}}"#))).count(),
        }
    }
}

/// Работающий через родителя; `edit` — правка новой записи.
pub(super) async fn child(be: Be, edit: impl FnOnce(&mut TunnelCreate)) -> Fx {
    let mut x = fx(be, "running", Some("amneziawg"), edit).await;
    x.dev("opkgtun4", "amneziawg");
    x.wg.set(be.kernel(), vec![live(OLD, true)]);
    x.under(&PARENT.parse().unwrap(), "running").await;
    x.adopted().await;
    x
}

/// Работающий через родителя, чья правка сервера ждёт DNS.
pub(super) async fn waits_dns(be: Be) -> (Fx, Arc<super::reroute::SwapDns>) {
    let mut x = child(be, |_| {}).await;
    let dns = x.swap_dns();
    dns.set(Err("нет ответа"));
    x.go();
    x.on(Event::Boot).await;
    tokio::time::sleep(OWN_WINDOW * 2).await;
    x.edit(peer_edit(&x.t(), |p| p.endpoint = "other.example:443".into())).await;
    assert!(matches!(x.reason(), Some(Reason::Dns(_))) && x.t().restart_pending(), "{be:?}: {:?}", x.reason());
    x.count_from_here();
    (x, dns)
}

// Ребёнок ждал одного родителя, а пока его подъём стоял в очереди, запись увели к другому, лежащему: подъём
// первого ничего о втором не говорит — роутеру ничего, причина видна. Мутация: карту родителя не смотреть →
// красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_parent_up_proves_only_its_parent() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
        x.dev("opkgtun4", "amneziawg");
        x.wg.set(be.kernel(), vec![live(OLD, true)]);
        let first: TunnelId = PARENT.parse().unwrap();
        x.add_parent(&first, "disabled").await;
        let second = x.other("disabled").await;
        x.adopted().await;
        x.edit(via(&first)).await;
        assert_eq!(x.reason(), Some(Reason::ParentDown), "{be:?}");
        x.count_from_here();
        x.parent_conf_is("running");
        let old = x.t();
        x.owned(move |d, id| record::edit(d, id, via(&second), None)).await;
        x.ev(parent_up());
        x.ev(Event::Edited(Box::new(old)));
        x.sync().await;
        assert_eq!((x.sent(), x.reason()), ((0, 0), Some(Reason::ParentDown)), "{be:?}: {:?} {:?}", x.posts(), x.lines());
    }
}

// Правка ждёт DNS, а родитель упал и поднялся: путь ставится снова, один раз, — причина правки прежняя.
// Сообщили о подъёме и хук, и задача родителя — путь один. Мутация: падение забыто при чужой причине /
// `ParentUp` — повод и отказу ждущей правки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_parent_bounce_under_foreign_reason_restores_path() {
    for be in [Be::K, Be::N] {
        let (x, _) = waits_dns(be).await;
        for ev in [parent_hook(false), parent_hook(true), parent_up(), parent_hook(true)] {
            x.on(ev).await;
        }
        assert_eq!(x.paths(4), 1, "{be:?}: {:?} {:?}", x.posts(), x.lines());
        assert!(matches!(x.reason(), Some(Reason::Dns(_))) && x.t().restart_pending(), "{be:?}: {:?}", x.reason());
    }
}

// nativewg идёт через одного родителя, правку к другому, поднятому, роутер отверг, а потом отверг и новый адрес
// сервера на прежнем пути. Подъём другого о прежнем пути ничего не говорит: роутеру ничего. Мутация: `running`
// не сверяет родителя → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_next_parent_up_leaves_old_path() {
    let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
    x.wg.set("nwg2", vec![live(OLD, true)]);
    x.under(&PARENT.parse().unwrap(), "running").await;
    let dns = x.swap_dns();
    dns.set(Ok("192.0.2.1"));
    x.adopted().await;
    let next = x.other("running").await;
    x.f.rule("Wireguard5", Reply::Status("нет такого"));
    x.edit(via(&next)).await;
    let refused = x.reason();
    x.f.clear_rules();
    x.f.rule("192.0.2.9", Reply::Status("плохой адрес"));
    dns.set(Ok("192.0.2.9"));
    x.on(Event::Wan(WanChange::Up("PPPoE0".into()))).await;
    let failed = x.reason();
    assert!(matches!((&refused, &failed), (Some(Reason::Rejected(a)), Some(Reason::Rejected(b))) if a != b), "{refused:?} {failed:?}");
    x.f.clear_rules();
    x.count_from_here();
    x.on(Event::ParentUp(next)).await;
    assert_eq!((x.sent(), x.reason(), x.t().restart_pending()), ((0, 0), failed, true), "{:?}", x.posts());
}

// Правка ждёт DNS, родитель упал, а DNS вернулся раньше него: nativewg правку ставит, kernel с ней ждёт, не останавливаясь, — и
// оба показывают, что родитель лежит. Мутация: причина снята вместе с ожиданием DNS → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_dns_back_under_fallen_parent_shows_parent() {
    for be in [Be::K, Be::N] {
        let (mut x, dns) = waits_dns(be).await;
        x.on(parent_hook(false)).await;
        x.parent_conf_is("disabled");
        dns.set(Ok("192.0.2.77"));
        x.on(Event::World).await;
        assert_eq!((x.reason(), x.ups()), (Some(Reason::ParentDown), vec![]), "{be:?}");
        assert_eq!(x.t().restart_pending(), be == Be::K, "{be:?}");
        x.count_from_here();
        x.parent_conf_is("running");
        x.on(parent_hook(true)).await;
        assert_eq!((x.reason(), x.t().restart_pending(), x.paths(4)), (None, false, 1), "{be:?}");
    }
}

// Правка меняет путь вместе с MTU, а новому вести некуда: родитель лежит или WAN нет. kernel не
// останавливается, правка ждёт; путь появился — применена. Мутация: `target` после остановки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_kernel_works_until_new_path_exists() {
    for to_parent in [true, false] {
        let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
        x.wg.set("opkgtun3", vec![live(OLD, true)]);
        x.adopted().await;
        let wan = if to_parent { via(&x.other("disabled").await).wan } else { None };
        if !to_parent {
            x.no_wan();
        }
        x.edit(record::TunnelEdit { wan, ..x.new_mtu() }).await;
        let want = if to_parent { Reason::ParentDown } else { Reason::WanDown };
        assert_eq!((x.ups(), x.reason(), x.t().restart_pending()), (vec![], Some(want), true));
        assert_eq!(x.t().endpoint_route().unwrap().dev, "ppp0");
        let ev = if to_parent {
            x.other_conf_is("running");
            Event::ParentUp("t-cccccc".parse().unwrap())
        } else {
            x.isp2(true);
            Event::Wan(WanChange::Up("ISP2".into()))
        };
        x.on(ev).await;
        assert_eq!((x.ups(), x.reason(), x.t().restart_pending()), (vec![false, true], None, false), "{:?}", x.lines());
    }
}

// Правку, ждавшую родителя, вернули: повтор хука поднявшегося ничего не ставит. Мутация: отказ помнится и без
// ждущей правки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_withdrawn_edit_forgets_refusal() {
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    x.wg.set("opkgtun3", vec![live(OLD, true)]);
    x.adopted().await;
    let other = x.other("disabled").await;
    let was = x.new_mtu();
    let was = record::TunnelEdit { interface: was.interface.map(|i| record::InterfaceEdit { mtu: x.t().interface().mtu, ..i }), ..was };
    x.edit(record::TunnelEdit { wan: via(&other).wan, ..x.new_mtu() }).await;
    x.edit(was).await;
    assert_eq!((x.reason(), x.t().restart_pending()), (Some(Reason::ParentDown), false));
    x.other_conf_is("running");
    x.on(Event::ParentUp(other.clone())).await;
    assert_eq!((x.reason(), x.paths(5)), (None, 1));
    x.on(Event::Parent(other, true)).await;
    assert_eq!(x.paths(5), 1, "{:?}", x.lines());
}

// kernel, правка ждёт нового родителя. Ядро перезапустилось, пока прежний лежал, либо прежнего пересоздали под
// другим `OpkgTun`: поднялся — путь снова через него, а причина правки на месте. Мутация: лежащий на старте не
// запомнен / родитель узнаётся по имени устройства → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_old_parent_known_after_reboot_and_rename() {
    for renamed in [false, true] {
        let mut x = child_with(&PARENT.parse().unwrap(), "running", "running", Some("amneziawg")).await;
        x.adopted().await;
        x.edit(via(&x.other("disabled").await)).await;
        assert_eq!(x.reason(), Some(Reason::ParentDown));
        if renamed {
            x.on(parent_hook(false)).await;
            let l = Link::from_system(Backend::Kernel, "OpkgTun7".into(), "opkgtun7".into());
            x.owned(|d, _| record::set_link(d, &PARENT.parse().unwrap(), Some(l))).await;
            x.iface("OpkgTun7", "par [awgm:t-bbbbbb]", "running");
            x.dev("opkgtun7", "amneziawg");
            x.w.ndms.ifaces().mark_dirty();
        } else {
            x.parent_conf_is("disabled");
            x.rebooted().await;
            x.parent_conf_is("running");
        }
        x.count_from_here();
        x.on(parent_hook(true)).await;
        x.on(parent_hook(true)).await;
        assert_eq!((x.paths(if renamed { 7 } else { 4 }), x.reason()), (1, Some(Reason::ParentDown)), "{renamed}: {:?}", x.lines());
    }
}
