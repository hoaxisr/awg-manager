//! Переключатель не от нас: включение и выключение из веб-интерфейса роутера.

use super::*;
use super::window::NOT_US_DOWN;
use super::window::NOT_US_UP;
use super::window::NOT_US_ENABLE;
use super::window::logged;
use super::window::cap;

/// F1023: после нашей остановки — подъём не нами из записи стенда (`lines` записи
/// `Wireguard1`), фейк показывает `running` с хука `conf running`.
async fn f1023(be: Be, lines: std::ops::RangeInclusive<usize>) {
    let mut x = fx(be, "disabled", None, |_| {}).await;
    x.settled().await;
    x.intent(false).await;
    x.ev(Event::Disable);
    x.sync().await;
    assert_eq!(x.ups(), [true, false], "{be:?}");
    let (posts, cmds) = x.sent();
    crate::log::take_lines();
    let t0 = Instant::now();
    for (at, h) in cap(lines, "Wireguard1", be) {
        tokio::time::sleep_until(t0 + at).await;
        if h.layer == "conf" && h.level == "running" {
            x.conf("running");
        }
        x.w.ndms.ifaces().apply(h.clone());
        x.ev(Event::Hook(h));
        x.sync().await;
    }
    x.after_window().await;
    x.ev(Event::World);
    x.sync().await;
    // Решение владельца 21.12 (б): хук `conf running` после подтверждённого `down` —
    // доказательство включения не нами. nativewg — без второго `up`; kernel над `tun` —
    // холодный старт (B9: `down`+`up`), принято владельцем.
    assert!(x.t().enabled(), "{be:?}");
    assert_eq!(x.reason(), None, "{be:?}");
    assert_eq!(logged("I ", NOT_US_ENABLE).len(), 1, "{be:?}");
    assert!(logged("W ", NOT_US_UP).is_empty(), "{be:?}");
    if be == Be::N {
        assert_eq!(x.ups(), [true, false], "{be:?}: {:?}", x.posts());
        let _ = (posts, cmds);
    }
    assert_ne!(x.observed().await, State::External, "{be:?}");
}

// Мутации: шаг `stop` на `pending`-хук; подъём в своём окне гасится → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_f1023_capture_external_up_after_our_stop() {
    for be in [Be::K, Be::N] {
        f1023(be, 64..=73).await;
    }
}

#[tokio::test(start_paused = true)]
async fn tunnels_f1023_second_capture_same_result() {
    for be in [Be::K, Be::N] {
        f1023(be, 76..=90).await;
    }
}

// Решение владельца 21.12 (пересмотр Р5, Go #183): включён не нами вне своего окна и
// через `CONF_SETTLE` всё ещё `running` — намерение «включён» и приём своего без
// второго `up`. kernel над `tun` (после нашего «Стоп») — холодный старт: подмена
// устройства по B9 гасит и поднимает запись. Мутации: `ExternalEnable` без действия /
// без записи намерения / старт холодным у amneziawg → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r5_external_enable_outside_window_adopts() {
    for (be, dev) in [(Be::N, None), (Be::K, Some("amneziawg")), (Be::K, Some("tun"))] {
        let mut x = fx(be, "disabled", dev, |_| {}).await;
        x.intent(false).await;
        x.go();
        crate::log::take_lines();
        x.hooks(be.burst(11..=18, 110..=113), true).await;
        assert!(!x.t().enabled(), "{be:?}");
        assert_eq!(x.sent(), (0, 0), "{be:?}");
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(x.t().enabled(), "{be:?} {dev:?}");
        assert_eq!(logged("I ", NOT_US_ENABLE).len(), 1, "{be:?}");
        assert!(logged("W ", NOT_US_UP).is_empty(), "{be:?}");
        assert_eq!(x.reason(), None, "{be:?} {dev:?}");
        match dev {
            Some("tun") => assert_eq!(x.ups(), [false, true], "{:?}", x.posts()),
            _ => assert!(x.ups().is_empty(), "{be:?}: {:?}", x.posts()),
        }
        if dev == Some("amneziawg") {
            assert!(has(&x.lines(), "syncconf"), "{:?}", x.lines());
        }
        assert_ne!(x.observed().await, State::External, "{be:?}");
    }
}

// Своё окно гасит только эхо направления нашей последней `up`/`down` (решение 21.12
// (б)): правка остановленной nativewg открывает окно, но включение из веб-морды в нём —
// включение не нами. Мутация: подъём в своём окне → W без правки намерения, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r5_edit_window_does_not_suppress_external_enable() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.intent(false).await;
    x.go();
    let before = x.posts().len();
    x.edit(x.new_mtu()).await;
    assert!(x.posts().len() > before, "правка без команд — окна нет: {:?}", x.posts());
    crate::log::take_lines();
    tokio::time::sleep(Duration::from_secs(10)).await;
    x.conf("running");
    x.raised_outside().await;
    assert!(x.t().enabled());
    assert_eq!(logged("I ", NOT_US_ENABLE).len(), 1);
    assert!(logged("W ", NOT_US_UP).is_empty());
    assert!(x.ups().is_empty(), "{:?}", x.posts());
}

// Эхо до подтверждения нашего `down` — наше (решение 21.12 (б)): хук `conf running`
// запоздал, NDMS применил `down` позже, его хук потерян — решает проба конца окна.
// Мутация: без строки 4 `conf_hook` → эхо = встречный подъём, намерение «включён», красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r5_echo_before_down_confirmed_is_ours() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.settled().await;
    x.intent(false).await;
    x.ev(Event::Disable);
    x.sync().await;
    assert_eq!(x.ups(), [true, false]);
    crate::log::take_lines();
    x.hooks(cap(11..=11, "Wireguard2", Be::N), true).await;
    tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
    x.conf("disabled");
    x.after_window().await;
    assert!(!x.t().enabled());
    assert!(logged("I ", NOT_US_ENABLE).is_empty());
    assert_eq!(x.ups(), [true, false], "{:?}", x.posts());
}

// Стенд 21.12 08:41: «Стоп» подтверждён → `up` из ndmc принят (включение не нами) →
// через 10 с `down` из ndmc — намерение «выключен» (Р25), хотя окно приёма ещё идёт.
// Мутация: поглощение `disabled` в окне без неподтверждённой команды → `enabled`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_stand_external_up_then_down_after_our_stop() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.settled().await;
    x.intent(false).await;
    x.ev(Event::Disable);
    x.sync().await;
    x.disabled_burst().await;
    tokio::time::sleep(Duration::from_secs(10)).await;
    x.raised_outside().await;
    assert!(x.t().enabled());
    assert!(!x.posts().is_empty());
    crate::log::take_lines();
    tokio::time::sleep(Duration::from_secs(4)).await;
    x.disabled_burst().await;
    tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
    x.sync().await;
    assert!(!x.t().enabled());
    assert_eq!(logged("I ", NOT_US_DOWN).len(), 1);
    assert_eq!(x.observed().await, State::Stopped);
}

// Стенд 21.12 08:41: серия `up`/`down` из ndmc в 45 с после нашего «Стоп» — итог по
// последнему хуку после пробы. Мутация: как выше → итог `enabled`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_stand_toggle_burst_follows_last_hook() {
    for last_up in [false, true] {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.settled().await;
        x.intent(false).await;
        x.ev(Event::Disable);
        x.sync().await;
        x.disabled_burst().await;
        let n = if last_up { 3 } else { 4 };
        for i in 0..n {
            tokio::time::sleep(Duration::from_secs(7)).await;
            if i % 2 == 0 {
                x.hooks(cap(11..=18, "Wireguard2", Be::N), true).await;
            } else {
                x.disabled_burst().await;
            }
        }
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert_eq!(x.t().enabled(), last_up, "last_up={last_up}");
        let want = if last_up { [State::Starting, State::Running] } else { [State::Stopped, State::Stopped] };
        assert!(want.contains(&x.observed().await), "last_up={last_up}");
    }
}

// Ре-ревью: наш `up` подтверждён, затем отскок NDMS `disabled`→`running` дольше
// `CONF_SETTLE` — самоизлечение двумя I-строками: «выключен не нами», затем «включён не
// нами»; от нас только первый `up`. Мутация: без приёма включения → `enabled == false`.
#[tokio::test(start_paused = true)]
async fn tunnels_bounce_longer_than_settle_self_heals() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.settled().await;
    assert_eq!(x.ups(), [true]);
    crate::log::take_lines();
    x.disabled_burst().await;
    tokio::time::sleep(CONF_SETTLE + Duration::from_secs(2)).await;
    x.sync().await;
    assert!(!x.t().enabled());
    assert_eq!(logged("I ", NOT_US_DOWN).len(), 1);
    x.raised_outside().await;
    assert!(x.t().enabled());
    assert_eq!(logged("I ", NOT_US_ENABLE).len(), 1);
    assert_eq!(x.ups(), [true], "{:?}", x.posts());
}

// Ре-ревью: выключили между пробой включения и приёмом (хук уже в карте) — приём не
// шлёт ничего, решает более новый хук: намерение «выключен». Мутация: приём по карте
// `disabled` → `up:true`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_external_enable_aborts_when_map_disabled() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.intent(false).await;
    x.go();
    crate::log::take_lines();
    let t0 = Instant::now();
    x.hooks(cap(11..=18, "Wireguard2", Be::N), true).await;
    // Проба в полёте 2 с, её ответ уже снят (`running`); во время полёта интерфейс
    // выключили, а хук существования пометил карту грязной — приём видит свежий список.
    x.f.list_delay(Duration::from_secs(2));
    tokio::time::sleep_until(t0 + CONF_SETTLE + Duration::from_millis(500)).await;
    let down = cap(20..=23, "Wireguard2", Be::N);
    x.conf("disabled");
    x.w.ndms.ifaces().apply(Hook { kind: HookKind::IfCreated, id: "Other0".into(), system_name: "other0".into(), layer: String::new(), level: String::new(), address: String::new() });
    tokio::time::sleep(Duration::from_secs(6)).await;
    x.sync().await;
    assert_eq!(logged("I ", NOT_US_ENABLE).len(), 1, "проба не включила");
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    x.f.list_delay(Duration::ZERO);
    for (_, h) in down {
        x.ev(Event::Hook(h));
    }
    tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
    x.sync().await;
    assert!(!x.t().enabled());
    assert!(x.posts().is_empty(), "{:?}", x.posts());
}

// Встречный подъём, а через секунды снова `disabled` (отскок) — проба видит `disabled`,
// намерение прежнее, W нет. Мутация: `ExternalEnable` до пробы вместе с подъёмом, не
// снятым отскоком → красный (каждая по отдельности — `tunnels_window_truth_table`).
#[tokio::test(start_paused = true)]
async fn tunnels_r5_external_raise_bounce_keeps_intent_off() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.intent(false).await;
    x.go();
    crate::log::take_lines();
    x.hooks(cap(11..=11, "Wireguard2", Be::N), true).await;
    x.hooks(cap(20..=23, "Wireguard2", Be::N), true).await;
    tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
    x.sync().await;
    assert!(!x.t().enabled());
    assert_eq!(x.sent(), (0, 0));
    assert!(logged("I ", NOT_US_ENABLE).is_empty());
    assert!(logged("W ", NOT_US_UP).is_empty());
}

// Подъём без хука (хук потерян) — не доказательство включения не нами (решение 21.12
// (б), п. 3): намерение прежнее, команд нет. Пробы конца окна у подтверждённой
// остановки нет (П2), списка — тоже. Мутация: проба в конце окна при подтверждённой
// команде → GET, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r5_raise_without_hook_no_probe_intent_kept() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.go();
    x.intent(false).await;
    x.ev(Event::Disable);
    x.sync().await;
    x.disabled_burst().await;
    crate::log::take_lines();
    x.conf("running");
    let gets = x.gets();
    x.after_window().await;
    x.ev(Event::World);
    x.sync().await;
    assert_eq!(x.gets(), gets);
    assert!(logged("I ", NOT_US_ENABLE).is_empty());
    assert_eq!(x.ups(), [false]);
    assert!(!x.t().enabled());
}

// Мутация: проба сразу (без `CONF_SETTLE`) / без пробы / проба свежим списком → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_c1_external_disable_settles_to_intent_off() {
    for be in [Be::K, Be::N] {
        for dirty in [false, true] {
            let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
            x.go();
            // Карта снята, как после старта ядра.
            x.w.ndms.ifaces().snapshot(Duration::MAX).await.unwrap();
            if dirty {
                x.w.ndms.ifaces().mark_dirty();
            }
            crate::log::take_lines();
            // Последний хук пачки — `conf disabled`.
            x.disabled_burst().await;
            let at = Instant::now();
            let reqs = x.f.requests().len();
            tokio::time::sleep_until(at + CONF_SETTLE - Duration::from_millis(100)).await;
            x.sync().await;
            assert_eq!(x.f.requests().len(), reqs, "{be:?} dirty={dirty}");
            assert!(x.t().enabled());
            tokio::time::sleep_until(at + CONF_SETTLE + Duration::from_millis(100)).await;
            x.sync().await;
            // Решают хуки (решение владельца 21.12): список — только у грязной карты.
            let new: Vec<Req> = x.f.requests()[reqs..].to_vec();
            // nativewg: грязную карту снимает ещё страж endpoint на хуках пачки.
            assert!(new.len() <= usize::from(dirty), "{be:?} dirty={dirty}: {new:?}");
            assert!(new.iter().all(|r| r.method == "GET"));
            assert!(!x.t().enabled(), "{be:?} dirty={dirty}");
            assert_eq!(logged("I ", NOT_US_DOWN).len(), 1);
            assert_eq!(x.sent(), (0, 0));
        }
    }
}
