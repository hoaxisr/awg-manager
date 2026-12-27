//! Неприменённая правка (`stale`): v6 endpoint и повтор по событию.

use super::*;
use super::reroute::PEER_KEY;
use super::reroute::V6_EP;
use super::reroute::live;

// --- Неприменённая правка (`stale`), ревью задачи 14 ---

impl Fx {
    pub(super) async fn stale(&self, on: bool) {
        self.owned(move |d, id| record::set_stale(d, id, on)).await;
    }

    pub(super) fn batch_text(&self) -> String {
        self.posts().iter().map(Value::to_string).collect::<Vec<_>>().join("\n")
    }
}

pub(super) fn peer_edit(t: &Tunnel, f: impl FnOnce(&mut record::PeerEdit)) -> record::TunnelEdit {
    let p = t.peer().clone();
    let mut e = record::PeerEdit {
        public_key: p.public_key,
        preshared_key: None,
        endpoint: p.endpoint,
        allowed_ips: p.allowed_ips,
        persistent_keepalive: p.persistent_keepalive,
    };
    f(&mut e);
    record::TunnelEdit { peer: Some(e), ..record::TunnelEdit::default() }
}

pub(super) fn to_pppoe() -> record::TunnelEdit {
    record::TunnelEdit { wan: Some(WanRef::Iface("PPPoE0".into())), ..record::TunnelEdit::default() }
}

// Адрес IPv6 после правки полей пира — из памяти, пустой (рестарт ядра) — из устройства; DNS нет.
// Адрес IPv4 держит сам NDMS. Мутация: только память / резолв / адрес не передан / `wg set` и для
// IPv4 → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_v6_endpoint_after_edit_from_memory_or_device() {
    for mem in [true, false] {
        let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        let dns = x.swap_dns();
        dns.set(Ok("2001:db8::1"));
        x.wg.set("nwg2", vec![live(V6_EP, true)]);
        if mem {
            x.adopted().await;
            x.wg.set("nwg2", vec![live(conf::NDMS_ENDPOINT_PLACEHOLDER, true)]);
        } else {
            x.go();
        }
        let calls = dns.calls.load(std::sync::atomic::Ordering::SeqCst);
        x.edit(peer_edit(&x.t(), |p| p.persistent_keepalive = Some("25".into()))).await;
        assert_eq!(x.lines(), [format!("{WG} set nwg2 peer {} endpoint {V6_EP}", forms::base64(&PEER_KEY))], "{mem}");
        assert_eq!(dns.calls.load(std::sync::atomic::Ordering::SeqCst), calls);
        assert_eq!(x.reason(), None);
    }
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.wg.set("nwg2", vec![live("192.0.2.1:51820", true)]);
    x.adopted().await;
    x.edit(peer_edit(&x.t(), |p| p.persistent_keepalive = Some("25".into()))).await;
    assert_eq!((x.posts().len(), x.lines().len()), (1, 0), "{:?}", x.lines());
}

// Смена WAN ставит нового пира на адрес из памяти или из устройства, DNS нет. `0.0.0.0` в
// устройстве — не адрес: резолв. Мутация: адрес не передан / только IPv6 / `0.0.0.0` в счёт →
// красный.
#[tokio::test(start_paused = true)]
async fn tunnels_wan_edit_renews_peer_at_known_endpoint() {
    for (mem, at, resolved) in [(true, "192.0.2.5:51820", false), (false, "192.0.2.5:51820", false), (false, "0.0.0.0:51820", true)] {
        let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        let dns = x.swap_dns();
        dns.set(Ok("192.0.2.5"));
        x.wg.set("nwg2", vec![live(at, true)]);
        if mem {
            x.adopted().await;
            x.wg.set("nwg2", vec![]);
        } else {
            x.go();
        }
        let calls = dns.calls.load(std::sync::atomic::Ordering::SeqCst);
        x.edit(to_pppoe()).await;
        assert_eq!(x.reason(), None);
        let text = x.batch_text();
        assert!(text.contains(r#""no":true"#) && text.contains(r#""endpoint":{"address":"192.0.2.5:51820"}"#), "{text}");
        assert_eq!(dns.calls.load(std::sync::atomic::Ordering::SeqCst) - calls, usize::from(resolved), "{mem} {at}");
        assert_eq!(x.mem().endpoint, Some("192.0.2.5:51820".parse().unwrap()));
    }
}

// Состояние после смены WAN показывает новый: явная привязка — она, и когда это не WAN модели
// (`Wireguard0`), авто — выбор модели. Списков сверх обычной правки нет, событие WAN после неё
// лишнего не шлёт. Мутация: память прежняя / явная только из модели → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_wan_edit_updates_active_wan() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.wg.set("nwg2", vec![live("192.0.2.1:51820", true)]);
    x.adopted().await;
    let mut lists = Vec::new();
    x.edit(x.rename()).await;
    lists.push(x.gets());
    for (wan, active) in [(WanRef::Iface("Wireguard0".into()), "Wireguard0"), (WanRef::Auto, "PPPoE0")] {
        let before = x.gets();
        x.edit(record::TunnelEdit { wan: Some(wan), ..record::TunnelEdit::default() }).await;
        assert_eq!(x.reason(), None);
        assert_eq!(observe(&x.w, &x.t(), &x.mem()).await.active_wan.as_deref(), Some(active));
        lists.push(x.gets() - before);
    }
    // Чтение адреса пира — одно на смену, список — один, как у любой правки.
    assert_eq!(lists, [1, 2, 2]);
    let posts = x.posts().len();
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    assert_eq!(x.posts().len(), posts, "{:?}", x.posts());
}

// Отказ правки и лежащая запись память не меняют; поднятая не нами — меняет. Мутация: без
// проверки итога / без проверки, что поднята → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_wan_edit_keeps_active_wan_unless_applied_to_raised() {
    for (conf, enabled, ok, want) in [
        ("running", true, true, "Wireguard0"),
        ("running", false, true, "Wireguard0"),
        ("running", true, false, "PPPoE0"),
        ("disabled", false, true, "PPPoE0"),
    ] {
        let mut x = fx(Be::N, "running", None, |_| {}).await;
        x.wg.set("nwg2", vec![live("192.0.2.1:51820", true)]);
        x.adopted().await;
        x.intent(enabled).await;
        x.conf(conf);
        if !ok {
            x.f.rule("allow-ips", Reply::Status("nope"));
        }
        // Вместе с сервером: правка лежащей тоже применяется.
        let e = peer_edit(&x.t(), |p| p.endpoint = "192.0.2.7:2408".into());
        x.edit(record::TunnelEdit { wan: Some(WanRef::Iface("Wireguard0".into())), ..e }).await;
        assert_eq!(x.mem().active_wan.as_deref(), Some(want), "{conf} {enabled} {ok}");
    }
}

// Полное применение до нового резолва: имя не разрешилось — пир остаётся на прежнем IPv6-адресе,
// а не на заглушке. Мутация: адрес не передан → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_v6_endpoint_survives_reapply_without_dns() {
    let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
    x.swap_dns().set(Err("SERVFAIL"));
    x.wg.set("nwg2", vec![live(V6_EP, true)]);
    x.stale(true).await;
    x.go();
    x.ev(Event::Boot);
    x.sync().await;
    assert_eq!(x.lines(), [format!("{WG} set nwg2 peer {} endpoint {V6_EP}", forms::base64(&PEER_KEY))]);
    assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
}

// Смена IPv6-сервера не применилась: в памяти ещё прежний, повтор ставит новый — из записи.
// Мутация: память раньше записи → `wg set` прежнего, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_v6_endpoint_after_failed_server_change_is_the_new_one() {
    let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = V6_EP.into()).await;
    x.wg.set("nwg2", vec![live(V6_EP, true)]);
    x.adopted().await;
    x.f.rule("\"endpoint\"", Reply::Status("nope"));
    x.edit(peer_edit(&x.t(), |p| p.endpoint = "[2001:db8::2]:51820".into())).await;
    assert!(x.t().stale());
    x.f.clear_rules();
    x.ev(Event::Enable);
    x.sync().await;
    assert!(!x.t().stale());
    let lines = x.lines();
    assert!(!lines.is_empty() && lines.iter().all(|l| l.ends_with("endpoint [2001:db8::2]:51820")), "{lines:?}");
}

// Ревью круга 8, N10: сервер задан именем, новый пир встал, а сети отвергнуты — прежний
// IPv6-адрес новому пиру повтор не ставит. Отказ правки без смены сервера, и смены WAN, адрес не
// забывает.
// Мутация: память не забыта / забыта при любом отказе → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_v6_endpoint_of_old_server_forgotten_after_failed_change() {
    for case in ["сервер", "сети", "WAN"] {
        let moved = case == "сервер";
        let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        let dns = x.swap_dns();
        dns.set(Ok("2001:db8::1"));
        x.wg.set("nwg2", vec![live(V6_EP, true)]);
        x.adopted().await;
        x.f.rule("allow-ips", Reply::Status("nope"));
        if moved {
            dns.set(Ok("192.0.2.77"));
        }
        let e = match case {
            "сервер" => peer_edit(&x.t(), |p| p.endpoint = "other.example.com:51820".into()),
            "сети" => peer_edit(&x.t(), |p| p.allowed_ips = vec!["10.0.0.0/8".into()]),
            _ => to_pppoe(),
        };
        x.edit(e).await;
        assert!(x.t().stale());
        // Новый пир — с заглушкой и без сетей.
        x.wg.set("nwg2", vec![live(conf::NDMS_ENDPOINT_PLACEHOLDER, false)]);
        x.lines_from = x.rec.lines().len();
        x.f.clear_rules();
        x.ev(Event::Enable);
        x.sync().await;
        assert!(!x.t().stale());
        let lines = x.lines();
        assert_eq!(lines.is_empty(), moved, "{case}: {lines:?}");
        if !moved {
            // Первым — ещё до перенацеливания: повтор с адресом из памяти.
            assert_eq!(lines.len(), 2, "{lines:?}");
        }
        assert_eq!(x.mem().endpoint, Some(if moved { "192.0.2.77:51820" } else { V6_EP }.parse().unwrap()));
    }
}

// CARRY задачи 11/12: неприменённая правка видна причиной, переживает время без
// повтора и применяется заново по событию таблицы. Мутация: `stale` не повод повтора по
// таблице → описание не дослано, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_failed_edit_reapplied_by_event() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
        x.adopted().await;
        x.f.rule("description", Reply::Transport);
        x.edit(x.rename()).await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{be:?}: {:?}", x.reason());
        assert!(x.t().stale(), "{be:?}");
        assert_eq!(x.posts().len(), 1);
        x.f.clear_rules();
        tokio::time::sleep(Duration::from_secs(3600)).await;
        x.sync().await;
        assert_eq!(x.posts().len(), 1, "{be:?}");
        x.ev(Event::World);
        x.sync().await;
        assert!(x.posts()[1].to_string().contains("renamed"), "{be:?}: {:?}", x.posts());
        assert!(!x.t().stale(), "{be:?}");
        // Причину снял факт приёма (ревью I3), а не применение.
        assert_eq!(x.reason(), None, "{be:?}");
        assert!(x.ups().is_empty(), "{be:?}: {:?}", x.posts());
    }
}

// Смена сервера снимает пира. Снятие прошло, постановка — нет: запись не применена, и
// второй проход ставит пира целиком, с новым сервером и `connect`. Повод — тот же, что у
// смены ключа: отказ NDMS повторяют действия пользователя, обрыв — и события таблицы.
// Так же — отказ второго запроса, с сетями и keepalive: повтор возвращает и их. Мутация:
// полное применение без пира / без старта после него / отказ второго не в счёт → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_endpoint_edit_half_done_peer_restored_by_second_pass() {
    for (at, reply, again) in [
        ("\"endpoint\"", Reply::Status("nope"), Event::Enable),
        ("\"endpoint\"", Reply::Transport, Event::World),
        ("allow-ips", Reply::Status("nope"), Event::Enable),
        ("allow-ips", Reply::Transport, Event::World),
    ] {
        let mut x = fx(Be::N, "running", Some("amneziawg"), |_| {}).await;
        x.adopted().await;
        let p = x.t().peer().clone();
        let no = format!(r#"{{"key":"{}","no":true}}"#, p.public_key);
        x.f.rule(at, reply);
        let e = record::PeerEdit {
            public_key: p.public_key,
            preshared_key: None,
            endpoint: "192.0.2.77:2408".into(),
            allowed_ips: p.allowed_ips,
            persistent_keepalive: Some("25".into()),
        };
        x.edit(record::TunnelEdit { peer: Some(e), ..record::TunnelEdit::default() }).await;
        assert!(x.batch_text().contains(&no), "{}", x.batch_text());
        assert!(x.t().stale());
        assert!(x.reason().is_some());
        // Пира на устройстве нет, либо он там без сетей: второму проходу всё равно.
        x.wg.set("nwg2", vec![]);
        x.f.clear_rules();
        let sent = x.posts().len();
        // Событие таблицы внутри своего окна — эхо, не повод.
        tokio::time::sleep(Duration::from_secs(3600)).await;
        x.ev(again);
        x.sync().await;
        let second = json!(x.posts()[sent..]).to_string();
        let ep = r#""endpoint":{"address":"192.0.2.77:2408"}"#;
        for want in ["allow-ips", "keepalive-interval", ep, r#""connect":"#] {
            assert!(second.contains(want), "{want}: {second}");
        }
        assert!(!second.contains(&no), "{second}");
        assert!(!x.t().stale());
        assert_eq!(x.reason(), None);
    }
}

// C1: детерминированный отказ полного применения не держит шаг. Мутация: отказ
// применения — конец шага → `up:false` не ушёл, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_c1_stale_rejected_disable_still_stops() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
        x.adopted().await;
        x.f.rule("description", Reply::Status("nope"));
        x.edit(x.rename()).await;
        assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{be:?}: {:?}", x.reason());
        assert!(x.t().stale());
        x.intent(false).await;
        x.ev(Event::Disable);
        x.sync().await;
        assert_eq!(x.ups(), [false], "{be:?}: {:?}", x.posts());
        assert!(x.t().stale(), "{be:?}");
    }
}

// C1, вариант «Старт»: отказ полного применения не держит старт. Мутация: отказ —
// конец шага → `up:true` не ушёл, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_c1_stale_rejected_enable_still_starts() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "disabled", None, |_| {}).await;
        x.intent(false).await;
        x.f.rule("description", Reply::Status("nope"));
        x.go();
        x.edit(x.rename()).await;
        assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{be:?}: {:?}", x.reason());
        assert!(x.t().stale());
        x.intent(true).await;
        x.ev(Event::Enable);
        x.sync().await;
        assert_eq!(x.ups(), [true], "{be:?}: {:?}", x.posts());
        assert!(x.t().stale(), "{be:?}");
    }
}

// Р5: поднятый не нами при «выключен» полным применением не трогается ни по одному
// поводу; `stale` остаётся. Мутация: без проверки → POST, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r5_external_running_not_reapplied() {
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "running", Some("amneziawg"), |_| {}).await;
        x.intent(false).await;
        x.stale(true).await;
        x.go();
        x.ev(Event::Boot);
        x.ev(Event::KmodLoaded);
        x.sync().await;
        x.edit(x.rename()).await;
        assert_eq!(x.sent(), (0, 0), "{be:?}: {:?}", x.posts());
        assert!(x.t().stale(), "{be:?}");
        // Карта не прочитана — неизвестно, лежит ли: применение и не начинается (его отказ
        // оставил бы причину). Мутация: молчащая карта = «лежит» → красный.
        x.f.rule("", Reply::FailList);
        x.w.ndms.ifaces().mark_dirty();
        x.ev(Event::KmodLoaded);
        x.sync().await;
        assert_eq!((x.sent(), x.reason()), ((0, 0), None), "{be:?}: {:?}", x.posts());
    }
}
