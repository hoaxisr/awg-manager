//! Выключенного ребёнка nativewg включили в веб-морде роутера, а записи родителя нет (B18): гасится по хуку, а не по
//! пробе переключателя.

use super::*;
use super::orphan::parent;
use super::rebound::VIA7;
use super::reroute::live;
use super::swap::OLD;
use super::window::NOT_US_ENABLE;

/// Выключенный ребёнок поднятого родителя после старта ядра.
async fn off_child() -> Fx {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.wg.set("nwg2", vec![live(OLD, true)]);
    x.under(&parent(), "running").await;
    x.intent(false).await;
    x.adopted().await;
    x
}

/// То же, а родителя снесли.
async fn off_orphan() -> Fx {
    let x = off_child().await;
    x.parent_dropped().await;
    x.on(Event::ParentLost(parent())).await;
    x.f.clear();
    crate::log::take_lines();
    x
}

impl Fx {
    /// Команд нет, намерение — `on`, причины нет.
    fn assert_quiet(&self, on: bool, case: &str) {
        assert_eq!((self.ups(), self.t().enabled(), self.reason()), (vec![], on, None), "{case}");
    }
}

// Записи родителя нет или под её номером чужая: один `down`, в миг хука, намерение «включён», причина своя. Хук о нашем
// `down` намерения не снимает; родителя завели и подняли — поднимается сам, с привязкой. Мутации: ждать пробы /
// намерение не писать / чужую запись считать родителем → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_web_raise_without_parent_is_stopped_at_once() {
    for foreign in [None, Some("Office"), Some("")] {
        let case = format!("{foreign:?}");
        let x = off_orphan().await;
        if let Some(desc) = foreign {
            x.iface("Wireguard4", desc, "running");
            x.w.ndms.ifaces().mark_dirty();
        }
        let t0 = Instant::now();
        x.hooks(x.conf_hook("running"), true).await;
        x.assert_down_first(&case);
        let at = x.f.requests().iter().find(|r| r.body.to_string().contains("\"up\":false")).unwrap().at;
        assert!(at - t0 < Duration::from_secs(1), "{case}: {:?}", at - t0);
        let gone = |x: &Fx| assert_eq!((x.ups(), x.t().enabled(), x.reason()), (vec![false], true, Some(Reason::ParentGone)), "{case}");
        gone(&x);
        assert_eq!(logged("I ", NOT_US_ENABLE).len(), 1, "{case}");
        x.hooks(x.conf_hook("disabled"), true).await;
        x.pass(10).await;
        x.after_window().await;
        gone(&x);
        x.parent_back(7).await;
        x.on(parent_up()).await;
        assert_eq!((x.ups(), x.t().enabled(), x.reason()), (vec![false, true], true, None), "{case}");
        assert!(x.batch_text().contains(VIA7), "{case}: {}", x.batch_text());
    }
}

// Родитель на месте либо туннель без родителя — как раньше: `down` нет, намерение — после пробы; список — один, и только
// у ребёнка. Мутации: гасить, не глядя на родителя / намерение по хуку / список всем → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_web_raise_with_parent_waits_for_probe() {
    for child in [true, false] {
        let case = format!("{child}");
        let x = if child {
            off_child().await
        } else {
            let mut x = fx(Be::N, "disabled", None, |_| {}).await;
            x.intent(false).await;
            x.adopted().await;
            x
        };
        let gets = x.gets();
        x.hooks(x.conf_hook("running"), true).await;
        x.pass(4).await;
        x.assert_quiet(false, &case);
        assert_eq!(x.gets() - gets, usize::from(child), "{case}");
        x.pass(2).await;
        x.assert_quiet(true, &case);
    }
}

// Роутер промолчал — не доказательство: до пробы ни команды, ни намерения, ни причины. Мутация: молчание — «нет» /
// причина выключенному → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_web_raise_unread_list_waits_for_probe() {
    let x = off_orphan().await;
    x.f.rule("", Reply::FailList);
    x.hooks(x.conf_hook("running"), true).await;
    x.pass(4).await;
    x.assert_quiet(false, "до пробы");
    x.pass(2).await;
    assert_eq!((x.ups(), x.t().enabled()), (vec![], true));
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
}

// Не включение: запоздавшая пара `running` и `disabled`, когда интерфейс уже выключен; `running` раньше хука о нашем
// `down`. Мутации: свежему списку об интерфейсе не верить / хук прежней команды считать подъёмом → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_late_running_hook_is_not_web_raise() {
    let x = off_orphan().await;
    x.hooks([x.conf_hook("running"), x.conf_hook("disabled")].concat(), false).await;
    x.assert_quiet(false, "пара");
    x.pass(10).await;
    x.assert_quiet(false, "пара, после пробы");
    assert!(logged("I ", NOT_US_ENABLE).is_empty());

    let x = super::orphan::child().await;
    x.intent(false).await;
    x.on(Event::Disable).await;
    x.parent_dropped().await;
    x.on(Event::ParentLost(parent())).await;
    x.hooks(x.conf_hook("running"), true).await;
    assert_eq!((x.ups(), x.t().enabled(), x.reason()), (vec![false], false, None));
}

// Пока список шёл, нажали «Выключить» — сильнее: намерение «выключен», причины нет, интерфейс погашен. Мутация: намерение
// писать без сверки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_disable_beats_web_raise() {
    let x = off_orphan().await;
    x.f.list_delay(Duration::from_secs(2));
    x.conf("running");
    for (_, h) in x.conf_hook("running") {
        x.w.ndms.ifaces().apply(h.clone());
        x.ev(Event::Hook(h));
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    x.intent(false).await;
    x.on(Event::Disable).await;
    assert_eq!((x.ups(), x.t().enabled(), x.reason()), (vec![false], false, None));
}

// Родителя снесли, пока включение ждало пробы: `down` — по сносу, а не после пробы. Мутация: снос выключенному —
// только забыть привязку → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_parent_lost_while_web_raise_waits() {
    let x = off_child().await;
    x.hooks(x.conf_hook("running"), true).await;
    x.pass(2).await;
    x.assert_quiet(false, "родитель на месте");
    x.parent_dropped().await;
    x.on(Event::ParentLost(parent())).await;
    assert_eq!((x.ups(), x.t().enabled(), x.reason()), (vec![false], true, Some(Reason::ParentGone)));
}
