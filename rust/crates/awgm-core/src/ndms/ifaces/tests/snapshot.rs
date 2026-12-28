//! Тесты карты интерфейсов: списки, хуки, подтверждение.

use super::*;

#[tokio::test]
async fn rci_b12_key_is_body_id_not_reply_key() {
    let f = fake(kn1810()).await;
    let d = TmpDir::new("ifaces");
    let m = f.ifaces(&d).snapshot(Duration::MAX).await.unwrap();
    assert_eq!(m.len(), 11);
    assert!(m.contains_key("GigabitEthernet1/0") && m.contains_key("GigabitEthernet0/0"), "{:?}", ids(&m));
    assert!(!m.contains_key("0") && !m.contains_key("1"));
    let g = &m["GigabitEthernet1"];
    assert_eq!(
        (g.id.as_str(), g.description.as_str(), g.state.as_str(), g.security_level.as_str(), g.ipv4.as_str()),
        ("GigabitEthernet1", "Broadband connection", "up", "public", "pending")
    );
    let w = parse_list(&one_iface(), Instant::now()).unwrap();
    let w = &w["Wireguard3"];
    assert_eq!((w.link_up, w.conf.as_str(), w.address.as_str(), w.priority), (false, "running", "10.0.0.1", 7));
}

#[tokio::test]
async fn rci_b12_snapshot_respects_max_age() {
    let f = fake(kn1810()).await;
    let d = TmpDir::new("ifaces");
    let ifs = f.ifaces(&d);
    ifs.snapshot(Duration::from_secs(60)).await.unwrap();
    ifs.snapshot(Duration::from_secs(60)).await.unwrap();
    assert_eq!(f.gets(), 1, "свежая чистая карта — без списка");
    tokio::time::sleep(Duration::from_millis(30)).await;
    ifs.snapshot(Duration::from_millis(10)).await.unwrap();
    assert_eq!(f.gets(), 2, "старше max_age — один список");
}

#[tokio::test]
async fn rci_b12_confirm_always_lists() {
    let f = fake(kn1810()).await;
    let d = TmpDir::new("ifaces");
    let ifs = f.ifaces(&d);
    ifs.snapshot(Duration::MAX).await.unwrap();
    assert_eq!(ifs.confirm("PPPoE0").await.unwrap().unwrap().id, "PPPoE0");
    assert_eq!(f.gets(), 2);
    assert!(ifs.confirm("Nope0").await.unwrap().is_none());
    assert_eq!(f.gets(), 3);
}

#[tokio::test]
async fn rci_b14_exist_hooks_mark_dirty_only() {
    // Появление карту не правит: только «грязно». Снос вне полёта — запись убрана,
    // списка не нужно (решение владельца 21.12). Мутация: снос → «грязно» → красный.
    let mut st = listed_state(&kn1810());
    let before = st.map.clone();
    st.hook(created("New0"));
    assert!(Arc::ptr_eq(&before, &st.map) && st.dirty());
    let mut st = listed_state(&kn1810());
    st.hook(hook(HookKind::IfDestroyed, "PPPoE0", "", "", ""));
    assert!(!st.map.contains_key("PPPoE0") && !st.dirty());

    // Снаружи: следующий snapshot — второй список.
    let f = fake(kn1810()).await;
    let d = TmpDir::new("ifaces");
    let ifs = f.ifaces(&d);
    ifs.snapshot(Duration::MAX).await.unwrap();
    f.set_list(with(kn1810(), "New0", json!({"id": "New0"})));
    ifs.apply(created("New0"));
    let m = ifs.snapshot(Duration::MAX).await.unwrap();
    assert_eq!(f.gets(), 2);
    assert!(m.contains_key("New0"));
    f.set_list(without(kn1810(), "PPPoE0"));
    ifs.apply(hook(HookKind::IfDestroyed, "PPPoE0", "", "", ""));
    let m = ifs.snapshot(Duration::MAX).await.unwrap();
    assert_eq!(f.gets(), 2);
    assert!(!m.contains_key("PPPoE0"));
}

#[tokio::test]
async fn rci_b14_burst_gives_at_most_two_lists() {
    let f = fake(kn1810()).await;
    let d = TmpDir::new("ifaces");
    let ifs = f.ifaces(&d);
    let first = f.held_list(&ifs).await;
    for i in 0..20 {
        ifs.apply(created(&format!("New{i}")));
    }
    let rest: Vec<_> = (0..10)
        .map(|_| {
            let ifs = ifs.clone();
            tokio::spawn(async move { ifs.snapshot(Duration::MAX).await })
        })
        .collect();
    tokio::task::yield_now().await;
    f.set_list(with(kn1810(), "New0", json!({"id": "New0"})));
    f.hold.send_replace(false);
    assert!(!first.await.unwrap().unwrap().contains_key("New0"), "первый получил свой список");
    for r in rest {
        assert!(r.await.unwrap().unwrap().contains_key("New0"), "карта второго списка");
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(f.gets(), 2);
}

#[test]
fn rci_b14_out_of_order_list_dropped() {
    let mut st = listed_state(&kn1810());
    st.mark_dirty();
    let (tx, _rx) = oneshot::channel();
    st.snapshot(Duration::MAX, tx);
    let (seq, ..) = st.start().unwrap();
    assert_eq!(seq, 2);
    let two = with(kn1810(), "New0", json!({"id": "New0"}));
    st.listed(2, Ok(Listed { at: Instant::now(), map: parse_list(&two, Instant::now()).unwrap(), names: None }));
    // Запоздалый ответ полёта №1 после применённого №2.
    st.listed(1, Ok(Listed { at: Instant::now(), map: parse_list(&kn1810(), Instant::now()).unwrap(), names: None }));
    assert!(st.map.contains_key("New0"));
}

#[tokio::test]
async fn rci_b14_layer_link_and_ctrl_are_independent() {
    tokio::time::pause(); // момент хука `link` — сравнимый
    let mut st = listed_state(&one_iface());
    let base = st.map["Wireguard3"].clone();
    let step = |st: &mut State, h: Hook, f: &dyn Fn(&mut Iface)| {
        let mut want = st.map["Wireguard3"].clone();
        f(&mut want);
        st.hook(h);
        assert_eq!(st.map["Wireguard3"], want);
        assert!(!st.dirty());
    };
    step(&mut st, layer("Wireguard3", "link", "running"), &|i| (i.link_up, i.link_since) = (true, Some(Instant::now())));
    step(&mut st, layer("Wireguard3", "ctrl", "disabled"), &|i| i.state = "down".into());
    step(&mut st, layer("Wireguard3", "ctrl", "running"), &|i| i.state = "up".into());
    step(&mut st, layer("Wireguard3", "link", "pending"), &|i| (i.link_up, i.link_since) = (false, None));
    step(&mut st, layer("Wireguard3", "conf", "disabled"), &|i| i.conf = "disabled".into());
    step(&mut st, layer("Wireguard3", "ipv4", "running"), &|i| i.ipv4 = "running".into());
    step(&mut st, layer("Wireguard3", "ipv6", "running"), &|_| {});
    assert_eq!(st.map["Wireguard3"].fetched_at, base.fetched_at);

    // Через задачу-владельца: хук виден в карте без нового списка.
    tokio::time::resume();
    let f = fake(one_iface()).await;
    let d = TmpDir::new("ifaces");
    let ifs = f.ifaces(&d);
    ifs.snapshot(Duration::MAX).await.unwrap();
    ifs.apply(layer("Wireguard3", "link", "running"));
    assert!(ifs.snapshot(Duration::MAX).await.unwrap()["Wireguard3"].link_up);
    assert_eq!(f.gets(), 1);
}

// Финальное ревью I2: хук слоя во время списка накладывается на его карту, а не делает
// её «грязной». Мутации: без наложения → `link_up` из списка (false), красный; «грязно»
// как прежде → второй список, красный.
#[tokio::test]
async fn rci_b14_hook_during_list_replayed_no_second_list() {
    let f = fake(one_iface()).await;
    let d = TmpDir::new("ifaces");
    let ifs = f.ifaces(&d);
    let first = f.held_list(&ifs).await;
    ifs.apply(layer("Wireguard3", "link", "running"));
    ifs.apply(hook(HookKind::IfIpChanged, "Wireguard3", "", "", "10.9.9.9"));
    f.hold.send_replace(false);
    let m = first.await.unwrap().unwrap();
    assert!(m["Wireguard3"].link_up && m["Wireguard3"].address == "10.9.9.9", "{:?}", m["Wireguard3"]);
    let m = ifs.snapshot(Duration::MAX).await.unwrap();
    assert!(m["Wireguard3"].link_up);
    assert_eq!(f.gets(), 1, "хук слоя во время списка — без второго списка");
    // `current` — карта как есть, без списка и при «грязной».
    ifs.mark_dirty();
    assert!(ifs.current().await.unwrap()["Wireguard3"].link_up);
    assert_eq!(f.gets(), 1);
}

// Go Snapshot_JoinerSurvivesLeaderCancel / JoinersAfterLeaderCancel_OneList: первый
// вызывающий бросил ожидание посреди списка — остальные получают тот же список без
// нового GET и без ошибки.
#[tokio::test]
async fn rci_b14_joiners_survive_first_caller_drop() {
    let f = fake(kn1810()).await;
    let d = TmpDir::new("ifaces");
    let ifs = f.ifaces(&d);
    let first = f.held_list(&ifs).await;
    let snap = |ifs: &Ifaces| {
        let ifs = ifs.clone();
        tokio::spawn(async move { ifs.snapshot(Duration::MAX).await })
    };
    let rest: Vec<_> = (0..5).map(|_| snap(&ifs)).collect();
    tokio::time::sleep(Duration::from_millis(50)).await;
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    f.hold.send_replace(false);
    let mut maps = Vec::new();
    for r in rest {
        maps.push(r.await.unwrap().expect("присоединившийся получил ошибку"));
    }
    assert_eq!(maps[0].len(), 11);
    assert!(maps.iter().all(|m| Arc::ptr_eq(m, &maps[0])), "не один и тот же список");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(f.gets(), 1, "новый GET после ухода первого");
}

#[tokio::test]
async fn rci_b12_abandoned_snapshot_starts_no_list() {
    let f = fake(kn1810()).await;
    let d = TmpDir::new("ifaces");
    let ifs = f.ifaces(&d);
    // Один опрос отправляет запрос владельцу; ожидание брошено до его обработки.
    let mut fut = Box::pin(ifs.snapshot(Duration::MAX));
    let polled = std::future::poll_fn(|cx| std::task::Poll::Ready(fut.as_mut().poll(cx).is_pending())).await;
    assert!(polled);
    drop(fut);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(f.gets(), 0);
    ifs.snapshot(Duration::MAX).await.unwrap();
    assert_eq!(f.gets(), 1, "контроль: живой вызов списка дождался");
}

#[test]
fn rci_b14_layer_hook_for_unknown_id_ignored() {
    let mut st = listed_state(&one_iface());
    let before = st.map.clone();
    st.hook(layer("Ghost0", "link", "running"));
    st.hook(hook(HookKind::IfIpChanged, "Ghost0", "", "", "10.9.9.9"));
    assert!(Arc::ptr_eq(&before, &st.map));
    assert!(!st.dirty());
}

#[test]
fn rci_b14_ip_hook_sets_address_only() {
    let mut st = listed_state(&one_iface());
    let mut want = st.map["Wireguard3"].clone();
    st.hook(hook(HookKind::IfIpChanged, "Wireguard3", "ipv4", "running", "10.2.2.2"));
    want.address = "10.2.2.2".into();
    assert_eq!(st.map["Wireguard3"], want);
    st.hook(hook(HookKind::IfIpChanged, "Wireguard3", "", "", ""));
    assert_eq!(st.map["Wireguard3"], want, "пустой адрес не затирает");
}

#[test]
fn rci_b14_fetched_at_not_moved_by_hooks() {
    let mut st = listed_state(&one_iface());
    let at = st.map["Wireguard3"].fetched_at;
    std::thread::sleep(Duration::from_millis(5));
    st.hook(layer("Wireguard3", "link", "running"));
    st.hook(hook(HookKind::IfIpChanged, "Wireguard3", "", "", "10.2.2.2"));
    assert_eq!(st.map["Wireguard3"].fetched_at, at);
}

#[tokio::test]
async fn rci_b12_failed_list_keeps_dirty() {
    let f = fake(kn1810()).await;
    let d = TmpDir::new("ifaces");
    let ifs = f.ifaces(&d);
    f.fail.store(true, Ordering::SeqCst);
    let e = ifs.snapshot(Duration::MAX).await.unwrap_err();
    assert!(matches!(e, RciError::Http { status: 500, .. }), "{e:?}");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(f.gets(), 1, "повтора по таймеру нет");
    f.fail.store(false, Ordering::SeqCst);
    assert_eq!(ifs.snapshot(Duration::MAX).await.unwrap().len(), 11);
    assert_eq!(f.gets(), 2);
}

#[test]
fn rci_b12_no_by_name_interface_reads() {
    let mut found = Vec::new();
    for (rel, code) in prod_sources() {
        // Путь в CLI даёт человек — это не чтение ядра.
        if rel == "cli.rs" {
            continue;
        }
        for (i, _) in code.match_indices("show/interface") {
            let lit = code[..i].ends_with('"') && code[i..].starts_with("show/interface/\"");
            found.push((rel.clone(), if lit { "list literal" } else { "show/interface" }));
        }
        for (i, _) in code.match_indices("show/rc/interface") {
            let tree = code[..i].ends_with('"') && code[i..].starts_with("show/rc/interface/\"");
            found.push((rel.clone(), if tree { "rc tree" } else { "show/rc/interface" }));
        }
        if code.contains("system-name") {
            found.push((rel.clone(), "system-name"));
        }
    }
    let own = |n| ("ndms/ifaces/fetch.rs".to_owned(), n);
    found.sort();
    // `peer_remote` — единственное чтение по имени: пиров в карте нет.
    let peers = ("ndms/facade.rs".to_owned(), "show/interface");
    // Привязки списков доступа и ключи пиров — только в настройках; читаются всем деревом, не по имени.
    let acl = ("ndms/acl.rs".to_owned(), "rc tree");
    let keys = ("ndms/facade.rs".to_owned(), "rc tree");
    assert_eq!(found, vec![acl, keys, peers, own("list literal"), own("system-name")]);
}

#[test]
fn rci_b12_iface_kind_from_type() {
    let m = map_from_fixture(KN1810);
    assert_eq!(m["PPPoE0"].kind, "PPPoE");
    assert_eq!(m["OpkgTun10"].kind, "OpkgTun");
}

// Мутация: `start` без проверки удержаний → GET при живом ListHold, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b9_list_waits_for_device_swap() {
    use crate::testutil::Reply;
    let f = crate::testutil::FakeNdms::start(KN1810).await;
    let d = TmpDir::new("ifaces");
    let ifs = on_fake(&f, &d).await;
    ifs.snapshot(Duration::MAX).await.unwrap();
    let gets = || f.gets("/rci/show/interface");
    assert_eq!(gets(), 1);
    let hold = ifs.hold_lists().await;
    let nested = ifs.hold_lists().await;
    ifs.mark_dirty();
    let snap = tokio::spawn({
        let ifs = ifs.clone();
        async move { ifs.snapshot(Duration::MAX).await.map(|m| m.len()) }
    });
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(gets(), 1, "список при живом удержании");
    drop(nested);
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(gets(), 1, "вложенное удержание отпустило барьер");
    drop(hold);
    let n = map_from_fixture(KN1810).len();
    assert_eq!(snap.await.unwrap().unwrap(), n);
    assert_eq!(gets(), 2);
    // Удержание во время списка: ждёт его конца (резолвер нового id отвечает через 10 с).
    f.set_iface("Wireguard2", json!({}));
    f.rule("Wireguard2", Reply::Delay(Duration::from_secs(10), Box::new(Reply::Ok)));
    ifs.mark_dirty();
    let t = tokio::time::Instant::now();
    let list = tokio::spawn({
        let ifs = ifs.clone();
        async move { ifs.snapshot(Duration::MAX).await.map(|m| m.len()) }
    });
    while gets() < 3 {
        tokio::task::yield_now().await;
    }
    let _h = tokio::time::timeout(Duration::from_secs(60), ifs.hold_lists()).await.expect("удержание не дождалось конца списка");
    assert!(t.elapsed() >= Duration::from_secs(10), "удержание до конца списка: {:?}", t.elapsed());
    assert_eq!(list.await.unwrap().unwrap(), n + 1, "список с Wireguard2");
}
