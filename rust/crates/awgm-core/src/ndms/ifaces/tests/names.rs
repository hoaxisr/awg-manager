//! Тесты имён ядра и системных имён интерфейсов.

use super::*;

// Go RefreshList_SkipsIDDestroyedInFlight: id, снятый хуком, пока список в полёте,
// резолвер не спрашивает — запись уже снята, вопрос по имени даёт E в журнале роутера.
#[tokio::test]
async fn rci_b17_id_destroyed_in_flight_not_resolved() {
    let f = fake(with(kn1810(), "Gone", json!({"id": "UsbQmi1"}))).await;
    let d = TmpDir::new("ifaces");
    let ifs = f.ifaces(&d);
    let first = f.held_list(&ifs).await;
    ifs.apply(hook(HookKind::IfDestroyed, "UsbQmi1", "", "", ""));
    tokio::time::sleep(Duration::from_millis(50)).await;
    f.hold.send_replace(false);
    first.await.unwrap().unwrap();
    let posts = f.posts();
    assert_eq!(posts.len(), 1, "контроль: резолвер спрошен об остальных");
    assert!(!posts[0].to_string().contains("UsbQmi1"), "снятый в полёте id спрошен: {}", posts[0]);
    assert_eq!(posts[0].as_array().unwrap().len(), 11);
}

#[tokio::test]
async fn rci_b17_kernel_name_batch_only_for_new_ids() {
    let f = fake(kn1810()).await;
    let d = TmpDir::new("ifaces");
    let ifs = f.ifaces(&d);
    let m = ifs.snapshot(Duration::MAX).await.unwrap();
    let posts = f.posts();
    assert_eq!(posts.len(), 1);
    let want: Vec<Value> = m.keys().map(|id| sys_name_cmd(id)).collect();
    assert_eq!(posts[0], Value::Array(want), "один POST массивом на все id");

    f.set_list(with(kn1810(), "New0", json!({"id": "New0"})));
    ifs.mark_dirty();
    ifs.snapshot(Duration::MAX).await.unwrap();
    let posts = f.posts();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[1], sys_name_cmd("New0"), "один новый id — одиночная форма");

    ifs.mark_dirty();
    ifs.snapshot(Duration::MAX).await.unwrap();
    assert_eq!(f.gets(), 3);
    assert_eq!(f.posts().len(), 2, "новых id нет — резолвер молчит");
}

// Снятый и созданный заново id — новая запись NDMS: прежний ответ резолвера не годен,
// спрашивается заново.
#[tokio::test]
async fn rci_b17_destroyed_id_forgets_kernel_name() {
    let f = fake(kn1810()).await;
    let d = TmpDir::new("ifaces");
    f.kernel.lock().unwrap().insert("PPPoE0".into(), "ppp0".into());
    for k in ["ppp0", "ppp1"] {
        std::fs::write(d.join(k), "").unwrap();
    }
    let ifs = f.ifaces(&d);
    let m = ifs.snapshot(Duration::MAX).await.unwrap();
    assert_eq!(ifs.kernel_name(&m["PPPoE0"]).as_deref(), Some("ppp0"));
    f.kernel.lock().unwrap().insert("PPPoE0".into(), "ppp1".into());
    ifs.apply(hook(HookKind::IfDestroyed, "PPPoE0", "", "", ""));
    ifs.apply(created("PPPoE0"));
    let m = ifs.snapshot(Duration::MAX).await.unwrap();
    assert_eq!(f.posts().last(), Some(&sys_name_cmd("PPPoE0")));
    assert_eq!(ifs.kernel_name(&m["PPPoE0"]).as_deref(), Some("ppp1"));
}

#[tokio::test]
async fn rci_b17_batch_reply_length_mismatch_remembers_nothing() {
    let f = fake(kn1810()).await;
    let d = TmpDir::new("ifaces");
    f.kernel.lock().unwrap().insert("PPPoE0".into(), "ppp0".into());
    std::fs::write(d.join("ppp0"), "").unwrap();
    let ifs = f.ifaces(&d);
    f.short.store(true, Ordering::SeqCst);
    let m = ifs.snapshot(Duration::MAX).await.unwrap();
    assert!(m.values().all(|i| ifs.kernel_name(i).is_none()));
    f.short.store(false, Ordering::SeqCst);
    ifs.mark_dirty();
    let m = ifs.snapshot(Duration::MAX).await.unwrap();
    let posts = f.posts();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[1].as_array().unwrap().len(), 11, "спрошены все id заново");
    assert_eq!(ifs.kernel_name(&m["PPPoE0"]).as_deref(), Some("ppp0"));
}

#[tokio::test]
async fn rci_b17_kernel_name_checked_in_sysfs_at_read_time() {
    let f = fake(kn1810()).await;
    let d = TmpDir::new("ifaces");
    f.kernel.lock().unwrap().insert("OpkgTun10".into(), "opkgtun0".into());
    let ifs = f.ifaces(&d);
    let m = ifs.snapshot(Duration::MAX).await.unwrap();
    let tun = &m["OpkgTun10"];
    assert_eq!(ifs.kernel_name(tun), None, "устройства нет");
    std::fs::write(d.join("opkgtun0"), "").unwrap();
    assert_eq!(ifs.kernel_name(tun).as_deref(), Some("opkgtun0"));
    std::fs::remove_file(d.join("opkgtun0")).unwrap();
    assert_eq!(ifs.kernel_name(tun), None, "устройство исчезло после списка");
    assert_eq!(f.gets(), 1);
}

#[tokio::test]
async fn rci_b17_bad_candidate_rejected() {
    let f = fake(kn1810()).await;
    let d = TmpDir::new("ifaces");
    let bad = [("PPPoE0", "PPPoE0"), ("Bridge0", "averyverylongname"), ("Wireguard0", "Nwg0"), ("GigabitEthernet1", "0eth")];
    for (id, k) in bad.iter().chain(&[("OpkgTun10", "opkgtun10")]) {
        f.kernel.lock().unwrap().insert(id.to_string(), k.to_string());
        std::fs::write(d.join(k), "").unwrap();
    }
    let ifs = f.ifaces(&d);
    let m = ifs.snapshot(Duration::MAX).await.unwrap();
    for (id, _) in bad {
        assert_eq!(ifs.kernel_name(&m[id]), None, "{id}");
    }
    assert_eq!(ifs.kernel_name(&m["OpkgTun10"]).as_deref(), Some("opkgtun10"), "контроль: годное имя");
}

#[tokio::test]
async fn rci_b4_slash_name_only_in_post_body() {
    let id = "GigabitEthernet0/Vlan2";
    let f = fake(json!({"Vlan2": {"id": id}})).await;
    let d = TmpDir::new("ifaces");
    let ifs = f.ifaces(&d);
    ifs.snapshot(Duration::MAX).await.unwrap();
    assert!(ifs.confirm(id).await.unwrap().is_some());
    let lines = f.lines.lock().unwrap().clone();
    assert!(lines.iter().all(|l| !l.contains("vlan2")), "{lines:?}");
    assert!(lines.contains(&"post /rci/ http/1.1".to_owned()), "{lines:?}");
    assert_eq!(f.posts(), vec![sys_name_cmd(id)]);
}

pub(super) async fn on_fake(f: &crate::testutil::FakeNdms, sysfs: &Path) -> Ifaces {
    spawn(transport::spawn(RciConfig { addr: f.addr(), ..RciConfig::router() }), sysfs.to_owned())
}

/// POST резолвера имён для `id` (одиночный или в батче).
fn resolver_asked(f: &crate::testutil::FakeNdms, id: &str) -> bool {
    let one = |c: &Value| c["show"]["interface"]["system-name"]["name"] == id;
    f.posts().iter().any(|p| match p {
        Value::Array(a) => a.iter().any(one),
        c => one(c),
    })
}

fn with_name(id: &str, system_name: &str) -> Hook {
    Hook { system_name: system_name.into(), ..created(id) }
}

// Мутация: имя из хука не запоминается → резолвер спрошен о Wireguard2, красный.
#[tokio::test]
async fn rci_b17_system_name_from_hook_skips_resolver() {
    let f = crate::testutil::FakeNdms::start(KN1810).await;
    let d = TmpDir::new("ifaces");
    std::fs::create_dir(d.join("nwg2")).unwrap();
    let ifs = on_fake(&f, &d).await;
    ifs.snapshot(Duration::MAX).await.unwrap();
    f.set_iface("Wireguard2", json!({}));
    ifs.apply(with_name("Wireguard2", "nwg2"));
    let m = ifs.snapshot(Duration::MAX).await.unwrap();
    assert_eq!(f.gets("/rci/show/interface"), 2);
    assert!(!resolver_asked(&f, "Wireguard2"), "{:?}", f.posts());
    assert_eq!(ifs.kernel_name(&m["Wireguard2"]).as_deref(), Some("nwg2"));
    // Контроль фейка: id без имени из хука резолвер спрашивает.
    assert!(resolver_asked(&f, "OpkgTun10"));
}

#[tokio::test]
async fn rci_b17_hook_echo_name_does_not_block_resolver() {
    let f = crate::testutil::FakeNdms::start(KN1810).await;
    let d = TmpDir::new("ifaces");
    let ifs = on_fake(&f, &d).await;
    ifs.snapshot(Duration::MAX).await.unwrap();
    f.set_iface("Wireguard2", json!({}));
    f.set_iface("Wireguard3", json!({}));
    ifs.apply(with_name("Wireguard2", "Wireguard2"));
    ifs.apply(with_name("Wireguard3", "Nwg3"));
    ifs.snapshot(Duration::MAX).await.unwrap();
    assert!(resolver_asked(&f, "Wireguard2"), "эхо id не запомнено");
    assert!(resolver_asked(&f, "Wireguard3"), "не тот набор символов не запомнен");
}
// Имя из хука, пришедшего во время списка, переживает этот список (он снят до хука и
// записи ещё не видит). Мутация: `retain` только по карте списка → резолвер спрошен, красный.
#[tokio::test(start_paused = true)]
async fn rci_b17_hook_name_during_flight_survives_list() {
    use crate::testutil::Reply;
    let f = crate::testutil::FakeNdms::start(KN1810).await;
    let d = TmpDir::new("ifaces");
    let ifs = on_fake(&f, &d).await;
    ifs.snapshot(Duration::MAX).await.unwrap();
    // Полёт держит резолвер нового Wireguard3.
    f.set_iface("Wireguard3", json!({}));
    f.rule("Wireguard3", Reply::Delay(Duration::from_secs(10), Box::new(Reply::Ok)));
    ifs.mark_dirty();
    let list = tokio::spawn({
        let ifs = ifs.clone();
        async move { ifs.snapshot(Duration::MAX).await.map(|m| m.contains_key("Wireguard2")) }
    });
    while f.gets("/rci/show/interface") < 2 {
        tokio::task::yield_now().await;
    }
    f.set_iface("Wireguard2", json!({}));
    ifs.apply(with_name("Wireguard2", "nwg2"));
    assert!(!list.await.unwrap().unwrap(), "список снят до записи");
    let m = ifs.snapshot(Duration::MAX).await.unwrap();
    assert_eq!(f.gets("/rci/show/interface"), 3);
    assert!(!resolver_asked(&f, "Wireguard2"), "{:?}", f.posts());
    std::fs::create_dir(d.join("nwg2")).unwrap();
    assert_eq!(ifs.kernel_name(&m["Wireguard2"]).as_deref(), Some("nwg2"));
}
