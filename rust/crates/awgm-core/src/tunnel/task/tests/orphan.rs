//! Запись родителя nativewg снесли мимо нас (B18): прошивка увела бы ребёнка напрямую, и он гасится.

use super::*;
use super::refusals::via;
use super::reroute::live;
use super::swap::OLD;

fn parent() -> TunnelId {
    PARENT.parse().unwrap()
}

/// Через что ядро узнаёт о сносе.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    Hook,
    Boot,
    Enable,
    Web,
}
const ALL: [By; 4] = [By::Hook, By::Boot, By::Enable, By::Web];

impl Fx {
    /// Записи родителя на роутере нет; карта о том уже знает.
    async fn parent_dropped(&self) {
        self.f.drop_iface("Wireguard4");
        self.w.ndms.ifaces().mark_dirty();
        self.w.ndms.ifaces().snapshot(Duration::MAX).await.unwrap();
    }

    /// Первая команда — `down`, и до неё список прочитан один раз.
    fn assert_down_first(&self, case: &str) {
        let r = self.f.requests();
        let down = r.iter().position(|r| r.body.to_string().contains("\"up\":false")).unwrap_or_else(|| panic!("{case}: {r:?}"));
        assert_eq!(r[..down].iter().filter(|r| r.path.starts_with("/rci/show/interface")).count(), 1, "{case}");
        assert!(self.posts()[0].to_string().contains("\"up\":false"), "{case}: {:?}", self.posts());
    }
}

/// Ребёнок под снесённым родителем; `silent` — свежего списка роутер не отдаёт.
async fn orphan(by: By, silent: bool) -> Fx {
    let mut x = fx(Be::N, if by == By::Web { "disabled" } else { "running" }, None, |_| {}).await;
    x.wg.set("nwg2", vec![live(OLD, true)]);
    x.under(&parent(), "running").await;
    if by == By::Hook {
        x.adopted().await;
    }
    if by == By::Web {
        x.intent(false).await;
    }
    x.parent_dropped().await;
    if by != By::Hook {
        x.go();
        x.sync().await;
    }
    x.f.clear();
    if silent {
        x.f.rule("", Reply::FailList);
    }
    crate::log::take_lines();
    match by {
        By::Hook => x.on(Event::ParentLost).await,
        By::Boot => x.on(Event::Boot).await,
        By::Enable => x.on(Event::Enable).await,
        By::Web => {
            x.hooks(x.conf_hook("running"), true).await;
            tokio::time::sleep(CONF_SETTLE * 2).await;
            x.sync().await;
        }
    }
    x
}

// Снос увидел хук, старт ядра, «Включить» или включение в веб-морде: `down` — первой командой, причина своя, намерение
// прежнее. Дальше ни хуки, ни WAN, ни «Включить» его не поднимают: пошёл бы напрямую. Мутация: любой из входов без
// проверки / `down` после других чтений / старт без записи родителя → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_lost_parent_stops_child() {
    for by in ALL {
        let x = orphan(by, false).await;
        let case = format!("{by:?}");
        x.assert_down_first(&case);
        assert_eq!((x.ups(), x.reason(), x.t().enabled()), (vec![false], Some(Reason::ParentGone), true), "{case}");
        x.hooks(x.conf_hook("disabled"), true).await;
        x.after_window().await;
        x.f.clear();
        for ev in [Event::World, Event::Wan(WanChange::Up("PPPoE0".into())), Event::Enable] {
            x.on(ev).await;
        }
        assert_eq!((x.posts(), x.reason(), x.t().enabled()), (vec![], Some(Reason::ParentGone), true), "{case}");
    }
}

// Родителя завели снова, под другим номером: ребёнка поднимает его подъём, с привязкой к новой записи. Мутация:
// `ParentUp` — не повод → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_lost_parent_back_raises_child() {
    for by in ALL {
        let x = orphan(by, false).await;
        x.hooks(x.conf_hook("disabled"), true).await;
        x.parent_link(None).await;
        x.on(Event::Enable).await;
        assert_eq!((x.ups(), x.reason()), (vec![false], Some(Reason::ParentGone)), "{by:?}");
        x.f.clear();
        x.parent_link(Some(7)).await;
        x.iface("Wireguard7", "par [awgm:t-bbbbbb]", "running");
        x.w.ndms.ifaces().mark_dirty();
        x.on(parent_up()).await;
        assert_eq!((x.ups(), x.reason()), (vec![true], None), "{by:?}");
        assert!(x.batch_text().contains(r#""connect":{"via":"Wireguard7"}"#), "{by:?}: {}", x.batch_text());
    }
}

// Свежего списка нет — это не доказательство: ребёнок работает, строка в журнале. Роутер ответил — следующий хук
// решает: записи нет — `down`, есть — ничего не гасится. Мутация: погасить без списка / промолчать / не спросить
// снова / «Включить» идёт дальше по старой карте → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_unread_list_keeps_child() {
    for by in ALL {
        for back in [false, true] {
            let case = format!("{by:?} {back}");
            let x = orphan(by, true).await;
            assert_eq!(logged("W ", "запись родителя").len(), 1, "{case}");
            assert_eq!((x.ups(), x.t().enabled()), (vec![], true), "{case}");
            assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{case}: {:?}", x.reason());
            x.f.clear_rules();
            x.f.clear();
            if back {
                x.iface("Wireguard4", "par [awgm:t-bbbbbb]", "running");
                x.w.ndms.ifaces().mark_dirty();
            }
            x.after_window().await;
            x.on(Event::World).await;
            if back {
                assert_eq!((x.ups(), x.reason()), (vec![], None), "{case}");
            } else {
                x.assert_down_first(&case);
                assert_eq!((x.ups(), x.reason()), (vec![false], Some(Reason::ParentGone)), "{case}");
            }
        }
    }
}

// `up` ушёл, а список его ещё не показывает: `down` нужен и такому. Мутация: смотреть один список → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_lost_parent_stops_rising_child() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.under(&parent(), "running").await;
    x.go();
    x.on(Event::Enable).await;
    x.conf("disabled");
    x.parent_dropped().await;
    x.on(Event::ParentLost).await;
    assert_eq!((x.ups(), x.reason()), (vec![true, false], Some(Reason::ParentGone)));
}

// `down` применился, а ответ пропал: причина переживает хук о нём, и подъём родителя ребёнка поднимает. Мутация:
// причину снять хуком → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_lost_down_answer_keeps_reason() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.wg.set("nwg2", vec![live(OLD, true)]);
    x.under(&parent(), "running").await;
    x.adopted().await;
    x.parent_dropped().await;
    x.f.rule("\"up\":false", Reply::Transport);
    x.on(Event::ParentLost).await;
    x.f.clear_rules();
    x.hooks(x.conf_hook("disabled"), true).await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    x.after_window().await;
    x.on(Event::World).await;
    assert_eq!((x.ups(), x.reason()), (vec![false], Some(Reason::ParentGone)));
    x.iface("Wireguard4", "par [awgm:t-bbbbbb]", "running");
    x.w.ndms.ifaces().mark_dirty();
    x.on(parent_up()).await;
    assert_eq!((x.ups(), x.reason()), (vec![false, true], None));
}

// Не гасится: запись родителя на месте; туннель идёт через WAN, а к снесённому родителю ведёт ждущая правка;
// выключенный, поднятый не нами (Р5). Мутация: снять любое из условий → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_lost_parent_only_for_its_child() {
    for case in ["на месте", "правка", "выключен"] {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.wg.set("nwg2", vec![live(OLD, true)]);
        if case == "правка" { x.add_parent(&parent(), "running").await } else { x.under(&parent(), "running").await }
        x.adopted().await;
        if case != "на месте" {
            x.parent_dropped().await;
        }
        if case == "правка" {
            x.parent_link(None).await;
            x.edit(via(&parent())).await;
            assert_eq!((x.reason(), x.t().restart_pending()), (Some(Reason::ParentGone), true));
        }
        x.intent(case != "выключен").await;
        x.on(Event::ParentLost).await;
        assert_eq!(x.posts(), Vec::<Value>::new(), "{case}");
    }
}

// Работающий через прежнего родителя, чья правка ждёт: снесли прежнего — гасится. Мутация: смотреть родителя
// записи → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_lost_acting_parent_stops_child_with_waiting_edit() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.wg.set("nwg2", vec![live(OLD, true)]);
    x.under(&parent(), "running").await;
    x.adopted().await;
    let next = x.other("running").await;
    x.f.rule("Wireguard5", Reply::Status("нет такого"));
    x.edit(via(&next)).await;
    assert!(x.t().restart_pending());
    x.f.clear_rules();
    x.parent_dropped().await;
    x.f.clear();
    x.on(Event::ParentLost).await;
    x.assert_down_first("правка");
    assert_eq!((x.ups(), x.reason()), (vec![false], Some(Reason::ParentGone)));
}
