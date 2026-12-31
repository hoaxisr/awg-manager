//! Место туннеля в политике, когда удержан и его сосед (план §3.5).

use super::*;
use super::check::{NO_LINK, check_edit, parent_check, secs};
use super::hold::{LTE, P0, WAN, hold_on, holding};
use super::refusals::child_with;
use crate::tunnel::probe::FakeProbe;

const FIRST: &str = "Wireguard2";
const SECOND: &str = "Wireguard4";

/// Два туннеля с `hold` в одной политике, каждый со своей задачей и пробой.
struct Pair {
    x: Fx,
    probes: [Arc<FakeProbe>; 2],
    _second: TaskHandle,
}

impl Pair {
    fn second_holds(&self) -> Vec<u32> {
        self.x.w.store.get().tunnels.get(&PARENT.parse().unwrap()).unwrap().holds().iter().map(|h| h.order).collect()
    }
}

async fn pair() -> Pair {
    let (x, p) = holding(Be::N, None).await;
    let id: TunnelId = PARENT.parse().unwrap();
    x.add_parent(&id, "running").await;
    let rid = id.clone();
    x.owned(move |d, _| record::edit(d, &rid, check_edit(hold_on()), None)).await;
    x.policy(P0, "Гости", &[FIRST, SECOND, WAN]);
    let q = Arc::new(FakeProbe::default());
    q.answer(secs(1), None);
    x.w.ndms.ifaces().snapshot(Duration::MAX).await.unwrap();
    let (tx, _) = mpsc::unbounded_channel();
    let second = spawn(id, World { probe: q.clone(), ..x.w.clone() }, x.wan.clone(), tx);
    assert!(second.send(Event::Boot));
    x.pass(5).await;
    Pair { x, probes: [p, q], _second: second }
}

// Мутация: место из живого списка без поправки, при снятии или при возврате → красный.
#[tokio::test(start_paused = true)]
async fn neighbours_return_to_their_places() {
    for fall in [[0, 1], [1, 0]] {
        for back in [[0, 1], [1, 0]] {
            let y = pair().await;
            for i in fall {
                y.probes[i].answer(secs(1), NO_LINK);
                y.x.pass(140).await;
            }
            assert_eq!(y.x.permits(P0), [WAN], "{fall:?}");
            assert_eq!((y.x.holds(), y.second_holds()), (vec![(P0.to_owned(), 0)], vec![1]), "{fall:?}");
            for i in back {
                y.probes[i].answer(secs(1), None);
                y.x.pass(95).await;
            }
            assert_eq!(y.x.permits(P0), [FIRST, SECOND, WAN], "{fall:?} {back:?}");
        }
    }
}

// Пробы обоих кончаются в один миг. Мутация: без замка → красный.
#[tokio::test(start_paused = true)]
async fn simultaneous_falls_and_returns_keep_places() {
    let y = pair().await;
    y.probes.iter().for_each(|p| p.answer(secs(1), NO_LINK));
    y.x.pass(140).await;
    assert_eq!((y.x.permits(P0), y.x.holds(), y.second_holds()), (vec![WAN.to_owned()], vec![(P0.to_owned(), 0)], vec![1]));
    y.probes.iter().for_each(|p| p.answer(secs(1), None));
    y.x.pass(95).await;
    assert_eq!((y.x.permits(P0), y.x.holds(), y.second_holds()), (vec![FIRST.to_owned(), SECOND.to_owned(), WAN.to_owned()], vec![], vec![]));
}

// Роутер перезагрузили: запись соседа об удержании есть, а он в политике. Мутация: считать удержанным по записи →
// красный.
#[tokio::test(start_paused = true)]
async fn permitted_neighbour_is_not_held() {
    let y = pair().await;
    y.probes[0].hang();
    y.x.owned(|d, id| record::set_holds(d, id, vec![record::PolicyHold { policy: P0.into(), name: "Гости".into(), order: 0 }])).await;
    y.probes[1].answer(secs(1), NO_LINK);
    y.x.pass(140).await;
    assert_eq!((y.x.permits(P0), y.second_holds()), (vec![FIRST.to_owned(), WAN.to_owned()], vec![1]));
    y.probes[1].answer(secs(1), None);
    y.x.pass(95).await;
    assert_eq!(y.x.permits(P0), [FIRST, SECOND, WAN]);
}

// Список тем временем укоротили: место дальше конца роутер отвергает. Мутация: без предела → красный.
#[tokio::test(start_paused = true)]
async fn return_fits_shortened_list() {
    let (x, p) = holding(Be::N, NO_LINK).await;
    x.policy(P0, "Гости", &[LTE, WAN, FIRST]);
    x.pass(95).await;
    assert_eq!(x.holds(), [(P0.to_owned(), 2)]);
    x.policy(P0, "Гости", &[WAN]);
    p.answer(secs(1), None);
    x.pass(90).await;
    assert_eq!((x.permits(P0), x.holds()), (vec![WAN.to_owned(), FIRST.to_owned()], vec![]));
}

// Родитель удержан и лежит: провалы ребёнка не считаются, его не снимают (B4). Родитель ожил, а ребёнок нет — снимается
// и возвращается сам. Мутация: `path_ok = true` → красный.
#[tokio::test(start_paused = true)]
async fn child_of_held_parent() {
    let parent: TunnelId = PARENT.parse().unwrap();
    let mut x = child_with(&parent, "running", "running", Some("amneziawg")).await;
    let p = x.fake_probe().await;
    p.answer(secs(1), NO_LINK);
    x.owned(move |d, id| {
        record::edit(d, id, check_edit(hold_on()), None)?;
        record::set_holds(d, &PARENT.parse().unwrap(), vec![record::PolicyHold { policy: P0.into(), name: "Гости".into(), order: 0 }])
    })
    .await;
    x.policy(P0, "Гости", &["OpkgTun3", WAN]);
    x.w.checks.set(&parent, x.t().probe(), parent_check(NO_LINK));
    // Задача `child_with` держит прежний мир — новая с подставной пробой.
    x.go();
    x.ev(Event::World);
    x.pass(140).await;
    assert_eq!((x.permits(P0).len(), x.holds()), (2, vec![]));
    x.w.checks.set(&parent, x.t().probe(), parent_check(None));
    x.pass(140).await;
    assert_eq!((x.permits(P0), x.holds()), (vec![WAN.to_owned()], vec![(P0.to_owned(), 1)]));
    // Родителя в политике по-прежнему нет.
    p.answer(secs(1), None);
    x.pass(90).await;
    assert_eq!((x.permits(P0), x.holds()), (vec!["OpkgTun3".to_owned(), WAN.to_owned()], vec![]));
}
