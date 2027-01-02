//! Правка endpoint и повторное применение пира.

use super::*;
use super::adopt::edit_iface;

// Мутация: адрес прежнего сервера вместо нового при смене и сервера, и WAN → красный.
#[tokio::test]
async fn tunnels_edit_endpoint_and_wan_resolves_new_server() {
    let x = linked(tun_with(|_| {}), LABEL, "running").await;
    let old = x
        .edit_with(|e, p| {
            e.wan = Some(WanRef::Iface("PPPoE0".into()));
            p.endpoint = "192.0.2.7:2408".into();
        })
        .await;
    let r = super::super::apply_edit(&x.w, &x.id, &old, &x.t(), Some("192.0.2.9:51820".parse().unwrap()), None, false).await.result;
    assert_eq!(r, Ok(Some("192.0.2.7:2408".parse().unwrap())));
    assert!(x.posts()[0].to_string().contains("192.0.2.7:2408"), "{:?}", x.posts());
}

// Смена сервера у прежнего ключа: пир снят и поставлен заново — сеанс с прежним сервером не
// переживает правку. PSK — из записи: он ушёл вместе с пиром. Сети и keepalive — вторым запросом,
// он уходит и без keepalive; у лежащей записи — тем же батчем: ждать нечего, а ядро может упасть
// между запросами. Мутация: без `peer no` / PSK `Keep` / без `connect` / сети или keepalive в
// батче у поднятой / вторым запросом у лежащей / сети только при keepalive → красный.
#[tokio::test]
async fn tunnels_edit_endpoint_same_key_renews_peer() {
    for (conf, wan, connect, ka) in [
        ("running", WanRef::Auto, json!(true), Some("25")),
        ("running", WanRef::Auto, json!(true), None),
        ("disabled", WanRef::Iface("PPPoE0".into()), json!({"via": "PPPoE0"}), Some("25")),
    ] {
        let x = linked(
            tun_with(|c| {
                c.peer.preshared_key = Some(PSK.into());
                c.peer.allowed_ips = vec!["10.250.250.0/24".into()];
                c.peer.persistent_keepalive = ka.map(Into::into);
                c.wan = wan;
            }),
            LABEL,
            conf,
        )
        .await;
        let old = x
            .edit(|p| {
                p.endpoint = "192.0.2.7:2408".into();
                p.allowed_ips = vec!["10.1.0.0/16".into()];
            })
            .await;
        let r = apply_edit(&x.w, &x.id, &old).await;
        assert_eq!(r.result, Ok(Some("192.0.2.7:2408".parse().unwrap())), "{conf}");
        let new = json!({"key": KEY, "preshared-key": PSK, "endpoint": {"address": "192.0.2.7:2408"}});
        let batch = [json!({"key": KEY, "no": true}), new, json!({"key": KEY, "connect": connect})].map(peer_b);
        let mut nets = json!({"key": KEY, "allow-ips": [{"address": "10.1.0.0", "mask": "255.255.0.0"}]});
        if ka.is_some() {
            nets["keepalive-interval"] = json!({"interval": 25});
        }
        let nets = peer_b(nets);
        let want = if conf == "running" { vec![json!(batch), json!([nets])] } else { vec![json!([&batch[..], &[nets]].concat())] };
        assert_eq!(x.posts(), want, "{conf}");
        // Адрес IPv4 ставит NDMS.
        assert!(x.rec.lines().is_empty(), "{:?}", x.rec.lines());
    }
}

pub(super) const PEERS: &str = "/rci/show/interface/wireguard2/wireguard/peer";

/// Запросы шага к пиру по порядку: запись или чтение адреса.
pub(super) fn peer_reqs(f: &FakeNdms) -> Vec<&'static str> {
    let one = |r: &crate::testutil::Req| match r.method.as_str() {
        "GET" => (r.path == PEERS).then_some("read"),
        _ => (r.body.is_array() && keep(&r.body)).then_some("write"),
    };
    f.requests().iter().filter_map(one).collect()
}

// Новый сервер по IPv6: в батче заглушка; отказ `wg set` — отказ правки. Мутация: в батче IPv6 /
// отказ не в счёт → красный.
#[tokio::test]
async fn tunnels_edit_endpoint_to_v6_renews_peer_then_wg_set() {
    for wg_ok in [true, false] {
        let x = linked(tun_with(|_| {}), LABEL, "running").await;
        if !wg_ok {
            x.rec.rule("endpoint", Run::Fail);
        }
        let old = x.edit(|p| p.endpoint = "[2001:db8::7]:2408".into()).await;
        assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.is_ok(), wg_ok);
        let posts = x.posts();
        let b = posts[0].as_array().unwrap();
        assert_eq!(b[0], peer_b(json!({"key": KEY, "no": true})), "{b:?}");
        assert_eq!(b[1], peer_b(json!({"key": KEY, "endpoint": {"address": "127.0.0.1:1"}})), "{b:?}");
        assert_eq!(b[2], peer_b(json!({"key": KEY, "connect": true})), "{b:?}");
        assert_eq!(x.rec.lines(), vec![format!("{WG} set {K} peer {KEY} endpoint [2001:db8::7]:2408")]);
        assert_eq!(posts.len(), 2, "{posts:?}");
    }
}

// Приёмка (стенд KN-1810): `allow-ips` и новое значение keepalive пишут пиру заглушку заново —
// правка полей пира с IPv6-сервером кончается `wg set` прежнего адреса, и при отказе батча: он мог
// примениться частью. Имя и лежащая запись адреса не трогают, новому серверу прежний адрес не
// нужен. Мутация: без `wg set` / до батча / только при успехе / при любой правке / у лежащей / у
// нового пира / и для IPv4 → красный.
#[tokio::test]
async fn tunnels_edit_of_peer_fields_restores_v6_endpoint() {
    type Edit = fn(&mut TunnelEdit, &mut PeerEdit);
    let cases: [(Edit, &str, bool, bool); 7] = [
        (|_, p| p.persistent_keepalive = Some("25".into()), "running", true, true),
        (|_, p| p.allowed_ips = vec!["10.0.0.0/8".into()], "running", true, true),
        (|_, p| p.preshared_key = Some(PSK.into()), "running", true, true),
        (|_, p| p.persistent_keepalive = Some("25".into()), "running", false, true),
        (|_, p| p.persistent_keepalive = Some("25".into()), "disabled", true, false),
        (|_, p| p.endpoint = "192.0.2.7:2408".into(), "running", true, false),
        (|e, _| e.name = Some("other".into()), "running", true, false),
    ];
    for (n, (f, conf, ok, set)) in cases.into_iter().enumerate() {
        let x = linked(tun_with(|c| c.peer.endpoint = "vpn.example.com:51820".into()), LABEL, conf).await;
        if !ok {
            x.f.rule("keepalive", Reply::Status("nope"));
        }
        let sent = Arc::new(AtomicUsize::new(0));
        let (seen, fake) = (sent.clone(), x.f.clone());
        x.rec.rule("endpoint", Run::Call(Box::new(move || seen.store(peer_reqs(&fake).len(), Ordering::SeqCst))));
        let old = x.edit_with(f).await;
        let v6 = "[2001:db8::7]:51820".parse().unwrap();
        assert_eq!(super::super::apply_edit(&x.w, &x.id, &old, &x.t(), Some(v6), None, false).await.result.is_ok(), ok, "{n}");
        let want: Vec<String> = set.then(|| format!("{WG} set {K} peer {KEY} endpoint {v6}")).into_iter().collect();
        assert_eq!(x.rec.lines(), want, "{n}");
        assert_eq!(sent.load(Ordering::SeqCst), usize::from(set), "{n}: после батча");
    }
}

// Полное применение кончается `wg set` известного IPv6-адреса, и при отказе батча. Пира в
// устройстве нет — `wg set` завёл бы его мимо NDMS; адрес IPv4 держит сам NDMS. Мутация: без
// `wg set` / до батча / только при успехе / без проверки пира / и для IPv4 → красный.
#[tokio::test]
async fn tunnels_reapply_restores_v6_endpoint_of_live_peer() {
    let stat = |k| PeerStat { public_key: k, endpoint: None, last_handshake: None, rx: 0, tx: 0, allowed_ips: vec![] };
    const V6: &str = "[2001:db8::7]:51820";
    for (ok, live, at, set) in [
        (true, [0; 32], V6, true),
        (false, [0; 32], V6, true),
        (true, [7; 32], V6, false),
        (true, [0; 32], "192.0.2.7:51820", false),
    ] {
        let mut x = linked(tun_with(|_| {}), LABEL, "running").await;
        let wg = Arc::new(FakeWg::default());
        wg.set(K, vec![stat(live)]);
        x.w.wg = wg;
        if !ok {
            x.f.rule("description", Reply::Status("nope"));
        }
        let sent = Arc::new(AtomicUsize::new(0));
        let (seen, fake) = (sent.clone(), x.f.clone());
        x.rec.rule("endpoint", Run::Call(Box::new(move || seen.store(peer_reqs(&fake).len(), Ordering::SeqCst))));
        assert_eq!(super::reapply(&x.w, &x.id, &x.t(), Some(at.parse().unwrap()), None).await.result.is_ok(), ok);
        let want: Vec<String> = set.then(|| format!("{WG} set {K} peer {KEY} endpoint {at}")).into_iter().collect();
        assert_eq!(x.rec.lines(), want, "{ok} {live:?}");
        assert_eq!(sent.load(Ordering::SeqCst), usize::from(set), "после батча");
    }
}

// Сервер и WAN одной правкой: `connect` один, по новой привязке. Мутация: `connect` ещё и
// за смену WAN → красный.
#[tokio::test]
async fn tunnels_edit_endpoint_and_wan_connects_once() {
    let x = linked(tun_with(|_| {}), LABEL, "running").await;
    let old = x.t();
    let p = old.peer().clone();
    let peer = record::PeerEdit {
        public_key: p.public_key,
        preshared_key: None,
        endpoint: "192.0.2.7:2408".into(),
        allowed_ips: p.allowed_ips,
        persistent_keepalive: p.persistent_keepalive,
    };
    let e = TunnelEdit { peer: Some(peer), wan: Some(WanRef::Iface("PPPoE0".into())), ..TunnelEdit::default() };
    x.owned(move |d, id| record::edit(d, id, e, None)).await;
    assert!(apply_edit(&x.w, &x.id, &old).await.result.is_ok());
    let posts = x.posts();
    let b = posts[0].as_array().unwrap();
    assert_eq!(b.iter().filter(|c| c.to_string().contains("connect")).count(), 1, "{b:?}");
    assert!(b.contains(&peer_b(json!({"key": KEY, "connect": {"via": "PPPoE0"}}))), "{b:?}");
}

// Правка без смены сервера связи не рвёт. Мутация: пир заново при любой правке → красный.
#[tokio::test]
async fn tunnels_edit_without_endpoint_change_keeps_peer() {
    let x = linked(tun_with(|_| {}), LABEL, "running").await;
    let old = x.edit(|p| p.persistent_keepalive = Some("25".into())).await;
    assert_eq!(apply_edit(&x.w, &x.id, &old).await.result, Ok(None));
    let old = x.t();
    let e = TunnelEdit { name: Some("other".into()), interface: edit_iface(&old, |e| e.mtu = 1280).interface, ..TunnelEdit::default() };
    x.owned(move |d, id| record::edit(d, id, e, None)).await;
    assert_eq!(apply_edit(&x.w, &x.id, &old).await.result, Ok(None));
    // Перенацеливание (WAN, DDNS): сервер прежний — только адрес и привязка.
    let ep: SocketAddr = "192.0.2.9:51820".parse().unwrap();
    assert_eq!(retarget(&x.w, &x.id, ep, None).await.result, Ok(()));
    let posts = x.posts();
    assert_eq!(posts.len(), 3);
    assert!(!json!(posts).to_string().contains(&json!({"key": KEY, "no": true}).to_string()), "{posts:?}");
}

// Мутация: endpoint только при смене ключа → новый адрес не уходит, красный.
#[tokio::test]
async fn tunnels_r2_native_edit_endpoint_change_same_key_resolved() {
    let mut x = linked(tun_with(|_| {}), LABEL, "running").await;
    x.dns(&[("vpn.example.com", Ok(vec![ip("192.0.2.7")]))]);
    let old = x.edit(|p| p.endpoint = "vpn.example.com:51820".into()).await;
    assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), Ok(()));
    let want = peer_b(json!({"key": KEY, "endpoint": {"address": "192.0.2.7:51820"}}));
    assert!(x.posts()[0].as_array().unwrap().contains(&want), "{:?}", x.posts());
    // Имя не разрешилось — отказ, POST 0.
    let x = linked(tun_with(|_| {}), LABEL, "running").await;
    let old = x.edit(|p| p.endpoint = "vpn.example.com:51820".into()).await;
    assert!(matches!(apply_edit(&x.w, &x.id, &old).await.result, Err(Reason::Dns(_))));
    assert!(x.posts().is_empty(), "{:?}", x.posts());
}
