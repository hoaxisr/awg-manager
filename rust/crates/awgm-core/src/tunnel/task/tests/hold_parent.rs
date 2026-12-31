//! Умер туннель, через который идут другие (pingcheck B11): из политик уходят и они. Задачи и супервизор настоящие.

use super::*;
use super::check::{NO_LINK, check_edit, secs};
use super::hold::{P0, WAN, hold_on};
use crate::bus::Event as BusEvent;
use crate::tunnel::probe::{BoxFuture, FakeProbe, Probe as Prober};
use crate::tunnel::supervisor::{self, Tunnels};
use awgm_proto::check::{CheckEdit, CheckState};
use awgm_proto::events::CoreEvent;
use awgm_proto::tunnel::AnyTunnelId;

const GRAND: &str = "t-cccccc";
/// Места в [`Line`].
const PAR: usize = 0;
const CHILD: usize = 1;
const LAST: usize = 2;

/// Каждому интерфейсу — своя проба.
struct ByIface(BTreeMap<String, Arc<FakeProbe>>);

impl Prober for ByIface {
    fn run(&self, spec: ProbeSpec) -> BoxFuture<Outcome> {
        self.0[&spec.iface].run(spec)
    }
}

/// Внук через ребёнка через родителя; в «Гостях» все трое, по порядку, и провайдер.
struct Line {
    x: Fx,
    t: Tunnels,
    _hooks: mpsc::Sender<Hook>,
    probes: [Arc<FakeProbe>; 3],
    ids: [TunnelId; 3],
    ndms: [String; 3],
    bus: mpsc::UnboundedReceiver<Arc<BusEvent>>,
}

/// Настройки проверок троих; `wan` — есть ли интернет у роутера. Все пробы — успех.
async fn line(be: Be, checks: [CheckEdit; 3], wan: bool) -> Line {
    let mut x = fx(be, "running", super::check::dev_of(be), |_| {}).await;
    let (child, parent, grand): (TunnelId, TunnelId, TunnelId) = (x.id.clone(), PARENT.parse().unwrap(), GRAND.parse().unwrap());
    x.under(&parent, "running").await;
    x.add_tunnel(&grand, 5, "running").await;
    x.lead(&grand, &child).await;
    let ids = [parent, child, grand];
    for (id, e) in ids.iter().cloned().zip(checks) {
        x.owned(move |d, _| record::edit(d, &id, check_edit(e), None)).await;
    }
    let snap = x.w.store.get();
    let links = ids.each_ref().map(|i| snap.tunnels.get(i).unwrap().link().unwrap().clone());
    let ndms = links.each_ref().map(|l| l.ndms().to_owned());
    if be == Be::K {
        links.iter().for_each(|l| x.dev(l.kernel(), "amneziawg"));
    }
    x.policy(P0, "Гости", &[&ndms[PAR], &ndms[CHILD], &ndms[LAST], WAN]);
    if !wan {
        x.f.set_iface(WAN, json!({"summary": {"layer": {"ipv4": "pending"}}}));
    }
    x.w.ndms.ifaces().mark_dirty();
    let probes = [(); 3].map(|()| Arc::new(FakeProbe::default()));
    probes.iter().for_each(|p| p.answer(secs(1), None));
    x.w.probe = Arc::new(ByIface(links.iter().map(|l| l.kernel().to_owned()).zip(probes.iter().cloned()).collect()));
    let bus = x.w.bus.tap();
    let (_hooks, rx) = mpsc::channel(1);
    let t = supervisor::spawn(x.w.clone(), rx, Box::new(std::io::empty()), || 1);
    let y = Line { x, t, _hooks, probes, ids, ndms, bus };
    y.pass(5).await;
    assert_eq!(y.probes.each_ref().map(|p| p.count()), [1; 3], "пробы начаты");
    y
}

/// `hold` у всех, кроме родителя.
fn descendants() -> [CheckEdit; 3] {
    [CheckEdit::default(), hold_on(), hold_on()]
}

impl Line {
    async fn pass(&self, n: u64) {
        tokio::time::sleep(secs(n)).await;
        // Уведомление задачи разбирается после её шага.
        self.t.sync().await;
        self.t.sync().await;
    }

    fn answer(&self, who: &[usize], cause: Option<CheckCause>) {
        who.iter().for_each(|i| self.probes[*i].answer(secs(1), cause));
    }

    fn state(&self, i: usize) -> (CheckState, u32) {
        let c = self.x.w.checks.view(&self.ids[i]).unwrap().1;
        (c.state, c.fails)
    }

    /// Разрешённые туннели по местам в [`Line`]; провайдер — последний.
    fn left(&self) -> Vec<usize> {
        let mut p = self.x.permits(P0);
        assert_eq!(p.pop().as_deref(), Some(WAN));
        p.iter().map(|i| self.ndms.iter().position(|n| n == i).unwrap()).collect()
    }

    /// Места удержаний троих.
    fn held(&self) -> [Vec<u32>; 3] {
        let snap = self.x.w.store.get();
        self.ids.each_ref().map(|i| snap.tunnels.get(i).unwrap().holds().iter().map(|h| h.order).collect())
    }

    /// Чьи события проверки ушли модулям с прошлого раза.
    fn told(&mut self) -> Vec<AnyTunnelId> {
        let checks = std::iter::from_fn(|| self.bus.try_recv().ok()).filter_map(|e| match &*e {
            BusEvent::Core(CoreEvent::TunnelCheck { id, .. }) => Some(id.clone()),
            _ => None,
        });
        checks.collect()
    }
}

// Своего `hold` у родителя нет, у ребёнка нет — внук уходит всё равно. Счёт детей стоит, лечения и событий о них нет, а
// политики читаются раз на серию родителя. Мутации: не доходить до внука; считать провал ребёнку; действовать на каждую
// пробу; без `hold` у ребёнка → красный.
#[tokio::test(start_paused = true)]
async fn dead_parent_takes_descendants() {
    for be in [Be::K, Be::N] {
        for (child_holds, left, held) in [(true, vec![PAR], [vec![], vec![1], vec![2]]), (false, vec![PAR, CHILD], [vec![], vec![], vec![2]])] {
            let case = format!("{be:?} {child_holds}");
            let mut checks = descendants();
            checks[CHILD].hold = Some(child_holds);
            let mut y = line(be, checks, true).await;
            y.answer(&[PAR, CHILD, LAST], NO_LINK);
            y.pass(90).await;
            assert_eq!((y.left(), y.x.policy_reads()), (vec![PAR, CHILD, LAST], 0), "{case}: порога нет");
            y.pass(45).await;
            assert_eq!((y.left(), y.held()), (left, held), "{case}");
            assert_eq!([y.state(CHILD), y.state(LAST)], [(CheckState::Paused, 0); 2], "{case}");
            let series = if child_holds { 2 } else { 1 };
            assert_eq!(y.x.policy_reads(), series, "{case}");
            y.pass(45 * 6).await;
            assert_eq!((y.x.policy_reads(), y.x.policy_posts("")), (3 * series, series), "{case}: ещё две серии");
            assert_eq!(y.told(), vec![AnyTunnelId::from(y.ids[PAR].clone()); 3], "{case}");
            // Новый исходный порт — лечение; у родителя оно своё, у nativewg его нет.
            let child = y.x.lines().iter().filter(|l| l.contains(super::threshold::RENEW) && !l.contains("opkgtun4")).count();
            assert_eq!(child, 0, "{case}");
        }
    }
}

// План удержания §3.5: места верны при любом порядке возврата. Мутация: место без поправки на соседей → красный.
#[tokio::test(start_paused = true)]
async fn family_returns_to_places_in_any_order() {
    for back in [[PAR, CHILD, LAST], [LAST, CHILD, PAR], [CHILD, PAR, LAST]] {
        let y = line(Be::N, [(); 3].map(|()| hold_on()), true).await;
        y.answer(&[PAR, CHILD, LAST], NO_LINK);
        y.pass(135).await;
        assert_eq!((y.left(), y.held()), (vec![], [vec![0], vec![1], vec![2]]), "{back:?}");
        for (n, i) in back.into_iter().enumerate() {
            y.answer(&[i], None);
            y.pass(45).await;
            assert_eq!(y.left().len(), n, "{back:?}: одна удача");
            y.pass(45).await;
            let mut want = back[..=n].to_vec();
            want.sort_unstable();
            assert_eq!(y.left(), want, "{back:?}");
        }
        assert_eq!(y.held(), [const { Vec::<u32>::new() }; 3], "{back:?}");
    }
}

// Родитель не умер — дети остаются. Мутации: слать и без порога; слать при лежащем WAN; не смотреть, что родитель
// отвечает, → красный.
#[tokio::test(start_paused = true)]
async fn living_parent_keeps_children() {
    let slow = CheckEdit { fail_threshold: Some(10), ..CheckEdit::default() };
    let hasty = CheckEdit { fail_threshold: Some(1), ..CheckEdit::default() };
    for (case, parent, cause, wan, secs) in [
        ("провайдер лежит", hasty.clone(), NO_LINK, false, 300),
        ("порог не пройден", slow, NO_LINK, true, 300),
        // Трафик через родителя идёт: ребёнок дойдёт до порога сам, но не раньше.
        ("ответ не тот", hasty, Some(CheckCause::NotWarp), true, 90),
    ] {
        let y = line(Be::N, [parent, hold_on(), hold_on()], wan).await;
        y.answer(&[PAR], cause);
        y.answer(&[CHILD, LAST], NO_LINK);
        y.pass(secs).await;
        assert!(y.probes[CHILD].count() > 2, "{case}");
        assert_eq!((y.left(), y.x.policy_reads()), (vec![PAR, CHILD, LAST], 0), "{case}");
    }
}

// У ребёнка связь есть — остаётся. Свой период у него час: о прежней удаче спрашивает проба сразу, а её итог застаёт
// следующая серия. Мутации: убирать без `no_link` у ребёнка; без пробы сейчас → красный.
#[tokio::test(start_paused = true)]
async fn child_leaves_only_without_its_own_link() {
    let hourly = || CheckEdit { interval_sec: Some(3600), ..hold_on() };
    let y = line(Be::N, [CheckEdit::default(), hourly(), hourly()], true).await;
    y.answer(&[PAR, LAST], NO_LINK);
    y.pass(135).await;
    assert_eq!((y.left(), y.x.policy_reads()), (vec![PAR, CHILD, LAST], 0), "первая серия");
    y.pass(135).await;
    assert_eq!((y.left(), y.held()), (vec![PAR, CHILD], [vec![], vec![], vec![2]]));
    // Прежняя удача, ответ первой серии и второй; у внука второй не понадобился.
    assert_eq!([CHILD, LAST].map(|i| y.probes[i].count()), [3, 2]);
}
