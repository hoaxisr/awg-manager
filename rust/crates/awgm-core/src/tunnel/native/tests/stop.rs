//! Остановка и удаление.

use super::*;

// Мутация: отказ `down` проглочен → `Ok`, красный.
#[tokio::test]
async fn tunnels_native_stop_failure_is_reported() {
    let x = linked(tun_with(|_| {}), LABEL, "running").await;
    x.f.rule(&s(up_b(false)), Reply::Status("refused"));
    assert!(matches!(stop(&x.w, &x.id).await.result, Err(Reason::Rejected(_))));
    let x = linked(tun_with(|_| {}), LABEL, "running").await;
    x.f.rule(&s(up_b(false)), Reply::Transport);
    assert!(matches!(stop(&x.w, &x.id).await.result, Err(Reason::Ndms(_))));
}

#[tokio::test]
async fn tunnels_i6_native_stop_of_stopped_sends_nothing() {
    let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
    let r = stop(&x.w, &x.id).await;
    assert_eq!(r.result, Ok(()));
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    assert_eq!(r.sent, Sent::default());
}

// Мутация: DNS снимается только после своего `down` → красный.
#[tokio::test]
async fn tunnels_n10_native_stop_after_external_down_removes_dns() {
    let x = linked(tun_with(|c| c.interface.dns = vec![ip("1.1.1.1")]), LABEL, "disabled").await;
    x.owned(|d, id| record::set_dns(d, id, vec![ip("1.1.1.1")])).await;
    assert_eq!(stop(&x.w, &x.id).await.result, Ok(()));
    assert_eq!(x.posts(), vec![ns_b("1.1.1.1", true)]);
    assert!(x.t().dns_set().is_empty());
}

// Мутация: `updown` и при отказе / без признака батча → красный.
#[tokio::test]
async fn tunnels_n2_native_report_updown() {
    let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
    assert_eq!(x.start(None).await.sent, Sent { any: true, updown: Some(true), lost: false });
    let x = linked(tun_with(|c| c.peer.endpoint = "vpn.example.com:51820".into()), LABEL, "disabled").await;
    assert_eq!(x.start(None).await.sent, Sent::default());
    // `up:true` отклонён в батче — прежнее значение.
    let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
    x.f.rule(&s(up_b(true)), Reply::Status("refused"));
    let r = x.start(None).await;
    assert!(matches!(r.result, Err(Reason::Rejected(_))), "{:?}", r.result);
    assert_eq!(r.sent.updown, None);
    let x = linked(tun_with(|_| {}), LABEL, "running").await;
    x.f.rule(&s(up_b(false)), Reply::Transport);
    let r = stop(&x.w, &x.id).await;
    assert!(matches!(r.result, Err(Reason::Ndms(_))), "{:?}", r.result);
    assert_eq!(r.sent.updown, Some(false));
    let x = linked(tun_with(|_| {}), LABEL, "running").await;
    x.f.rule(&s(up_b(false)), Reply::Status("refused"));
    let r = stop(&x.w, &x.id).await;
    assert!(matches!(r.result, Err(Reason::Rejected(_))), "{:?}", r.result);
    assert_eq!(r.sent.updown, None);
    let x = fresh(tun_with(|_| {})).await;
    assert_eq!(x.ensure().await.sent, Sent { any: true, updown: Some(false), lost: false });
    let x = linked(tun_with(|_| {}), LABEL, "running").await;
    x.f.rule(&s(remove_b()), Reply::Transport);
    let r = remove(&x.w, &x.id).await;
    assert!(matches!(r.result, Err(Reason::Ndms(_))), "{:?}", r.result);
    assert_eq!(r.sent, Sent { any: true, updown: Some(false), lost: false });
}

#[tokio::test]
async fn tunnels_i6_native_remove_stopped_no_name_server() {
    let x = linked(tun_with(|c| c.interface.dns = vec![ip("1.1.1.1")]), LABEL, "disabled").await;
    assert_eq!(remove(&x.w, &x.id).await.result, Ok(()));
    assert_eq!(x.posts(), vec![no_global_b(), remove_b()]);
    assert!(x.rec.lines().is_empty());
}

fn saves(x: &Fx) -> Vec<Instant> {
    x.f.requests().into_iter().filter(|r| r.body == json!({"system":{"configuration":{"save":{}}}})).map(|r| r.at).collect()
}

// Мутация: удержание после шагов `stop` / без удержания → сохранение во время сноса, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_native_remove_under_hold_and_clears_link() {
    let x = linked(tun_with(|c| c.interface.dns = vec![ip("1.1.1.1")]), LABEL, "running").await;
    x.owned(|d, id| record::set_dns(d, id, vec![ip("1.1.1.1")])).await;
    let delay = SAVE_MAX_WAIT + Duration::from_secs(5);
    x.f.rule(&s(remove_b()), Reply::Delay(delay, Box::new(Reply::Ok)));
    // Шаги `stop` длиннее окна сохранения: заказ от `up:false` созрел бы посреди них.
    let slow = SAVE_WINDOW + Duration::from_secs(1);
    x.f.rule(&s(ns_b("1.1.1.1", true)), Reply::Delay(slow, Box::new(Reply::Ok)));
    assert_eq!(remove(&x.w, &x.id).await.result, Ok(()));
    // Порядок B9 (стенд 21.12): `down` → `no ip global` → `no interface`. Мутация: без
    // `no ip global` / после `no interface` → красный.
    assert_eq!(x.posts(), vec![up_b(false), ns_b("1.1.1.1", true), no_global_b(), remove_b()]);
    assert!(x.t().link().is_none() && x.t().dns_set().is_empty());
    let sent = x.f.requests().into_iter().find(|r| r.body == remove_b()).unwrap().at;
    tokio::time::sleep(Duration::from_secs(60)).await;
    let s = saves(&x);
    assert!(!s.is_empty());
    assert!(s.iter().all(|at| *at >= sent + delay + SAVE_AFTER_REMOVAL), "{s:?} {sent:?}");
}

// Мутация: `no interface` по отсутствующей → E в журнале роутера, красный.
#[tokio::test]
async fn tunnels_native_remove_absent_record_only_clears_link() {
    let x = fx().await;
    x.seed(tun_with(|_| {}), true).await;
    x.owned(|d, id| record::set_dns(d, id, vec![ip("1.1.1.1")])).await;
    assert_eq!(remove(&x.w, &x.id).await.result, Ok(()));
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    assert!(x.t().link().is_none() && x.t().dns_set().is_empty());
}

// Мутация: без `prove` → команды в чужую запись, красный.
#[tokio::test]
async fn tunnels_b1_native_foreign_record_gets_no_command() {
    for desc in ["Home VPN", "tun [awgm:t-bbbbbb]"] {
        let x = linked(tun_with(|_| {}), desc, "running").await;
        let foreign = Err(Reason::Foreign(N.into()));
        assert_eq!(x.start(None).await.result.map(drop), foreign.clone());
        assert_eq!(stop(&x.w, &x.id).await.result, foreign);
        assert_eq!(remove(&x.w, &x.id).await.result, foreign);
        let old = x.edit(|p| p.public_key = NEW_KEY.into()).await;
        assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), foreign);
        let ep: SocketAddr = "192.0.2.9:51820".parse().unwrap();
        assert_eq!(retarget(&x.w, &x.id, ep, None).await.result, foreign);
        assert!(x.posts().is_empty() && x.rec.lines().is_empty(), "{:?} {:?}", x.posts(), x.rec.lines());
        assert!(x.t().link().is_some());
    }
}

// Падение между меткой и `link` (Р22). Мутации: без `remove_labelled` → запись осталась в NDMS; снимать
// любой меченый → снесён чужой туннель; только первый найденный → остался Wireguard5 — красный.
#[tokio::test]
async fn tunnels_r22_remove_without_link_finds_labelled() {
    for backend in [Backend::NativeWg, Backend::Kernel] {
        let x = fresh(tun_with(|c| c.backend = backend)).await;
        for (id, desc) in [(N, LABEL), ("Wireguard5", LABEL), ("OpkgTun4", LABEL), ("Wireguard6", "tun [awgm:t-bbbbbb]"), ("OpkgTun7", "tun")] {
            x.f.set_iface(id, iface_of(desc, "running"));
        }
        let r = match backend {
            Backend::Kernel => crate::tunnel::kernel::remove(&x.w, &x.id).await,
            Backend::NativeWg => remove(&x.w, &x.id).await,
        };
        assert_eq!((r.result, r.sent.any), (Ok(()), true));
        let gone: Vec<Value> = x.posts().into_iter().filter(|p| p.to_string().contains(r#""no":true"#)).collect();
        assert_eq!(gone, ["OpkgTun4", N, "Wireguard5"].map(|n| json!({"interface": {n: {"no": true}}})), "{backend:?}");
    }
}
