//! Обычный nativewg и маршрут до его сервера мимо туннелей (B54): когда встаёт, кому не нужен, чей отказ не держит.

use super::*;
use super::relay::{deleted, posts_at_route, replaced, route_get};

const OTHER: &str = "t-cccccc";
const NO_ROUTE: &str = "маршрут до сервера мимо туннелей не поставлен";

/// Правка по новой записи; `wan` — её выход.
async fn edited(x: &Fx, old: &Tunnel, wan: Option<WanDev<'_>>) -> Report<Option<SocketAddr>> {
    super::super::apply_edit(&x.w, &x.id, old, &x.t(), None, wan, false).await
}

/// Строку до `192.0.2.1` держит kernel через другой WAN.
async fn held(x: &Fx) -> record::EndpointRoute {
    let r = record::EndpointRoute::via_wan(ip("192.0.2.1"), "ISP9", "eth9");
    let put = r.clone();
    x.owned(move |d, _| {
        let id: TunnelId = OTHER.parse().unwrap();
        record::create(d, id.clone(), sample("other"), None, 1)?;
        record::set_endpoint_route(d, &id, Some(put))
    })
    .await;
    r
}

// «Авто»: маршрут через WAN встаёт раньше батча с пиром и `up`. Мутации: не ставить; ставить после батча → красный.
#[tokio::test]
async fn tunnels_b54_route_precedes_peer_and_up() {
    let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
    let at_route = posts_at_route(&x);
    route_get(&x);
    assert!(matches!(x.start(None).await.result, Ok(Started::Up(Some(_)))));
    assert_eq!(x.rec.lines(), [format!("{IP} route get 192.0.2.1 oif ppp0"), replaced()]);
    assert_eq!(at_route.lock().unwrap().take(), Some(vec![]));
    assert_eq!(ups_of(&x.posts()), [true]);
    assert_eq!(x.t().endpoint_route(), Some(&record::EndpointRoute::via_wan(ip("192.0.2.1"), "PPPoE0", "ppp0")));
}

// Кому маршрут не нужен: пира с привязкой ведёт метка прошивки, сервер в своей сети через WAN недоступен, для IPv6
// выхода нет. Оставшийся от прежней записи снимается. Мутации: ставить и привязанному; и частному адресу; и IPv6; прежний
// не снимать → красный.
#[tokio::test]
async fn tunnels_b54_bound_private_and_v6_get_no_route() {
    for (wan, via, ep) in [
        (WanRef::Iface("PPPoE0".into()), Some("PPPoE0"), "192.0.2.1:51820"),
        (WanRef::Auto, None, "192.168.1.5:51820"),
        (WanRef::Auto, None, "100.64.0.5:51820"),
        (WanRef::Auto, None, "[2001:db8::1]:51820"),
    ] {
        for was in [false, true] {
            let x = linked(tun_with(|c| (c.wan, c.peer.endpoint) = (wan.clone(), ep.into())), LABEL, "disabled").await;
            route_get(&x);
            if was {
                let r = record::EndpointRoute::via_wan(ip("192.0.2.1"), "PPPoE0", "ppp0");
                x.owned(move |d, id| record::set_endpoint_route(d, id, Some(r))).await;
            }
            assert!(matches!(x.start(via).await.result, Ok(Started::Up(Some(_)))), "{ep}");
            let lines: Vec<String> = x.rec.lines().into_iter().filter(|l| l.starts_with(IP)).collect();
            assert_eq!(lines, if was { vec![deleted()] } else { vec![] }, "{ep}");
            assert_eq!(x.t().endpoint_route(), None, "{ep}");
        }
    }
}

// Отказ маршрута — строка в журнале без адреса, а туннель поднят; чужая запись о строке цела. Потом «Стоп» не снимает
// того, что не поставил: там может лежать строка пользователя. Мутации: отказ — отказ старта; молчать; адрес в
// журнал; снимать без записи → красный.
#[tokio::test]
async fn tunnels_b54_refused_route_is_a_warning() {
    for case in ["нет WAN", "занят", "команда"] {
        let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
        route_get(&x);
        let held = if case == "занят" { Some(held(&x).await) } else { None };
        if case == "команда" {
            x.rec.rule("route replace", Run::Fail);
        }
        crate::log::take_lines();
        let wan = Some(WanDev { id: "PPPoE0", dev: "ppp0", src: None }).filter(|_| case != "нет WAN");
        let r = super::super::start(&x.w, &x.id, None, wan, &mut None).await;
        assert!(matches!(r.result, Ok(Started::Up(Some(_)))), "{case}: {:?}", r.result);
        assert_eq!(ups_of(&x.posts()), [true], "{case}");
        let told = logged("W ", NO_ROUTE);
        assert!(told.len() == 1 && !told[0].contains("192.0.2."), "{case}: {told:?}");
        assert_eq!(x.t().endpoint_route(), None, "{case}");
        let other = x.w.store.get().tunnels.get(&OTHER.parse().unwrap()).and_then(|t| t.endpoint_route().cloned());
        assert_eq!(other, held, "{case}");
        assert_eq!(stop(&x.w, &x.id).await.result, Ok(()));
        assert!(!has(&x.rec.lines(), "route del"), "{case}: {:?}", x.rec.lines());
    }
}

// Строка не снялась: обычный остановлен, запись о ней осталась — снимет удаление; у реле это отказ. Мутации: отказ
// держит и обычного; запись о строке забыта → красный.
#[tokio::test]
async fn tunnels_b54_route_left_by_stop_is_released_later() {
    for relay in [false, true] {
        let x = linked(tun_with(|c| c.relay_port = Some(13255).filter(|_| relay)), LABEL, "disabled").await;
        route_get(&x);
        assert!(matches!(x.start(None).await.result, Ok(Started::Up(Some(_)))));
        x.rec.rule("route del", Run::Fail);
        assert_eq!(stop(&x.w, &x.id).await.result.is_err(), relay);
        assert!(x.t().endpoint_route().is_some(), "{relay}");
        x.rec.unrule("route del");
        assert_eq!(remove(&x.w, &x.id).await.result, Ok(()));
        assert_eq!((x.rec.lines().last(), x.t().endpoint_route()), (Some(&deleted()), None), "{relay}");
    }
}

// Правка поднятого: новый сервер — прежняя строка снята, новая раньше адреса пира; выбран WAN — строка снята; «Авто» —
// поставлена. Лежащему строку ставит старт, а прежняя снимается. Мутации: маршрут после батча; не снимать при выборе WAN;
// не ставить при возврате на «Авто»; ставить лежащему; прежнюю у него оставить → красный.
#[tokio::test]
async fn tunnels_b54_edit_moves_route_before_peer() {
    let wan = || Some(WanDev { id: "PPPoE0", dev: "ppp0", src: None });
    let bound = || WanRef::Iface("PPPoE0".into());
    let new = format!("{IP} route replace 192.0.2.7/32 via 10.1.1.1 dev ppp0");
    for (case, conf, want) in [
        ("сервер", "running", vec![deleted(), new.clone()]),
        ("сервер", "disabled", vec![deleted()]),
        ("выбран WAN", "running", vec![deleted()]),
        ("выбран WAN", "disabled", vec![deleted()]),
        ("авто", "running", vec![replaced()]),
        ("авто", "disabled", vec![]),
    ] {
        let auto = case != "авто";
        let x = linked(tun_with(|c| c.wan = if auto { WanRef::Auto } else { bound() }), LABEL, conf).await;
        route_get(&x);
        if auto {
            let r = record::EndpointRoute::via_wan(ip("192.0.2.1"), "PPPoE0", "ppp0");
            x.owned(move |d, id| record::set_endpoint_route(d, id, Some(r))).await;
        }
        let at_route = posts_at_route(&x);
        let old = x
            .edit_with(|e, p| match case {
                "сервер" => p.endpoint = "192.0.2.7:51820".into(),
                "выбран WAN" => e.wan = Some(bound()),
                _ => e.wan = Some(WanRef::Auto),
            })
            .await;
        assert!(edited(&x, &old, wan()).await.result.is_ok(), "{case} {conf}");
        let lines: Vec<String> = x.rec.lines().into_iter().filter(|l| !l.contains("route get")).collect();
        assert_eq!(lines, want, "{case} {conf}");
        let sets = want.iter().any(|l| l.contains("replace"));
        assert_eq!((at_route.lock().unwrap().take(), x.t().endpoint_route().is_some()), (sets.then(Vec::new), sets), "{case} {conf}");
        assert!(!x.posts().is_empty(), "{case} {conf}");
    }
}
