//! Выключили в веб-интерфейсе роутера, а проба ещё не решила (`CONF_SETTLE`): правка туннель не включает (Р25, R074).

use super::*;
use super::stale::peer_edit;
use super::window::NOT_US_DOWN;

pub(super) const EDITS: [&str; 4] = ["имя", "interface", "peer", "wan"];

/// Сведённый туннель; команды считаются с этого места.
async fn up(be: Be) -> Fx {
    let mut x = fx(be, "disabled", None, |_| {}).await;
    x.settled().await;
    x.f.clear();
    x.lines_from = x.rec.lines().len();
    crate::log::take_lines();
    x
}

impl Fx {
    /// Слои одного переключения в веб-интерфейсе: `conf`, а за ним `link`.
    pub(super) async fn level(&self, layers: &[&str], level: &str) {
        for layer in layers {
            self.hooks(vec![(Duration::from_millis(100), Hook { layer: (*layer).into(), level: level.into(), ..self.own_hook() })], true).await;
        }
    }

    pub(super) async fn decided(&self) {
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        self.sync().await;
    }

    pub(super) async fn edit_of(&self, what: &str) {
        self.edit(match what {
            "имя" => self.rename(),
            "interface" => self.new_mtu(),
            "peer" => peer_edit(&self.t(), |p| p.endpoint = "192.0.2.9:51820".into()),
            _ => record::TunnelEdit { wan: Some(WanRef::Iface("ISP2".into())), ..record::TunnelEdit::default() },
        })
        .await;
    }

    /// Правка ушла роутеру; kernel меняет `interface` и `peer` только перезапуском, а выключенному привязку — стартом.
    pub(super) fn assert_sent(&self, what: &str) {
        let sent = format!("{:?}", self.posts());
        let want = match (what, self.be) {
            ("имя", _) => "renamed",
            ("interface", Be::N) => "1380",
            ("peer", Be::N) => "192.0.2.9",
            ("wan", Be::N) => "ISP2",
            _ => return,
        };
        assert!(sent.contains(want), "{:?} {what}: {sent}", self.be);
    }
}

// Мутации: правку не откладывать; отложенную не разбирать; хук `link` разбирать как обычно (повтор по нему применил бы
// правку и поднял) → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r074_edit_does_not_cancel_web_off() {
    for be in [Be::K, Be::N] {
        for what in EDITS {
            let x = up(be).await;
            x.isp2(true);
            x.level(&["conf"], "disabled").await;
            x.edit_of(what).await;
            // Ждёт правка, а не туннель: он уже выключен.
            assert_eq!((x.sent(), x.observed().await), ((0, 0), State::Stopped), "{be:?} {what}");
            x.level(&["link"], "disabled").await;
            x.decided().await;
            assert!(!x.t().enabled(), "{be:?} {what}");
            x.assert_sent(what);
            x.after_window().await;
            assert!(!x.t().enabled() && x.ups().is_empty(), "{be:?} {what}: {:?}", x.posts());
            assert_eq!((x.reason(), x.observed().await), (None, State::Stopped), "{be:?} {what}");
            assert_eq!(logged("I ", NOT_US_DOWN).len(), 1, "{be:?} {what}");
        }
    }
}

// Отскок (B20): роутер сам поднял интерфейс обратно — это не выключение, и правка применяется сразу, не дожидаясь
// срока пробы. Мутация: отложенное разбирать только после пробы → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r074_bounce_applies_edit() {
    for be in [Be::K, Be::N] {
        for what in EDITS {
            let x = up(be).await;
            x.isp2(true);
            x.level(&["conf", "link"], "disabled").await;
            x.edit_of(what).await;
            x.level(&["conf"], "running").await;
            x.assert_sent(what);
            let restart = be == Be::K && matches!(what, "interface" | "peer");
            assert_eq!(x.ups(), if restart { vec![false, true] } else { vec![] }, "{be:?} {what}");
            assert!(!x.t().restart_pending(), "{be:?} {what}");
            x.after_window().await;
            assert!(x.t().enabled() && logged("I ", NOT_US_DOWN).is_empty(), "{be:?} {what}");
        }
    }
}

// Не выключение: связь пропала (слой `link`) или пришло эхо нашего же `down` посреди перезапуска — правка не ждёт.
// Мутации: ждать по любому хуку; ждать и до подтверждения нашей команды → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r074_lost_link_and_own_down_hold_nothing() {
    for be in [Be::K, Be::N] {
        let x = up(be).await;
        x.level(&["link"], "pending").await;
        x.edit_of("имя").await;
        x.assert_sent("имя");
        assert!(x.t().enabled(), "{be:?}");
    }
    let x = up(Be::K).await;
    x.edit_of("interface").await;
    assert_eq!(x.ups(), [false, true]);
    x.level(&["conf"], "disabled").await;
    x.edit_of("имя").await;
    x.assert_sent("имя");
    x.level(&["conf"], "running").await;
    x.after_window().await;
    assert!(x.t().enabled() && logged("I ", NOT_US_DOWN).is_empty());
}

// «Включить» в том же окне сильнее: намерение новее. Правка разобрана вместе с ним. Мутация:
// откладывать и `Enable`, не сверяя ревизию, → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r074_enable_in_panel_wins() {
    for be in [Be::K, Be::N] {
        let x = up(be).await;
        x.level(&["conf"], "disabled").await;
        x.edit_of("interface").await;
        x.intent(true).await;
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!(x.ups().last(), Some(&true), "{be:?}: {:?}", x.posts());
        assert!(format!("{:?}", x.posts()).contains("1380"), "{be:?}: {:?}", x.posts());
        x.level(&["conf"], "running").await;
        x.after_window().await;
        assert!(x.t().enabled() && !x.t().restart_pending() && x.reason().is_none(), "{be:?}");
    }
}

// Причина пути у работавшего и подъём WAN в окне: повтор — тоже не повод включить. Мутация: откладывать одну правку →
// красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r074_retry_does_not_cancel_web_off() {
    let mut x = fx(Be::K, "running", Some("amneziawg"), |c| c.wan = WanRef::Iface("PPPoE0".into())).await;
    x.adopted().await;
    x.after_window().await;
    x.ev(Event::Wan(WanChange::Down("PPPoE0".into())));
    x.sync().await;
    assert_eq!(x.reason(), Some(Reason::WanDown));
    x.level(&["conf"], "disabled").await;
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.decided().await;
    assert!(!x.t().enabled() && x.posts().is_empty(), "{:?}", x.posts());
}

// Хук выключения ещё в пути, а список его уже показывает: правка одного имени не поднимает и тогда. Мутация: повод
// старта — любая правка → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r074_rename_before_hook_raises_nothing() {
    for be in [Be::K, Be::N] {
        let x = up(be).await;
        x.conf("disabled");
        x.w.ndms.ifaces().mark_dirty();
        x.edit_of("имя").await;
        x.assert_sent("имя");
        assert!(x.ups().is_empty(), "{be:?}: {:?}", x.posts());
        x.level(&["conf", "link"], "disabled").await;
        x.decided().await;
        assert!(!x.t().enabled() && x.ups().is_empty(), "{be:?}: {:?}", x.posts());
    }
}

// Правка ждёт DNS, туннель работает на прежнем сервере; его выключили, а DNS ожил в окне. `World` — повод повторить
// правку, а с ней и поднять. Мутация: `World` не пропускать → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r074_world_does_not_cancel_web_off() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    let dns = x.swap_dns();
    x.adopted().await;
    x.edit(peer_edit(&x.t(), |p| p.endpoint = format!("{HOST}:51820"))).await;
    assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
    x.after_window().await;
    x.level(&["conf"], "disabled").await;
    dns.set(Ok("192.0.2.9"));
    x.ev(Event::World);
    x.decided().await;
    assert!(!x.t().enabled() && x.ups().is_empty(), "{:?}", x.posts());
}

// «Включить» в окне сорвалось на DNS, и сервер тут же поправили: решать больше нечего, правка не ждёт. Мутация:
// `falling` без сверки ревизии намерения → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r074_edit_after_refused_enable_is_applied_at_once() {
    let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
    x.dns(&[]);
    x.adopted().await;
    x.level(&["conf"], "disabled").await;
    x.intent(true).await;
    x.ev(Event::Enable);
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Dns(_))) && x.ups().is_empty(), "{:?}", x.reason());
    x.edit_of("peer").await;
    assert_eq!((x.ups(), x.reason()), (vec![true], None), "{:?}", x.posts());
}
