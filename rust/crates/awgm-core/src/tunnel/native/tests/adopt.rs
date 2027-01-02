//! Перенацеливание, приём оставшегося и смена WAN.

use super::*;
use super::edit::allow_no_b;

#[tokio::test]
async fn tunnels_native_retarget_sets_endpoint_and_connect() {
    let x = linked(tun_with(|_| {}), LABEL, "running").await;
    let ep: SocketAddr = "192.0.2.9:51820".parse().unwrap();
    assert_eq!(retarget(&x.w, &x.id, ep, Some("PPPoE0")).await.result, Ok(()));
    let want = json!([
        peer_b(json!({"key": KEY, "endpoint": {"address": "192.0.2.9:51820"}})),
        peer_b(json!({"key": KEY, "connect": {"via": "PPPoE0"}})),
    ]);
    assert_eq!(x.posts(), vec![want]);
    assert!(x.rec.lines().is_empty());
    let ep: SocketAddr = "[2001:db8::9]:51820".parse().unwrap();
    assert_eq!(retarget(&x.w, &x.id, ep, None).await.result, Ok(()));
    assert_eq!(x.rec.lines(), vec![format!("{WG} set {K} peer {KEY} endpoint [2001:db8::9]:51820")]);
}

#[tokio::test]
async fn tunnels_q6_ensure_record_refused_without_release() {
    let mut x = fresh(tun_with(|_| {})).await;
    x.w.release = Some(Release { fw: Firmware { major: 5, minor: 2 }, stage: 'A', build: 10, model: "KN-1810".into() });
    let r = super::ensure_record(&x.w, &x.id, None, &mut None).await;
    assert!(matches!(r.result, Err(Reason::Unsupported(_))), "{:?}", r.result);
    assert!(x.posts().is_empty());
    x.w.release = None;
    let r = super::ensure_record(&x.w, &x.id, None, &mut None).await;
    assert!(matches!(r.result, Err(Reason::Unsupported(_))), "{:?}", r.result);
    assert_eq!(r.sent, Sent::default());
    // Запись уже есть — проверки прошивки нет.
    let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
    assert_eq!(super::ensure_record(&x.w, &x.id, None, &mut None).await.result, Ok(()));
}

pub(super) fn edit_iface(old: &Tunnel, f: impl FnOnce(&mut record::InterfaceEdit)) -> TunnelEdit {
    let i = old.interface();
    let mut e = record::InterfaceEdit {
        private_key: None,
        addresses: i.addresses.clone(),
        mtu: i.mtu,
        dns: i.dns.clone(),
        awg: i.awg.clone(),
    };
    f(&mut e);
    TunnelEdit { interface: Some(e), ..TunnelEdit::default() }
}

// Мутация: без поиска своей метки в списке → импорт второй записи, красный. Поиск —
// только у старта: при создании туннеля списка нет (П3).
#[tokio::test]
async fn tunnels_r22_native_labelled_leftover_adopted_without_import() {
    let x = fresh(tun_with(|_| {})).await;
    x.f.set_iface("Wireguard5", json!({"description": LABEL}));
    x.f.rule("\"name\":\"Wireguard5\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"nwg5"}}}"#));
    std::fs::create_dir_all(x.w.sysfs.join("nwg5")).unwrap();
    let r = x.ensure_resume().await;
    assert_eq!((r.result, x.t().stale()), (Ok(()), false));
    assert!(!x.posts().iter().any(is_import), "{:?}", x.posts());
    assert_eq!(x.t().link().map(|l| (l.ndms(), l.kernel())), Some(("Wireguard5", "nwg5")));
    // Чужая метка — не своя: импорт.
    let x = fresh(tun_with(|_| {})).await;
    x.f.set_iface("Wireguard5", json!({"description": "tun [awgm:t-bbbbbb]"}));
    assert_eq!(x.ensure_resume().await.result, Ok(()));
    assert!(x.posts().iter().any(is_import));
    assert_eq!(x.t().link().map(|l| l.ndms().to_owned()), Some(N.into()));
}

// R092: ядро упало между меткой импорта и `link`, и до старта сменили сервер и ключи: принятая запись
// применяется целиком, пир импорта снят. Отвергнуто — старта нет, запись помечена. Мутация: приём без
// полного применения → два пира и прежний ключ интерфейса, красный.
#[tokio::test]
async fn tunnels_r092_leftover_of_import_gets_new_server() {
    for ok in [true, false] {
        let x = fresh(tun_with(|_| {})).await;
        x.f.set_iface(N, iface_of(LABEL, "disabled"));
        x.f.rule(&format!(r#""name":"{N}""#), Reply::Raw(r#"{"show":{"interface":{"system-name":"nwg2"}}}"#));
        std::fs::create_dir_all(x.w.sysfs.join(K)).unwrap();
        x.f.set_peer(N, KEY, "192.0.2.1");
        if !ok {
            x.f.rule("private-key", Reply::Status("nope"));
        }
        x.edit(|p| (p.public_key, p.endpoint) = (NEW_KEY.into(), "192.0.2.7:2408".into())).await;
        let r = x.start(None).await.result;
        assert_eq!((r.is_ok(), x.t().stale(), x.t().link().is_some()), (ok, !ok, true), "{r:?}");
        if ok {
            assert_eq!(x.f.peers(N), [(NEW_KEY.into(), "192.0.2.7".into())]);
            assert!(x.posts().iter().any(|p| p.to_string().contains("private-key")));
        }
    }
}

// Мутация: резолв и endpoint при прежнем ключе → `Dns`, красный.
#[tokio::test]
async fn tunnels_r2_native_edit_same_key_no_endpoint_no_dns() {
    let x = linked(tun_with(|c| c.peer.endpoint = "vpn.example.com:51820".into()), LABEL, "running").await;
    let old = x.edit(|p| p.allowed_ips = vec!["10.0.0.0/8".into()]).await;
    let r = apply_edit(&x.w, &x.id, &old).await;
    assert_eq!(r.result.map(drop), Ok(()));
    let b = x.posts()[0].clone();
    let want = peer_b(json!({"key": KEY, "allow-ips": [{"address": "10.0.0.0", "mask": "255.0.0.0"}], "keepalive-interval": {"no": true}}));
    assert_eq!(b, json!([want, allow_no_b("0.0.0.0", "0.0.0.0")]));
}

// Мутация: без `clear_ipv6` при снятии последнего IPv6 → красный.
#[tokio::test]
async fn tunnels_r5_native_edit_removing_ipv6_clears_it() {
    let x = linked(tun_with(|c| c.interface.addresses = vec!["10.0.0.2/32".into(), "fd00::2/128".into()]), LABEL, "running").await;
    let old = x.t();
    let e = edit_iface(&old, |e| e.addresses = vec!["10.0.0.2/32".into()]);
    x.owned(move |d, id| record::edit(d, id, e, None)).await;
    assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), Ok(()));
    let b = x.posts()[0].as_array().unwrap().clone();
    assert!(b.contains(&iface_b(json!({"ipv6": {"address": [{"no": true}]}}))), "{b:?}");
    // IPv6 остался (сменился) — замена, без отдельного снятия.
    let x = linked(tun_with(|c| c.interface.addresses = vec!["10.0.0.2/32".into(), "fd00::2/128".into()]), LABEL, "running").await;
    let old = x.t();
    let e = edit_iface(&old, |e| e.addresses = vec!["10.0.0.2/32".into(), "fd00::3/128".into()]);
    x.owned(move |d, id| record::edit(d, id, e, None)).await;
    assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), Ok(()));
    let b = x.posts()[0].as_array().unwrap().clone();
    assert!(!b.contains(&iface_b(json!({"ipv6": {"address": [{"no": true}]}}))), "{b:?}");
}

// Мутация: без проверки намерения до импорта → POST импорта, красный.
#[tokio::test]
async fn tunnels_m2_native_withdrawn_before_import() {
    let x = fresh(tun_with(|_| {})).await;
    x.owned(|d, id| record::set_enabled(d, id, false)).await;
    let r = x.start(None).await;
    assert_eq!(r.result, Ok(Started::Withdrawn));
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    assert!(x.t().link().is_none());
}

// Мутация: `wg set` и у выключенной → красный.
#[tokio::test]
async fn tunnels_m3_native_retarget_v6_wg_set_only_when_running() {
    let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
    let ep: SocketAddr = "[2001:db8::9]:51820".parse().unwrap();
    assert_eq!(retarget(&x.w, &x.id, ep, None).await.result, Ok(()));
    assert!(x.rec.lines().is_empty(), "{:?}", x.rec.lines());
    assert_eq!(x.posts().len(), 1);
}

// Приёмка (стенд KN-1810): прежний сеанс после смены WAN молчал 16 с — пир ставится заново, как при
// смене сервера, на прежний адрес: имя не разрешается, а правка проходит. Выключенной записи
// сеанс терять нечего — ей одна привязка (B18). Мутация: только `connect` у поднятой / резолв вместо известного
// адреса / пир и у выключенной / выключенной ничего → красный.
#[tokio::test]
async fn tunnels_m4_native_wan_change_updates_connect() {
    let ep: SocketAddr = "192.0.2.9:51820".parse().unwrap();
    for conf in ["running", "disabled"] {
        let x = linked(tun_with(|c| c.peer.endpoint = "vpn.example.com:51820".into()), LABEL, conf).await;
        // И обратно на «любой WAN».
        for (wan, connect) in [(WanRef::Iface("PPPoE0".into()), json!({"via": "PPPoE0"})), (WanRef::Auto, json!(true))] {
            x.f.clear();
            let old = x.edit_with(move |e, _| e.wan = Some(wan)).await;
            let r = super::super::apply_edit(&x.w, &x.id, &old, &x.t(), Some(ep), None, false).await.result;
            if conf == "disabled" {
                assert_eq!((r, x.posts()), (Ok(None), vec![json!([peer_b(json!({"key": KEY, "connect": connect}))])]));
                continue;
            }
            assert_eq!(r, Ok(Some(ep)));
            let new = json!({"key": KEY, "endpoint": {"address": "192.0.2.9:51820"}});
            let batch = [json!({"key": KEY, "no": true}), new, json!({"key": KEY, "connect": connect})].map(peer_b);
            let nets = json!({"key": KEY, "allow-ips": [{"address": "0.0.0.0", "mask": "0.0.0.0"}]});
            assert_eq!(x.posts(), [json!(batch), json!([peer_b(nets)])]);
        }
        assert!(x.rec.lines().is_empty(), "{:?}", x.rec.lines());
    }
}
