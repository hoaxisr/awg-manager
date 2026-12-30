//! Полное применение записи после сбоя и перезапуска.

use super::*;
use super::refusals::child_with;
use super::reroute::PEER_KEY;

// I1: признак в записи переживает рестарт; `Boot` новой задачи применяет запись целиком.
// Мутация: `Boot` не повод полного применения → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i1_stale_survives_restart_boot_full_apply() {
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    let e = x.rename();
    x.owned(move |d, id| record::edit(d, id, e, None)).await;
    x.stale(true).await;
    x.go();
    x.ev(Event::Boot);
    x.sync().await;
    let text = x.batch_text();
    assert!(text.contains("renamed [awgm:t-aaaaaa]"), "{text}");
    assert!(text.contains(r#""ip":{"route""#), "снятие маршрута по умолчанию: {text}");
    assert!(has(&x.lines(), "syncconf"), "{:?}", x.lines());
    assert!(x.ups().is_empty());
    assert!(!x.t().stale());
    assert_eq!(x.reason(), None);

    let mut x = fx(Be::N, "running", None, |_| {}).await;
    let e = x.rename();
    x.owned(move |d, id| record::edit(d, id, e, None)).await;
    x.stale(true).await;
    x.go();
    x.ev(Event::Boot);
    x.sync().await;
    let text = x.batch_text();
    for part in ["renamed [awgm:t-aaaaaa]", "\"mtu\"", PRIV, "allow-ips"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!x.t().stale());
    assert_eq!(x.reason(), None);
}

// I1: частичная смена ключа — `peer no` только для живых ключей устройства, кроме ключа
// записи. Мутация: `peer no` и для ключа записи / прежнего ключа из правки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i1_native_partial_key_swap_peer_no_live_only() {
    let new_key = [0x10u8; 32];
    let new_b64 = awgm_proto::keys::base64(&new_key);
    let old_b64 = awgm_proto::keys::base64(&PEER_KEY);
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    let p = x.t().peer().clone();
    let k = new_b64.clone();
    x.owned(move |d, id| {
        let e = record::PeerEdit {
            public_key: k,
            preshared_key: None,
            endpoint: p.endpoint,
            allowed_ips: p.allowed_ips,
            persistent_keepalive: p.persistent_keepalive,
        };
        record::edit(d, id, record::TunnelEdit { peer: Some(e), ..record::TunnelEdit::default() }, None)
    })
    .await;
    x.stale(true).await;
    let stat = |k: [u8; 32]| PeerStat { public_key: k, endpoint: None, last_handshake: None, rx: 0, tx: 0, allowed_ips: vec![] };
    x.wg.set("nwg2", vec![stat(PEER_KEY), stat(new_key)]);
    x.go();
    x.ev(Event::Boot);
    x.sync().await;
    let text = x.batch_text();
    let no = |k: &str| text.matches(&format!(r#"{{"key":"{k}","no":true}}"#)).count();
    assert_eq!((no(&old_b64), no(&new_b64)), (1, 0), "{text}");
    assert!(!x.t().stale());
    // Устройства нет — дампа нет, `peer no` не шлётся вовсе.
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.stale(true).await;
    x.go();
    x.ev(Event::Boot);
    x.sync().await;
    assert!(!x.batch_text().contains(r#"=","no":true}"#), "{}", x.batch_text());
}

// Запись — правда: PSK в ней нет — снятие в полном применении. Мутация: `Keep` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_reapply_removes_psk_absent_in_record() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.stale(true).await;
    x.go();
    x.ev(Event::Boot);
    x.sync().await;
    assert!(x.batch_text().contains(r#""preshared-key":{"no":true}"#), "{}", x.batch_text());
}

// Приёмка задачи 17: поле `allow-ips` инкрементальное — полное применение снимает
// сети пира из дампа, которых нет в записи; сеть записи не снимается. Мутация: без
// снятий → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_reapply_removes_allow_ips_absent_in_record() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.stale(true).await;
    let live = ["0.0.0.0/0", "10.250.250.0/25", "fd00:250::/64"]
        .map(|s| s.split_once('/').map(|(a, p)| (a.parse().unwrap(), p.parse().unwrap())).unwrap());
    x.wg.set("nwg2", vec![PeerStat { public_key: PEER_KEY, endpoint: None, last_handshake: None, rx: 0, tx: 0, allowed_ips: live.to_vec() }]);
    x.go();
    x.ev(Event::Boot);
    x.sync().await;
    let text = x.batch_text();
    let no = |a: &str, m: &str| text.matches(&format!(r#"{{"address":"{a}","mask":"{m}","no":true}}"#)).count();
    assert_eq!((no("10.250.250.0", "255.255.255.128"), no("fd00:250::", "64"), no("0.0.0.0", "0.0.0.0")), (1, 1, 0), "{text}");
    let (gone, full) = (text.find(r#""no":true}]"#).unwrap(), text.find("keepalive-interval").unwrap());
    assert!(gone > full, "{text}");
    assert!(!x.t().stale());
}

// Ревью приёмки: дамп равен нормализованной записи — снимать нечего. Мутация: запись
// без нормализации → снятие сети записи, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_reapply_dump_equal_to_record_no_allow_ips_removal() {
    let mut x = fx(Be::N, "running", None, |c| c.peer.allowed_ips = vec!["10.250.250.7/24".into(), "fd00:0250::/64".into()]).await;
    x.stale(true).await;
    let live = ["10.250.250.0/24", "fd00:250::/64"]
        .map(|s| s.split_once('/').map(|(a, p)| (a.parse().unwrap(), p.parse().unwrap())).unwrap());
    x.wg.set("nwg2", vec![PeerStat { public_key: PEER_KEY, endpoint: None, last_handshake: None, rx: 0, tx: 0, allowed_ips: live.to_vec() }]);
    x.go();
    x.ev(Event::Boot);
    x.sync().await;
    let text = x.batch_text();
    assert!(text.contains("keepalive-interval"), "{text}");
    assert!(!text.contains(r#""no":true}]"#), "{text}");
    assert!(!x.t().stale());
}

// `stale` виден в наблюдении и после того, как причину снял удачный стоп. Мутация: флаг
// не из записи → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_observe_shows_stale_after_reason_cleared() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.adopted().await;
    x.f.rule("description", Reply::Status("nope"));
    x.edit(x.rename()).await;
    x.intent(false).await;
    x.ev(Event::Disable);
    x.sync().await;
    assert_eq!(x.ups(), [false]);
    assert_eq!(x.reason(), None);
    let o = observe(&x.w, &x.t(), &x.mem()).await;
    assert!(o.stale);
    assert_eq!(o.state, State::Stopped);
}

// I2 (Р16): постановку маршрута по умолчанию у выключенного делает старт; снятие —
// всегда. Мутация: постановка и у выключенного → POST, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i2_default_route_set_only_by_start_when_disabled() {
    let mut x = fx(Be::K, "disabled", Some("tun"), |_| {}).await;
    x.intent(false).await;
    x.go();
    x.edit(record::TunnelEdit { default_route: Some(true), ..record::TunnelEdit::default() }).await;
    assert_eq!(x.sent(), (0, 0), "{:?}", x.posts());
    let mut x = fx(Be::K, "disabled", Some("tun"), |c| c.default_route = true).await;
    x.intent(false).await;
    x.go();
    x.edit(record::TunnelEdit { default_route: Some(false), ..record::TunnelEdit::default() }).await;
    let posts = x.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert!(posts[0].to_string().contains(r#""no":true"#), "{posts:?}");
}

/// Другой туннель держит адрес endpoint в другом устройстве — маршрут не встаёт (Р16).
async fn conflict(x: &Fx, on: bool) {
    let other: TunnelId = "t-cccccc".parse().unwrap();
    x.owned(move |d, _| {
        if d.tunnels.get(&other).is_none() {
            record::create(d, other.clone(), sample("other"), None, 1)?;
        }
        let r = on.then(|| EndpointRoute { ip: "192.0.2.1".parse().unwrap(), dev: "eth9".into(), wan: None, guard: false, parent: None });
        record::set_endpoint_route(d, &other, r)
    })
    .await;
}

// I3: после полного применения поднятого — приём (`start(Adopt)`); чужая причина
// остаётся, пока её не снимет факт. Мутация: снять причину вместо приёма → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i3_reapply_keeps_foreign_reason_until_adopt_fixes() {
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    conflict(&x, true).await;
    x.go();
    x.ev(Event::Boot);
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
    x.stale(true).await;
    x.ev(Event::Boot);
    x.sync().await;
    assert!(!x.t().stale());
    assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
    conflict(&x, false).await;
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    assert_eq!(x.reason(), None);
}

// I4: успешное перенацеливание снимает только причины пути. Мутации: не снимать ни
// одной / снимать любую → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_i4_retarget_clears_only_path_reasons() {
    let parent: TunnelId = PARENT.parse().unwrap();
    let x = child_with(&parent, "running", "running", Some("amneziawg")).await;
    conflict(&x, true).await;
    x.ev(Event::Boot);
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
    conflict(&x, false).await;
    x.ev(parent_up());
    x.sync().await;
    assert_eq!(x.reason(), None, "{:?}", x.lines());
    // Отказ записи (правка имени отвергнута) перенацеливание не снимает.
    x.f.rule("description", Reply::Status("nope"));
    x.edit(x.rename()).await;
    assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());
    let lines = x.lines().len();
    x.ev(parent_up());
    x.sync().await;
    assert!(has(&x.lines()[lines..], "set opkgtun3 peer"), "{:?}", x.lines());
    assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{:?}", x.reason());
}

// M1: nativewg после рестарта — адрес пира из ядра, без DNS: первый WAN не перенацеливает
// на тот же адрес. Мутация: без адреса из ядра → POST, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_m1_native_endpoint_from_kernel_after_restart() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    let ep = "192.0.2.1:51820".parse().unwrap();
    x.wg.set("nwg2", vec![PeerStat { public_key: PEER_KEY, endpoint: Some(ep), last_handshake: None, rx: 0, tx: 0, allowed_ips: vec![] }]);
    x.go();
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    assert_eq!(x.sent(), (0, 0), "{:?}", x.posts());
    assert_eq!(x.mem().endpoint, Some(ep));
}

// M5: стражи выключенного kernel — каждый своим тестом. Мутация раннего (запись нужна и
// для `interface` выключенного) → лишний свежий список, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_m5_disabled_kernel_body_edit_reads_no_record() {
    let mut x = fx(Be::K, "disabled", Some("tun"), |_| {}).await;
    x.intent(false).await;
    x.go();
    x.sync().await;
    let gets = x.gets();
    x.edit(x.new_mtu()).await;
    assert_eq!(x.gets(), gets);
    assert_eq!(x.sent(), (0, 0));
}

// Мутация позднего (после описания — перезапуск и у выключенного) → стоп/старт, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_m5_disabled_kernel_name_and_body_edit_no_restart() {
    let mut x = fx(Be::K, "disabled", Some("tun"), |_| {}).await;
    x.intent(false).await;
    x.go();
    let mut e = x.new_mtu();
    e.name = Some("renamed".into());
    x.edit(e).await;
    let posts = x.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert!(posts[0].to_string().contains("renamed"));
    assert!(x.lines().is_empty() && x.ups().is_empty(), "{:?}", x.lines());
}
