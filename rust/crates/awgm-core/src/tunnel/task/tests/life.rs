//! Жизнь задачи: конец, удаление, метка владения, частичный старт.

use super::*;

// --- Жизнь задачи ---

#[tokio::test]
async fn tunnels_task_ends_when_record_gone() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.go();
    x.owned(record::remove).await;
    x.ev(Event::Enable);
    until(|| x.closed()).await;
    assert_eq!(x.sent(), (0, 0));
}

#[tokio::test]
async fn tunnels_delete_replies_and_ends() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.go();
    let (tx, rx) = oneshot::channel();
    x.ev(Event::Delete(tx));
    assert_eq!(rx.await.unwrap(), Ok(()));
    until(|| x.closed()).await;
    assert!(x.posts().iter().any(|p| p == &json!({"interface": {"Wireguard2": {"no": true}}})), "{:?}", x.posts());
    // Кончившейся задаче событие не доходит — и `tunnel.changed` о «начале работы» нет.
    // Мутация: уведомление до проверки итога отправки → красный.
    x.changes();
    assert!(!x.h.as_ref().unwrap().send(Event::World));
    assert_eq!(x.changes(), 0);
    assert!(!x.mem().busy);
}

// Ревью I1 (B14): предпроверки задачи — по карте, хуки и `World` в списки не
// превращаются. Мутация: `confirm_all` вместо `snapshot` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b14_prechecks_read_map_not_list() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        x.dns(&[]);
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Dns(_))));
        let gets = x.f.gets("/rci/show/interface");
        for (n, (_, h)) in be.burst(12..=18, 111..=113).into_iter().enumerate() {
            x.ev(Event::Hook(h));
            x.ev(Event::World);
            if n % 2 == 0 {
                x.sync().await;
            }
        }
        x.sync().await;
        assert!(x.dns_calls() > 3, "{be:?}: повторов не было");
        assert_eq!(x.f.gets("/rci/show/interface"), gets, "{be:?}");
    }
}

// Хук создания/сноса чужого интерфейса метит карту грязной: предпроверки всех задач
// делят один список. Мутация: `confirm_all` → по списку на задачу, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b14_dirty_map_one_shared_list() {
    let mut x = fx(Be::N, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
    x.dns(&[]);
    let other: TunnelId = PARENT.parse().unwrap();
    let o = other.clone();
    x.owned(move |d, _| {
        let mut c = sample("other");
        c.backend = Backend::NativeWg;
        c.peer.endpoint = format!("{HOST}:51820");
        record::create(d, o.clone(), c, None, 1)?;
        record::set_enabled(d, &o, true)
    })
    .await;
    x.go();
    let (tx, _rx) = mpsc::unbounded_channel();
    let second = spawn(other, x.w.clone(), x.wan.clone(), tx);
    let sync2 = || async {
        let (t, r) = oneshot::channel();
        assert!(second.send(Event::Probe(t)));
        r.await.unwrap();
    };
    x.ev(Event::Enable);
    assert!(second.send(Event::Enable));
    x.sync().await;
    sync2().await;
    assert!(matches!(second.mem.borrow().reason, Some(Reason::Dns(_))));
    for kind in [HookKind::IfCreated, HookKind::IfDestroyed] {
        let gets = x.f.gets("/rci/show/interface");
        let calls = x.dns_calls();
        let h = Hook { kind, id: "Other9".into(), system_name: "eth9".into(), layer: String::new(), level: String::new(), address: String::new() };
        x.w.ndms.ifaces().apply(h);
        for _ in 0..3 {
            x.ev(Event::World);
            assert!(second.send(Event::World));
            x.sync().await;
            sync2().await;
        }
        assert_eq!(x.dns_calls(), calls + 6, "{kind:?}: повторы шли");
        assert!(x.f.gets("/rci/show/interface") <= gets + 1, "{kind:?}");
    }
}

// Решение ревью: `link` сменился до уборки — `forget_link` не трогает ничего.
// Мутация: без сверки `link` с id снесённой → красный.
#[tokio::test]
async fn tunnels_b21_forget_checks_link_still_destroyed_id() {
    for be in [Be::K, Be::N] {
        let x = fx(be, "running", Some("amneziawg"), |_| {}).await;
        leftovers(&x).await;
        let r = match be {
            Be::K => kernel::forget_link(&x.w, &x.id, "OpkgTun9").await,
            Be::N => native::forget_link(&x.w, &x.id, "Wireguard9").await,
        };
        assert_eq!((r.result, r.sent), (Ok(()), Sent::default()), "{be:?}");
        let t = x.t();
        assert!(t.link().is_some() && t.endpoint_route().is_some() && !t.dns_set().is_empty(), "{be:?}");
        assert_eq!(x.sent(), (0, 0));
    }
}

fn own_route() -> EndpointRoute {
    EndpointRoute { ip: "192.0.2.1".parse().unwrap(), dev: "ppp0".into(), wan: Some("PPPoE0".into()), guard: false }
}

async fn leftovers(x: &Fx) {
    x.owned(|d, id| {
        record::set_endpoint_route(d, id, Some(own_route()))?;
        record::set_dns(d, id, vec!["1.1.1.1".parse().unwrap()])
    })
    .await;
}

// Ревью I2: `link` нет (потерян), а маршрут и серверы имён в `owned` — `Disable` и
// `Delete` их снимают; тот же IP другим туннелем в другое устройство потом ставится.
// Мутация: `stop`/`remove` при `link == None` без `release` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i2_link_none_stop_and_delete_release_own() {
    let del = format!("{IP} route del 192.0.2.1/32 dev ppp0 proto boot");
    for disable in [true, false] {
        let mut x = fx(Be::K, "disabled", None, |_| {}).await;
        x.owned(|d, id| record::set_link(d, id, None)).await;
        leftovers(&x).await;
        x.go();
        if disable {
            x.intent(false).await;
            x.ev(Event::Disable);
            x.sync().await;
        } else {
            let (tx, rx) = oneshot::channel();
            x.ev(Event::Delete(tx));
            assert_eq!(rx.await.unwrap(), Ok(()));
        }
        assert_eq!(x.lines(), [del.as_str()], "disable={disable}");
        assert_eq!(x.posts(), Vec::<Value>::new());
        assert!(x.t().endpoint_route().is_none() && x.t().dns_set().is_empty());
        // Другой туннель к тому же IP через другое устройство — без `Conflict`.
        let snap = x.w.store.get();
        let held: Vec<&EndpointRoute> = snap.tunnels.iter().filter_map(|(_, t)| t.endpoint_route()).collect();
        let r = route::set(&*x.w.run, "192.0.2.1".parse().unwrap(), "ISP2", "eth9", None, "opkgtun4", &held).await;
        assert!(r.is_ok(), "{r:?}");
    }
    // nativewg без `link`: набор серверов имён забывается, команд нет.
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.owned(|d, id| {
        record::set_link(d, id, None)?;
        record::set_dns(d, id, vec!["1.1.1.1".parse().unwrap()])
    })
    .await;
    x.go();
    x.intent(false).await;
    x.ev(Event::Disable);
    x.sync().await;
    assert_eq!(x.sent(), (0, 0));
    assert!(x.t().dns_set().is_empty());
}

// B21 (решение ревью): своё убирается до снятия `link`, в NDMS — ни одной команды,
// намерение прежнее. Мутация: только `set_link(None)` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b21_destroy_releases_own_before_link() {
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    leftovers(&x).await;
    x.go();
    x.f.drop_iface(Be::K.ndms());
    x.ev(Event::Hook(Hook {
        kind: HookKind::IfDestroyed,
        id: Be::K.ndms().into(),
        system_name: Be::K.kernel().into(),
        layer: String::new(),
        level: String::new(),
        address: String::new(),
    }));
    x.sync().await;
    let lines = x.lines();
    assert!(has(&lines, "route del 192.0.2.1/32 dev ppp0") && has(&lines, "link del dev opkgtun3"), "{lines:?}");
    assert!(!has(&lines, "tuntap"), "{lines:?}");
    assert_eq!(x.posts(), Vec::<Value>::new());
    let t = x.t();
    assert!(t.link().is_none() && t.endpoint_route().is_none() && t.dns_set().is_empty());
    assert!(t.enabled());
    assert_eq!(x.reason(), Some(Reason::RemovedExternally));
}

// Решение ревью: `Disable` по чужой записи — без команд, `Stopped`, одна W. Мутация:
// `Foreign` как обычный отказ → `Error`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_disable_foreign_record_is_stopped_with_w() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.iface(Be::N.ndms(), "Home VPN", "disabled");
    x.go();
    x.intent(false).await;
    crate::log::take_lines();
    x.ev(Event::Disable);
    x.sync().await;
    assert_eq!(x.sent(), (0, 0));
    assert_eq!(x.reason(), None);
    assert_eq!(x.observed().await, State::Stopped);
    let w: Vec<String> = crate::log::take_lines().into_iter().filter(|l| l.starts_with("W ") && l.contains("не наша")).collect();
    assert_eq!(w.len(), 1, "{w:?}");
}

// Решение ревью: батч старта без ответа (`up` мог примениться) — тоже гасится.
// Мутация: только `Rejected` → серверы имён остаются, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_partial_start_batch_no_reply_is_stopped() {
    let mut x = fx(Be::N, "disabled", None, |c| c.interface.dns = vec!["1.1.1.1".parse().unwrap()]).await;
    x.f.rule("\"up\":true", Reply::Transport);
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    let ns_no = json!({"ip": {"name-server": {"address": "1.1.1.1", "interface": "Wireguard2", "no": true}}});
    assert!(x.posts().contains(&ns_no), "{:?}", x.posts());
    assert!(x.t().dns_set().is_empty());
}

// CARRY задачи 11: батч старта отвергнут до `up`, а `up` принят — запись гасится,
// причина — отказ. Мутация: без остановки → `up:false` нет, красный.
#[tokio::test]
async fn tunnels_partial_start_batch_is_stopped() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.f.rule("\"mask\"", Reply::Status("bad address"));
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    assert_eq!(x.ups(), [true, false]);
    assert!(matches!(x.reason(), Some(Reason::Rejected(ref m)) if m.contains("bad address")), "{:?}", x.reason());
    assert!(!x.notice_up());
}
