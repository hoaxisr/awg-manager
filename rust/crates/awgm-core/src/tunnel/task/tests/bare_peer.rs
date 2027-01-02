//! Пир nativewg остался без сетей между двумя запросами постановки (N6, R062) — кто его доводит.

use super::*;
use super::window::cap;
use super::reroute::live;
use super::stale::peer_edit;
use super::stale::to_pppoe;

// Ревью круга 7, N6: ядро упало между запросами смены сервера или WAN — пир стоит без сетей. Старт ядра
// видит неразобранную правку по записи, ставит пира заново и применяет запись целиком; отказ оставляет
// повтор. Мутация: `working` не записан вместе с правкой / старт ядра повтором не считается → красный.
#[tokio::test]
async fn tunnels_n6_boot_restores_nets_lost_between_edit_requests() {
    for (ok, wan) in [(true, false), (false, false), (true, true), (false, true)] {
        let mut x = fx(Be::N, "running", None, |c| c.peer.persistent_keepalive = Some("25".into())).await;
        x.f.peer_lag(u32::MAX);
        let old = x.t();
        let ep = if wan { "192.0.2.1:51820" } else { "192.0.2.77:2408" };
        let e = if wan { to_pppoe() } else { peer_edit(&old, |p| p.endpoint = ep.into()) };
        x.owned(move |d, id| record::edit(d, id, e, None)).await;
        let t = x.t();
        tokio::select! {
            _ = native::apply_edit(&x.w, &x.id, &old, &t, None, None, false) => panic!("ядро должно упасть во время ожидания"),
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
        assert_eq!((x.t().restart_pending(), x.t().stale(), x.reason().is_some()), (!ok, !ok, !ok), "{:?}", x.reason());
        assert_eq!(x.f.peers("Wireguard2").len(), 1);
    }
}

// R062: ядро упало, пока старт ждал адрес, — поднятый пир без сетей доводит следующий старт ядра.
// Мутация: без признака на старте ядра → красный.
#[tokio::test]
async fn tunnels_start_interrupted_before_nets_is_completed_later() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.f.peer_lag(u32::MAX);
    let mut applied = None;
    tokio::select! {
        _ = native::start(&x.w, &x.id, None, None, &mut applied) => panic!("ядро должно упасть во время ожидания"),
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
}

const PSK: &str = "DDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDA=";

/// Полное применение записи: сети и описание — одним батчем.
fn full(p: &Value) -> bool {
    let s = p.to_string();
    s.contains("allow-ips") && s.contains("description")
}

impl Fx {
    /// Отказы фейка кончились: снова «Включить», счёт запросов — с нуля.
    async fn enable_again(&self) {
        self.f.clear_rules();
        self.f.clear();
        self.ev(Event::Enable);
        self.sync().await;
    }
}

// Отвергнуты сети или элемент нового пира (второй запрос прошёл, но пир мог встать без PSK): туннель
// погашен, запись помечена, следующее «Включить» применяет её целиком. Мутация: пометка лишь при отказе
// сетей / лишь при отказе батча → красный.
#[tokio::test]
async fn tunnels_start_rejected_in_part_is_reapplied_with_psk() {
    for bad in ["allow-ips", "preshared-key"] {
        let mut x = fx(Be::N, "disabled", None, |c| c.peer.preshared_key = Some(PSK.into())).await;
        x.f.rule(bad, Reply::Status("nope"));
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert!(x.batch_text().contains("allow-ips"), "{}", x.batch_text());
        assert_eq!((x.ups(), x.t().stale()), (vec![true, false], true), "{bad}: {:?}", x.reason());
        assert!(matches!(x.reason(), Some(Reason::Rejected(_))));
        x.enable_again().await;
        let posts = x.posts();
        assert!(posts.first().is_some_and(|p| full(p) && p.to_string().contains(PSK)), "{posts:?}");
        assert!(posts.last().is_some_and(|p| p.to_string().contains("allow-ips")), "{posts:?}");
        assert_eq!((x.ups(), x.t().stale(), x.reason()), (vec![true], false, None));
    }
}

// Смена ключа без ответа на первый запрос, и у возврата тоже: пира с ключом может не быть — сетей нет,
// запись помечена, повтор ставит пира и применяет её целиком. Мутация: сети шлются / без пометки → красный.
#[tokio::test]
async fn tunnels_edit_key_lost_batch_keeps_stale_until_reapplied() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.go();
    let old = x.t();
    let e = peer_edit(&old, |p| p.public_key = "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCA=".into());
    x.owned(move |d, id| record::edit(d, id, e, None)).await;
    x.f.rule(r#""connect""#, Reply::Transport);
    x.ev(Event::Edited(Box::new(old)));
    x.sync().await;
    assert!(!x.batch_text().contains("allow-ips"), "{}", x.batch_text());
    assert_eq!((x.t().stale(), x.reason().is_some()), (true, true));
    x.enable_again().await;
    assert!(x.posts().iter().any(full), "{:?}", x.posts());
    assert_eq!((x.t().stale(), x.reason()), (false, None));
}

// Поднятую запись с пиром без сетей доводит и «Включить», и включение не нами: старт поднятой пира лишь
// перенацеливает. Пир с сетями — полного применения нет. Мутация: признак только на старте ядра /
// включение не нами без применения / применение и при сетях → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_enable_of_raised_record_completes_bare_peer() {
    for bare in [true, false] {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.wg.set("nwg2", vec![live("192.0.2.1:51820", !bare)]);
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!(x.posts().iter().any(full), bare, "{:?}", x.posts());
        assert_eq!((x.t().stale(), x.reason()), (false, None));
    }
    for bare in [true, false] {
        let mut x = fx(Be::N, "disabled", None, |_| {}).await;
        x.intent(false).await;
        x.go();
        x.wg.set("nwg2", vec![live("192.0.2.1:51820", !bare)]);
        x.raised_outside().await;
        assert!(x.t().enabled());
        assert_eq!(x.posts().iter().any(full), bare, "{:?}", x.posts());
        assert_eq!((x.ups(), x.t().stale(), x.reason()), (vec![], false, None));
    }
}

// Роутер ещё поднимал устройство, когда стартовало ядро: пира без сетей доводит хук своего интерфейса,
// когда пир в устройстве виден, — и в своём окне; дальше хуки его не смотрят. «Выключить» и «Включить» между ними признак
// снимают. Мутация: без хука / хук ждёт конца окна / смотрит на каждый хук / ревизия не сверяется → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_bare_peer_completed_when_device_appears_after_boot() {
    for toggled in [false, true] {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        let link = || cap(15..=15, "Wireguard2", Be::N);
        x.hooks(link(), true).await;
        assert!(!x.posts().iter().any(full), "устройства ещё нет: {:?}", x.posts());
        if toggled {
            x.intent(false).await;
            x.intent(true).await;
        }
        x.wg.set("nwg2", vec![live("192.0.2.1:51820", false)]);
        x.f.clear();
        x.hooks(link(), true).await;
        assert_eq!(x.posts().iter().filter(|p| full(p)).count(), usize::from(!toggled), "{:?}", x.posts());
        assert!(!x.t().stale());
        x.f.clear();
        x.hooks(link(), true).await;
        assert!(x.posts().is_empty(), "{:?}", x.posts());
    }
}
