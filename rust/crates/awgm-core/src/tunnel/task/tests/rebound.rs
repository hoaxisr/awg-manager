//! Привязка ребёнка nativewg под сомнением (B18): номер родителя занят чужим, родитель уже новый, ребёнка включили
//! мимо нас, роутер не послушался.

use super::*;
use super::orphan::{By, child, orphan, parent};
use super::refusals::via;
use super::reroute::live;
use super::swap::OLD;

pub(super) const VIA7: &str = r#""connect":{"via":"Wireguard7"}"#;

impl Fx {
    /// Родителя завели снова, под номером `n`: другая запись, она в списке роутера.
    pub(super) async fn parent_back(&self, n: u8) {
        self.parent_link(Some(n)).await;
        self.iface(&format!("Wireguard{n}"), "par [awgm:t-bbbbbb]", "running");
        self.w.ndms.ifaces().mark_dirty();
    }

    /// Поднятый привязан к новой записи `n` одной командой; дальше ни подъём родителя, ни хуки ничего не шлют.
    pub(super) async fn assert_bound_once(&self, n: u8) {
        self.on(parent_up()).await;
        self.after_window().await;
        self.on(Event::World).await;
        assert_eq!((self.ups(), self.reason()), (vec![], None));
        assert_eq!(self.batch_text().matches(&format!(r#""via":"Wireguard{n}""#)).count(), 1, "{}", self.batch_text());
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
                x.parent_back(7).await;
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

// Номер снесённого родителя занял чужой интерфейс, с описанием или без: записи родителя нет, ребёнок гасится, и
// «Включить» к чужому не привязывает. Мутация: смотреть один номер / пустое описание — наше → красный.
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
            assert_eq!((x.ups(), x.reason()), (vec![false], Some(Reason::ParentGone)), "{case}");
            x.hooks(x.conf_hook("disabled"), true).await;
            x.f.clear();
            x.on(Event::Enable).await;
            assert_eq!((x.posts(), x.reason()), (vec![], Some(Reason::ParentGone)), "{case}");
        }
    }
}

/// Работает через WAN, а рядом — поднятый родитель, к которому поведёт правка.
pub(super) async fn beside_parent() -> Fx {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.wg.set("nwg2", vec![live(OLD, true)]);
    x.add_parent(&parent(), "running").await;
    x.adopted().await;
    x
}

// Правка ведёт к родителю, чей номер занят чужим: роутеру ничего, работающий идёт прежним путём и не гасится, что бы
// ни пришло. Мутация: правку слать, не глядя в список → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_edit_never_binds_to_foreign_interface() {
    let x = beside_parent().await;
    for desc in ["Office", ""] {
        x.iface("Wireguard4", desc, "running");
        x.w.ndms.ifaces().mark_dirty();
        x.edit(via(&parent())).await;
        for ev in [Event::World, Event::Enable, Event::Restart] {
            x.on(ev).await;
            assert_eq!((x.posts(), x.reason(), x.t().restart_pending()), (vec![], Some(Reason::ParentGone), true), "{desc:?}");
        }
    }
}

// Пока хук о сносе ждал очереди, родителя завели снова: привязку прошивка уже стёрла, и поднятый привязывается к новой
// записи, раз. Мутация: запись есть — выйти → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_lost_parent_already_back_rebinds_child() {
    let x = child().await;
    x.f.drop_iface("Wireguard4");
    x.parent_back(7).await;
    x.on(Event::ParentLost(parent())).await;
    x.assert_bound_once(7).await;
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

/// Привязку стёр снос, родитель уже новый, а роутер на привязку отвечает `bind`, на `down` — `down`.
async fn unbound(bind: Reply, down: Option<Reply>) -> Fx {
    let x = child().await;
    x.f.drop_iface("Wireguard4");
    x.parent_back(7).await;
    x.f.rule("\"connect\"", bind);
    if let Some(r) = down {
        x.f.rule("\"up\":false", r);
    }
    x.on(Event::ParentLost(parent())).await;
    x
}

// Роутер отверг привязку: ребёнок гасится, причина — отказ, сама она не повторяется. Включили в веб-морде — привязка
// снова раньше всего; «Включить» — тоже. Мутация: неудачу не разбирать / остановка снимает «без привязки» → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_refused_binding_stops_child() {
    for web in [true, false] {
        let x = unbound(Reply::Status("nope"), None).await;
        let refused = |x: &Fx| matches!(x.reason(), Some(Reason::Rejected(m)) if m.contains("nope"));
        assert!(refused(&x), "{:?}", x.reason());
        assert_eq!((x.ups(), x.t().enabled()), (vec![false], true));
        x.hooks(x.conf_hook("disabled"), true).await;
        x.after_window().await;
        x.f.clear();
        x.on(Event::World).await;
        x.on(parent_up()).await;
        assert_eq!((x.posts(), refused(&x)), (vec![], true));
        if web {
            x.hooks(x.conf_hook("running"), true).await;
            assert_eq!((x.ups(), refused(&x)), (vec![false], true));
            x.hooks(x.conf_hook("disabled"), true).await;
        }
        x.f.clear_rules();
        x.f.clear();
        if web { x.hooks(x.conf_hook("running"), true).await } else { x.on(Event::Enable).await }
        assert_eq!((x.ups(), x.reason()), (if web { vec![] } else { vec![true] }, None), "{web}");
        assert!(x.batch_text().contains(VIA7), "{web}: {}", x.batch_text());
    }
}

// NDMS промолчал и на привязку, и на `down`; следующий хук: ответил — привязан, один раз, и дальше тихо; привязку
// отверг — погашен. Мутация: «без привязки» забыто / привязка его не снимает → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_silent_binding_and_down_are_repeated() {
    for back in [true, false] {
        let x = unbound(Reply::Transport, Some(Reply::Transport)).await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
        x.f.clear_rules();
        if !back {
            x.f.rule("\"connect\"", Reply::Status("nope"));
        }
        x.after_window().await;
        x.f.clear();
        x.on(Event::World).await;
        if !back {
            assert_eq!(x.ups(), vec![false]);
            assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());
            continue;
        }
        x.assert_bound_once(7).await;
    }
}
