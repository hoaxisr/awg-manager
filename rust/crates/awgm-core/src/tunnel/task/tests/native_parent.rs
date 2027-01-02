//! nativewg через nativewg (B18, Р26): привязка пира к записи родителя; остальное — за прошивкой.

use super::*;
use super::refusals::via;
use super::reroute::live;
use super::stale::peer_edit;
use super::swap::{KEY2, NEW, OLD, Router, native, whole};

const VIA: &str = r#""connect":{"via":"Wireguard4"}"#;

fn parent() -> TunnelId {
    PARENT.parse().unwrap()
}

/// Туннель под родителем с `parent_conf`; у самого `conf`, поднятый стоит на `OLD`.
async fn kid(parent_conf: &str, conf: &str) -> Fx {
    let x = fx(Be::N, conf, None, |_| {}).await;
    if conf == "running" {
        x.wg.set("nwg2", vec![live(OLD, true)]);
    }
    x.under(&parent(), parent_conf).await;
    x
}

impl Fx {
    /// Родитель стоит на другой записи NDMS: прежнюю снесли, импорт дал новое имя.
    pub(super) async fn parent_link(&self, n: Option<u8>) {
        let l = n.map(|n| Link::from_system(Backend::NativeWg, format!("Wireguard{n}"), format!("nwg{n}")));
        self.owned(move |d, _| record::set_link(d, &parent(), l)).await;
    }
}

// Выключенному сменили путь — к родителю, даже лежащему, и обратно на WAN: привязка уходит записи сразу, одна,
// без адреса и DNS. Иначе включение в веб-морде пошло бы по прежней. Мутация: лежащей записи привязку не слать /
// слать адрес → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_down_record_is_rebound() {
    let mut x = fx(Be::N, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
    x.dns(&[]);
    x.add_parent(&parent(), "disabled").await;
    x.intent(false).await;
    x.go();
    x.on(Event::Boot).await;
    let auto = record::TunnelEdit { wan: Some(WanRef::Auto), ..Default::default() };
    for (e, connect) in [(via(&parent()), json!({"via": "Wireguard4"})), (auto, json!({"via": "PPPoE0"}))] {
        x.f.clear();
        x.edit(e).await;
        let peer = json!({"interface": {"Wireguard2": {"wireguard": {"peer": [{"key": KEY, "connect": connect}]}}}});
        assert_eq!(x.posts(), [json!([peer])]);
        assert_eq!((x.reason(), x.t().on_router().is_some(), x.t().stale()), (None, false, false));
    }
}

// Поднят ли родитель, старту всё равно: пира прошивка вернёт сама. Привязка — к его записи, WAN у туннеля нет, и
// повод ждать WAN — тоже. Пока родитель лежит, это видно; поднялся — видно и это, а команд нет. Мутация: старт ждёт
// родителя / состояние его не смотрит / подъём шлёт команды → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_child_starts_under_lying_parent() {
    for conf in ["disabled", "running"] {
        for wan in [true, false] {
            let mut x = kid(conf, "disabled").await;
            if !wan {
                *x.wan.lock().unwrap() = WanModel::default();
            }
            x.go();
            x.on(Event::Enable).await;
            assert_eq!((x.reason(), x.ups(), x.mem().active_wan), (None, vec![true], None), "{conf} {wan}");
            assert!(x.batch_text().contains(VIA), "{}", x.batch_text());
            assert!(x.notice_up(), "дети этого туннеля ждут его");
            x.hooks(x.conf_hook("running"), true).await;
            assert_eq!(x.observed().await == State::Error(Reason::ParentDown), conf == "disabled", "{conf}");
            x.f.clear();
            x.parent_conf_is("running");
            x.on(parent_up()).await;
            assert_eq!((x.posts(), x.observed().await), (vec![], State::Starting), "{conf} {wan}");
        }
    }
}

// «Перезапустить» под лежащим родителем: стоп и старт. Мутация: лежащий родитель — отказ → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_restarts_under_lying_parent() {
    let mut x = kid("disabled", "running").await;
    x.adopted().await;
    x.on(Event::Restart).await;
    assert_eq!((x.ups(), x.reason()), (vec![false, true], None));
    assert!(x.batch_text().contains(VIA), "{}", x.batch_text());
}

// Правка ведёт работающий туннель к лежащему родителю: применена сразу и целиком, причина видна. Прежнего WAN в
// памяти нет. Мутация: правка ждёт / WAN остался показан → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_edit_under_lying_parent_applied() {
    for conf in ["disabled", "running"] {
        let (x, old) = native("running", |_| {}).await;
        x.add_parent(&parent(), conf).await;
        x.edit(record::TunnelEdit { wan: via(&parent()).wan, ..whole(&x.t()) }).await;
        assert_eq!((x.reason(), x.t().restart_pending(), x.mem().active_wan), (None, false, None), "{conf}");
        assert!(x.batch_text().contains(VIA), "{}", x.batch_text());
        let mut now: Router = old;
        now.take(&x, "");
        assert_eq!(now.server(), (KEY2.into(), NEW.into()));
        assert_eq!(x.observed().await == State::Error(Reason::ParentDown), conf == "disabled", "{conf}");
    }
}

// Записи у родителя нет: правка не уходит «через любой WAN», а ждёт, туннель работает прежним путём. Появилась —
// правку ставит подъём родителя. Мутация: нет записи — «любой» / подъём — не повод ждущей правке → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_never_bypasses_missing_parent() {
    let (x, _) = native("running", |_| {}).await;
    x.add_parent(&parent(), "running").await;
    x.parent_link(None).await;
    x.edit(record::TunnelEdit { wan: via(&parent()).wan, ..whole(&x.t()) }).await;
    assert_eq!((x.reason(), x.posts(), x.t().restart_pending()), (Some(Reason::ParentGone), vec![], true));
    x.parent_link(Some(4)).await;
    x.on(parent_up()).await;
    assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
    assert!(x.batch_text().contains(VIA), "{}", x.batch_text());
}

// DDNS: новый адрес уходит с привязкой к родителю, и к лежащему — тоже. Мутация: лежащего ждать / без привязки →
// красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_ddns_goes_via_parent() {
    for up in [true, false] {
        let (x, dns) = named().await;
        dns.set(Ok("192.0.2.9"));
        x.parent_conf_is(if up { "running" } else { "disabled" });
        x.on(Event::Wan(WanChange::Up("PPPoE0".into()))).await;
        let text = x.batch_text();
        assert!(text.contains("192.0.2.9:51820") && text.contains(VIA), "{up}: {text}");
        assert_eq!((x.reason(), x.mem().active_wan), (None, None), "{up}");
    }
}

// Записи у нового родителя ещё нет — привязать не к чему: правка выключенного не выдаётся за применённую и не
// уходит «через любой WAN», а ставит её «Включить». Мутация: нет записи — пропустить / «любой» → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_down_record_waits_for_parent_record() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.add_parent(&parent(), "running").await;
    x.parent_link(None).await;
    x.intent(false).await;
    x.go();
    x.edit(via(&parent())).await;
    assert_eq!((x.posts(), x.reason(), x.t().on_router().is_some()), (vec![], Some(Reason::ParentGone), true));
    x.parent_link(Some(4)).await;
    x.intent(true).await;
    x.on(Event::Enable).await;
    assert_eq!((x.reason(), x.ups(), x.t().on_router().is_some()), (None, vec![true], false));
    assert!(x.batch_text().contains(VIA), "{}", x.batch_text());
}

/// Поднятый через родителя, сервер задан именем.
async fn named() -> (Fx, Arc<super::reroute::SwapDns>) {
    let (mut x, dns) = fresh_named("running").await;
    x.adopted().await;
    (x, dns)
}

/// То же до старта ядра, у самого `conf`.
async fn fresh_named(conf: &str) -> (Fx, Arc<super::reroute::SwapDns>) {
    let mut x = kid("running", conf).await;
    let e = peer_edit(&x.t(), |p| p.endpoint = format!("{HOST}:51820"));
    x.owned(move |d, id| {
        record::edit(d, id, e, None)?;
        let now = d.tunnels.get(id).unwrap().config();
        record::set_working(d, id, Some(now))
    })
    .await;
    let dns = x.swap_dns();
    dns.set(Ok("192.0.2.1"));
    (x, dns)
}

fn no_v6(r: Option<Reason>) -> bool {
    matches!(r, Some(Reason::Unsupported(s)) if s.contains("IPv4") && s.contains("через туннель"))
}

// У имени сервера один IPv6: ребёнка с ним не заводим — ни стартом, ни правкой сервера, ни правкой пути, и
// «Перезапустить» работающего не гасит. Команд нет, работающий — на прежнем. Есть и IPv4 — правка пути ставит его.
// Мутация: любой из поводов без проверки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_child_refuses_v6_server() {
    const V6: &str = "2001:db8::1";
    let (mut x, dns) = fresh_named("disabled").await;
    dns.set(Ok(V6));
    x.go();
    x.on(Event::Enable).await;
    assert!(no_v6(x.reason()) && x.posts().is_empty(), "{:?} {:?}", x.reason(), x.posts());

    let (x, dns) = named().await;
    dns.set(Ok(V6));
    x.edit(peer_edit(&x.t(), |p| p.endpoint = "other.example:443".into())).await;
    assert!(no_v6(x.reason()) && x.posts().is_empty() && x.t().restart_pending(), "{:?} {:?}", x.reason(), x.posts());

    let (x, dns) = named().await;
    dns.set(Ok(V6));
    x.on(Event::Restart).await;
    assert!(no_v6(x.reason()) && x.posts().is_empty(), "{:?} {:?}", x.reason(), x.posts());

    for v4 in [false, true] {
        let (mut x, dns) = super::reroute::on_v6().await;
        x.add_parent(&parent(), "running").await;
        x.adopted().await;
        if v4 {
            dns.set_all(&[V6, "192.0.2.9"]);
        }
        x.edit(via(&parent())).await;
        assert_eq!(no_v6(x.reason()), !v4, "{:?}", x.reason());
        assert_eq!((x.posts().is_empty(), x.t().restart_pending()), (!v4, !v4));
        assert_eq!(x.batch_text().contains("192.0.2.9:51820"), v4, "{}", x.batch_text());
    }
}

// DDNS сменил IPv4 на IPv6: работаем на прежнем адресе, строка в журнале. Через WAN такая смена — как была. Мутация:
// адрес уходит и ребёнку / молча → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_child_keeps_v4_on_ddns_to_v6() {
    let (x, dns) = named().await;
    dns.set(Ok("2001:db8::1"));
    crate::log::take_lines();
    x.on(Event::Wan(WanChange::Up("PPPoE0".into()))).await;
    assert_eq!((x.sent(), x.reason()), ((0, 0), None), "{:?}", x.lines());
    assert_eq!(logged("W ", "адрес прежний").len(), 1);
    assert_eq!(x.mem().endpoint, Some("192.0.2.1:51820".parse().unwrap()));
}
