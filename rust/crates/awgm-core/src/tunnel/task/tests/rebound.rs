//! Привязка ребёнка nativewg под сомнением (B18): номер родителя занят чужим, родитель уже новый, ребёнка включили
//! мимо нас, роутер не послушался.

use super::*;
use super::orphan::{By, child, orphan, parent};
use super::refusals::via;
use super::reroute::live;
use super::swap::OLD;

const VIA7: &str = r#""connect":{"via":"Wireguard7"}"#;

impl Fx {
    /// Родителя завели снова: другая запись, она в списке роутера.
    async fn parent_back(&self) {
        self.parent_link(Some(7)).await;
        self.iface("Wireguard7", "par [awgm:t-bbbbbb]", "running");
        self.w.ndms.ifaces().mark_dirty();
    }
}

// Погашенного ребёнка включили в веб-морде, намерение и так «включён»: в своём окне и после него. Записи родителя
// нет — снова `down`, есть — одна привязка к ней, без `down`. Мутация: после события не проверять → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_web_enable_of_stopped_child_checks_parent() {
    for late in [false, true] {
        for back in [false, true] {
            let case = format!("{late} {back}");
            let x = orphan(By::Hook, false).await;
            x.hooks(x.conf_hook("disabled"), true).await;
            if late {
                x.after_window().await;
            }
            if back {
                x.parent_back().await;
            }
            x.f.clear();
            x.hooks(x.conf_hook("running"), true).await;
            if back {
                assert_eq!((x.ups(), x.reason()), (vec![], None), "{case}");
                assert!(x.batch_text().contains(VIA7), "{case}: {}", x.batch_text());
            } else {
                assert_eq!((x.ups(), x.reason(), x.t().enabled()), (vec![false], Some(Reason::ParentGone), true), "{case}");
            }
        }
    }
}

// Номер снесённого родителя занял чужой интерфейс: записи родителя нет, ребёнок гасится, и «Включить» к чужому не
// привязывает. Описания в карте ещё нет — это наша, только что импортированная. Мутация: смотреть один номер /
// пустое описание — чужое → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_foreign_on_parent_number_stops_child() {
    for desc in ["Office", ""] {
        for (by, ev) in [("старт", Event::Boot), ("снос", Event::ParentLost(parent())), ("включить", Event::Enable)] {
            let case = format!("{desc:?} {by}");
            let mut x = child().await;
            x.go();
            x.sync().await;
            x.iface("Wireguard4", desc, "running");
            x.w.ndms.ifaces().mark_dirty();
            x.f.clear();
            x.on(ev).await;
            if desc.is_empty() {
                assert_eq!((x.ups(), x.reason()), (vec![], None), "{case}");
                continue;
            }
            assert_eq!((x.ups(), x.reason()), (vec![false], Some(Reason::ParentGone)), "{case}");
            x.hooks(x.conf_hook("disabled"), true).await;
            x.f.clear();
            x.on(Event::Enable).await;
            assert_eq!((x.posts(), x.reason()), (vec![], Some(Reason::ParentGone)), "{case}");
        }
    }
}

// Правка ведёт к родителю, чей номер занят чужим: роутеру ничего, работающий идёт прежним путём и не гасится, что бы
// ни пришло. Мутация: правку слать, не глядя в список → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_edit_never_binds_to_foreign_interface() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.wg.set("nwg2", vec![live(OLD, true)]);
    x.add_parent(&parent(), "running").await;
    x.adopted().await;
    x.iface("Wireguard4", "Office", "running");
    x.w.ndms.ifaces().mark_dirty();
    x.edit(via(&parent())).await;
    for ev in [Event::World, Event::Enable, Event::Restart] {
        x.on(ev).await;
        assert_eq!((x.posts(), x.reason(), x.t().restart_pending()), (vec![], Some(Reason::ParentGone), true));
    }
}

// Пока хук о сносе ждал очереди, родителя завели снова: привязку прошивка уже стёрла, и поднятый привязывается к новой
// записи, раз. Мутация: запись есть — выйти → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_lost_parent_already_back_rebinds_child() {
    let x = child().await;
    x.f.drop_iface("Wireguard4");
    x.parent_back().await;
    x.on(Event::ParentLost(parent())).await;
    x.on(parent_up()).await;
    x.on(Event::World).await;
    assert_eq!((x.ups(), x.reason()), (vec![], None));
    assert_eq!(x.batch_text().matches(VIA7).count(), 1, "{}", x.batch_text());
}

// Список при сносе не прочитан, и тут «Перезапустить»: роутер ответил — ребёнок гасится, молчит — повод остаётся.
// Мутация: после события не проверять → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_restart_after_unread_list_stops_child() {
    for silent in [false, true] {
        let x = orphan(By::Hook, true).await;
        if !silent {
            x.f.clear_rules();
        }
        x.on(Event::Restart).await;
        if silent {
            assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
            assert_eq!(x.ups(), Vec::<bool>::new());
            x.f.clear_rules();
            x.after_window().await;
            x.on(Event::World).await;
        }
        assert_eq!((x.ups(), x.reason()), (vec![false], Some(Reason::ParentGone)), "{silent}");
    }
}

// Роутер отверг `down`: ребёнок поднят, причина видна, а следующий повод гасит его снова. Мутация: отказ — `Rejected`,
// без повода → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_refused_down_is_repeated() {
    for (case, ev) in [("хук", Event::World), ("подъём", parent_up())] {
        let x = child().await;
        x.parent_dropped().await;
        x.f.rule("\"up\":false", Reply::Status("nope"));
        x.on(Event::ParentLost(parent())).await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(m)) if m.contains("nope")), "{case}: {:?}", x.reason());
        x.f.clear_rules();
        x.f.clear();
        x.after_window().await;
        x.on(ev).await;
        assert_eq!((x.ups(), x.reason()), (vec![false], Some(Reason::ParentGone)), "{case}");
    }
}

// Работает через WAN, правка ждёт родителя; тот поднялся, а DNS молчит: роутеру ничего, ждёт уже DNS. Мутация: ветка
// `ParentUp` поднятого — и у nativewg → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_parent_up_sends_nothing_to_child_on_wan() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    let dns = x.swap_dns();
    dns.set(Err("нет ответа"));
    x.wg.set("nwg2", vec![live(OLD, true)]);
    x.add_parent(&parent(), "running").await;
    x.adopted().await;
    x.parent_link(None).await;
    x.edit(record::TunnelEdit { wan: via(&parent()).wan, ..x.new_server() }).await;
    assert_eq!(x.reason(), Some(Reason::ParentGone));
    x.parent_link(Some(4)).await;
    x.on(parent_up()).await;
    assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
    assert_eq!(x.posts(), Vec::<Value>::new());
}
