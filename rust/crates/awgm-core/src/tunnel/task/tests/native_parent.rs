//! nativewg через nativewg (B18, Р26): привязка пира к записи родителя и его ожидание.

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
    /// Ждёт родителя: причина своя, а не «WAN не поднят», и роутеру не ушло ничего.
    fn assert_awaits(&self) {
        assert_eq!((self.reason(), self.posts(), self.lines().len()), (Some(Reason::ParentDown), vec![], 0));
    }

    /// Родитель стоит на другой записи NDMS: прежнюю снесли, импорт дал новое имя.
    async fn parent_link(&self, n: Option<u8>) {
        let l = n.map(|n| Link::from_system(Backend::NativeWg, format!("Wireguard{n}"), format!("nwg{n}")));
        self.owned(move |d, _| record::set_link(d, &parent(), l)).await;
    }

    async fn parent_conf(&self, conf: &str) {
        self.iface("Wireguard4", "par [awgm:t-bbbbbb]", conf);
        self.w.ndms.ifaces().mark_dirty();
    }
}

// Родитель лежит, а WAN поднят или нет — «ждёт родителя», команд нет; WAN поводом не служит, и слово
// его задачи без карты — тоже. Поднялся — старт с привязкой к его записи, WAN у туннеля нет. Мутация: `via_of` отдаёт «любой» / ожидание не
// смотрится → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_child_starts_after_parent_up() {
    for wan in [true, false] {
        let mut x = kid("disabled", "disabled").await;
        if !wan {
            *x.wan.lock().unwrap() = WanModel::default();
        }
        x.go();
        x.on(Event::Enable).await;
        x.assert_awaits();
        x.on(Event::Wan(WanChange::Up("PPPoE0".into()))).await;
        x.assert_awaits();
        x.on(parent_up()).await;
        x.assert_awaits();
        x.parent_conf("running").await;
        x.on(parent_up()).await;
        assert_eq!((x.reason(), x.ups(), x.mem().active_wan), (None, vec![true], None), "{wan}");
        assert!(x.batch_text().contains(VIA), "{}", x.batch_text());
        assert!(x.notice_up(), "дети этого туннеля ждут его");
    }
}

// Родитель поднят снова: привязка повторяется на прежнем адресе одним запросом — пир, сети и интерфейс не
// трогаются. Имя записи — нынешнее. Чужой туннель повода не замечает. Мутация: `ParentUp` работающему
// отбрасывается / пир ставится заново / привязка — к прежней записи → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_running_rebinds_on_parent_up() {
    let mut x = kid("running", "running").await;
    x.adopted().await;
    x.parent_restarted().await;
    x.parent_link(Some(7)).await;
    x.iface("Wireguard7", "par [awgm:t-bbbbbb]", "running");
    x.w.ndms.ifaces().mark_dirty();
    x.parent_restarted().await;
    let peer = |f: Value| {
        let mut p = json!({"key": KEY});
        p.as_object_mut().unwrap().extend(f.as_object().unwrap().clone());
        json!({"interface": {"Wireguard2": {"wireguard": {"peer": [p]}}}})
    };
    let bind = |to: &str| json!([peer(json!({"endpoint": {"address": OLD}})), peer(json!({"connect": {"via": to}}))]);
    assert_eq!(x.posts(), [bind("Wireguard4"), bind("Wireguard7")]);
    assert_eq!((x.reason(), x.mem().active_wan), (None, None));

    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.wg.set("nwg2", vec![live(OLD, true)]);
    x.adopted().await;
    x.on(parent_up()).await;
    assert_eq!(x.sent(), (0, 0));
}

// Старт ядра: поднятый под лежащим родителем — «ждёт родителя», под поднятым — команд нет. Подъём родителя
// снимает причину. Мутация: приём родителя не смотрит → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_boot_shows_parent_down() {
    let mut x = kid("disabled", "running").await;
    x.rebooted().await;
    x.assert_awaits();
    x.parent_conf("running").await;
    x.on(parent_up()).await;
    assert_eq!((x.reason(), x.ups()), (None, vec![]));
    assert!(x.batch_text().contains(VIA), "{}", x.batch_text());
    let mut x = kid("running", "running").await;
    x.adopted().await;
    assert_eq!(x.sent(), (0, 0));
}

// Правка ведёт работающий туннель к лежащему родителю: он остаётся на прежнем пути и ждёт, как kernel.
// Поднялся — правка применена целиком, одним разом, и WAN в памяти больше нет. К поднятому — сразу.
// Мутация: правка уходит, не дождавшись / перенацеливание вслед за правкой / прежний WAN остался показан →
// красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_edit_waits_for_parent() {
    let (x, old) = native("running", |_| {}).await;
    x.add_parent(&parent(), "disabled").await;
    x.edit(record::TunnelEdit { wan: via(&parent()).wan, ..whole(&x.t()) }).await;
    x.assert_awaits();
    assert!(x.t().restart_pending() && !x.t().stale());
    assert_eq!(x.mem().active_wan.as_deref(), Some("PPPoE0"));
    x.parent_conf("running").await;
    x.on(parent_up()).await;
    assert_eq!((x.reason(), x.t().restart_pending(), x.mem().active_wan, x.posts().len()), (None, false, None, 2));
    assert!(x.batch_text().contains(VIA), "{}", x.batch_text());
    let mut now: Router = old;
    now.take(&x, "");
    assert_eq!(now.server(), (KEY2.into(), NEW.into()));

    let (x, _) = native("running", |_| {}).await;
    x.add_parent(&parent(), "running").await;
    x.edit(via(&parent())).await;
    assert_eq!((x.reason(), x.t().restart_pending(), x.mem().active_wan), (None, false, None));
    assert!(x.batch_text().contains(VIA), "{}", x.batch_text());
}

// Записи у родителя нет: смена сервера не уходит «через любой WAN», а ждёт. «Стоп» и «Старт» при уже
// поднятом родителе её доводят. Мутация: нет записи — «любой» / «Включить» ждущую правку не повторяет →
// красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_never_bypasses_missing_parent() {
    let mut x = kid("running", "running").await;
    x.adopted().await;
    x.parent_link(None).await;
    x.edit(whole(&x.t())).await;
    x.assert_awaits();
    x.intent(false).await;
    x.on(Event::Disable).await;
    x.parent_link(Some(4)).await;
    x.conf("disabled");
    x.w.ndms.ifaces().mark_dirty();
    x.after_window().await;
    x.f.clear();
    x.intent(true).await;
    x.on(Event::Enable).await;
    assert_eq!((x.reason(), x.ups(), x.t().restart_pending()), (None, vec![true], false));
    let text = x.batch_text();
    assert!(text.contains(&format!(r#""key":"{KEY}","no":true"#)) && text.contains(VIA), "{text}");
}

// Старт ядра под лежащим родителем, память пуста. Поднялся — привязка на адресе из DNS, а молчит он — на том, что
// в устройстве; `0.0.0.0` там — не адрес. Мутация: без адреса из устройства / адрес ищется как у kernel → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_rebinds_at_device_address() {
    for (at, dns, want) in [
        ("192.0.2.5:51820", true, Some("192.0.2.9:51820")),
        ("192.0.2.5:51820", false, Some("192.0.2.5:51820")),
        ("0.0.0.0:51820", false, None),
    ] {
        let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        let answer = [(HOST, Ok(vec!["192.0.2.9".parse().unwrap()]))];
        x.dns(if dns { &answer } else { &[] });
        x.wg.set("nwg2", vec![live(at, true)]);
        x.under(&parent(), "disabled").await;
        x.rebooted().await;
        x.assert_awaits();
        x.parent_conf("running").await;
        x.on(parent_up()).await;
        let Some(want) = want else {
            assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
            continue;
        };
        assert_eq!(x.reason(), None, "{at} {dns}");
        let text = x.batch_text();
        assert!(text.contains(want) && text.contains(VIA), "{text}");
    }
}

// DDNS: новый адрес уходит с привязкой к родителю; родитель лежит — причина, команд нет. Мутация:
// перенацеливание родителя не смотрит / без привязки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_ddns_goes_via_parent() {
    for up in [true, false] {
        let mut x = kid("running", "running").await;
        let e = peer_edit(&x.t(), |p| p.endpoint = format!("{HOST}:51820"));
        x.owned(move |d, id| {
            record::edit(d, id, e, None)?;
            let now = d.tunnels.get(id).unwrap().config();
            record::set_working(d, id, Some(now))
        })
        .await;
        let dns = x.swap_dns();
        dns.set(Ok("192.0.2.1"));
        x.adopted().await;
        dns.set(Ok("192.0.2.9"));
        x.parent_conf(if up { "running" } else { "disabled" }).await;
        x.on(Event::Wan(WanChange::Up("PPPoE0".into()))).await;
        if !up {
            x.assert_awaits();
            continue;
        }
        let text = x.batch_text();
        assert!(text.contains("192.0.2.9:51820") && text.contains(VIA), "{text}");
        assert_eq!((x.reason(), x.mem().active_wan), (None, None));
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
    for (e, connect) in [(via(&parent()), json!({"via": "Wireguard4"})), (auto, json!(true))] {
        x.f.clear();
        x.edit(e).await;
        let peer = json!({"interface": {"Wireguard2": {"wireguard": {"peer": [{"key": KEY, "connect": connect}]}}}});
        assert_eq!(x.posts(), [json!([peer])]);
        assert_eq!((x.reason(), x.t().on_router().is_some(), x.t().stale()), (None, false, false));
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
    assert_eq!((x.posts(), x.reason(), x.t().on_router().is_some()), (vec![], Some(Reason::ParentDown), true));
    x.parent_link(Some(4)).await;
    x.intent(true).await;
    x.on(Event::Enable).await;
    assert_eq!((x.reason(), x.ups(), x.t().on_router().is_some()), (None, vec![true], false));
    assert!(x.batch_text().contains(VIA), "{}", x.batch_text());
}
