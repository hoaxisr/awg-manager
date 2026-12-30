//! Подъём и откат (B5–B8).

use super::*;

// Мутация: IPv6 в батче / `address add` → красный.
#[tokio::test]
async fn tunnels_b5_address_replace_and_no_ipv6_to_ndms() {
    let x = linked(tun_with(|c| c.interface.addresses.push("fd00::2/128".into())), LABEL, "disabled", None).await;
    x.gw();
    assert!(matches!(x.start(StartMode::Cold).await.result, Ok(Started::Up(Some(_)))));
    let lines = x.lines();
    for a in ["10.0.0.2/32", "fd00::2/128"] {
        assert!(lines.contains(&ip(&format!("address replace {a} dev opkgtun3"))), "{lines:?}");
    }
    assert!(lines.iter().all(|l| !l.contains("address add")), "{lines:?}");
    assert!(x.posts().iter().all(|p| !p.to_string().contains("\"ipv6\"")), "{:?}", x.posts());
}

// Мутация: Cold сохраняет живое amneziawg / Adopt пересоздаёт → красный.
#[tokio::test]
async fn tunnels_b6_cold_recreates_live_device_adopt_syncs() {
    let x = linked(tun_with(|_| {}), LABEL, "disabled", Some("amneziawg")).await;
    x.gw();
    assert!(matches!(x.start(StartMode::Cold).await.result, Ok(Started::Up(Some(_)))));
    let l = x.lines();
    for c in [ip("link del dev opkgtun3"), ip("link add dev opkgtun3 type amneziawg"), awg("setconf opkgtun3 /proc/self/fd/0")] {
        assert!(l.contains(&c), "{c}: {l:?}");
    }
    let x = linked(tun_with(|_| {}), LABEL, "disabled", Some("amneziawg")).await;
    x.gw();
    assert!(matches!(x.start(StartMode::Adopt).await.result, Ok(Started::Up(Some(_)))));
    let l = x.lines();
    assert!(l.iter().all(|c| !c.contains("link del") && !c.contains("link add")), "{l:?}");
    assert!(l.contains(&awg("syncconf opkgtun3 /proc/self/fd/0")), "{l:?}");
}

// Правка пришла после решения задачи о приёме: старт по этой записи — холодный, адрес прежнего
// имени новому не достаётся; правка, пришедшая во время старта, ждёт дальше. Мутация: приём
// ждущей правки / адрес без имени / ожидание снято не по снимку старта → красный.
#[tokio::test]
async fn tunnels_r14_edit_between_decision_and_start() {
    let x = linked(tun_with(|_| {}), LABEL, "running", Some("amneziawg")).await;
    x.gw();
    let edit = |ep: &str| {
        let ep = ep.to_owned();
        move |d: &mut CoreData, id: &TunnelId| {
            let p = d.tunnels.get(id).unwrap().peer().clone();
            let peer = record::PeerEdit {
                public_key: p.public_key,
                preshared_key: None,
                endpoint: ep,
                allowed_ips: p.allowed_ips,
                persistent_keepalive: None,
            };
            record::edit(d, id, record::TunnelEdit { peer: Some(peer), ..Default::default() }, None)
        }
    };
    x.owned(edit("192.0.2.7:443")).await;
    let (old, ep) = ("192.0.2.1:51820", "192.0.2.1:51820".parse().unwrap());
    let r = super::start(&x.w, &x.id, Some(WAN), None, Some((old, ep)), StartMode::Adopt).await;
    assert_eq!(r.result, Ok(Started::Up(Some("192.0.2.7:443".parse().unwrap()))));
    assert!(x.lines().contains(&awg("setconf opkgtun3 /proc/self/fd/0")), "{:?}", x.lines());
    assert!(!x.t().restart_pending());
    // Во время старта: снимок записи он берёт первым же шагом.
    let (r, ()) = tokio::join!(x.start(StartMode::Cold), x.owned(edit("192.0.2.9:443")));
    assert_eq!(r.result, Ok(Started::Up(Some("192.0.2.7:443".parse().unwrap()))));
    assert!(x.t().restart_pending());
    assert_eq!(x.t().working_peer().unwrap().endpoint, "192.0.2.7:443");
}

#[tokio::test]
async fn tunnels_b8_setconf_via_stdin_no_key_in_argv() {
    for (mode, verb) in [(StartMode::Cold, "setconf"), (StartMode::Adopt, "syncconf")] {
        let x = linked(tun_with(|_| {}), LABEL, "disabled", Some("amneziawg")).await;
        x.gw();
        assert!(matches!(x.start(mode).await.result, Ok(Started::Up(Some(_)))));
        let calls = x.rec.calls();
        let (_, args, stdin) = calls.iter().find(|(p, ..)| *p == AWG).unwrap();
        assert_eq!(args, &[verb, "opkgtun3", "/proc/self/fd/0"]);
        assert!(String::from_utf8_lossy(stdin.as_ref().unwrap()).contains(PRIV));
        assert!(x.lines().iter().all(|l| !l.contains(PRIV)));
    }
}

// Мутация: откат без сноса созданной записи / снос существовавшей → красный.
#[tokio::test]
async fn tunnels_b8_failure_rolls_back_and_removes_record_created_now() {
    let f = FakeNdms::start(KN1810).await;
    f.rule(&s(create_b("OpkgTun0")), Reply::Created("OpkgTun0"));
    let x = fx(f).await;
    x.rec.rule("setconf", Run::Fail);
    x.seed(tun_with(|_| {}), None).await;
    let (r, ()) = tokio::join!(x.start(StartMode::Cold), x.ndms_creates("OpkgTun0", "opkgtun0"));
    assert!(matches!(r.result, Err(Reason::Kernel(_))), "{:?}", r.result);
    let rb = x.ribbon();
    let at = |l: &str| rb.iter().position(|x| *x == l).unwrap_or_else(|| panic!("{l}: {rb:#?}"));
    let after = &rb[at(&awg("setconf opkgtun0 /proc/self/fd/0"))..];
    assert!(after.contains(&ip("link del dev opkgtun0")), "{rb:#?}");
    assert!(after.contains(&s(remove_b("OpkgTun0"))), "{rb:#?}");
    assert!(x.t().link().is_none());
    assert_ne!(x.kind("opkgtun0"), DevKind::Amneziawg);

    let x = linked(tun_with(|_| {}), LABEL, "disabled", None).await;
    x.rec.rule("setconf", Run::Fail);
    assert!(matches!(x.start(StartMode::Cold).await.result, Err(Reason::Kernel(_))));
    assert!(!x.posts().contains(&remove_b("OpkgTun3")), "{:?}", x.posts());
    assert!(x.t().link().is_some());
    assert_ne!(x.kind("opkgtun3"), DevKind::Amneziawg);
}

#[tokio::test]
async fn tunnels_b8_rollback_removes_only_accepted_name_servers() {
    let c = tun_with(|c| c.interface.dns = vec!["1.1.1.1".parse().unwrap(), "8.8.8.8".parse().unwrap()]);
    let x = linked(c, LABEL, "disabled", None).await;
    x.f.rule("8.8.8.8", Reply::Status("bad name server"));
    x.rec.rule("setconf", Run::Fail);
    assert!(matches!(x.start(StartMode::Cold).await.result, Err(Reason::Kernel(_))));
    let posts = x.posts();
    assert!(posts.contains(&ns_b("OpkgTun3", "1.1.1.1", true)), "{posts:?}");
    assert!(!posts.contains(&ns_b("OpkgTun3", "8.8.8.8", true)), "{posts:?}");
    assert!(x.t().dns_set().is_empty());
}

// Мутация: серверы имён снимаются только после своего `down` → красный.
#[tokio::test]
async fn tunnels_n10_stop_removes_dns_set_even_when_already_down() {
    let x = linked(tun_with(|_| {}), LABEL, "disabled", Some("tun")).await;
    x.owned(|d, id| record::set_dns(d, id, vec!["1.1.1.1".parse().unwrap()])).await;
    assert_eq!(super::stop(&x.w, &x.id).await.result, Ok(()));
    assert_eq!(x.posts(), vec![ns_b("OpkgTun3", "1.1.1.1", true)]);
    assert!(x.t().dns_set().is_empty());
    x.f.clear();
    let r = super::stop(&x.w, &x.id).await;
    assert_eq!((r.result, r.sent), (Ok(()), Sent::default()));
    assert!(x.posts().is_empty());
}

#[tokio::test]
async fn tunnels_n6_stop_downs_record_raised_not_by_us() {
    let x = linked(tun_with(|_| {}), LABEL, "running", Some("tun")).await;
    let r = super::stop(&x.w, &x.id).await;
    assert_eq!(r.result, Ok(()));
    assert_eq!(r.sent.updown, Some(false));
    assert_eq!(x.posts(), vec![up_b("OpkgTun3", false)]);
    assert!(x.lines().is_empty(), "{:?}", x.lines());
}

#[tokio::test]
async fn tunnels_rci_b6_settings_failure_removes_created() {
    let f = FakeNdms::start(KN1810).await;
    f.rule(&s(create_b("OpkgTun0")), Reply::Created("OpkgTun0"));
    f.rule("\"description\"", Reply::Status("bad description"));
    let x = fx(f).await;
    x.seed(tun_with(|_| {}), None).await;
    let (r, ()) = tokio::join!(x.start(StartMode::Cold), x.ndms_creates("OpkgTun0", "opkgtun0"));
    assert!(matches!(r.result, Err(Reason::Rejected(_))), "{:?}", r.result);
    assert!(x.posts().contains(&remove_b("OpkgTun0")), "{:?}", x.posts());
    let t = x.t();
    assert_eq!((t.link(), t.creating()), (None, None));
}

// Мутация: доказательство `enabled` до шага 3 → `up:true` уходит, красный.
#[tokio::test]
async fn tunnels_c2_intent_withdrawn_before_up_sends_no_up() {
    let x = linked(tun_with(|_| {}), LABEL, "disabled", None).await;
    // «Стоп» приходит, пока старт ждёт ответа на батч настроек (шаг 4).
    x.f.rule("\"mask\"", Reply::Delay(Duration::from_millis(200), Box::new(Reply::Ok)));
    let stop = async {
        until(|| x.f.posts().iter().any(|p| p.is_array())).await;
        x.owned(|d, id| record::set_enabled(d, id, false)).await;
    };
    let (r, ()) = tokio::join!(x.start(StartMode::Cold), stop);
    assert_eq!(r.result, Ok(Started::Withdrawn));
    assert!(x.lines().contains(&ip("link set up dev opkgtun3")), "{:?}", x.lines());
    assert!(!x.posts().contains(&up_b("OpkgTun3", true)), "{:?}", x.posts());
    assert_ne!(x.kind("opkgtun3"), DevKind::Amneziawg);
}

#[tokio::test]
async fn tunnels_b8_no_endpoint_route_means_no_default_route() {
    let x = linked(tun_with(|c| c.default_route = true), LABEL, "disabled", None).await;
    x.rec.rule("route get", Run::Fail);
    let r = x.start(StartMode::Cold).await;
    assert!(matches!(&r.result, Err(Reason::Kernel(m)) if m.contains("нет маршрута до endpoint")), "{:?}", r.result);
    assert!(!x.posts().contains(&droute_b("OpkgTun3", false)), "{:?}", x.posts());
}
