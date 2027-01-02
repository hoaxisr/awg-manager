//! Включили в веб-интерфейсе роутера, а проба ещё не решила (`CONF_SETTLE`): правка включения не теряет (Р5, R074).

use super::*;
use super::off_edit::EDITS;
use super::stale::peer_edit;
use super::window::{NOT_US_ENABLE, NOT_US_UP};

/// Выключенный туннель; `dev` — что осталось от устройства kernel.
async fn off(be: Be, dev: Option<&str>) -> Fx {
    let mut x = fx(be, "disabled", dev, |_| {}).await;
    x.intent(false).await;
    x.go();
    x.isp2(true);
    crate::log::take_lines();
    x
}

// Мутации: правку не откладывать; отложенную не разбирать → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r074_edit_does_not_cancel_web_on() {
    for (be, dev) in [(Be::N, None), (Be::K, Some("amneziawg")), (Be::K, Some("tun"))] {
        for what in EDITS {
            let x = off(be, dev).await;
            x.level(&["conf"], "running").await;
            x.edit_of(what).await;
            x.level(&["link"], "running").await;
            let waiting = (x.sent(), x.observed().await);
            x.decided().await;
            assert!(x.t().enabled(), "{be:?} {dev:?} {what}");
            assert_eq!(waiting, ((0, 0), State::Starting), "{be:?} {dev:?} {what}");
            assert_eq!(logged("I ", NOT_US_ENABLE).len(), 1, "{be:?} {dev:?} {what}");
            x.assert_sent(what);
            x.after_window().await;
            assert!(x.t().enabled() && !x.t().restart_pending(), "{be:?} {dev:?} {what}");
            assert_ne!(x.ups().last(), Some(&false), "{be:?} {dev:?} {what}: {:?}", x.posts());
            assert_eq!(x.reason(), None, "{be:?} {dev:?} {what}");
            assert!(logged("W ", NOT_US_UP).is_empty(), "{be:?} {dev:?} {what}");
        }
    }
}

// Отскок: роутер сам погасил поднятый — это не включение, правка ложится как у выключенного и сразу. Мутация:
// отложенное разбирать только после пробы → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r074_web_on_bounce_applies_edit() {
    for be in [Be::K, Be::N] {
        for what in EDITS {
            let x = off(be, None).await;
            x.level(&["conf"], "running").await;
            x.edit_of(what).await;
            x.level(&["conf"], "disabled").await;
            x.assert_sent(what);
            x.after_window().await;
            assert!(!x.t().enabled() && x.ups().is_empty(), "{be:?} {what}: {:?}", x.posts());
            assert!(logged("I ", NOT_US_ENABLE).is_empty(), "{be:?} {what}");
        }
    }
}

// «Выключить» в том же окне не ждёт и сильнее. Мутация: откладывать и `Disable` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r074_disable_in_panel_wins_over_web_on() {
    for be in [Be::K, Be::N] {
        let x = off(be, Some("amneziawg")).await;
        x.level(&["conf"], "running").await;
        x.edit_of("interface").await;
        x.intent(false).await;
        x.ev(Event::Disable);
        x.sync().await;
        assert_eq!(x.ups(), [false], "{be:?}");
        x.assert_sent("interface");
        x.level(&["conf"], "disabled").await;
        x.decided().await;
        x.after_window().await;
        assert!(!x.t().enabled() && x.ups() == [false], "{be:?}: {:?}", x.posts());
        assert!(logged("I ", NOT_US_ENABLE).is_empty(), "{be:?}");
    }
}

// У выключенного правка ждёт DNS; его включили, а DNS ожил в окне. Мутация: `World` не пропускать → его команды
// отодвинули бы пробу, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r074_world_does_not_cancel_web_on() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    let dns = x.swap_dns();
    x.intent(false).await;
    x.go();
    x.edit(peer_edit(&x.t(), |p| p.endpoint = format!("{HOST}:51820"))).await;
    x.after_window().await;
    let before = x.posts().len();
    crate::log::take_lines();
    x.level(&["conf"], "running").await;
    dns.set(Ok("192.0.2.9"));
    x.ev(Event::World);
    x.sync().await;
    assert_eq!(x.posts().len(), before, "{:?}", x.posts());
    x.decided().await;
    assert!(x.t().enabled() && x.reason().is_none(), "{:?} {:?}", x.reason(), x.posts());
    assert!(format!("{:?}", x.posts()).contains("192.0.2.9"), "{:?}", x.posts());
}
