//! Ждущая правка и выключение: оборванные остановка и включение.

use super::*;
use super::waiting_retry::LINK_DEL;
use super::reroute::PEER_KEY;
use super::stale::peer_edit;
use super::waiting::waiting;

// Остановка ради правки оборвана: `down` мог примениться, а устройство осталось. Это не выключение
// из веб-морды — повтор доводит до конца. Мутация: без `restarting` → туннель лежит, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i1_cut_stop_of_edit_is_finished() {
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    x.adopted().await;
    x.f.rule("\"up\":false", Reply::Transport);
    x.edit(x.new_mtu()).await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    x.conf("disabled");
    x.w.ndms.ifaces().mark_dirty();
    x.f.clear_rules();
    tokio::time::sleep(OWN_WINDOW * 2).await;
    x.ev(Event::World);
    x.sync().await;
    assert_eq!(x.ups().last(), Some(&true), "{:?}", x.posts());
    assert!(has(&x.lines(), "setconf") && !has(&x.lines(), "syncconf"), "{:?}", x.lines());
    assert_eq!((x.reason(), x.t().restart_pending()), (None, false));

    // Вторая попытка упала на сносе устройства (`down` уже не слала) — третья всё ещё доводит.
    // Мутация: признак по последней попытке → красный.
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    x.adopted().await;
    x.f.rule("\"up\":false", Reply::Transport);
    x.edit(x.new_mtu()).await;
    x.conf("disabled");
    x.w.ndms.ifaces().mark_dirty();
    x.f.clear_rules();
    x.rec.rule("link del dev opkgtun3", Run::Fail);
    let dels = |x: &Fx| x.lines().iter().filter(|l| l.contains("link del dev opkgtun3")).count();
    tokio::time::sleep(OWN_WINDOW * 2).await;
    x.ev(Event::World);
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
    let n = dels(&x);
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    assert_eq!(dels(&x), n + 1, "{:?}", x.lines());
}

// Р14, Р25: правка выключенного из веб-морды — устройство живо со старой конфигурацией; обратно
// включили там же — холодный старт, а не приём, и прежний сервер имён снят. Мутация: у выключенного не
// помнится / серверы имён не сняты / снятый снова записан поставленным → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r25_edit_while_externally_off_restarts_on_enable() {
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    let mut x = fx(Be::K, "running", Some("amneziawg"), |c| c.interface.dns = vec!["10.0.0.53".parse().unwrap()]).await;
    x.owned(move |d, id| record::set_dns(d, id, vec![ip("10.0.0.53")])).await;
    x.adopted().await;
    tokio::time::sleep(OWN_WINDOW * 2).await;
    x.hooks(x.conf_hook("disabled"), true).await;
    tokio::time::sleep(CONF_SETTLE * 2).await;
    x.sync().await;
    assert!(!x.t().enabled());
    let mut e = x.new_mtu();
    e.interface.as_mut().unwrap().dns = vec![ip("10.0.0.99")];
    x.edit(e).await;
    assert!(x.posts().is_empty() && !x.t().restart_pending(), "{:?}", x.posts());
    x.hooks(x.conf_hook("running"), true).await;
    tokio::time::sleep(CONF_SETTLE * 2).await;
    x.sync().await;
    assert!(x.t().enabled());
    x.assert_restarted("192.0.2.1:51820");
    // Прежний сервер имён снят: в записи его уже нет, «Стоп» был не наш.
    assert_eq!(x.t().dns_set(), [ip("10.0.0.99")]);
    let gone = |p: &Value| p.to_string().contains("10.0.0.53") && p.to_string().contains(r#""no":true"#);
    assert!(x.posts().iter().any(gone), "{:?}", x.posts());
}

// Перезапуск закончен — выключение снова не наше: повтор его не отменяет, даже если разбор новой
// правки интерфейса не увидел, а хук выключения потерялся (тогда намерение решит следующая проба).
// Мутация: признак перезапуска не снят стартом → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r25_external_off_after_restart_wins() {
    for hook in [true, false] {
        let (x, dns) = waiting().await;
        dns.set(Ok("192.0.2.77"));
        x.ev(Event::World);
        x.sync().await;
        x.assert_restarted("192.0.2.77:443");
        tokio::time::sleep(OWN_WINDOW * 2).await;
        if hook {
            x.f.rule("", Reply::FailList);
        } else {
            dns.set(Err("нет ответа"));
        }
        x.edit(peer_edit(&x.t(), |p| p.endpoint = "third.example:1".into())).await;
        x.f.clear_rules();
        dns.set(Ok("192.0.2.33"));
        assert!(x.t().restart_pending());
        x.f.clear();
        if hook {
            x.hooks(x.conf_hook("disabled"), true).await;
        } else {
            x.conf("disabled");
            x.w.ndms.ifaces().mark_dirty();
        }
        x.ev(Event::World);
        tokio::time::sleep(CONF_SETTLE * 2).await;
        x.sync().await;
        assert_eq!(x.t().enabled(), !hook);
        assert!(x.posts().is_empty(), "{hook}: {:?}", x.posts());
    }
}

// «Стоп» ждущего снимает ожидание: устройства нет, следующий старт и так холодный. Мутация: не
// снимать → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_stop_ends_wait() {
    let (x, _) = waiting().await;
    x.intent(false).await;
    x.ev(Event::Disable);
    x.sync().await;
    assert_eq!((x.ups(), x.reason()), (vec![false], None));
    assert!(x.t().working_peer().is_none());
    // «Стоп» не прошёл — устройство живо, «Старт» после него холодный. Мутация: снимать и при
    // отказе → приём, красный.
    let (x, dns) = waiting().await;
    dns.set(Ok("192.0.2.77"));
    x.f.rule("\"up\":false", Reply::Transport);
    x.intent(false).await;
    x.ev(Event::Disable);
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    x.f.clear_rules();
    x.f.clear();
    x.intent(true).await;
    x.ev(Event::Enable);
    x.sync().await;
    x.assert_restarted("192.0.2.77:443");
}

// Прежний сервер сменил адрес (DDNS), пока новое имя не разрешается: туннель идёт за ним — маршрут
// и пир с прежним ключом. Мутация: адрес из памяти / имя записи → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_q8_waiting_follows_ddns_of_old_server() {
    let (mut x, _) = waiting().await;
    x.w.dns = Arc::new(OnlyOld);
    x.go();
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    let old = x.t().working_peer().unwrap().public_key.clone();
    assert!(has(&x.lines(), &format!("set opkgtun3 peer {old} endpoint 192.0.2.6:51820")), "{:?}", x.lines());
    assert!(has(&x.lines(), "route replace 192.0.2.6/32"), "{:?}", x.lines());
    assert_eq!(x.mem().endpoint, Some("192.0.2.6:51820".parse().unwrap()));
    assert!(matches!(x.reason(), Some(Reason::Dns(_))) && x.t().restart_pending(), "{:?}", x.reason());

    // Ядро перезапущено, пир в устройстве без адреса: резолв — тоже имени прежнего сервера.
    // Мутация: имя записи → красный.
    x.wg.set("opkgtun3", vec![PeerStat { public_key: PEER_KEY, endpoint: None, last_handshake: None, rx: 0, tx: 0, allowed_ips: vec![] }]);
    x.go();
    let n = x.lines().len();
    x.ev(Event::Wan(WanChange::Down("PPPoE0".into())));
    x.sync().await;
    let new = x.lines()[n..].to_vec();
    assert!(has(&new, &format!("set opkgtun3 peer {old} endpoint 192.0.2.6:51820")), "{new:?}");
}

/// Разрешается только прежний сервер — в новый адрес.
struct OnlyOld;

impl route::Resolve for OnlyOld {
    fn resolve<'a>(
        &'a self,
        host: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<IpAddr>, String>> + Send + 'a>> {
        let r = if host == HOST { Ok(vec!["192.0.2.6".parse().unwrap()]) } else { Err("нет такого имени".into()) };
        Box::pin(async move { r })
    }
}

// «Старт» (или `Boot`) ждущего, выключенного из веб-морды, сорвался — не снеслось устройство либо
// NDMS не отдал список: следующий повод доводит. Мутация: включение не помнится / помнится до первого
// повода → туннель лежит, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_cut_enable_of_waiting_is_finished() {
    for boot in [false, true] {
        for list in [false, true] {
            let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
            x.adopted().await;
            tokio::time::sleep(OWN_WINDOW * 2).await;
            x.hooks(x.conf_hook("disabled"), true).await;
            tokio::time::sleep(CONF_SETTLE * 2).await;
            x.sync().await;
            assert!(!x.t().enabled());
            x.edit(x.new_mtu()).await;
            x.conf("disabled");
            x.w.ndms.ifaces().mark_dirty();
            if list {
                x.f.rule("", Reply::FailList);
            } else {
                x.rec.rule("link del dev opkgtun3", Run::Fail);
            }
            x.intent(true).await;
            if boot {
                x.rebooted().await;
            } else {
                x.ev(Event::Enable);
                x.sync().await;
            }
            assert!(x.reason().is_some() && x.ups().is_empty(), "{:?}", x.posts());
            // Первый повод — тоже без списка: просьба включить его переживает.
            tokio::time::sleep(OWN_WINDOW * 2).await;
            x.ev(Event::World);
            x.sync().await;
            x.f.clear_rules();
            x.w.ndms.ifaces().mark_dirty();
            tokio::time::sleep(OWN_WINDOW * 2).await;
            let dels = |x: &Fx| x.lines().iter().filter(|l| l.contains("link del dev opkgtun3")).count();
            let n = dels(&x);
            x.ev(if list { Event::World } else { Event::Wan(WanChange::Up("PPPoE0".into())) });
            x.sync().await;
            assert!(dels(&x) > n, "{boot} {list}: {:?}", x.lines());
            if list {
                assert_eq!((x.ups(), x.reason(), x.t().restart_pending()), (vec![true], None, false), "{boot}");
            }
        }
    }
}

// Р25: просьба («Старт», правка, `Boot`, `KmodLoaded`) сорвалась на списке, а туннель и так работает —
// включать нечего. Выключили из веб-морды: список показывает это раньше хука `conf`. Мутация: просьба
// помнится и у поднятого → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r25_external_off_beats_cut_enable() {
    for dns_ok in [true, false] {
        for how in ["старт", "правка", "boot", "kmod"] {
            let (mut x, dns) = waiting().await;
            if dns_ok {
                dns.set(Ok("192.0.2.77"));
            }
            x.f.rule("", Reply::FailList);
            x.w.ndms.ifaces().mark_dirty();
            match how {
                "старт" => x.ev(Event::Enable),
                "правка" => x.edit(peer_edit(&x.t(), |p| p.endpoint = "third.example:1".into())).await,
                "boot" => {
                    x.go();
                    x.ev(Event::Boot);
                }
                _ => x.ev(Event::KmodLoaded),
            }
            x.sync().await;
            assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{how}: {:?}", x.reason());
            x.list_back();
            if !dns_ok {
                tokio::time::sleep(OWN_WINDOW * 2).await;
                x.ev(Event::World);
                x.sync().await;
                assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{how}: {:?}", x.reason());
            }
            x.web(false).await;
            assert!(!x.t().enabled(), "{how} {dns_ok}");
            assert!(x.posts().is_empty() && !has(&x.lines(), "link del"), "{how} {dns_ok}: {:?}", x.posts());
            assert_eq!(x.reason(), None, "{how} {dns_ok}");
        }
    }
}

// Р25: наш `down` прошёл, снос устройства упал; в веб-морде включили и снова выключили — второе
// выключение не эхо нашего, и повод WAN не поднимает ни после пробы, ни до неё. Мутация: подъём
// не нами не закрывает нашу команду / выключение не нами не снимает признак → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r25_web_on_off_after_our_down_is_external() {
    for settled in [true, false] {
        let (x, dns) = waiting().await;
        dns.set(Ok("192.0.2.77"));
        x.rec.rule(LINK_DEL, Run::Fail);
        x.ev(Event::World);
        x.sync().await;
        x.hooks(x.conf_hook("disabled"), true).await;
        assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
        x.rec.unrule(LINK_DEL);
        x.web(true).await;
        assert!(x.t().enabled());
        if settled {
            x.web(false).await;
            assert!(!x.t().enabled());
        } else {
            x.f.clear();
            x.hooks(x.conf_hook("disabled"), true).await;
        }
        x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
        tokio::time::sleep(CONF_SETTLE * 2).await;
        x.sync().await;
        assert!(!x.t().enabled() && x.posts().is_empty(), "{settled}: {:?}", x.posts());
    }
}

// Р25, контроль: перезапуск закончен, новая правка ждёт DNS — намерение следует за веб-мордой, правка
// доводится, когда DNS ожил. Мутация: признак перезапуска не снят → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r25_web_toggle_of_waiting_follows_user() {
    let (x, dns) = waiting().await;
    dns.set(Ok("192.0.2.77"));
    x.ev(Event::World);
    x.sync().await;
    dns.set(Err("нет ответа"));
    x.edit(peer_edit(&x.t(), |p| p.endpoint = "third.example:1".into())).await;
    x.web(false).await;
    assert!(!x.t().enabled() && x.posts().is_empty(), "{:?}", x.posts());
    x.web(true).await;
    assert!(x.t().enabled() && x.t().restart_pending());
    assert!(x.posts().is_empty() && matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
    dns.set(Ok("192.0.2.33"));
    x.ev(Event::World);
    x.sync().await;
    assert_eq!(x.setconf_endpoint(), "192.0.2.33:1");
    assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
}

// Снос устройства упал посреди перезапуска, дальше — действия в панели, падение ядра, смена WAN: после
// «Стоп» туннель не поднимается ни от чего, после повода включить — поднят со всей правкой.
// Мутация: незаконченный перезапуск поднимает и остановленный → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_cut_restart_then_panel() {
    for how in ["стоп", "стоп упал", "падение", "снос", "wan"] {
        let (mut x, dns) = waiting().await;
        dns.set(Ok("192.0.2.77"));
        x.rec.rule(LINK_DEL, Run::Fail);
        x.ev(Event::World);
        x.sync().await;
        x.hooks(x.conf_hook("disabled"), true).await;
        assert!(x.t().restart_pending() && x.reason().is_some(), "{how}");
        if how != "стоп упал" {
            x.rec.unrule(LINK_DEL);
        }
        match how {
            "стоп" | "стоп упал" => {
                x.intent(false).await;
                x.ev(Event::Disable);
                x.sync().await;
                x.rec.unrule(LINK_DEL);
                x.f.clear();
                for ev in [Event::World, Event::Wan(WanChange::Up("PPPoE0".into()))] {
                    tokio::time::sleep(OWN_WINDOW * 2).await;
                    x.ev(ev);
                    x.sync().await;
                }
                assert!(!x.t().enabled() && x.ups().is_empty(), "{how}: {:?}", x.posts());
                x.intent(true).await;
                x.ev(Event::Enable);
            }
            "падение" => {
                x.go();
                x.ev(Event::Boot);
            }
            "снос" => {
                x.f.drop_iface(Be::K.ndms());
                x.w.ndms.ifaces().mark_dirty();
                x.f.clear();
                x.ev(Event::Hook(Hook { kind: HookKind::IfDestroyed, layer: String::new(), level: String::new(), ..x.own_hook() }));
                x.sync().await;
                assert_eq!(x.reason(), Some(Reason::RemovedExternally));
                assert!(x.posts().is_empty() && x.t().link().is_none(), "{:?}", x.posts());
                continue;
            }
            _ => {
                x.isp2(true);
                x.edit(record::TunnelEdit { wan: Some(WanRef::Iface("ISP2".into())), ..record::TunnelEdit::default() }).await;
            }
        }
        x.sync().await;
        assert_eq!(x.ups().last(), Some(&true), "{how}: {:?}", x.posts());
        assert_eq!(x.setconf_endpoint(), "192.0.2.77:443", "{how}");
        assert_eq!((x.reason(), x.t().restart_pending()), (None, false), "{how}");
    }
}

// Правка выключенного kernel. Устройство живо (выключили в веб-морде) — показана не применённой. Остановлен
// нами, устройства нет — применять не к чему: старт и так холодный, пометки нет; так же после рестарта ядра.
// Мутация: наблюдение смотрит на намерение / ожидание без устройства не снято → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_off_kernel_edit_shown_only_with_live_device() {
    for (dev, reboot) in [(Some("amneziawg"), false), (None, false), (None, true)] {
        let mut x = fx(Be::K, "disabled", dev, |_| {}).await;
        x.intent(false).await;
        x.go();
        let e = x.new_mtu();
        if reboot {
            x.owned(move |d, id| record::edit(d, id, e, None)).await;
            assert!(x.t().working_peer().is_some());
            x.rebooted().await;
        } else {
            x.edit(e).await;
        }
        let o = observe(&x.w, &x.t(), &x.mem()).await;
        assert_eq!((o.stale, x.posts()), (dev.is_some(), vec![]), "{dev:?} {reboot}");
    }
}
