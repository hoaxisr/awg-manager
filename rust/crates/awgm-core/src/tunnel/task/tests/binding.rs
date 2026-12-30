//! Привязка ребёнка nativewg, о которой ядро знает не всё (R131): прошлое ядро не дождалось ответа, ребёнок лежал, метки
//! родителя в карте ещё нет, NDMS молчал на правке.

use super::*;
use super::orphan::{By, orphan, parent};
use super::rebound::beside_parent;
use super::refusals::via;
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

// Родителя завели под другим номером, пока ребёнок выключен: его записи — новая привязка, одной командой и один раз, и
// после старта ядра её не повторяют. Поднятого не нами не трогаем. Мутации: лежащему ничего; без сверки с роутером после
// старта ядра; поднятому — тоже → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r131_down_child_follows_recreated_parent() {
    for hook in [true, false] {
        for up in [false, true] {
            let mut x = router_says(if up { "running" } else { "disabled" }, Some("Wireguard4")).await;
            x.intent(false).await;
            x.on(Event::Boot).await;
            x.f.drop_iface("Wireguard4");
            x.w.ndms.ifaces().mark_dirty();
            if hook {
                x.on(Event::ParentLost(parent())).await;
            }
            x.parent_back(7).await;
            x.on(parent_up()).await;
            x.on(parent_up()).await;
            let bind = json!([{"interface": {"Wireguard2": {"wireguard": {"peer": [{"key": KEY, "connect": {"via": "Wireguard7"}}]}}}}]);
            assert_eq!(x.posts(), if up { vec![] } else { vec![bind] }, "{hook} {up}");
            assert_eq!(x.reason(), None);
            x.f.clear();
            x.go();
            x.on(Event::Boot).await;
            x.on(parent_up()).await;
            assert_eq!(x.posts(), Vec::<Value>::new(), "{hook} {up}");
        }
    }
}

// Карта увидела нашего только что импортированного родителя раньше его метки: правка ведёт к нему, а не ждёт. Мутация:
// пустое описание в карте — чужое, свежий список не спрашивать → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r131_parent_label_not_yet_in_map_is_asked() {
    let x = beside_parent().await;
    x.iface("Wireguard4", "", "running");
    x.w.ndms.ifaces().mark_dirty();
    x.w.ndms.ifaces().snapshot(Duration::MAX).await.unwrap();
    x.iface("Wireguard4", "par [awgm:t-bbbbbb]", "running");
    x.edit(via(&parent())).await;
    assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
    assert!(x.batch_text().contains(r#""connect":{"via":"Wireguard4"}"#), "{}", x.batch_text());
}

// Погашенного без родителя включили в веб-морде, а роутер списка не отдаёт: поднят ли он, не узнать. Ответил — ребёнок
// гасится по первому же хуку. Мутация: причиной оставить «родителя нет» — у неё повода спросить нет → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r131_web_enable_under_silent_list_is_not_forgotten() {
    let x = orphan(By::Hook, false).await;
    x.hooks(x.conf_hook("disabled"), true).await;
    x.after_window().await;
    x.f.clear();
    x.w.ndms.ifaces().mark_dirty();
    x.f.rule("", Reply::FailList);
    x.hooks(x.conf_hook("running"), true).await;
    // Супервизор шлёт `World` только тем, кто ждёт NDMS.
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    x.f.clear_rules();
    x.after_window().await;
    x.on(Event::World).await;
    assert_eq!((x.ups(), x.reason()), (vec![false], Some(Reason::ParentGone)));
}
