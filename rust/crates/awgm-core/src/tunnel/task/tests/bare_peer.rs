//! Пир nativewg остался без сетей между двумя запросами постановки (N6, R062) — кто его доводит.

use super::*;

// Ревью круга 7, N6: ядро упало между запросами смены сервера или WAN — пир стоит без сетей, `stale` не
// записан. Старт ядра видит это по устройству и применяет запись целиком; отказ оставляет повтор.
// Мутация: без признака / признак не сохранён → красный.
#[tokio::test]
async fn tunnels_n6_boot_restores_nets_lost_between_edit_requests() {
    for (ok, wan) in [(true, false), (false, false), (true, true), (false, true)] {
        let mut x = fx(Be::N, "running", None, |c| c.peer.persistent_keepalive = Some("25".into())).await;
        x.f.peer_lag(u32::MAX);
        let old = x.t();
        let ep = if wan { "192.0.2.1:51820" } else { "192.0.2.77:2408" };
        let e = if wan { to_pppoe() } else { peer_edit(&old, |p| p.endpoint = ep.into()) };
        x.owned(move |d, id| record::edit(d, id, e, None)).await;
        tokio::select! {
            _ = native::apply_edit(&x.w, &x.id, &old, None) => panic!("ядро должно упасть во время ожидания"),
            () = x.f.wait_reqs(|r| r.iter().any(|q| q.method == "GET" && q.path.ends_with("/wireguard/peer"))) => {}
        }
        assert!(x.batch_text().contains(ep) && !x.batch_text().contains("allow-ips"), "{}", x.batch_text());
        assert!(!x.t().stale());
        x.wg.set("nwg2", vec![live(ep, false)]);
        x.f.clear();
        if !ok {
            x.f.rule("allow-ips", Reply::Status("nope"));
        }
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        let text = x.batch_text();
        assert!(text.contains("allow-ips") && text.contains(r#""keepalive-interval":{"interval":25}"#), "{text}");
        assert!(!text.contains(r#"=","no":true}"#), "{text}");
        assert_eq!((x.t().stale(), x.reason().is_some()), (!ok, !ok), "{:?}", x.reason());
    }
}

// R062: ядро упало, пока старт ждал адрес, — поднятый пир без сетей доводит следующий старт ядра.
// Отказ второго запроса гасит туннель и помечает запись: следующее «Включить» применяет её целиком.
// Мутация: без признака на старте ядра / без пометки / пометка не гасит шаг → красный.
#[tokio::test]
async fn tunnels_start_interrupted_before_nets_is_completed_later() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.f.peer_lag(u32::MAX);
    tokio::select! {
        _ = native::start(&x.w, &x.id, None) => panic!("ядро должно упасть во время ожидания"),
        () = x.f.wait_reqs(|r| r.iter().any(|q| q.path.ends_with("/wireguard/peer"))) => {}
    }
    assert_eq!((x.ups(), x.batch_text().contains("allow-ips"), x.t().stale()), (vec![true], false, false));
    x.wg.set("nwg2", vec![live("192.0.2.1:51820", false)]);
    x.f.clear();
    x.go();
    x.ev(Event::Boot);
    x.sync().await;
    assert!(x.batch_text().contains("allow-ips"), "{}", x.batch_text());
    assert_eq!((x.t().stale(), x.reason(), x.ups()), (false, None, vec![]));

    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.f.rule("allow-ips", Reply::Status("nope"));
    x.go();
    x.ev(Event::Enable);
    x.sync().await;
    assert_eq!((x.ups(), x.t().stale()), (vec![true, false], true), "{:?}", x.reason());
    assert!(matches!(x.reason(), Some(Reason::Rejected(_))));
    x.f.clear_rules();
    x.f.clear();
    x.ev(Event::Enable);
    x.sync().await;
    let posts = x.posts();
    assert!(posts.first().is_some_and(|p| p.to_string().contains("allow-ips")), "{posts:?}");
    assert!(posts.last().is_some_and(|p| p.to_string().contains("allow-ips")), "{posts:?}");
    assert_eq!((x.ups(), x.t().stale(), x.reason()), (vec![true], false, None));
}
