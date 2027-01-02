//! Маршрут до сервера не встал, а туннель работает: первая удачная проба ставит его заново (R057).

use super::*;
use super::check::{NO_LINK, dev_of, secs};
use super::threshold::moved;
use crate::tunnel::probe::FakeProbe;

const ROUTE: &str = "route replace";

impl Fx {
    /// Сколько раз ставили маршрут до сервера.
    fn routed(&self) -> usize {
        self.lines().iter().filter(|l| l.contains(ROUTE)).count()
    }
}

/// Поднятый kernel, у которого при приёме не встал маршрут; проба ответит через секунду.
async fn no_route(cause: Option<CheckCause>) -> (Fx, Arc<FakeProbe>) {
    let mut x = fx(Be::K, "running", dev_of(Be::K), |_| {}).await;
    x.rec.rule(ROUTE, Run::Fail);
    let p = x.fake_probe().await;
    p.answer(secs(1), cause);
    x.go();
    x.ev(Event::Boot);
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
    assert!(x.t().endpoint_route().is_none());
    (x, p)
}

// Ошибка ушла, потому что маршрут встал. Сеанс прежний: ни `down`, ни `up`. Мутации: не пробовать; снять причину без
// попытки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r057_link_proven_puts_route_and_clears_error() {
    let (x, _p) = no_route(None).await;
    x.rec.unrule(ROUTE);
    x.pass(5).await;
    assert_eq!((x.reason(), x.routed()), (None, 2));
    assert!(x.t().endpoint_route().is_some() && x.ups().is_empty());
}

// Маршрут не встаёт и при живой связи: ошибка остаётся, попытка одна — не на каждую пробу. Связь не доказана — попытки
// нет. Мутации: пробовать на каждой удаче; снимать причину при отказе; пробовать и на провале → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r057_failed_route_stays_shown_and_is_tried_once() {
    let (x, _p) = no_route(None).await;
    x.pass(45 * 4).await;
    assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
    assert_eq!(x.routed(), 2);

    let (x, _p) = no_route(NO_LINK).await;
    x.pass(50).await;
    assert_eq!(x.routed(), 1);
}

// Туннель работал, и по смене WAN маршрут не встал: связь не терялась, перехода нет, а ошибка уходит с первой же пробой.
// Мутация: пробовать только на смене состояния проверки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r057_error_of_working_tunnel_clears_without_link_loss() {
    let (x, _p) = super::check::probed(Be::K, 1, None).await;
    x.pass(5).await;
    x.rec.rule(ROUTE, Run::Fail);
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
    x.rec.unrule(ROUTE);
    x.pass(45).await;
    assert_eq!(x.reason(), None);
}

// Лечение проверки перевело туннель на новый адрес, прежний маршрут снят, новый не встал: `recovered` одно это не
// прячет — ошибка уходит, только когда маршрут есть. Мутация: снимать причину лечения без маршрута → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r057_recovered_does_not_hide_missing_route() {
    for fixed in [false, true] {
        let (x, p, _dns) = moved(Be::K).await;
        x.rec.rule(ROUTE, Run::Fail);
        x.pass(95).await;
        assert!(matches!(x.reason(), Some(Reason::Kernel(_))) && x.t().endpoint_route().is_none(), "{:?}", x.reason());
        if fixed {
            x.rec.unrule(ROUTE);
        }
        p.answer(secs(1), None);
        x.pass(95).await;
        assert_eq!((x.reason().is_none(), x.t().endpoint_route().is_some()), (fixed, fixed), "{:?}", x.reason());
    }
}

// Обычный nativewg живёт и без маршрута до сервера (B54): причину отказавшего лечения `recovered` снимает сам. Мутация: маршрута
// ждать и у него → ошибка у работающего, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r057_recovered_needs_no_route_on_nativewg() {
    let (x, p, _dns) = moved(Be::N).await;
    x.rec.rule(ROUTE, Run::Fail);
    x.f.rule("192.0.2.77", Reply::Status("busy"));
    x.pass(95).await;
    assert!(matches!(x.reason(), Some(Reason::Rejected(_))) && x.t().endpoint_route().is_none(), "{:?}", x.reason());
    p.answer(secs(1), None);
    x.pass(95).await;
    assert_eq!(x.reason(), None);
}
