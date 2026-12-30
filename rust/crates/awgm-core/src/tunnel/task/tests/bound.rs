//! К какой записи родителя привязан ребёнок nativewg и когда ей верят (B18): снос у выключенного, стёртая метка,
//! потерянные хуки, снос посреди старта.

use super::*;
use super::orphan::{By, child, orphan, parent};
use super::rebound::VIA7;
use super::reroute::live;
use super::swap::OLD;

// Родителя снесли и завели под другим номером либо под тем же, а ребёнок был выключен; его подняли в веб-морде — до
// старта ядра либо мгновение назад — и нажали «Включить»: сначала привязка. Мутация: снос запоминает лишь
// включённый / привязка после старта ядра принята на веру и у выключенного → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_enable_of_raised_child_binds_first() {
    for (reboot, n) in [(false, 7), (false, 4), (true, 7)] {
        let mut x = if reboot { fx(Be::N, "disabled", None, |_| {}).await } else { child().await };
        if reboot {
            x.under(&parent(), "running").await;
        }
        x.intent(false).await;
        x.f.drop_iface("Wireguard4");
        x.w.ndms.ifaces().mark_dirty();
        if !reboot {
            x.on(Event::ParentLost(parent())).await;
        }
        x.parent_back(n).await;
        x.conf("running");
        x.w.ndms.ifaces().mark_dirty();
        if reboot {
            x.wg.set("nwg2", vec![live(OLD, true)]);
            x.go();
            x.on(Event::Boot).await;
        }
        assert_eq!(x.posts(), Vec::<Value>::new(), "{reboot} {n}: поднятого не нами не трогаем");
        x.intent(true).await;
        x.on(Event::Enable).await;
        x.assert_bound_once(n).await;
    }
}

// Метку родителя стёрли — ребёнок погашен и говорит, где искать; вернули и список перечитан — поднимается сам.
// Мутация: `World` — не повод → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_parent_label_back_raises_child() {
    let x = child().await;
    x.iface("Wireguard4", "Office", "running");
    x.w.ndms.ifaces().mark_dirty();
    x.on(Event::Enable).await;
    assert_eq!((x.ups(), x.reason()), (vec![false], Some(Reason::ParentGone)));
    assert!(Reason::ParentGone.to_string().contains("изменено описание"));
    x.hooks(x.conf_hook("disabled"), true).await;
    x.on(Event::World).await;
    assert_eq!(x.ups(), vec![false]);
    x.iface("Wireguard4", "par [awgm:t-bbbbbb]", "running");
    x.w.ndms.ifaces().mark_dirty();
    x.on(Event::World).await;
    assert_eq!((x.ups(), x.reason()), (vec![false, true], None));
}

// Хук о нашем `down` потерян, а ребёнка в своём окне включили в веб-морде: окно кончилось — верим увиденному, и он
// гасится снова. Мутация: неподтверждённый `down` в силе и после окна → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_lost_down_hook_does_not_hide_raised_child() {
    let x = orphan(By::Hook, false).await;
    x.hooks(x.conf_hook("running"), true).await;
    x.after_window().await;
    assert_eq!((x.ups(), x.reason()), (vec![false, false], Some(Reason::ParentGone)));
}

// Родителя снесли, пока ребёнок стартовал: роутер отверг старт, и причина — его отказ; снос её меняет, и подъём
// родителя ребёнка поднимает. Мутация: причину лежащего не менять → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_start_refused_by_lost_parent_waits_for_it() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.under(&parent(), "running").await;
    x.go();
    x.f.rule("\"connect\"", Reply::Status("nope"));
    x.on(Event::Enable).await;
    assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());
    x.conf("disabled");
    x.f.clear_rules();
    x.parent_dropped().await;
    x.on(Event::ParentLost(parent())).await;
    assert_eq!(x.reason(), Some(Reason::ParentGone));
    x.f.clear();
    x.parent_back(7).await;
    x.on(parent_up()).await;
    assert_eq!((x.ups(), x.reason()), (vec![true], None));
    assert!(x.batch_text().contains(VIA7), "{}", x.batch_text());
}

// Хук о сносе потерян, родитель уже под другим номером: его подъём находит, что ребёнок привязан к прежнему. Мутация:
// нынешнюю запись родителя с привязкой не сверять → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_renumbered_parent_without_hook_rebinds_child() {
    let x = child().await;
    x.f.drop_iface("Wireguard4");
    x.parent_back(7).await;
    x.assert_bound_once(7).await;
}
