//! Отвергнутая правка nativewg (R092): прежний сервер возвращается, запись ждёт повтора.

use super::*;
use super::check::{NO_LINK, secs};
use super::reroute::{V6_EP, live, on_v6};
use super::stale::peer_edit;
use awgm_proto::check::CheckState;

pub(super) const KEY2: &str = "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCA=";
const PSK: &str = "DDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDA=";
/// Адреса нового сервера и прежнего.
pub(super) const NEW: &str = "192.0.2.77:2408";
pub(super) const OLD: &str = "192.0.2.1:51820";

/// Запись NDMS, какой её делают посланные команды: поля интерфейса и пиры по ключу. Отвергнутый элемент
/// батча не применяется, остальные — применяются.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Router {
    pub(super) fields: BTreeMap<String, Value>,
    pub(super) peers: BTreeMap<String, BTreeMap<String, Value>>,
}

impl Router {
    fn apply(&mut self, cmd: &Value) {
        let Some(body) = cmd["interface"][Be::N.ndms()].as_object() else { return };
        for (k, v) in body {
            for p in v["peer"].as_array().into_iter().flatten() {
                self.peer(p);
            }
            for (f, v) in v.as_object().into_iter().flatten().filter(|(f, _)| *f != "peer") {
                self.fields.insert(format!("{k}.{f}"), v.clone());
            }
            if !v.is_object() {
                self.fields.insert(k.clone(), v.clone());
            }
        }
    }

    fn peer(&mut self, p: &Value) {
        let key = p["key"].as_str().unwrap().to_owned();
        if p["no"] == true {
            self.peers.remove(&key);
            return;
        }
        let at = self.peers.entry(key).or_default();
        for (f, v) in p.as_object().unwrap().iter().filter(|(f, _)| *f != "key") {
            // Снятие сети, которой здесь не было, — пропускается.
            if v[0]["no"] != true {
                at.insert(f.clone(), v.clone());
            }
        }
    }

    /// Батчи, ушедшие с прошлого раза, кроме элементов с `refused`.
    pub(super) fn take(&mut self, x: &Fx, refused: &str) {
        for c in x.posts().iter().flat_map(|p| p.as_array().cloned().unwrap_or_default()) {
            if refused.is_empty() || !c.to_string().contains(refused) {
                self.apply(&c);
            }
        }
        x.f.clear();
    }

    /// Адрес единственного пира и его ключ.
    pub(super) fn server(&self) -> (String, String) {
        assert_eq!(self.peers.len(), 1, "{self:?}");
        let (k, p) = self.peers.first_key_value().unwrap();
        assert!(["endpoint", "connect", "allow-ips"].iter().all(|f| p.contains_key(*f)), "{self:?}");
        (k.clone(), p["endpoint"]["address"].as_str().unwrap().to_owned())
    }
}

/// Поднятый принятый nativewg и его запись на роутере: пир с PSK, сетями, keepalive и привязкой.
pub(super) async fn native(conf: &str, edit: impl FnOnce(&mut TunnelCreate)) -> (Fx, Router) {
    let mut x = fx(Be::N, conf, None, |c| {
        c.peer.preshared_key = Some(PSK.into());
        c.peer.allowed_ips = vec!["10.1.0.0/16".into()];
        c.peer.persistent_keepalive = Some("25".into());
        edit(c);
    })
    .await;
    x.wg.set("nwg2", vec![live(OLD, true)]);
    x.adopted().await;
    // Полная запись — от той же правки в обратную сторону: она и ставила бы её.
    let old = x.t();
    x.edit(whole(&old)).await;
    let mut r = Router::default();
    r.take(&x, "");
    r.fields.insert("description".into(), json!(LABEL));
    x.edit(back(&old)).await;
    r.take(&x, "");
    assert_eq!((r.server(), x.reason()), ((old.peer().public_key.clone(), addr(&old)), None));
    (x, r)
}

fn addr(t: &Tunnel) -> String {
    let ep: SocketAddr = t.peer().endpoint.parse().unwrap();
    if ep.is_ipv4() { ep.to_string() } else { conf::NDMS_ENDPOINT_PLACEHOLDER.into() }
}

/// Другой адрес, ключ прежний.
pub(super) fn server(t: &Tunnel) -> record::TunnelEdit {
    peer_edit(t, |p| {
        p.endpoint = NEW.into();
        p.preshared_key = Some(String::new());
        p.allowed_ips = vec!["10.2.0.0/16".into()];
        p.persistent_keepalive = Some("77".into());
    })
}

/// Другой сервер целиком: и ключ, и ключ интерфейса с MTU.
pub(super) fn whole(t: &Tunnel) -> record::TunnelEdit {
    let mut e = server(t);
    e.peer.as_mut().unwrap().public_key = KEY2.into();
    e.interface = Some(iface(t, KEY2, 1280));
    e
}

fn iface(t: &Tunnel, key: &str, mtu: u16) -> record::InterfaceEdit {
    let i = t.interface().clone();
    record::InterfaceEdit { private_key: Some(key.into()), addresses: i.addresses, mtu, dns: i.dns, awg: i.awg }
}

/// Правка, возвращающая запись к `t`.
pub(super) fn back(t: &Tunnel) -> record::TunnelEdit {
    let psk = t.peer().preshared_key.clone().unwrap_or_default();
    record::TunnelEdit {
        interface: Some(iface(t, &t.interface().private_key, t.interface().mtu)),
        wan: Some(t.wan().clone()),
        ..peer_edit(t, |p| p.preshared_key = Some(psk))
    }
}

impl Fx {
    /// Ждёт повтора: запись — новая, показана не применённой, `stale` в файле нет.
    async fn refused(&self) -> Reason {
        let (t, m) = (self.t(), self.mem());
        assert!(t.restart_pending() && !t.stale());
        let o = observe(&self.w, &t, &m).await;
        assert!(o.stale && matches!(o.state, State::Error(_)), "{:?}", o.state);
        m.reason.unwrap()
    }

    pub(super) async fn on(&self, ev: Event) {
        self.ev(ev);
        self.sync().await;
    }

    /// Правка с отказом роутера на элементы с `at`; ответ — запись роутера после неё.
    pub(super) async fn edit_refused(&self, r: &Router, e: record::TunnelEdit, at: &str) -> Router {
        self.f.rule(at, Reply::Status("nope"));
        self.edit(e).await;
        let mut now = r.clone();
        now.take(self, at);
        now
    }
}

// Отказ первого или второго запроса при смене адреса, ключа (с ключом интерфейса и MTU) и WAN: на роутере —
// прежняя запись целиком и один пир, в хранилище — новая, с причиной. Час без событий и чужие события
// ничего не шлют; «Включить» применяет новую. Мутация: без возврата / возврат без полей интерфейса / без
// `connect`, сетей или PSK / пир отвергнутой правки не снят / `working` не записан / WAN не помнится →
// красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_refused_server_change_returns_old_peer() {
    type Edit = fn(&Tunnel) -> record::TunnelEdit;
    let wan: Edit = |_| record::TunnelEdit { wan: Some(WanRef::Iface("Wireguard0".into())), ..record::TunnelEdit::default() };
    let cases: [(Edit, &str, &str); 7] = [
        (server, NEW, "первый"),
        (server, "10.2.0.0", "второй"),
        (whole, NEW, "ключ"),
        (whole, r#""private-key":"C"#, "ключ интерфейса"),
        (whole, "10.2.0.0", "ключ, второй"),
        (wan, "Wireguard0", "WAN"),
        (|t| record::TunnelEdit { wan: Some(WanRef::Iface("Wireguard0".into())), ..whole(t) }, "\"interval\":77", "всё"),
    ];
    for (edit, at, case) in cases {
        for conf in ["running", "disabled"] {
            let (x, old) = native(conf, |_| {}).await;
            let was = (x.t(), x.mem());
            assert_eq!(x.edit_refused(&old, edit(&was.0), at).await, old, "{case} {conf}");
            assert!(matches!(x.refused().await, Reason::Rejected(m) if m.contains("nope")), "{case}");
            assert_eq!((x.mem().endpoint, x.mem().active_wan), (was.1.endpoint, was.1.active_wan), "{case}");
            tokio::time::sleep(Duration::from_secs(3600)).await;
            for ev in [Event::World, Event::Hook(x.own_hook()), Event::Wan(WanChange::Addr("PPPoE0".into()))] {
                x.on(ev).await;
            }
            assert_eq!(x.posts(), Vec::<Value>::new(), "{case} {conf}");

            x.f.clear_rules();
            x.on(Event::Enable).await;
            let mut now = old.clone();
            now.take(&x, "");
            let t = x.t();
            assert_eq!(now.server(), (t.peer().public_key.clone(), addr(&t)), "{case} {conf}");
            assert_ne!(now, old, "{case} {conf}");
            assert_eq!((t.restart_pending(), t.stale(), x.reason()), (false, false, None), "{case} {conf}");
        }
    }
}

// Ответа нет: применилась правка или нет, возврат ставит прежнюю запись целиком. Повтор — по хуку вне
// своего окна, и имя с ним уходит ещё раз: встало ли оно, неизвестно. Мутация: без ответа не возвращать /
// отказ на снятие отсутствующего пира возврат не прощает / повтор внутри окна / без имени → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_lost_answer_returns_old_peer() {
    for (key, reply) in [(true, Reply::Lost), (true, Reply::Transport), (false, Reply::Lost), (false, Reply::Transport)] {
        let (x, old) = native("running", |_| {}).await;
        x.f.rule(NEW, reply);
        let e = if key { whole(&x.t()) } else { server(&x.t()) };
        x.edit(record::TunnelEdit { name: Some("renamed".into()), ..e }).await;
        assert!(matches!(x.refused().await, Reason::Ndms(_)));
        let posts = x.posts();
        assert!(posts.len() == 3, "{posts:?}");
        for applied in [true, false] {
            let mut now = old.clone();
            for c in posts.iter().skip(usize::from(!applied)).flat_map(|p| p.as_array().unwrap()) {
                now.apply(c);
            }
            now.fields.insert("description".into(), json!(LABEL));
            assert_eq!(now, old, "{key} {applied}");
        }
        x.f.clear();
        x.f.clear_rules();
        x.on(Event::World).await;
        assert_eq!(x.posts().len(), 0, "своё окно");
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.on(Event::World).await;
        let mut now = old.clone();
        now.take(&x, "");
        assert_eq!((now.server().1.as_str(), x.t().restart_pending(), x.reason()), (NEW, false, None));
        assert_eq!(now.fields["description"], "renamed [awgm:t-aaaaaa]");
    }
}

// Правка лежащей включённой записи без ответа: повтор и применяет её, и поднимает туннель. Мутация: удачный
// повтор — не повод старта → лежит, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_retry_of_lying_record_starts_it() {
    let (x, _) = native("disabled", |_| {}).await;
    x.f.rule(NEW, Reply::Transport);
    x.edit(whole(&x.t())).await;
    assert!(matches!(x.refused().await, Reason::Ndms(_)));
    x.after_window().await;
    x.conf("disabled");
    x.w.ndms.ifaces().mark_dirty();
    x.f.clear_rules();
    x.f.clear();
    x.on(Event::World).await;
    assert_eq!((x.ups(), x.reason()), (vec![true], None));
}

// Запись снесли, пока ядро не работало, а правка ждёт: как у любого снесённого — `link` снят, причина своя.
// Мутация: снесённая запись — отказ правки → `link` остался, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_removed_record_is_forgotten() {
    let (mut x, old) = native("running", |_| {}).await;
    x.edit_refused(&old, whole(&x.t()), NEW).await;
    x.f.drop_iface(Be::N.ndms());
    x.w.ndms.ifaces().mark_dirty();
    x.rebooted().await;
    assert_eq!((x.reason(), x.t().link().is_none()), (Some(Reason::RemovedExternally), true));
    assert_eq!(x.posts(), Vec::<Value>::new());
}

// Повтор отвергнут снова — на роутере прежний, второй такой же в журнал не пишется. Ядро перезапустили:
// прежний сервер — из хранилища, снимается его ключ, а не ключ записи. Мутация: `working` стёрт повтором /
// различия повтора — с записью / строка на каждый повтор → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_repeat_refused_and_core_restart_keep_old_server() {
    let (mut x, old) = native("running", |_| {}).await;
    logged("W", "правка не применена");
    let mut now = x.edit_refused(&old, whole(&x.t()), NEW).await;
    for restart in [false, false, true, true] {
        if restart {
            x.rebooted().await;
        } else {
            x.on(Event::Enable).await;
        }
        assert!(!x.posts().is_empty(), "{restart}: повтора нет");
        now.take(&x, NEW);
        // Полное применение ставит и то, чего правка не меняла.
        now.fields.remove("ip.address");
        assert_eq!(now, old, "{restart}");
        assert!(matches!(x.refused().await, Reason::Rejected(_)));
        assert_eq!(x.mem().endpoint, Some(OLD.parse().unwrap()));
    }
    // Правка, первый повтор (в тексте — номер команды, у повтора он другой) и по одной на новую задачу: её
    // память пуста.
    assert_eq!(logged("W", "правка не применена").len(), 4);
    x.f.clear_rules();
    x.rebooted().await;
    now.take(&x, "");
    assert_eq!((now.server(), x.t().restart_pending(), x.reason()), ((KEY2.into(), NEW.into()), false, None));
}

// Ждущую правку сменили ещё раз — от прежнего сервера, а не от отвергнутого; вернули прежний сервер —
// ожидание снято, запись применена целиком: что принял роутер, неизвестно, а имя отвергнутой правки в
// описании осталось бы. Пир при этом не переставляется. Мутация: различия — с записью из события / без
// пометки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_next_edit_starts_from_old_server() {
    let (x, old) = native("running", |_| {}).await;
    let was = x.t();
    let renamed = record::TunnelEdit { name: Some("renamed".into()), ..whole(&was) };
    let mut now = x.edit_refused(&old, renamed, NEW).await;
    x.edit(record::TunnelEdit { name: Some("tun".into()), ..back(&was) }).await;
    assert_eq!((x.t().restart_pending(), x.t().stale(), x.reason()), (false, false, None));
    assert!(!x.batch_text().contains(&format!(r#""key":"{KEY}","no":true"#)), "{}", x.batch_text());
    now.take(&x, "");
    assert_eq!((&now.fields["description"], now.server()), (&json!(LABEL), old.server()));

    now = x.edit_refused(&now, whole(&was), NEW).await;
    x.edit(peer_edit(&x.t(), |p| p.endpoint = "192.0.2.78:2408".into())).await;
    now.take(&x, "");
    assert_eq!((now.server(), x.reason()), ((KEY2.into(), "192.0.2.78:2408".into()), None));
    assert!(!x.t().restart_pending());
}

// «Стоп», выключение в веб-морде и удаление ждущую правку не применяют: сверх своих команд — ничего,
// причины нет. Следующее «Включить» снимает прежнего пира и ставит нового; отвергнуто — туннель не
// поднимается. Мутация: полное применение на «Стоп» / прежний сервер забыт → остался бы второй пир /
// отказ поднимает / выключенный показан применённым → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_stop_and_external_off_drop_waiting() {
    for outside in [false, true] {
        for ok in [true, false] {
            let (x, old) = native("running", |_| {}).await;
            let mut now = x.edit_refused(&old, whole(&x.t()), NEW).await;
            x.after_window().await;
            if outside {
                x.disabled_burst().await;
                tokio::time::sleep(CONF_SETTLE * 2).await;
                x.sync().await;
                assert_eq!(x.posts(), Vec::<Value>::new());
            } else {
                x.intent(false).await;
                x.on(Event::Disable).await;
                assert_eq!(x.posts(), [up_b("Wireguard2", false)]);
                x.after_window().await;
            }
            x.f.clear();
            x.conf("disabled");
            x.w.ndms.ifaces().mark_dirty();
            let o = observe(&x.w, &x.t(), &x.mem()).await;
            assert_eq!((x.t().enabled(), x.reason(), o.state, o.stale), (false, None, State::Stopped, true));
            if ok {
                x.f.clear_rules();
            }
            x.intent(true).await;
            x.on(Event::Enable).await;
            assert_eq!(x.ups(), if ok { vec![true] } else { vec![] }, "{outside}: {:?}", x.posts());
            now.take(&x, if ok { "" } else { NEW });
            if ok {
                assert_eq!((now.server().0.as_str(), x.reason()), (KEY2, None));
            } else {
                assert_eq!(now, old);
                assert!(matches!(x.reason(), Some(Reason::Rejected(_))));
            }
        }
    }
    let (mut x, old) = native("running", |_| {}).await;
    x.edit_refused(&old, whole(&x.t()), NEW).await;
    assert_eq!(x.delete().await, Ok(()));
    until(|| x.closed()).await;
    assert!(!x.batch_text().contains("peer") && x.batch_text().contains(r#""no":true"#), "{}", x.batch_text());
    x.h = None;
}

// Включили обратно в веб-морде: правка применяется сразу, а отвергнута — туннель остаётся на прежнем.
// Мутация: приём без смены → `connect` пиру, которого нет, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_external_enable_applies_waiting() {
    for ok in [true, false] {
        let (x, old) = native("running", |_| {}).await;
        let mut now = x.edit_refused(&old, whole(&x.t()), NEW).await;
        x.intent(false).await;
        x.on(Event::Disable).await;
        x.after_window().await;
        x.f.clear();
        if ok {
            x.f.clear_rules();
        }
        x.raised_outside().await;
        now.take(&x, if ok { "" } else { NEW });
        assert!(x.t().enabled());
        assert_eq!((now.server().1.as_str(), x.t().restart_pending()), (if ok { NEW } else { OLD }, !ok));
        assert_eq!(x.reason().is_none(), ok, "{:?}", x.reason());
    }
}

// Возврат тоже отвергнут или без ответа: видны обе причины, до повода туннель никто не трогает — пир без
// сетей хуже, — а повод ставит новый сервер целиком, хоть прежнего пира в записи и нет. Повтор — по
// причине возврата. Мутация: без `stale` / причина одна / повтор по первой причине / снятие отсутствующего
// — отказ / события WAN ведут к пиру, которого может не быть → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_failed_return_is_finished_by_next_event() {
    for (reply, again) in [(Reply::Status("nope2"), Event::Enable), (Reply::Transport, Event::World), (Reply::Transport, Event::Boot)] {
        let (mut x, _) = native("running", |_| {}).await;
        x.f.rule(NEW, Reply::Status("nope1"));
        x.f.rule(OLD, reply.clone());
        x.edit(whole(&x.t())).await;
        let (t, text) = (x.t(), x.reason().unwrap().to_string());
        assert!(t.stale() && t.restart_pending());
        assert!(text.contains("nope1") && text.contains("прежний сервер не возвращён"), "{text}");
        x.f.clear();
        x.isp2(false);
        if matches!(reply, Reply::Status(_)) {
            tokio::time::sleep(OWN_WINDOW * 2).await;
            x.on(Event::World).await;
            x.on(Event::Wan(WanChange::Up("ISP2".into()))).await;
            assert_eq!(x.posts(), Vec::<Value>::new());
        }
        x.f.clear_rules();
        x.f.drop_peers(Be::N.ndms());
        x.wg.set("nwg2", vec![]);
        tokio::time::sleep(OWN_WINDOW * 2).await;
        if matches!(again, Event::Boot) {
            x.rebooted().await;
        } else {
            x.on(again).await;
        }
        let mut now = Router::default();
        now.take(&x, "");
        assert_eq!(now.server(), (KEY2.into(), NEW.into()));
        let t = x.t();
        assert_eq!((t.stale(), t.restart_pending(), x.reason()), (false, false, None));
    }
}

// Прежний не возвращён, а «Стоп» поднятому шлёт только остановку: полное применение поставило бы ключ интерфейса
// отвергнутой правки; её ставит следующий повод, уже лежащему. DNS нового сервера замолчал — следующий повод
// возвращает прежний. Мутация: полное применение, пока правка ждёт / без посланного не возвращать и тогда → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_after_failed_return_stop_is_bare_and_silent_dns_brings_old_back() {
    for stop in [true, false] {
        let (mut x, old) = native("running", |_| {}).await;
        let dns = x.swap_dns();
        dns.set(Ok("192.0.2.77"));
        x.rebooted().await;
        x.f.rule(NEW, Reply::Status("nope"));
        x.f.rule(OLD, Reply::Transport);
        let mut e = whole(&x.t());
        e.peer.as_mut().unwrap().endpoint = format!("{HOST}:2408");
        x.edit(e).await;
        assert!(x.t().stale() && x.t().restart_pending());
        x.f.clear();
        x.f.clear_rules();
        x.after_window().await;
        if stop {
            x.intent(false).await;
            x.on(Event::Disable).await;
            assert_eq!((x.posts(), x.reason()), (vec![up_b("Wireguard2", false)], None));
            // Записи, которая лежит, правку ставит следующий повод — включат её и в веб-морде: прежний сервер
            // снят, рядом с новым его нет.
            x.f.clear();
            x.after_window().await;
            x.conf("disabled");
            x.w.ndms.ifaces().mark_dirty();
            x.on(Event::Boot).await;
            let mut now = old.clone();
            assert!(x.ups().is_empty(), "{:?}", x.posts());
            now.take(&x, "");
            assert_eq!(now.server(), (KEY2.into(), NEW.into()));
            assert_eq!((x.t().stale(), x.t().on_router().is_some()), (false, false));
        } else {
            dns.set(Err("SERVFAIL"));
            x.on(Event::World).await;
            let mut now = Router { peers: BTreeMap::new(), ..old.clone() };
            now.take(&x, "");
            assert_eq!((&now.peers, &now.fields["wireguard.private-key"]), (&old.peers, &old.fields["wireguard.private-key"]));
            assert!(matches!(x.refused().await, Reason::Dns(_)));
        }
    }
}

// Имя нового сервера не разрешилось: команд нет, туннель на прежнем; повтор — по поводам DNS. Мутация:
// возврат без посланного / без ожидания / удачное перенацеливание прежнего стёрло причину → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_unresolved_server_sends_nothing_and_waits() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    let dns = x.swap_dns();
    dns.set(Err("SERVFAIL"));
    x.wg.set("nwg2", vec![live(OLD, true)]);
    x.adopted().await;
    x.edit(peer_edit(&x.t(), |p| (p.endpoint, p.public_key) = (format!("{HOST}:2408"), KEY2.into()))).await;
    assert!(matches!(x.refused().await, Reason::Dns(_)));
    assert_eq!(x.sent(), (0, 0));
    // Сменился выбор WAN: прежний пир — на новый, правка ждёт с той же причиной.
    x.isp2(false);
    x.on(Event::Wan(WanChange::Up("ISP2".into()))).await;
    assert!(matches!(x.refused().await, Reason::Dns(_)));
    assert!(x.posts().len() == 1 && !x.batch_text().contains(KEY2), "{:?}", x.posts());
    x.f.clear();
    dns.set(Ok("192.0.2.77"));
    x.after_window().await;
    x.on(Event::World).await;
    let text = x.batch_text();
    assert!(text.contains(&format!(r#"{{"key":"{KEY}","no":true}}"#)) && text.contains(NEW), "{text}");
    assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
}

// IPv6: `wg set` нового отказал — прежний возвращается; прежний по IPv6 — его адрес ставит `wg set`, без
// DNS. Мутация: возврат без известного адреса / без `wg set` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_v6_endpoint_is_returned() {
    let (x, old) = native("running", |_| {}).await;
    x.rec.rule("[2001:db8::7]", Run::Fail);
    let e = peer_edit(&x.t(), |p| p.endpoint = "[2001:db8::7]:2408".into());
    assert_eq!(x.edit_refused(&old, e, "нет такого").await, old);
    assert!(matches!(x.refused().await, Reason::Kernel(_)));

    let (mut x, dns) = on_v6().await;
    x.adopted().await;
    dns.set(Err("SERVFAIL"));
    x.f.rule(NEW, Reply::Status("nope"));
    x.edit(peer_edit(&x.t(), |p| p.endpoint = NEW.into())).await;
    // И маршрут до нового: у прежнего, IPv6, своего нет.
    let lines = x.lines();
    assert!(lines[2].contains("route del 192.0.2.77/32"), "{lines:?}");
    assert_eq!(lines[3..], [format!("{WG} set nwg2 peer {KEY} endpoint {V6_EP}")]);
    assert_eq!(x.mem().endpoint, Some(V6_EP.parse().unwrap()));
    assert!(matches!(x.refused().await, Reason::Rejected(_)));
}

// Пока правка ждёт, события ведут прежний сервер: его имя, ключ и привязка. Причина отказа остаётся.
// Мутация: перенацеливание по записи → новый ключ завёл бы пустого пира; WAN в состоянии — из записи →
// красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_wan_events_keep_old_server_alive() {
    let mut x = fx(Be::N, "running", None, |c| {
        c.peer.endpoint = format!("{HOST}:51820");
        c.wan = WanRef::Iface("PPPoE0".into());
    })
    .await;
    let dns = x.swap_dns();
    dns.set(Ok("192.0.2.1"));
    x.wg.set("nwg2", vec![live(OLD, true)]);
    x.adopted().await;
    x.f.rule("192.0.2.77", Reply::Status("nope"));
    let e = peer_edit(&x.t(), |p| (p.endpoint, p.public_key) = (NEW.into(), KEY2.into()));
    x.edit(record::TunnelEdit { wan: Some(WanRef::Auto), ..e }).await;
    let why = x.refused().await;
    x.f.clear();
    dns.set(Ok("192.0.2.5"));
    x.on(Event::Wan(WanChange::Up("PPPoE0".into()))).await;
    let peer = |v: Value| json!({"interface": {"Wireguard2": {"wireguard": {"peer": [v]}}}});
    let want = [json!({"key": KEY, "endpoint": {"address": "192.0.2.5:51820"}}), json!({"key": KEY, "connect": {"via": "PPPoE0"}})];
    assert_eq!(x.posts(), [json!(want.map(peer))]);
    assert_eq!((x.mem().endpoint, x.refused().await), (Some("192.0.2.5:51820".parse().unwrap()), why));
    // Память новой задачи пуста: показана привязка прежнего.
    x.go();
    assert_eq!(observe(&x.w, &x.t(), &x.mem()).await.active_wan.as_deref(), Some("PPPoE0"));
}

// Проверка связи молчит, пока правка ждёт: ответы прежнего сервера о новом не говорят, модуль провала не
// видит; применилась — проверка начинается заново. Мутация: ожидание не ставится → пробы идут, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_check_is_paused_while_waiting() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    let p = x.fake_probe().await;
    p.answer(secs(1), NO_LINK);
    x.wg.set("nwg2", vec![live(OLD, true)]);
    x.adopted().await;
    x.f.rule(NEW, Reply::Status("nope"));
    x.edit(server(&x.t())).await;
    let n = p.count();
    x.pass(3600).await;
    assert_eq!((p.count(), x.check().state, x.check_events()), (n, CheckState::Paused, vec![]));
    x.f.clear_rules();
    p.answer(secs(1), None);
    x.on(Event::Enable).await;
    x.pass(5).await;
    assert_eq!((p.count(), x.check().state), (n + 1, CheckState::Ok));
    assert!(x.log().last().is_some_and(|e| e.ok && e.server_changed), "{:?}", x.log());
}

// Запись уже не применена (`stale`), и следом меняют сервер: сперва смена с возвратом, потом полное
// применение. Отвергнута — прежняя запись возвращается целиком, с остатками прошлой неудачи. Мутация:
// полное применение раньше смены → нового сервера прежнему ключу, прежний потерян, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_server_change_of_stale_record() {
    for ok in [true, false] {
        let (x, old) = native("running", |_| {}).await;
        x.stale(true).await;
        if !ok {
            x.f.rule(NEW, Reply::Status("nope"));
        }
        x.edit(whole(&x.t())).await;
        let text = x.batch_text();
        assert!(text.contains("description"), "полного применения нет: {text}");
        let mut now = old.clone();
        now.take(&x, if ok { "" } else { NEW });
        assert_eq!(now.server(), if ok { (KEY2.into(), NEW.into()) } else { (KEY.into(), OLD.into()) });
        assert_eq!((x.t().stale(), x.t().restart_pending(), x.reason().is_none()), (false, !ok, ok));
    }
}

// Смена и возврат — одно удержание сохранения: пир без сетей во флеш не попадает, хотя адреса роутер не
// отдаёт дольше окна сохранения. Мутация: без удержания на возврат → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_peer_without_nets_is_never_saved() {
    let (x, _) = native("running", |_| {}).await;
    x.after_window().await;
    x.f.clear();
    x.f.peer_lag(u32::MAX);
    x.f.rule("10.2.0.0", Reply::Delay(Duration::from_secs(6), Box::new(Reply::Status("nope"))));
    x.edit(server(&x.t())).await;
    x.after_window().await;
    let seen: Vec<&str> = x.f.posts().iter().filter_map(|p| match p.to_string() {
        t if t.contains("10.2.0.0") => Some("новые сети"),
        t if t.contains("10.1.0.0") => Some("прежние сети"),
        t if t.contains(r#""save""#) => Some("save"),
        _ => None,
    })
    .collect();
    assert_eq!(seen, ["новые сети", "прежние сети", "save"]);
}

// Снятие прежнего пира отвергнуто не потому, что его нет: это отказ правки. Прежний цел, новый снят, повтор
// ставит новый. Мутация: любой отказ снятия прощён → два пира, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_refused_removal_is_refusal() {
    let (x, old) = native("running", |_| {}).await;
    x.f.rule(&format!(r#""key":"{KEY}","no":true"#), Reply::Status("nope"));
    x.edit(whole(&x.t())).await;
    let mut now = old.clone();
    now.take(&x, &format!(r#""key":"{KEY}","no":true"#));
    assert_eq!(now, old);
    assert_eq!(x.f.peers(Be::N.ndms()).into_iter().map(|p| p.0).collect::<Vec<_>>(), [KEY]);
    assert!(matches!(x.refused().await, Reason::Rejected(_)));
    x.f.clear_rules();
    x.on(Event::Enable).await;
    now.take(&x, "");
    assert_eq!((now.server(), x.reason()), ((KEY2.into(), NEW.into()), None));
}
