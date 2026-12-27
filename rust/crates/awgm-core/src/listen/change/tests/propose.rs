use super::*;

// B7. Мутации: закрыть прежние сразу; писать файл до подтверждения → красный.
#[tokio::test(start_paused = true)]
async fn listen_change_opens_new_keeps_old() {
    let (p, port) = (panel("127.0.0.2").await, free_port());
    let file = p.file();
    let got = p.listen.change(choice(port, &["Bridge0"]), p.at(1).into()).await.unwrap();
    let Changed::Pending { token, left, addresses, stays } = got else { panic!("{got:?}") };
    assert_eq!((left, addresses, stays), (Duration::from_secs(60), vec![lo(1, port), lo(2, port)], false));
    assert!(token.as_str().len() == 64 && token.as_str().bytes().all(|b| b.is_ascii_hexdigit()));
    for at in [p.at(1), p.at(2), lo(1, port), lo(2, port)] {
        serves(at).await;
    }
    assert_eq!(p.file(), file);
    let view = p.view().await;
    assert_eq!((view.choice, view.pending, view.fixed), (choice(p.port, &["Bridge0"]), Some(Duration::from_secs(60)), false));
    assert_ne!(changing().await.token, token.as_str());
}

// Мутации: `stays` всегда ложно; по прежнему набору → красный.
#[tokio::test(start_paused = true)]
async fn listen_change_says_if_address_stays() {
    for (n, want) in [(1, true), (2, false)] {
        let p = panel("127.0.0.2").await;
        p.f.set_iface("Bridge1", json!({"address": "127.0.0.3", "security-level": "private"}));
        p.ifaces.confirm_all().await.unwrap();
        let got = p.listen.change(choice(p.port, &["Bridge1"]), p.at(n).into()).await.unwrap();
        assert!(matches!(got, Changed::Pending { stays, .. } if stays == want), "{got:?}");
        p.listens(&[p.at(1), p.at(2), p.at(3)]).await;
    }
}

// B8. Мутации: снять проверку — по одной; оставить открытое при отказе → красный.
#[tokio::test(start_paused = true)]
async fn listen_change_refusals_touch_nothing() {
    let d = panel("127.0.0.2").await;
    let taken = free_port();
    let opened = free_port();
    d.edit(move |c| {
        publish(c, taken);
        open_port(c, "tcp", opened);
    })
    .await;
    for (id, iface) in [
        ("Global0", json!({"address": "127.0.0.3", "security-level": "private", "global": true})),
        ("Public0", json!({"address": "127.0.0.3", "security-level": "public"})),
        ("Bare0", json!({"address": "", "security-level": "private"})),
        ("Unread0", json!({"address": "127.0.0.3"})),
    ] {
        d.f.set_iface(id, iface);
    }
    d.ifaces.confirm_all().await.unwrap();
    let port = free_port();
    let busy = std::net::TcpListener::bind(lo(2, port)).unwrap();
    let (file, free) = (d.file(), free_port());
    let ids = |id: &str| choice(free, &["Bridge0", id]);
    for (to, want, reason) in [
        (choice(port, &["Bridge0"]), Refusal::PortBusy(lo(2, port)), "port_busy"),
        (ids("Nope0"), Refusal::Unknown("Nope0".into()), "interface_unknown"),
        (ids("Global0"), Refusal::External("Global0".into()), "interface_external"),
        (ids("Public0"), Refusal::External("Public0".into()), "interface_external"),
        (ids("Bare0"), Refusal::NoAddress("Bare0".into()), "interface_no_address"),
        (ids("Unread0"), Refusal::Unread("Unread0".into()), "interface_unread"),
        (choice(free, &[]), Refusal::Empty, "interfaces_empty"),
        (choice(taken, &["Bridge0"]), Refusal::PublicationTarget, "publication_target"),
        (choice(opened, &["Bridge0"]), Refusal::ModulePort, "module_port"),
        (choice(9009, &["Bridge0"]), Refusal::IngressPort, "ingress_port"),
    ] {
        assert_eq!(want.reason(), reason);
        let new = lo(1, to.port.get());
        assert_eq!(d.listen.change(to, d.at(1).into()).await.unwrap_err(), want);
        if new.port() != 9009 {
            refuses(new);
        }
        let view = d.view().await;
        assert_eq!((view.addresses, view.pending), (vec![d.at(1), d.at(2)], None), "{reason}");
        assert_eq!(d.file(), file, "{reason}");
    }
    drop(busy);

    let c = changing().await;
    let e = c.p.listen.change(choice(free, &["Bridge0"]), c.p.at(1).into()).await.unwrap_err();
    assert_eq!((e.reason(), e), ("pending", Refusal::Pending));
    c.both().await;
    assert!(c.confirm(&c.token, c.at(2)).await);

    let f = unattached("127.0.0.2", Some(lo(3, free)), port).await;
    f.ifaces.snapshot(Duration::ZERO).await.unwrap();
    f.listen.attach(f.ifaces.clone()).await;
    let e = f.listen.change(choice(port, &["Bridge0"]), lo(3, free).into()).await.unwrap_err();
    assert_eq!((e.reason(), e), ("fixed", Refusal::Fixed));
    let view = f.view().await;
    assert_eq!((view.addresses, view.fixed), (vec![lo(3, free)], true));
}

// Q1. Мутации: внешние — в список; без адреса — все; без адреса — никто; только мосты; только выбранные → красный.
#[tokio::test(start_paused = true)]
async fn listen_view_offers_inner_networks() {
    let p = panel("127.0.0.2").await;
    p.choose(&["Bridge0", "Wireguard0", "Wireguard1", "Wireguard2"]).await;
    for (id, iface) in [
        ("Bridge0", json!({"description": "Домашняя сеть"})),
        ("Bridge5", json!({"type": "Bridge", "security-level": "protected", "description": "Гости"})),
        ("Bridge6", json!({"type": "Bridge", "security-level": "public"})),
        ("Bridge7", json!({"type": "Bridge", "address": "127.0.0.3", "description": "", "security-level": "private"})),
        ("WifiMaster0/AccessPoint0", json!({"security-level": "private"})),
        ("PPPoE0", json!({"address": "127.0.0.4", "security-level": "private", "global": true})),
        ("Wireguard0", json!({"description": "Сервер", "security-level": "private"})),
        ("Wireguard1", json!({"type": "Wireguard", "description": "", "address": "127.0.0.5"})),
        ("Wireguard2", json!({"type": "Wireguard", "address": "127.0.0.6", "security-level": "public"})),
        ("Wireguard3", json!({"type": "Wireguard", "security-level": "private"})),
    ] {
        p.f.set_iface(id, iface);
    }
    p.ifaces.confirm_all().await.unwrap();
    let item = |id: &str, label: &str, n: Option<u8>| Choice { id: id.into(), label: label.into(), address: n.map(|n| Ipv4Addr::new(127, 0, 0, n)) };
    assert_eq!(
        p.view().await.choices,
        [
            item("Bridge0", "Домашняя сеть", Some(2)),
            item("Bridge5", "Гости", None),
            item("Bridge7", "Bridge7", Some(3)),
            item("Wireguard0", "Сервер", None),
            item("Wireguard1", "Wireguard1", None),
        ]
    );
    // Без адреса выбрать нельзя.
    let e = p.listen.change(choice(free_port(), &["Bridge0", "Bridge5"]), p.at(1).into()).await.unwrap_err();
    assert_eq!(e, Refusal::NoAddress("Bridge5".into()));
}

// B3, B8. Мутации: `ip global` мешает и выбранному; не мешает никому → красный.
#[tokio::test(start_paused = true)]
async fn listen_change_keeps_chosen_global_interface() {
    let (p, port) = (panel("127.0.0.2").await, free_port());
    p.f.set_iface("Bridge0", json!({"global": true}));
    p.relisted("Bridge7", json!({"address": "127.0.0.3", "security-level": "private", "global": true})).await;
    let offered: Vec<String> = p.view().await.choices.into_iter().map(|c| c.id).collect();
    assert!(offered.iter().any(|id| id == "Bridge0") && offered.iter().all(|id| id != "Bridge7"), "{offered:?}");
    assert_eq!(p.listen.change(choice(port, &["Bridge0", "Bridge7"]), p.at(1).into()).await.unwrap_err(), Refusal::External("Bridge7".into()));
    assert!(matches!(p.listen.change(choice(port, &["Bridge0"]), p.at(1).into()).await, Ok(Changed::Pending { .. })));
}

// B8. Мутации: решать по карте, какая есть; читать список ещё и во владельце → красный.
#[tokio::test(start_paused = true)]
async fn listen_change_reads_fresh_list() {
    for patch in [json!({"global": true}), json!({"security-level": "public"})] {
        let (p, port) = (panel("127.0.0.2").await, free_port());
        p.relisted("Bridge1", json!({"address": "127.0.0.3", "security-level": "private"})).await;
        assert!(p.view().await.choices.iter().any(|c| c.id == "Bridge1"));
        p.f.set_iface("Bridge1", patch);
        let before = p.f.requests().len();
        let e = p.listen.change(choice(port, &["Bridge0", "Bridge1"]), p.at(1).into()).await.unwrap_err();
        assert_eq!(e, Refusal::External("Bridge1".into()));
        assert_eq!(p.f.requests().len(), before + 1);
        refuses(lo(3, port));
    }
}

// B8. Мутация: отказ роутера не замечать → красный.
#[tokio::test(start_paused = true)]
async fn listen_change_refused_without_list() {
    let (p, port) = (panel("127.0.0.2").await, free_port());
    p.f.get_rule("/rci/show/interface/", Reply::Http { status: 500, detail: "" });
    let e = p.listen.change(choice(port, &["Bridge0"]), p.at(1).into()).await.unwrap_err();
    assert!(matches!(&e, Refusal::Router(_)) && e.reason() == "router", "{e:?}");
    assert_eq!(p.view().await.pending, None);
    refuses(lo(1, port));
}

// Мутация: список читает владелец → остановка ждёт роутер, красный.
#[tokio::test(start_paused = true)]
async fn listen_shutdown_does_not_wait_for_change() {
    let (p, port) = (panel("127.0.0.2").await, free_port());
    p.f.list_delay(Duration::from_secs(20));
    let (listen, at) = (p.listen.clone(), p.at(1).into());
    let change = tokio::spawn(async move { listen.change(choice(port, &["Bridge0"]), at).await });
    p.list_asked().await;
    let from = Instant::now();
    p.listen.clone().shutdown().await;
    assert_eq!(from.elapsed(), Duration::ZERO);
    refuses(p.at(1));
    assert!(matches!(change.await.unwrap(), Err(Refusal::Store(_))));
}

// B11. Мутация: сравнивать после проверки интерфейсов или списка → красный.
#[tokio::test(start_paused = true)]
async fn listen_same_choice_needs_no_interface_and_no_router() {
    let p = panel("127.0.0.2").await;
    p.f.drop_iface("Bridge0");
    p.ifaces.confirm_all().await.unwrap();
    p.listens(&[p.at(1)]).await;
    p.f.get_rule("/rci/show/interface/", Reply::Http { status: 500, detail: "" });
    p.f.clear();
    assert!(matches!(p.listen.change(choice(p.port, &["Bridge0"]), p.at(1).into()).await, Ok(Changed::Same)));
    assert_eq!(p.f.requests().len(), 0);
}

// B11. Мутации: сравнивать списки как есть; не сводить → красный.
#[tokio::test(start_paused = true)]
async fn listen_change_same_set_is_noop() {
    let port = free_port();
    let busy = std::net::TcpListener::bind(lo(2, port)).unwrap();
    let p = panel_on("127.0.0.2", port).await;
    p.listens(&[p.at(1)]).await;
    drop(busy);
    refuses(p.at(2));
    let file = p.file();
    assert!(matches!(p.listen.change(choice(port, &["Bridge0", "Bridge0"]), p.at(1).into()).await, Ok(Changed::Same)));
    let view = p.view().await;
    assert_eq!((view.addresses, view.pending), (vec![p.at(1), p.at(2)], None));
    serves(p.at(2)).await;
    assert_eq!(p.file(), file);
}

// B11. Первый список не прочитался — повтор из настроек читает его сам. Мутации: сводить по карте, какая есть;
// отказ роутера не замечать → красный.
#[tokio::test(start_paused = true)]
async fn listen_same_choice_reads_unread_map() {
    let p = first_list_failed().await;
    let same = || p.listen.change(choice(p.port, &["Bridge0"]), p.at(1).into());
    assert!(matches!(same().await, Err(Refusal::Router(_))));
    p.f.clear_rules();
    assert!(matches!(same().await, Ok(Changed::Same)));
    assert_eq!(p.view().await.addresses, [p.at(1), p.at(2)]);
}

// Не «занят»: иное дело — и иной отказ. Мутация: любой отказ привязки — `PortBusy` → красный.
#[tokio::test(start_paused = true)]
async fn listen_change_bind_error_is_not_busy() {
    let p = panel("127.0.0.2").await;
    // Порт ниже 1024 без root не занять.
    let got = p.listen.change(choice(1, &["Bridge0"]), p.at(1).into()).await;
    assert!(matches!(&got, Err(Refusal::Bind(at, why)) if *at == lo(1, 1) && !why.is_empty()), "{got:?}");
    assert_eq!(p.addresses().await, [p.at(1), p.at(2)]);
}
