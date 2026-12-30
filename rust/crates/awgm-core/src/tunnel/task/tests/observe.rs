//! Наблюдение состояния туннеля.

use super::*;
use super::window::cap;

// --- Наблюдение ---

pub(super) fn now_unix() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

pub(super) fn peer(hs: Option<u64>, rx: u64, tx: u64) -> PeerStat {
    PeerStat { public_key: [1; 32], endpoint: None, last_handshake: hs, rx, tx, allowed_ips: vec![] }
}

/// Наблюдение без задачи: память пуста.
async fn obs(x: &Fx) -> State {
    observe(&x.w, &x.t(), &Mem::default()).await.state
}

// Мутация: `External` только при устройстве amneziawg → красный (kernel с `tun`).
#[tokio::test]
async fn tunnels_state_is_observation() {
    let x = fx(Be::N, "disabled", None, |_| {}).await;
    let refresh = |conf: &str| {
        x.conf(conf);
        x.w.ndms.ifaces().mark_dirty();
    };
    assert_eq!(obs(&x).await, State::Stopped);
    refresh("running");
    assert_eq!(obs(&x).await, State::Starting);
    // В12: nativewg — по слою `link`, рукопожатие состояние не решает.
    x.wg.set(Be::N.kernel(), vec![peer(Some(now_unix() - 10), 1, 2)]);
    assert_eq!(obs(&x).await, State::Starting);
    let link = |l: &str| {
        x.f.set_iface(Be::N.ndms(), json!({"link": l}));
        x.w.ndms.ifaces().mark_dirty();
    };
    link("up");
    assert_eq!(obs(&x).await, State::Running);
    x.wg.set(Be::N.kernel(), vec![peer(Some(now_unix() - 200), 1, 2)]);
    assert_eq!(obs(&x).await, State::Running);
    link("down");
    assert_eq!(obs(&x).await, State::Starting);
    refresh("disabled");
    assert_eq!(obs(&x).await, State::Stopped);
    refresh("running");
    x.intent(false).await;
    assert_eq!(obs(&x).await, State::External);

    // kernel: `conf running` над `tun` — не поднят; при `!enabled` — `External` (N6).
    let x = fx(Be::K, "running", Some("tun"), |_| {}).await;
    assert_eq!(obs(&x).await, State::Stopped);
    x.intent(false).await;
    assert_eq!(obs(&x).await, State::External);
    let x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    assert_eq!(obs(&x).await, State::Starting);
}

// Мутация: отказ списка даёт прежнее состояние, а не `Error(Ndms)` → красный.
#[tokio::test]
async fn tunnels_r19_ndms_silent_error_is_computed_not_stored() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.go();
    assert_eq!(x.observed().await, State::Starting);
    x.f.rule("", Reply::FailList);
    x.w.ndms.ifaces().mark_dirty();
    assert!(matches!(x.observed().await, State::Error(Reason::NdmsSilent)), "{:?}", x.observed().await);
    assert_eq!(x.reason(), None);
    x.f.clear_rules();
    assert_eq!(x.observed().await, State::Starting);
    assert_eq!(x.reason(), None);
}

#[tokio::test]
async fn tunnels_observe_wg_error_is_not_state_error() {
    // У фейка нет устройства — `WgError::NoDevice`.
    let x = fx(Be::N, "running", None, |_| {}).await;
    let o = observe(&x.w, &x.t(), &Mem::default()).await;
    assert_eq!((o.state, o.handshake, o.rx, o.tx), (State::Starting, None, 0, 0));
    // nativewg — сумма по пирам, рукопожатие — последнее.
    x.wg.set(Be::N.kernel(), vec![peer(Some(5), 10, 20), peer(Some(7), 1, 2)]);
    let o = observe(&x.w, &x.t(), &Mem::default()).await;
    assert_eq!((o.handshake, o.rx, o.tx), (Some(7), 11, 22));
    // kernel — счётчики устройства.
    let x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    let st = x.w.sysfs.join("opkgtun3").join("statistics");
    std::fs::create_dir_all(&st).unwrap();
    std::fs::write(st.join("rx_bytes"), "100\n").unwrap();
    std::fs::write(st.join("tx_bytes"), "200\n").unwrap();
    let o = observe(&x.w, &x.t(), &Mem::default()).await;
    assert_eq!((o.state, o.handshake, o.rx, o.tx), (State::Starting, None, 100, 200));
}

// Мутации: брать у выключенного (`External`); отдать возраст вместо времени → красный.
#[tokio::test]
async fn tunnels_observe_up_since_only_while_ours_is_up() {
    let since = async |x: &Fx| observe(&x.w, &x.t(), &Mem::default()).await.up_since;
    for (be, dev) in [(Be::N, None), (Be::K, Some("amneziawg"))] {
        let x = fx(be, "running", dev, |_| {}).await;
        assert_eq!(since(&x).await, None, "{be:?}: связи нет");
        x.f.set_iface(be.ndms(), json!({"link": "up", "uptime": 500}));
        x.w.ndms.ifaces().mark_dirty();
        let at = since(&x).await.unwrap();
        assert!((now_unix() - 500).abs_diff(at) <= 2, "{be:?}: {at}");
        x.intent(false).await;
        assert_eq!(since(&x).await, None, "{be:?}: выключен");
    }
}

#[tokio::test]
async fn tunnels_observe_active_wan_from_route_after_restart() {
    let x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    x.owned(|d, id| {
        let r = EndpointRoute { ip: "192.0.2.1".parse().unwrap(), dev: "ppp0".into(), wan: Some("PPPoE0".into()), guard: false, parent: None };
        record::set_endpoint_route(d, id, Some(r))
    })
    .await;
    let o = observe(&x.w, &x.t(), &Mem::default()).await;
    assert_eq!(o.active_wan.as_deref(), Some("PPPoE0"));
    let mem = Mem { active_wan: Some("ISP2".into()), ..Mem::default() };
    assert_eq!(observe(&x.w, &x.t(), &mem).await.active_wan.as_deref(), Some("ISP2"));
    // nativewg: явная привязка — её id; `Auto` — неизвестен.
    let x = fx(Be::N, "running", None, |c| c.wan = WanRef::Iface("PPPoE0".into())).await;
    assert_eq!(observe(&x.w, &x.t(), &Mem::default()).await.active_wan.as_deref(), Some("PPPoE0"));
    let x = fx(Be::N, "running", None, |_| {}).await;
    assert_eq!(observe(&x.w, &x.t(), &Mem::default()).await.active_wan, None);
}

// Приёмка задачи 17: сразу после нашего «Стоп» карта ещё `running` (NDMS применяет
// `up:false` ~2 с) — это не подъём не нами. После подтверждения подъём не нами — снова
// `External`. Мутации: наблюдение без `unconfirmed` → красный; `unconfirmed` не снят
// подтверждением → красный; без счёта событий в очереди → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_observe_own_unconfirmed_stop_not_external() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "disabled", None, |_| {}).await;
        x.settled().await;
        x.intent(false).await;
        x.ev(Event::Disable);
        // Стенд: GET сразу после 204 `stop` — задача событие ещё не разобрала.
        assert_eq!(x.observed().await, State::Stopped, "{be:?}");
        x.sync().await;
        assert_eq!(x.ups(), [true, false], "{be:?}");
        // NDMS ещё не применил `up:false`: список показывает `running`.
        x.conf("running");
        x.w.ndms.ifaces().mark_dirty();
        assert_eq!(x.observed().await, State::Stopped, "{be:?}");
        x.disabled_burst().await;
        assert_eq!(x.observed().await, State::Stopped, "{be:?}");
        let up = match be {
            Be::N => cap(11..=11, "Wireguard2", Be::N),
            Be::K => cap(110..=110, "OpkgTun0", Be::K),
        };
        x.hooks(up, true).await;
        // Встречный подъём ждёт пробы — `starting` (решение 21.12 (б)), затем намерение
        // «включён». Мутация: без `raising` в наблюдении → `External`, красный.
        assert_eq!(x.observed().await, State::Starting, "{be:?}");
        tokio::time::sleep(CONF_SETTLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(x.t().enabled(), "{be:?}");
    }
}

// Финальное ревью (minor): «Старт» записан, шаг в полёте — `Starting`, не `Stopped`.
// Мутация: без ветки `enabled && busy` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_observe_start_in_flight_is_starting() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "disabled", None, |_| {}).await;
        x.f.rule("\"up\":true", Reply::Delay(Duration::from_secs(2), Box::new(Reply::Ok)));
        x.go();
        x.ev(Event::Enable);
        assert_eq!(x.observed().await, State::Starting, "{be:?}");
        until(|| x.ups() == [true]).await;
        assert_eq!(x.observed().await, State::Starting, "{be:?}");
        x.sync().await;
    }
}

// Стенд 22.12: задача уже простаивает, `up` ушёл, хука `conf running` ещё нет —
// `Starting`. Мутация: без `unconfirmed` в ветке `enabled` → `Stopped`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_observe_unconfirmed_start_is_starting() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "disabled", None, |_| {}).await;
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!(x.ups(), [true], "{be:?}");
        assert_eq!(x.observed().await, State::Starting, "{be:?}");
    }
}
