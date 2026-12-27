//! Постановка пира в два запроса (`tunnel::peer`): старт, смена сервера, перенацеливание.

use super::*;
use super::endpoint::PEERS;
use super::endpoint::peer_reqs;
use crate::tunnel::peer::{PEER_ADDRESS_PAUSE, PEER_ADDRESS_WAIT};

fn save_or_nets(f: &FakeNdms) -> Vec<&'static str> {
    let one = |v: &Value| match v {
        v if v.to_string().contains("allow-ips") => Some("nets"),
        v if !keep(v) && !v.to_string().contains("system-name") => Some("save"),
        _ => None,
    };
    f.posts().iter().filter_map(one).collect()
}

// R062: адрес не появился — старт не виснет, сети идут и так, а пир без сетей во флеш не попадает:
// срок окна сохранения (3 с) истекает во время ожидания, сохранение — одно и после сетей. То же у
// смены сервера. Мутация: без удержания / без сетей по пределу → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_bare_peer_never_saved_while_address_awaited() {
    for start in [true, false] {
        let x = linked(tun_with(|_| {}), LABEL, if start { "disabled" } else { "running" }).await;
        x.f.peer_lag(u32::MAX);
        let t0 = Instant::now();
        if start {
            assert!(matches!(x.start(None).await.result, Ok(Started::Up(Some(_)))));
        } else {
            let old = x.edit(|p| p.endpoint = "192.0.2.7:2408".into()).await;
            assert!(apply_edit(&x.w, &x.id, &old).await.result.is_ok());
        }
        assert!(t0.elapsed() >= PEER_ADDRESS_WAIT);
        tokio::time::sleep(SAVE_MAX_WAIT * 3).await;
        assert_eq!(save_or_nets(&x.f), ["nets", "save"], "{start}");
    }
}

// Прежний порядок — пир не трогается, второго запроса нет: запись уже поднята (сеанс живой). Мутация:
// новый пир и у поднятой → красный.
#[tokio::test]
async fn tunnels_start_keeps_peer_when_running() {
    let x = linked(tun_with(|_| {}), LABEL, "running").await;
    assert!(matches!(x.start(None).await.result, Ok(Started::Up(Some(_)))));
    let posts = x.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    let text = posts[0].to_string();
    assert!(!text.contains(r#""no":true"#) && text.contains("192.0.2.1:51820"), "{text}");
}

// Сохранение уже в полёте — порядок тот же, старт и правка его не ждут; полёт мог записать пира без
// сетей, поэтому следом уходит ещё одно, уже с сетями. Мутация: ожидание полёта / удержание не
// снято → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_save_in_flight_is_followed_by_one_with_nets() {
    for start in [true, false] {
        let x = linked(tun_with(|_| {}), LABEL, if start { "disabled" } else { "running" }).await;
        x.f.peer_lag(u32::MAX);
        let old = x.edit(|p| p.endpoint = "192.0.2.7:2408".into()).await;
        x.w.ndms.saver().request();
        x.f.wait_reqs(|r| r.iter().any(|q| q.method == "POST")).await;
        let t0 = Instant::now();
        if start {
            assert!(matches!(x.start(None).await.result, Ok(Started::Up(Some(_)))));
        } else {
            assert!(apply_edit(&x.w, &x.id, &old).await.result.is_ok());
        }
        assert!(t0.elapsed() < SAVE_FALLBACK, "ждали полёта");
        assert_eq!(peer_reqs(&x.f).first(), Some(&"write"));
        assert_eq!(save_or_nets(&x.f), ["save", "nets"], "{start}");
        tokio::time::sleep(SAVE_FALLBACK * 3).await;
        assert_eq!(save_or_nets(&x.f), ["save", "nets", "save"], "{start}");
    }
}

// Батч отвергнут частью — сети пиру ставятся сразу, без ожидания, а запись помечена «не применено»:
// отвергнуть могли и пира. Мутация: выход до сетей / ожидание при отказе / без пометки / пометка лишь
// при отказе сетей → красный.
#[tokio::test]
async fn tunnels_start_failure_never_leaves_peer_without_nets() {
    for nets_ok in [true, false] {
        let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
        x.f.rule("adjust-mss", Reply::Status("nope"));
        if !nets_ok {
            x.f.rule("allow-ips", Reply::Status("nope"));
        }
        assert!(matches!(x.start(None).await.result, Err(Reason::Rejected(_))));
        assert_eq!(peer_reqs(&x.f), ["write", "write"]);
        assert_eq!(save_or_nets(&x.f), ["nets"]);
        assert!(x.t().stale());
    }
}

// Пира снесли в веб-морде или снял прерванный шаг: `peer no` отвергнут ответом «такого нет». Ни старту, ни
// правке (ключ или сервер) это не отказ — W, ожидание адреса, сети. Другой отказ — и на само снятие — в
// силе. Мутация: любой отказ прощён / прощён любой отказ снятия / любое «no input» / не прощён никакой / у правки не прощён →
// красный.
#[tokio::test]
async fn tunnels_only_missing_old_peer_is_tolerated() {
    const GONE: &str = r#"=","no":true}"#;
    let w = || crate::log::take_lines().into_iter().filter(|l| l.contains("снимаемого пира в записи уже нет")).count();
    for at in [None, Some("adjust-mss"), Some(GONE)] {
        let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
        x.f.peer_lag(1);
        x.f.drop_peers(N);
        if let Some(at) = at {
            // Те же слова у другой команды — отказ.
            x.f.rule(at, Reply::Status(if at == GONE { "nope" } else { "no input [http/rci 127.0.0.1]." }));
        }
        w();
        let r = x.start(None).await.result;
        assert_eq!(matches!(r, Ok(Started::Up(Some(_)))), at.is_none(), "{r:?}");
        assert_eq!((w(), x.t().stale()), (usize::from(at != Some(GONE)), at.is_some()));
        let want: &[&str] = if at.is_some() { &["write", "write"] } else { &["write", "read", "read", "write"] };
        assert_eq!(peer_reqs(&x.f), want);
    }
    for (key, ok) in [(true, true), (false, true), (true, false), (false, false)] {
        let x = linked(tun_with(|_| {}), LABEL, "running").await;
        x.f.drop_peers(N);
        if !ok {
            x.f.rule(GONE, Reply::Status("nope"));
        }
        let old = x.edit(move |p| if key { p.public_key = NEW_KEY.into() } else { p.endpoint = "192.0.2.7:2408".into() }).await;
        let r = apply_edit(&x.w, &x.id, &old).await.result;
        assert_eq!((r.is_ok(), save_or_nets(&x.f).contains(&"nets")), (ok, ok), "{key}: {r:?}");
        assert!(ok || matches!(r, Err(Reason::Rejected(_))));
    }
}

// Правка без ответа на первый запрос сетей не шлёт: следом возврат. За ним ничего нет, и он шлёт сети сам —
// кроме другого ключа: пира с ним может не быть, сети завели бы его без адреса и PSK. Мутация: сети и у
// правки / у возврата всегда / никогда → красный.
#[tokio::test]
async fn tunnels_lost_batch_sends_nets_only_on_return_to_known_key() {
    for key in [true, false] {
        let x = linked(tun_with(|_| {}), LABEL, "running").await;
        x.f.rule(r#""connect""#, Reply::Transport);
        let old = x.edit(move |p| if key { p.public_key = NEW_KEY.into() } else { p.endpoint = "192.0.2.7:2408".into() }).await;
        assert!(apply_edit(&x.w, &x.id, &old).await.result.is_err());
        assert_eq!(save_or_nets(&x.f), Vec::<&str>::new(), "{key}");
        assert!(restore(&x.w, &x.id, &x.t(), &old, None).await.result.is_err());
        let want: &[&str] = if key { &[] } else { &["nets"] };
        assert_eq!(save_or_nets(&x.f), want, "{key}");
    }
}

// «Выключить», пока старт ждёт адрес: остаток срока не ждётся, сети пиру ставятся. Мутация: ожидание
// не смотрит на намерение / без ожидания / выход без сетей → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_disable_cuts_address_wait_short() {
    let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
    x.f.peer_lag(u32::MAX);
    let t0 = Instant::now();
    let off = async {
        x.f.wait_reqs(|r| r.iter().any(|q| q.path == PEERS)).await;
        x.owned(|d, id| record::set_enabled(d, id, false)).await;
    };
    let mut start = std::pin::pin!(x.start(None));
    let r = tokio::select! {
        r = &mut start => panic!("старт кончился, не прочитав адрес: {:?}", r.result),
        () = off => start.await,
    };
    assert!(matches!(r.result, Ok(Started::Up(Some(_)))), "{:?}", r.result);
    assert!(t0.elapsed() <= PEER_ADDRESS_PAUSE * 2, "{:?}", t0.elapsed());
    assert_eq!(save_or_nets(&x.f), ["nets"]);
}

// Приёмка (стенд KN-1810): NDMS отвечает на батч раньше, чем отдаёт адрес сервера ядру, — второй
// запрос ждёт адреса своего пира. Чужой пир с тем же адресом — не готовность. Лежит запись —
// ждать нечего. Старт ждёт так же (R062). Мутация: без ожидания / пир ищется по прежнему ключу или
// любой / ожидание и у выключенной → красный.
#[tokio::test]
async fn tunnels_edit_waits_for_new_peer_address_before_nets() {
    type Edit = fn(&mut TunnelEdit, &mut PeerEdit);
    let cases: [(Edit, &str, &[&str]); 3] = [
        (|_, p| p.endpoint = "192.0.2.7:2408".into(), "192.0.2.7", &["write"]),
        (|_, p| p.public_key = NEW_KEY.into(), "192.0.2.1", &["write"]),
        (|e, _| e.wan = Some(WanRef::Iface("PPPoE0".into())), "192.0.2.1", &[]),
    ];
    for (n, (f, ep, down)) in cases.into_iter().enumerate() {
        for conf in ["running", "disabled"] {
            let x = linked(tun_with(|_| {}), LABEL, conf).await;
            x.f.set_peer(N, "чужой", ep);
            x.f.peer_lag(2);
            let old = x.edit_with(f).await;
            assert!(apply_edit(&x.w, &x.id, &old).await.result.is_ok());
            let want: &[&str] = if conf == "running" { &["write", "read", "read", "read", "write"] } else { down };
            assert_eq!(peer_reqs(&x.f), want, "{n} {conf}");
        }
    }
    let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
    x.f.set_peer(N, "чужой", "192.0.2.1");
    x.f.peer_lag(2);
    assert!(matches!(x.start(None).await.result, Ok(Started::Up(Some(_)))));
    assert_eq!(peer_reqs(&x.f), ["write", "read", "read", "read", "write"]);
}

// Адреса не дождались или чтение отказало — правка не срывается и не виснет. Предел — с запасом
// над 3 с под нагрузкой (стенд). Мутация: без предела / предел 2 с / отказ чтения роняет шаг или
// повторяется → красный.
#[tokio::test]
async fn tunnels_edit_peer_address_wait_is_bounded() {
    for fail in [false, true] {
        let x = linked(tun_with(|_| {}), LABEL, "running").await;
        if fail {
            x.f.get_rule(PEERS, Reply::Http { status: 500, detail: "" });
        } else {
            x.f.peer_lag(u32::MAX);
        }
        let old = x.edit(|p| p.endpoint = "192.0.2.7:2408".into()).await;
        let t0 = Instant::now();
        let r = tokio::time::timeout(PEER_ADDRESS_WAIT * 3, apply_edit(&x.w, &x.id, &old)).await.expect("ожидание без предела");
        assert!(r.result.is_ok(), "{:?}", r.result);
        let reqs = peer_reqs(&x.f);
        assert_eq!((reqs.first(), reqs.last()), (Some(&"write"), Some(&"write")), "{reqs:?}");
        let reads = reqs.len() - 2;
        assert!(if fail { reads == 1 } else { reads > 1 && t0.elapsed() >= Duration::from_secs(5) }, "{reqs:?} {:?}", t0.elapsed());
    }
}

// IPv6: в NDMS заглушка, настоящий адрес — `wg set`, и лишь когда заглушка уже в ядре: запись
// NDMS затёрла бы его. Так — правка, старт и перенацеливание; у правки — ещё и после сетей: с
// ними NDMS пишет заглушку заново (стенд KN-1810). Мутация: `wg set` до ожидания / до сетей / без
// ожидания в одном из трёх / ждётся сам IPv6 → красный.
#[tokio::test]
async fn tunnels_v6_wg_set_waits_for_placeholder() {
    const V6: &str = "[2001:db8::7]:2408";
    for step in ["edit", "wan", "start", "retarget"] {
        let start = step == "start";
        let c = tun_with(|c| {
            if start {
                c.peer.endpoint = V6.into();
            }
        });
        let x = linked(c, LABEL, if start { "disabled" } else { "running" }).await;
        x.f.peer_lag(2);
        // Запросы, ушедшие к моменту `wg set`.
        let before = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (seen, f) = (before.clone(), x.f.clone());
        x.rec.rule("endpoint", Run::Call(Box::new(move || *seen.lock().unwrap() = peer_reqs(&f))));
        match step {
            "edit" => {
                let old = x.edit(|p| p.endpoint = V6.into()).await;
                assert!(matches!(apply_edit(&x.w, &x.id, &old).await.result, Ok(Some(_))));
            }
            "wan" => {
                let old = x.edit_with(|e, _| e.wan = Some(WanRef::Iface("PPPoE0".into()))).await;
                assert!(matches!(crate::tunnel::native::apply_edit(&x.w, &x.id, &old, &x.t(), Some(V6.parse().unwrap()), false).await.result, Ok(Some(_))));
            }
            "start" => assert!(matches!(x.start(None).await.result, Ok(Started::Up(Some(_))))),
            _ => assert_eq!(retarget(&x.w, &x.id, V6.parse().unwrap(), None).await.result, Ok(())),
        }
        assert_eq!(x.rec.lines(), vec![format!("{WG} set {K} peer {KEY} endpoint {V6}")], "{step}");
        let want: &[&str] = if matches!(step, "edit" | "wan") { &["write", "read", "read", "read", "write"] } else { &["write", "read", "read", "read"] };
        assert_eq!(*before.lock().unwrap(), want, "{step}");
    }
}
