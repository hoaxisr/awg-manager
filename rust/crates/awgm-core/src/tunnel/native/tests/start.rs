//! Старт: импорт, порядок команд и отказы.

use super::*;

// Мутация: настройки по имени не из ответа / без `down` в батче → красный.
#[tokio::test]
async fn tunnels_b11_create_by_import_then_settings_by_confirmed_name() {
    let x = fresh(tun_with(|_| {})).await;
    let r = x.ensure().await;
    assert_eq!(r.result, Ok(()));
    let posts = x.posts();
    assert_eq!(posts.len(), 2, "{posts:?}");
    assert!(is_import(&posts[0]));
    assert_eq!(posts[0]["interface"]["wireguard"]["filename"], "t-aaaaaa.conf");
    assert_eq!(posts[1], settings_b());
    let l = x.t().link().cloned().unwrap();
    assert_eq!((l.backend(), l.ndms(), l.kernel()), (Backend::NativeWg, N, K));
}

// Приёмка задачи 17: импорт ставит keepalive 15 (стенд 5.02.C.2), запись — свой;
// старт keepalive не шлёт. Мутация: без keepalive в батче настроек → красный.
#[tokio::test]
async fn tunnels_import_settings_set_keepalive_from_record() {
    let x = fresh(tun_with(|c| c.peer.persistent_keepalive = Some("25".into()))).await;
    assert_eq!(x.ensure().await.result, Ok(()));
    let batch = x.posts()[1].clone();
    assert!(batch.as_array().unwrap().contains(&peer_b(json!({"key": KEY, "keepalive-interval": {"interval": 25}}))), "{batch}");
}

// Созданный выключенным включат и в веб-морде, без нашего старта: привязка — сразу, по записи. Родителю, у
// которого записи ещё нет, привязывать не к чему — в NDMS не заводится ничего. Мутация: без `connect` в батче
// настроек / нет записи — «любой» → красный.
#[tokio::test]
async fn tunnels_b18_import_settings_bind_peer() {
    let parent: TunnelId = "t-bbbbbb".parse().unwrap();
    let add = |n: Option<&'static str>| {
        let p = parent.clone();
        move |d: &mut crate::data::CoreData, _: &TunnelId| {
            record::create(d, p.clone(), TunnelCreate { backend: Backend::NativeWg, ..sample("par") }, None, 1)?;
            record::set_link(d, &p, n.map(|n| Link::from_system(Backend::NativeWg, n.into(), "nwg4".into())))
        }
    };
    let bound = |wan: WanRef| record::TunnelEdit { wan: Some(wan), ..Default::default() };
    let through = [
        (WanRef::Auto, json!(true)),
        (WanRef::Iface("PPPoE0".into()), json!({"via": "PPPoE0"})),
        (WanRef::Tunnel(parent.clone()), json!({"via": "Wireguard4"})),
    ];
    for (wan, connect) in through {
        let x = fresh(tun_with(|_| {})).await;
        x.owned(add(Some("Wireguard4"))).await;
        x.owned(move |d, id| record::edit(d, id, bound(wan), None)).await;
        assert_eq!(x.ensure().await.result, Ok(()), "{connect}");
        let batch = x.posts()[1].clone();
        assert!(batch.as_array().unwrap().contains(&peer_b(json!({"key": KEY, "connect": connect}))), "{batch}");
    }
    let x = fresh(tun_with(|_| {})).await;
    x.owned(add(None)).await;
    let p = parent.clone();
    x.owned(move |d, id| record::edit(d, id, bound(WanRef::Tunnel(p)), None)).await;
    assert_eq!((x.ensure().await.result, x.posts()), (Err(Reason::ParentGone), vec![]));
}

#[tokio::test]
async fn tunnels_b11_settings_failure_removes_imported() {
    let x = fresh(tun_with(|_| {})).await;
    x.f.rule("security-level", Reply::Status("boom"));
    let r = x.ensure().await;
    assert!(matches!(r.result, Err(Reason::Rejected(_))), "{:?}", r.result);
    assert_eq!(x.posts().last(), Some(&remove_b()), "{:?}", x.posts());
    assert!(x.t().link().is_none());
}

// Мутация: имя хоста в пира батча старта → красный.
#[tokio::test]
async fn tunnels_b12_hostname_never_sent() {
    let mut x = fresh(tun_with(|c| c.peer.endpoint = "vpn.example.com:51820".into())).await;
    x.dns(&[("vpn.example.com", Ok(vec![ip("192.0.2.7")]))]);
    let r = x.start(None).await;
    assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
    for p in x.f.posts() {
        assert!(!p.to_string().contains("example.com"), "{p}");
    }
    let conf = imported_conf(&x);
    assert!(conf.contains("Endpoint = 192.0.2.7:51820") && !conf.contains("example.com"), "{conf}");
    assert!(start_batch(&x).contains(&peer_b(json!({"key": KEY, "endpoint": {"address": "192.0.2.7:51820"}}))));
}

// Мутация: резолв после импорта / после батча → POST есть, красный.
#[tokio::test]
async fn tunnels_b12_dns_failure_sends_no_start_batch() {
    let x = linked(tun_with(|c| c.peer.endpoint = "vpn.example.com:51820".into()), LABEL, "disabled").await;
    let r = x.start(None).await;
    assert!(matches!(r.result, Err(Reason::Dns(_))), "{:?}", r.result);
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    // Без записи — и импорта нет.
    let x = fresh(tun_with(|c| c.peer.endpoint = "vpn.example.com:51820".into())).await;
    let r = x.start(None).await;
    assert!(matches!(r.result, Err(Reason::Dns(_))), "{:?}", r.result);
    assert!(x.posts().is_empty(), "{:?}", x.posts());
}

#[tokio::test]
async fn tunnels_b12_v6_endpoint_placeholder_then_wg_set() {
    let x = linked(tun_with(|c| c.peer.endpoint = "[2001:db8::1]:51820".into()), LABEL, "disabled").await;
    let r = x.start(None).await;
    assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
    assert!(start_batch(&x).contains(&peer_b(json!({"key": KEY, "endpoint": {"address": "127.0.0.1:1"}}))));
    assert_eq!(x.rec.lines(), vec![format!("{WG} set {K} peer {KEY} endpoint [2001:db8::1]:51820")]);
    // Отказ `wg set` — `Kernel`.
    let x = linked(tun_with(|c| c.peer.endpoint = "[2001:db8::1]:51820".into()), LABEL, "disabled").await;
    x.rec.rule("endpoint", Run::Fail);
    assert!(matches!(x.start(None).await.result, Err(Reason::Kernel(_))));
    // Импорт v6 — заглушка в `.conf`.
    let x = fresh(tun_with(|c| c.peer.endpoint = "[2001:db8::1]:51820".into())).await;
    assert_eq!(x.ensure().await.result, Ok(()));
    assert!(imported_conf(&x).contains("Endpoint = 127.0.0.1:1"), "{}", imported_conf(&x));
}

// R062: батч старта ставит пира заново, без сетей и keepalive; ключ интерфейса не шлётся. Мутация:
// ключ интерфейса, сети или keepalive в батче старта / PSK потерян / сетей нет вторым → красный.
#[tokio::test]
async fn tunnels_b13_start_sends_no_key_and_bare_peer() {
    let c = tun_with(|c| {
        c.peer.preshared_key = Some(PSK.into());
        c.peer.persistent_keepalive = Some("25".into());
    });
    let x = linked(c, LABEL, "disabled").await;
    assert!(matches!(x.start(None).await.result, Ok(Started::Up(Some(_)))));
    let b = Value::Array(start_batch(&x)).to_string();
    for bad in ["private-key", "allow-ips", "keepalive"] {
        assert!(!b.contains(bad), "{bad}: {b}");
    }
    assert!(b.contains(PSK), "{b}");
    let nets = json!({"key": KEY, "allow-ips": [{"address": "0.0.0.0", "mask": "0.0.0.0"}], "keepalive-interval": {"interval": 25}});
    assert_eq!(x.posts()[1..], [json!([peer_b(nets)])]);
}

// Мутация: `peer no` отдельным POST / после нового пира → красный.
#[tokio::test]
async fn tunnels_b13_peer_key_change_removes_old_in_same_batch() {
    let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
    let old = x.edit(|p| p.public_key = NEW_KEY.into()).await;
    assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), Ok(()));
    let posts = x.posts();
    let b = posts[0].as_array().unwrap();
    let no = b.iter().position(|c| *c == peer_b(json!({"key": KEY, "no": true}))).expect("peer no");
    let full = peer_b(json!({"key": NEW_KEY, "endpoint": {"address": "192.0.2.1:51820"}}));
    let new = b.iter().position(|c| *c == full).unwrap_or_else(|| panic!("новый пир: {b:?}"));
    assert!(no < new, "{b:?}");
}

#[tokio::test]
async fn tunnels_b27_start_connect_via_bound_wan_or_true() {
    let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
    assert!(matches!(x.start(Some("PPPoE0")).await.result, Ok(Started::Up(Some(_)))));
    assert!(start_batch(&x).contains(&peer_b(json!({"key": KEY, "connect": {"via": "PPPoE0"}}))));
    let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
    assert!(matches!(x.start(None).await.result, Ok(Started::Up(Some(_)))));
    assert!(start_batch(&x).contains(&peer_b(json!({"key": KEY, "connect": true}))));
}

#[tokio::test]
async fn tunnels_native_start_order_asc_first_up_last() {
    let c = tun_with(|c| {
        c.interface.awg.jc = 4;
        c.interface.awg.jmin = 40;
        c.interface.awg.jmax = 70;
        c.interface.dns = vec![ip("1.1.1.1")];
    });
    let x = linked(c, LABEL, "disabled").await;
    let r = x.start(None).await;
    assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
    let asc = json!({"jc":4,"jmin":40,"jmax":70,"s1":0,"s2":0,"h1":"1","h2":"2","h3":"3","h4":"4"});
    let want = vec![
        iface_b(json!({"wireguard": {"asc": asc}})),
        iface_b(json!({"ip": {"address": {"address": "10.0.0.2", "mask": "255.255.255.255"}}})),
        iface_b(json!({"ip": {"mtu": 1420, "tcp": {"adjust-mss": {"pmtu": true}}}})),
        ns_b("1.1.1.1", false),
        peer_b(json!({"key": KEY, "no": true})),
        peer_b(json!({"key": KEY, "endpoint": {"address": "192.0.2.1:51820"}})),
        peer_b(json!({"key": KEY, "connect": true})),
        up_b(true),
    ];
    let nets = peer_b(json!({"key": KEY, "allow-ips": [{"address": "0.0.0.0", "mask": "0.0.0.0"}]}));
    assert_eq!(x.posts(), vec![Value::Array(want), json!([nets])]);
    assert_eq!(x.t().dns_set(), [ip("1.1.1.1")]);
    // Без обфускации — `no asc` первым (снятие отсутствующего тихо, стенд 5.02.C.2).
    let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
    assert!(matches!(x.start(None).await.result, Ok(Started::Up(Some(_)))));
    let b = start_batch(&x);
    assert_eq!(b[0], json!({"parse": format!("interface {N} no wireguard asc")}));
    assert_eq!(b.last(), Some(&up_b(true)));
}

/// Резолвер, который в момент запроса снимает `enabled` (пользователь нажал «Стоп»).
struct Withdraw {
    w: World,
    id: TunnelId,
}

impl Resolve for Withdraw {
    fn resolve<'a>(&'a self, _host: &'a str) -> Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, String>> + Send + 'a>> {
        Box::pin(async move {
            let id = self.id.clone();
            self.w.store.update(move |d| record::set_enabled(d, &id, false)).await.unwrap();
            Ok(vec![ip("192.0.2.7")])
        })
    }
}

// Мутация: `enabled_proof` до резолва → `up:true` уходит, красный.
#[tokio::test]
async fn tunnels_c2_native_intent_withdrawn_before_batch() {
    let mut x = linked(tun_with(|c| c.peer.endpoint = "vpn.example.com:51820".into()), LABEL, "disabled").await;
    x.w.dns = Arc::new(Withdraw { w: x.w.clone(), id: x.id.clone() });
    let r = x.start(None).await;
    assert_eq!(r.result, Ok(Started::Withdrawn));
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    assert_eq!(r.sent, Sent::default());
}

#[tokio::test]
async fn tunnels_i11_start_without_link_recreates_by_import() {
    let x = fresh(tun_with(|_| {})).await;
    let r = x.start(None).await;
    assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
    let posts = x.posts();
    assert_eq!(posts.len(), 4, "{posts:?}");
    assert!(is_import(&posts[0]));
    assert_eq!(posts[1], settings_b());
    assert_eq!(posts[2].as_array().unwrap().last(), Some(&up_b(true)));
    assert_eq!(r.sent.updown, Some(true));
}
