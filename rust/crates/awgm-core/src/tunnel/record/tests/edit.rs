//! Создание, правка и удаление записей.

use super::*;

// Мутация: без проверки занятости → вторая create затирает первую, красный.
#[tokio::test]
async fn storage_b5_create_refuses_existing_id() {
    let dir = TmpDir::new("t3-b5");
    let p = dir.join("core.json");
    let h = store::load::<CoreData>(p.clone(), CORE_SCHEMA, |m| crate::log::warn(m)).unwrap();
    h.update(|d| create(d, id("t-aaaaaa"), new("first"), None, 1)).await.unwrap();
    let before = std::fs::read(&p).unwrap();
    let r = h.update(|d| create(d, id("t-aaaaaa"), new("second"), None, 2)).await;
    assert!(matches!(r, Err(UpdateError::Rejected(RecordError::Exists(ref i))) if *i == id("t-aaaaaa")), "{r:?}");
    assert_eq!(std::fs::read(&p).unwrap(), before);
    assert_eq!(h.get().tunnels.get(&id("t-aaaaaa")).unwrap().name(), "first");
}

fn owned_all(d: &mut CoreData, i: &TunnelId) {
    set_enabled(d, i, true).unwrap();
    set_link(d, i, Some(link())).unwrap();
    set_endpoint_route(d, i, Some(route())).unwrap();
    set_creating(d, i, Some("OpkgTun4".into())).unwrap();
    set_dns(d, i, vec!["10.0.0.1".parse().unwrap()]).unwrap();
    set_stale(d, i, true).unwrap();
}

// Приёмка задачи 17: allowedIps — адрес сети и каноничный IPv6 при приёме записи
// (создание и правка): запись, NDMS и дамп ядра сравниваются равными. Мутация: без
// нормализации → красный.
#[test]
fn tunnels_record_allowed_ips_normalised() {
    let i = id("t-aaaaaa");
    let mut d = CoreData::default();
    let mut c = new("x");
    c.peer.allowed_ips = vec!["10.0.0.2/24".into(), "fd00:0250::1/64".into(), "0.0.0.0/0".into()];
    create(&mut d, i.clone(), c, None, 7).unwrap();
    assert_eq!(d.tunnels.get(&i).unwrap().peer().allowed_ips, ["10.0.0.0/24", "fd00:250::/64", "0.0.0.0/0"]);
    let p = d.tunnels.get(&i).unwrap().peer().clone();
    let pe = PeerEdit {
        public_key: p.public_key,
        preshared_key: None,
        endpoint: p.endpoint,
        allowed_ips: vec!["192.168.77.1/16".into(), "fd00:0250::/64".into(), "10.1.2.3/32".into()],
        persistent_keepalive: None,
    };
    edit(&mut d, &i, TunnelEdit { peer: Some(pe), ..TunnelEdit::default() }, None).unwrap();
    assert_eq!(d.tunnels.get(&i).unwrap().peer().allowed_ips, ["192.168.0.0/16", "fd00:250::/64", "10.1.2.3/32"]);
}

// Мутация: edited сбрасывает `owned`/`enabled` → красный.
#[test]
fn storage_b12_edit_touches_only_editable() {
    let i = id("t-aaaaaa");
    let mut d = CoreData::default();
    // NativeWg — не значение по умолчанию: подмена `backend` в правке видна.
    create(&mut d, i.clone(), TunnelCreate { backend: Backend::NativeWg, ..new("x") }, None, 7).unwrap();
    owned_all(&mut d, &i);
    let before = d.tunnels.get(&i).unwrap().clone();
    // `default_route` у nativewg запрещён (R4); его правка — в tunnels_r4_….
    edit(&mut d, &i, TunnelEdit { default_route: None, ..full_edit() }, None).unwrap();
    let t = d.tunnels.get(&i).unwrap();
    assert!(t.enabled());
    assert_eq!(t.link().map(|l| (l.backend(), l.ndms(), l.kernel())), Some((Backend::Kernel, "OpkgTun3", "opkgtun3")));
    assert_eq!(t.endpoint_route(), Some(&route()));
    assert_eq!(t.creating(), Some("OpkgTun4"));
    assert_eq!(t.dns_set(), before.dns_set());
    assert!(t.stale());
    assert_eq!(t.backend(), before.backend());
    assert_eq!(t.created_at, before.created_at);
    // Правимые — новые.
    assert_eq!(t.name(), "renamed");
    assert_eq!(t.wan(), &WanRef::Iface("PPPoE0".into()));
    assert_eq!(t.interface().mtu, 1280);
    assert_eq!(t.interface().private_key, KEY_C);
    assert_eq!(t.peer().endpoint, "[2001:db8::1]:443");
    assert_eq!(t.peer().persistent_keepalive, None);
    assert_eq!(t.check(), &CheckSettings { interval_sec: 60, ..CheckSettings::default() });
}

// Р14: правка kernel помнит, с чем устройство работает: первую из двух подряд; вернулась к ней —
// забыто. Туннелю без записи помнить нечего; имя и WAN перезапуска kernel не просят, а nativewg MTU ставит на
// ходу. Мутация: помнится последняя / у nativewg любая правка / у выключенного нет → красный.
#[test]
fn tunnels_r14_edit_remembers_working_config() {
    let i = id("t-aaaaaa");
    let mtu = |d: &CoreData, mtu| {
        let i = d.tunnels.get(&i).unwrap().interface().clone();
        let e = InterfaceEdit { private_key: None, addresses: i.addresses, mtu, dns: i.dns, awg: i.awg };
        TunnelEdit { interface: Some(e), ..TunnelEdit::default() }
    };
    for (backend, linked) in [(Backend::Kernel, true), (Backend::Kernel, false), (Backend::NativeWg, true)] {
        let mut d = CoreData::default();
        create(&mut d, i.clone(), TunnelCreate { backend, ..new("x") }, None, 7).unwrap();
        if linked {
            set_link(&mut d, &i, Some(link())).unwrap();
        }
        let was = d.tunnels.get(&i).unwrap().config();
        let wan = (backend == Backend::Kernel).then(|| WanRef::Iface("PPPoE0".into()));
        let rest = TunnelEdit { name: Some("renamed".into()), wan, ..TunnelEdit::default() };
        edit(&mut d, &i, rest, None).unwrap();
        assert_eq!(d.tunnels.get(&i).unwrap().owned.working, None);
        for m in [1300, 1290] {
            let e = mtu(&d, m);
            edit(&mut d, &i, e, None).unwrap();
        }
        let want = (backend == Backend::Kernel && linked).then(|| Box::new(was));
        let t = d.tunnels.get(&i).unwrap();
        assert_eq!((&t.owned.working, t.restart_pending()), (&want, false));
        set_enabled(&mut d, &i, true).unwrap();
        assert_eq!(d.tunnels.get(&i).unwrap().restart_pending(), want.is_some());
        let e = mtu(&d, 1420);
        edit(&mut d, &i, e, None).unwrap();
        assert_eq!(d.tunnels.get(&i).unwrap().owned.working, None);
    }
}

// R092: nativewg помнит прежнюю запись вместе с самой правкой, если сменились сервер, ключ пира или WAN; две
// подряд — первую; вернули — забыто, а следующая смена не сервера памяти не заводит. Записи NDMS нет —
// забыто. Мутация: не пишется / помнится последняя / без WAN или без ключа / снос записи не забывает → красный.
#[test]
fn tunnels_r092_edit_remembers_old_server() {
    let i = id("t-aaaaaa");
    let peer = |f: fn(&mut PeerEdit)| {
        let mut p = PeerEdit {
            public_key: KEY_A.into(),
            preshared_key: None,
            endpoint: "192.0.2.1:51820".into(),
            allowed_ips: vec!["0.0.0.0/0".into()],
            persistent_keepalive: None,
        };
        f(&mut p);
        TunnelEdit { peer: Some(p), ..TunnelEdit::default() }
    };
    let wan = |w| TunnelEdit { wan: Some(w), ..TunnelEdit::default() };
    let changes = [peer(|p| p.endpoint = "192.0.2.7:1".into()), peer(|p| p.public_key = KEY_C.into()), wan(WanRef::Iface("PPPoE0".into()))];
    for e in changes {
        let mut d = CoreData::default();
        create(&mut d, i.clone(), TunnelCreate { backend: Backend::NativeWg, ..new("x") }, None, 7).unwrap();
        let run = |d: &mut CoreData, e| edit(d, &i, e, None).unwrap();
        let working = |d: &CoreData| d.tunnels.get(&i).unwrap().owned.working.clone();
        run(&mut d, peer(|_| {}));
        run(&mut d, wan(WanRef::Auto));
        set_link(&mut d, &i, Some(link())).unwrap();
        let was = Some(Box::new(d.tunnels.get(&i).unwrap().config()));
        run(&mut d, e.clone());
        assert_eq!(working(&d), was, "{e:?}");
        run(&mut d, peer(|p| (p.endpoint, p.public_key) = ("192.0.2.8:1".into(), KEY_C.into())));
        assert_eq!(working(&d), was, "{e:?}");
        run(&mut d, peer(|_| {}));
        run(&mut d, wan(WanRef::Auto));
        run(&mut d, peer(|p| p.persistent_keepalive = Some("9".into())));
        assert_eq!(working(&d), None, "{e:?}");
        run(&mut d, e.clone());
        set_link(&mut d, &i, None).unwrap();
        assert_eq!(working(&d), None, "{e:?}");
    }
}

// Мутация: edit заменяет запись целиком (owned из правки, а не из текущей) → красный.
#[tokio::test]
async fn storage_b3_edit_keeps_owned_set_between_read_and_write() {
    for link_first in [true, false] {
        let dir = TmpDir::new("t3-b3");
        let p = dir.join("core.json");
        let h = store::load::<CoreData>(p.clone(), CORE_SCHEMA, |m| crate::log::warn(m)).unwrap();
        let i = id("t-aaaaaa");
        h.update(move |d| create(d, i, new("x"), None, 1)).await.unwrap();
        let i = id("t-aaaaaa");
        let set = {
            let i = i.clone();
            move |d: &mut CoreData| set_link(d, &i, Some(link()))
        };
        let ed = {
            let i = i.clone();
            move |d: &mut CoreData| edit(d, &i, full_edit(), None)
        };
        if link_first {
            h.update(set).await.unwrap();
            h.update(ed).await.unwrap();
        } else {
            h.update(ed).await.unwrap();
            h.update(set).await.unwrap();
        }
        let on_disk: CoreData = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        let t = on_disk.tunnels.get(&i).unwrap();
        assert_eq!(t.link(), Some(&link()), "link_first={link_first}");
        assert_eq!(t.name(), "renamed", "link_first={link_first}");
    }
}

#[test]
fn storage_b11_remove_refuses_parent_with_children() {
    let mut d = with(&["t-aaaaaa"]);
    create(&mut d, id("t-bbbbbb"), child("b", "t-aaaaaa"), None, 2).unwrap();
    create(&mut d, id("t-cccccc"), child("c", "t-aaaaaa"), None, 3).unwrap();
    let r = remove(&mut d, &id("t-aaaaaa"));
    assert_eq!(
        r,
        Err(RecordError::HasChildren { id: id("t-aaaaaa"), children: vec![id("t-bbbbbb"), id("t-cccccc")] })
    );
    assert_eq!(d.tunnels.len(), 3);
    remove(&mut d, &id("t-bbbbbb")).unwrap();
    remove(&mut d, &id("t-cccccc")).unwrap();
    remove(&mut d, &id("t-aaaaaa")).unwrap();
    assert_eq!(d.tunnels.len(), 0);
}

#[tokio::test]
async fn storage_core_json_with_tunnels_roundtrip() {
    let dir = TmpDir::new("t3-rt");
    let p = dir.join("core.json");
    let mut d = with(&["t-aaaaaa", "t-bbbbbb"]);
    owned_all(&mut d, &id("t-bbbbbb"));
    std::fs::write(&p, json(&d)).unwrap();
    let h = store::load::<CoreData>(p.clone(), CORE_SCHEMA, |m| crate::log::warn(m)).unwrap();
    assert_eq!(*h.get(), d);
    // Пустой `owned` не пишется; заполненный — пишется.
    let v: serde_json::Value = serde_json::from_slice(&json(&d)).unwrap();
    assert!(v["tunnels"]["t-aaaaaa"].get("owned").is_none(), "{v}");
    assert_eq!(v["tunnels"]["t-bbbbbb"]["owned"]["link"]["ndms"], "OpkgTun3");
    assert_eq!(v["tunnels"]["t-aaaaaa"]["wan"], "auto");
    assert_eq!(v["tunnels"]["t-aaaaaa"]["backend"], "kernel");

    let mut v = v;
    v["tunnels"]["t-aaaaaa"]["bogusField"] = serde_json::json!(1);
    std::fs::write(&p, serde_json::to_vec_pretty(&v).unwrap()).unwrap();
    let r = store::load::<CoreData>(p.clone(), CORE_SCHEMA, |m| crate::log::warn(m));
    assert!(matches!(&r, Err(StoreError::Parse { msg, .. }) if msg.contains("bogusField")), "{:?}", r.err());
}

#[test]
fn storage_record_not_found_for_missing_id() {
    let mut d = with(&["t-aaaaaa"]);
    let before = d.clone();
    let m = id("t-zzzzzz");
    let nf = Err(RecordError::NotFound(m.clone()));
    assert_eq!(edit(&mut d, &m, full_edit(), None), nf);
    assert_eq!(set_enabled(&mut d, &m, true), nf);
    assert_eq!(remove(&mut d, &m), nf);
    assert_eq!(set_link(&mut d, &m, Some(link())), nf);
    assert_eq!(set_creating(&mut d, &m, Some("OpkgTun4".into())), nf);
    assert_eq!(set_endpoint_route(&mut d, &m, Some(route())), nf);
    assert_eq!(set_dns(&mut d, &m, vec!["10.0.0.1".parse().unwrap()]), nf);
    assert_eq!(d, before);
}

// Мутация: отсутствующий ключ затирается пустым → красный.
#[test]
fn storage_r21_edit_without_keys_keeps_them() {
    let i = id("t-aaaaaa");
    let mut d = with(&["t-aaaaaa"]);
    let mut e = full_edit();
    e.interface.as_mut().unwrap().private_key = None;
    e.peer.as_mut().unwrap().preshared_key = None;
    edit(&mut d, &i, e, None).unwrap();
    let t = d.tunnels.get(&i).unwrap();
    assert_eq!(t.interface().mtu, 1280);
    assert_eq!(t.interface().private_key, KEY_A);
    assert_eq!(t.peer().preshared_key.as_deref(), Some(KEY_C));
    let mut e = full_edit();
    e.peer.as_mut().unwrap().preshared_key = Some(String::new());
    edit(&mut d, &i, e, None).unwrap();
    assert_eq!(d.tunnels.get(&i).unwrap().peer().preshared_key, None);
}

// R092: отвергнутая правка nativewg — прежняя конфигурация с привязкой переживает запись в файл, прочее в
// записи нынешнее; правка, вернувшая всё, снимает ожидание, вернувшая не всё — нет. У kernel привязки в
// ней нет: она меняется без перезапуска. Мутация: WAN не помнится / пишется и у kernel → красный.
#[test]
fn tunnels_r092_old_config_with_wan_survives_restart() {
    let i = id("t-aaaaaa");
    for backend in [Backend::NativeWg, Backend::Kernel] {
        let native = backend == Backend::NativeWg;
        let mut d = CoreData::default();
        create(&mut d, i.clone(), TunnelCreate { backend, ..new("x") }, None, 7).unwrap();
        let old = d.tunnels.get(&i).unwrap().clone();
        let wan = |w: WanRef| TunnelEdit { wan: Some(w), ..TunnelEdit::default() };
        edit(&mut d, &i, TunnelEdit { default_route: None, ..full_edit() }, None).unwrap();
        set_working(&mut d, &i, Some(old.config())).unwrap();
        let text = serde_json::to_string(&d).unwrap();
        assert_eq!(text.contains(r#""wan":"auto""#), native, "{text}");
        let mut d: CoreData = serde_json::from_str(&text).unwrap();
        let t = d.tunnels.get(&i).unwrap().on_router();
        let want = Tunnel { name: "renamed".into(), check: d.tunnels.get(&i).unwrap().check.clone(), ..old.clone() };
        assert_eq!(t, native.then_some(want));

        let p = old.peer().clone();
        let i0 = old.interface().clone();
        let back = TunnelEdit {
            interface: Some(InterfaceEdit { private_key: Some(i0.private_key), addresses: i0.addresses, mtu: i0.mtu, dns: i0.dns, awg: i0.awg }),
            peer: Some(PeerEdit {
                public_key: p.public_key,
                preshared_key: p.preshared_key,
                endpoint: p.endpoint,
                allowed_ips: p.allowed_ips,
                persistent_keepalive: p.persistent_keepalive,
            }),
            ..TunnelEdit::default()
        };
        edit(&mut d, &i, back, None).unwrap();
        assert_eq!(d.tunnels.get(&i).unwrap().working_peer().is_some(), native);
        edit(&mut d, &i, wan(WanRef::Auto), None).unwrap();
        assert_eq!(d.tunnels.get(&i).unwrap().working_peer(), None);
    }
}
