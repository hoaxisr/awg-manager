//! Привязка ребёнка nativewg, о которой ядро знает не всё (R131): прошлое ядро не дождалось ответа, ребёнок лежал, метки
//! родителя в карте ещё нет, NDMS молчал на правке.

use super::*;
use super::orphan::parent;
use super::reroute::live;
use super::swap::OLD;

/// Ребёнок с `conf` под поднятым родителем, а в настройках роутера пир привязан к `at` (`None` — ни к чему).
async fn router_says(conf: &str, at: Option<&str>) -> Fx {
    let mut x = fx(Be::N, conf, None, |_| {}).await;
    x.wg.set("nwg2", vec![live(OLD, true)]);
    x.under(&parent(), "running").await;
    x.f.drop_peers("Wireguard2");
    x.f.set_peer("Wireguard2", KEY, "192.0.2.1");
    if let Some(at) = at {
        x.f.bind_peers("Wireguard2", at);
    }
    x.go();
    x
}

// Старт ядра: поднятый без привязки или с чужой привязывается, один раз; с верной — ни команды; настройки не прочитаны —
// тоже привязывается. Мутации: привязка на веру → пошёл бы мимо родителя; не прочитано — верна → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r131_boot_reads_binding_from_router() {
    for (at, silent) in [(None, false), (Some("PPPoE0"), false), (Some("Wireguard4"), true)] {
        let x = router_says("running", at).await;
        if silent {
            x.f.get_rule("/rci/show/rc/interface/", Reply::Http { status: 500, detail: "" });
        }
        x.on(Event::Boot).await;
        x.assert_bound_once(4).await;
    }
    let x = router_says("running", Some("Wireguard4")).await;
    x.on(Event::Boot).await;
    assert_eq!((x.sent(), x.reason()), ((0, 0), None), "{:?}", x.posts());
}

// Роутер отверг привязку на старте ядра: ребёнок гасится. Выключенный — без команд. Мутация: отказ не разобрать → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r131_boot_stops_child_it_cannot_bind() {
    let x = router_says("running", None).await;
    x.f.rule("\"connect\"", Reply::Status("nope"));
    x.on(Event::Boot).await;
    assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());
    assert_eq!(x.ups(), vec![false]);
    let x = router_says("disabled", None).await;
    x.intent(false).await;
    x.on(Event::Boot).await;
    assert_eq!(x.sent(), (0, 0), "{:?}", x.posts());
}
