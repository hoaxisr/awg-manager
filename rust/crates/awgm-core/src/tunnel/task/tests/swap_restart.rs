//! Смена сервера nativewg (R092), прерванная остановкой ядра, чужим событием или второй правкой: прежний
//! сервер записан вместе с правкой, и на роутере всегда один пир — новый или прежний.

use super::*;
use super::reroute::{SwapDns, live};
use super::stale::peer_edit;
use super::swap::{KEY2, NEW, OLD, Router, back, native, server, whole};

const KEY3: &str = "EEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEA=";
const N: &str = "Wireguard2";
type Edit = fn(&Tunnel) -> record::TunnelEdit;

/// Где ядро остановили.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cut {
    /// Правка в хранилище, `Edited` не разобран.
    Queued,
    /// Первый запрос принят, сети ещё не посланы.
    Between,
    /// Прежний пир снят, новый отвергнут, возврата не было.
    Refused,
    /// Возврат: прежний пир уже стоит, но без сетей.
    Return,
}

/// Шаг, оборванный в ожидании адреса: к нему послано всё, кроме сетей.
async fn cut<T>(x: &Fx, step: impl Future<Output = T>) {
    let at = x.f.gets("/rci/show/interface/wireguard2/wireguard/peer");
    x.f.peer_lag(u32::MAX);
    tokio::select! {
        _ = step => panic!("ядро должно упасть во время ожидания"),
        _ = x.f.wait_reqs(|r| r.iter().filter(|q| q.method == "GET" && q.path.ends_with("/wireguard/peer")).count() > at) => {}
    }
    x.f.peer_lag(0);
}

impl Fx {
    /// Правка в хранилище без события; ответ — прежняя запись.
    async fn queued(&self, e: record::TunnelEdit) -> Tunnel {
        let old = self.t();
        self.owned(move |d, id| record::edit(d, id, e, None)).await;
        old
    }

    /// Правка `e`, оборванная на `at`; память прежней задачи — с ней.
    async fn cut_at(&mut self, e: record::TunnelEdit, at: Cut) {
        self.h = None;
        let old = self.queued(e).await;
        let t = self.t();
        if matches!(at, Cut::Refused | Cut::Return) {
            self.f.rule(NEW, Reply::Status("nope"));
        }
        let first = native::apply_edit(&self.w, &self.id, &old, &t, None, None, false);
        match at {
            Cut::Queued => drop(first),
            Cut::Between => cut(self, first).await,
            Cut::Refused | Cut::Return => assert!(first.await.result.is_err()),
        }
        if at == Cut::Return {
            let t = self.t();
            cut(self, native::restore(&self.w, &self.id, &t, &t.with(&old.config()), None, None)).await;
        }
        self.f.clear_rules();
    }

    fn peers(&self) -> Vec<(String, String)> {
        self.f.peers(N)
    }
}

fn peer(key: &str, ep: &str) -> Vec<(String, String)> {
    vec![(key.into(), ep.rsplit_once(':').unwrap().0.into())]
}

// Ядро остановили на любой границе смены сервера — с прежним ключом пира и с новым, вместе с ключом
// интерфейса, MTU и сетями. Новое ядро ставит новый сервер целиком, а отвергнут он — прежний: пир один, поля
// интерфейса от той же записи, `stale` нет. Мутация: `working` не записан вместе с правкой / старт ядра не
// повод / отказ «пира нет» — отказ правки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_core_stop_keeps_new_or_old_server() {
    let same: Edit = |t| record::TunnelEdit { peer: server(t).peer, ..whole(t) };
    for (edit, key) in [(whole as Edit, KEY2), (same, KEY)] {
        for at in [Cut::Queued, Cut::Between, Cut::Refused, Cut::Return] {
            for ok in [true, false] {
                let (mut x, old) = native("running", |_| {}).await;
                x.cut_at(edit(&x.t()), at).await;
                let mut now = old.clone();
                x.f.clear();
                if !ok {
                    x.f.rule(NEW, Reply::Status("nope"));
                }
                x.rebooted().await;
                now.take(&x, if ok { "" } else { NEW });
                now.fields.remove("ip.address");
                let case = format!("{key} {at:?} {ok}: {:?}", x.reason());
                assert_eq!(x.peers(), if ok { peer(key, NEW) } else { peer(KEY, OLD) }, "{case}");
                let t = x.t();
                assert_eq!((t.restart_pending(), t.stale(), x.reason().is_some()), (!ok, false, !ok), "{case}");
                if ok {
                    assert_eq!(now.server(), (key.into(), NEW.into()), "{case}");
                    assert_eq!((&now.fields["wireguard.private-key"], &now.fields["ip.mtu"]), (&json!(KEY2), &json!(1280)), "{case}");
                    assert!(json!(now.peers).to_string().contains("10.2.0.0"), "{case}");
                } else {
                    assert_eq!(now, old, "{case}");
                }
            }
        }
    }
}

/// Другие ключ интерфейса, MTU и сети; сервер прежний.
fn rest(t: &Tunnel) -> record::TunnelEdit {
    let nets = peer_edit(t, |p| p.allowed_ips = vec!["10.2.0.0/16".into()]).peer;
    record::TunnelEdit { peer: nets, ..whole(t) }
}

// Правка без смены сервера: ключ интерфейса, MTU и сети. Живому туннелю пира не переставляет, отвергнутая
// возвращает прежнее целиком; ядро остановили до разбора — её доводит новое. Мутация: `working` — только при
// смене сервера / пир ставится заново и без неё → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_other_edit_is_kept_and_returned() {
    const NETS: &str = r#"[{"address":"10.2.0.0","mask":"255.255.0.0"}]"#;
    for restart in [false, true] {
        for ok in [true, false] {
            let (mut x, old) = native("running", |_| {}).await;
            let e = rest(&x.t());
            if restart {
                x.cut_at(e.clone(), Cut::Queued).await;
            }
            if !ok {
                x.f.rule(NETS, Reply::Status("nope"));
            }
            if restart {
                x.rebooted().await;
            } else {
                x.edit(e).await;
            }
            let text = x.batch_text();
            assert!(!text.contains(&format!(r#""key":"{KEY}","no":true"#)), "{text}");
            assert!(restart || !text.contains("endpoint"), "{text}");
            let mut now = old.clone();
            now.take(&x, if ok { "" } else { NETS });
            now.fields.remove("ip.address");
            let t = x.t();
            assert_eq!((t.restart_pending(), t.stale(), x.reason().is_some()), (!ok, false, !ok), "{restart} {ok}: {:?}", x.reason());
            assert_eq!(now.server(), old.server());
            if ok {
                assert_eq!((&now.fields["wireguard.private-key"], &now.fields["ip.mtu"]), (&json!(KEY2), &json!(1280)));
                assert!(json!(now.peers).to_string().contains("10.2.0.0"));
            } else {
                assert_eq!(now, old, "{restart}");
            }
        }
    }
}

// Запись вернули к прежней, пока правку ставили, и ядро упало: на роутере новый сервер (или прежний с новой
// привязкой), а ждать записи уже нечего. Новое ядро применяет её целиком. Мутация: без пометки → второй ключ
// или привязка остались, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_edit_back_during_change_survives_core_stop() {
    let wan: Edit = |_| record::TunnelEdit { wan: Some(WanRef::Iface("Wireguard0".into())), ..record::TunnelEdit::default() };
    for (edit, at) in [(whole as Edit, NEW), (wan, r#"{"via":"Wireguard0"}"#)] {
        let (mut x, old) = native("running", |_| {}).await;
        let was = x.t();
        x.cut_at(edit(&was), Cut::Between).await;
        assert!(x.batch_text().contains(at), "{}", x.batch_text());
        let mut now = old.clone();
        now.take(&x, "");
        x.queued(back(&was)).await;
        assert!(x.t().on_router().is_none());
        x.rebooted().await;
        now.take(&x, "");
        now.fields.remove("ip.address");
        assert_eq!((x.peers(), x.t().stale(), x.reason()), (peer(KEY, OLD), false, None));
        assert_eq!(now.peers[KEY]["connect"], old.peers[KEY]["connect"]);
        assert_eq!((now.fields, now.peers.len()), (old.fields, 1));
    }
}

// Сервер задан именем, `Wan` стоит в очереди раньше `Edited`: имя новой записи не переписывает адрес
// прежнего — отвергнутая правка возвращает прежний ключ с его адресом, а не с адресом нового. Мутация:
// `working` не записан вместе с правкой → 192.0.2.77 у прежнего ключа, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_wan_before_edited_keeps_old_address() {
    for wan in [WanChange::Up("PPPoE0".into()), WanChange::Addr("PPPoE0".into())] {
        let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        x.dns(&[(HOST, Ok(vec!["192.0.2.1".parse().unwrap()])), ("other.example", Ok(vec!["192.0.2.77".parse().unwrap()]))]);
        x.wg.set("nwg2", vec![live(OLD, true)]);
        x.adopted().await;
        x.f.rule(NEW, Reply::Status("nope"));
        let e = peer_edit(&x.t(), |p| (p.endpoint, p.public_key) = ("other.example:2408".into(), KEY2.into()));
        let old = x.queued(e).await;
        x.ev(Event::Wan(wan));
        x.on(Event::Edited(Box::new(old))).await;
        assert_eq!((x.peers(), x.mem().endpoint), (peer(KEY, OLD), Some(OLD.parse().unwrap())));
        assert!(x.t().restart_pending() && !x.t().stale(), "{:?}", x.reason());
        x.f.clear_rules();
        x.on(Event::Enable).await;
        assert_eq!((x.peers(), x.reason(), x.t().restart_pending()), (peer(KEY2, NEW), None, false));
    }
}

/// Прежний сервер — по имени; правка — на `NEW` с ключом `key`, прервана между запросами; новое ядро.
async fn named(key: &str, dev: Vec<PeerStat>, dns: Result<&str, &str>) -> (Fx, Arc<SwapDns>) {
    let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
    let d = x.swap_dns();
    let key = key.to_owned();
    x.cut_at(peer_edit(&x.t(), |p| (p.endpoint, p.public_key) = (NEW.into(), key)), Cut::Between).await;
    d.set(dns);
    x.wg.set("nwg2", dev);
    x.f.rule(NEW, Reply::Status("nope"));
    x.rebooted().await;
    (x, d)
}

// Прежний сервер задан именем, а память пуста: пир с его ключом в устройстве — адрес берётся там; ключ у
// правки тот же — в устройстве может быть уже адрес нового, и адрес даёт DNS. DNS молчит — возвращать
// некуда: обе причины видны, `stale`, доводит следующий повод. Мутация: адрес из устройства всегда / никогда / при том же ключе никогда
// / `stale` на старте ядра не ставится → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_old_address_after_core_restart() {
    let (x, _) = named(KEY2, vec![live(OLD, true)], Err("SERVFAIL")).await;
    assert_eq!((x.peers(), x.t().stale(), x.t().restart_pending()), (peer(KEY, OLD), false, true), "{:?}", x.reason());

    let (x, _) = named(KEY, vec![live(NEW, false)], Ok("192.0.2.5")).await;
    assert_eq!((x.peers(), x.t().stale(), x.t().restart_pending()), (peer(KEY, "192.0.2.5:1"), false, true), "{:?}", x.reason());

    // Сменили только WAN: пир в устройстве прежний и с прежним ключом, DNS не нужен.
    let mut x = fx(Be::N, "running", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
    x.swap_dns().set(Err("SERVFAIL"));
    x.cut_at(record::TunnelEdit { wan: Some(WanRef::Iface("PPPoE0".into())), ..record::TunnelEdit::default() }, Cut::Queued).await;
    x.wg.set("nwg2", vec![live(OLD, true)]);
    x.rebooted().await;
    assert_eq!((x.peers(), x.t().restart_pending(), x.t().stale()), (peer(KEY, OLD), false, false), "{:?}", x.reason());
    assert!(x.batch_text().contains(r#""no":true"#), "{}", x.batch_text());

    for (key, dev) in [(KEY, vec![live(NEW, false)]), (KEY2, vec![])] {
        let (x, dns) = named(key, dev, Err("SERVFAIL")).await;
        let text = x.reason().unwrap().to_string();
        assert!(text.contains("nope") && text.contains("прежний сервер не возвращён") && text.contains("SERVFAIL"), "{text}");
        assert!(x.t().stale() && x.t().restart_pending());
        dns.set(Ok("192.0.2.5"));
        x.after_window().await;
        x.on(Event::World).await;
        assert_eq!((x.peers(), x.t().stale()), (peer(KEY, "192.0.2.5:1"), false), "{key}");
    }
}

/// Серверы имён записи после батчей `posts`.
fn servers(mut set: Vec<String>, posts: &[Value]) -> Vec<String> {
    for v in posts.iter().flat_map(|p| p.as_array().cloned().unwrap_or_default()) {
        let v = &v["ip"]["name-server"];
        let Some(a) = v["address"].as_str() else { continue };
        set.retain(|s| s != a);
        if v["no"] != true {
            set.push(a.into());
        }
    }
    set
}

// Вместе с сервером сменили серверы имён. Отказ и потерянный ответ (правка применилась или нет): прежний
// сервер имён снова стоит, нового нет, в `owned.dns` он один — без повторов. Мутация: возврат шлёт только
// разницу с `owned.dns` / `save` дублирует / лишний не снят → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_refused_change_returns_name_servers() {
    let (a, b) = (IpAddr::from([10, 9, 0, 1]), IpAddr::from([10, 9, 0, 2]));
    for reply in [Reply::Status("nope"), Reply::Lost, Reply::Transport] {
        let (x, _) = native("running", |c| c.interface.dns = vec![a]).await;
        x.owned(move |d, id| record::set_dns(d, id, vec![a])).await;
        x.f.rule(NEW, reply.clone());
        let mut e = whole(&x.t());
        e.interface.as_mut().unwrap().dns = vec![b];
        x.edit(e.clone()).await;
        let posts = x.posts();
        for skip in [0, 1] {
            assert_eq!(servers(vec![a.to_string()], &posts[skip..]), [a.to_string()], "{reply:?} {skip}: {posts:?}");
        }
        assert_eq!((x.t().dns_set(), x.t().restart_pending(), x.t().stale()), (&[a][..], true, false), "{reply:?}");
        x.f.clear();
        x.f.clear_rules();
        x.on(Event::Enable).await;
        assert_eq!(servers(vec![a.to_string()], &x.posts()), [b.to_string()], "{reply:?}");
        assert_eq!((x.t().dns_set(), x.reason()), (&[b][..], None), "{reply:?}");
    }
    // Новый мог встать, а его снятие отвергнуто: он остаётся за нами, его снимет «Стоп». Мутация: возврат — от
    // снимка записи до правки, а не из хранилища → забыт, красный.
    let (x, _) = native("running", |c| c.interface.dns = vec![a]).await;
    x.owned(move |d, id| record::set_dns(d, id, vec![a])).await;
    x.f.rule(NEW, Reply::Status("nope"));
    x.f.rule(r#""address":"10.9.0.2","interface":"Wireguard2","no":true"#, Reply::Status("nope2"));
    let mut e = whole(&x.t());
    e.interface.as_mut().unwrap().dns = vec![b];
    x.edit(e).await;
    let mut set = x.t().dns_set().to_vec();
    set.sort();
    assert_eq!((set, x.t().stale()), (vec![a, b], true), "{:?}", x.posts());
}

// Ядро упало, не дождавшись ответа на правку: новый сервер имён мог встать, а в `owned.dns` его нет. Имя
// сервера не разрешилось — возврат снимает его всё равно. Полное применение ставит и сервер, который в
// `owned.dns` числится: стоит ли он, неизвестно. Мутация: лишний — только из `owned.dns` / полное применение
// шлёт разницу с `owned.dns` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_unrecorded_name_server_is_removed() {
    let (a, b) = (IpAddr::from([10, 9, 0, 1]), IpAddr::from([10, 9, 0, 2]));
    let (mut x, _) = native("running", |c| c.interface.dns = vec![a]).await;
    x.owned(move |d, id| record::set_dns(d, id, vec![a])).await;
    x.swap_dns().set(Err("SERVFAIL"));
    let mut e = whole(&x.t());
    e.interface.as_mut().unwrap().dns = vec![b];
    e.peer.as_mut().unwrap().endpoint = format!("{HOST}:2408");
    x.cut_at(e, Cut::Queued).await;
    x.rebooted().await;
    assert_eq!(servers(vec![b.to_string()], &x.posts()), [a.to_string()], "{:?}", x.posts());
    assert_eq!((x.t().dns_set(), x.t().stale()), (&[a][..], false), "{:?}", x.reason());

    let (mut x, _) = native("running", |c| c.interface.dns = vec![a]).await;
    x.owned(move |d, id| record::set_dns(d, id, vec![a])).await;
    x.stale(true).await;
    x.rebooted().await;
    assert_eq!((servers(vec![], &x.posts()), x.t().dns_set()), (vec![a.to_string()], &[a][..]), "{:?}", x.posts());
}

// Запись сменили, пока шёл повтор отвергнутой правки: повтор удался, и прежняя для новой записи — та, что
// встала. `Edited` или новое ядро снимают именно её пира. Мутация: удачный повтор стирает `working`, не
// сверяя с записью / пишет прежнюю → остался второй пир, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_edit_during_retry_starts_from_what_was_put() {
    for restart in [false, true] {
        let (mut x, old) = native("running", |_| {}).await;
        x.edit_refused(&old, whole(&x.t()), NEW).await;
        x.f.clear_rules();
        x.f.rule(NEW, Reply::Delay(Duration::from_secs(2), Box::new(Reply::Ok)));
        x.ev(Event::Enable);
        x.f.wait_reqs(|r| r.iter().any(|q| q.body.to_string().contains(NEW))).await;
        let e = peer_edit(&x.t(), |p| (p.endpoint, p.public_key) = ("192.0.2.78:2408".into(), KEY3.into()));
        let was = x.queued(e).await;
        x.sync().await;
        let t = x.t();
        assert_eq!((x.peers(), x.reason()), (peer(KEY2, NEW), None), "{restart}");
        assert_eq!(t.on_router().map(|t| t.peer().public_key.clone()), Some(KEY2.into()), "{restart}");
        if restart {
            x.rebooted().await;
        } else {
            x.on(Event::Edited(Box::new(was))).await;
        }
        assert_eq!((x.peers(), x.t().restart_pending(), x.reason()), (peer(KEY3, "192.0.2.78:1"), false, None), "{restart}");
    }
}

// Возврат не удался — в записи NDMS остался пир отвергнутой правки. Ключ сменили ещё раз или вернули
// прежний сервер: он снимается и у лежащего туннеля, где дампа устройства нет. Прочесть пиров или снять не
// вышло — `stale` остаётся до повода, на котором вышло. Мутация: лишний не снимается / снимается после нового / по дампу устройства /
// `stale` снят без него → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_peer_of_failed_return_is_removed() {
    let third: Edit = |t| peer_edit(t, |p| (p.endpoint, p.public_key) = ("192.0.2.78:2408".into(), KEY3.into()));
    for conf in ["running", "disabled"] {
        for again in [true, false] {
            for broken in ["", "read", "remove"] {
                let (x, _) = native(conf, |_| {}).await;
                let was = x.t();
                x.f.rule(NEW, Reply::Status("nope"));
                x.f.rule(OLD, Reply::Transport);
                x.f.rule(&format!(r#""key":"{KEY2}","no":true"#), Reply::Transport);
                x.edit(whole(&was)).await;
                let case = format!("{conf} {again} {broken}");
                assert!(x.peers().iter().any(|p| p.0 == KEY2) && x.t().stale(), "{case}");
                x.f.clear_rules();
                match broken {
                    "read" => x.f.get_rule("/rci/show/rc/interface/", Reply::Http { status: 500, detail: "" }),
                    "remove" => x.f.rule(&format!(r#""key":"{KEY2}","no":true"#), Reply::Status("nope")),
                    _ => {}
                }
                x.f.clear();
                x.edit(if again { third(&x.t()) } else { back(&was) }).await;
                if broken.is_empty() {
                    let first = x.posts()[0].to_string();
                    let (gone, new) = (first.find(&format!(r#"{{"key":"{KEY2}","no":true}}"#)), first.find("192.0.2.78"));
                    assert!(gone.is_some() && (!again || gone < new), "{case}: {first}");
                }
                if !broken.is_empty() {
                    assert!(x.t().stale() && x.reason().is_some(), "{case}");
                    assert!(x.peers().iter().any(|p| p.0 == KEY2), "{case}");
                    x.f.clear_rules();
                    x.on(Event::Enable).await;
                }
                assert_eq!(x.peers(), if again { peer(KEY3, "192.0.2.78:1") } else { peer(KEY, OLD) }, "{case}: {:?}", x.reason());
                assert_eq!((x.t().stale(), x.t().restart_pending(), x.reason()), (false, false, None), "{case}");
            }
        }
    }
}

// Правка ждёт, а роутер занёс в устройство прежнего пира ещё без сетей: сети ему уже посланы возвратом, а
// `stale` остановил бы события прежнего сервера. Мутация: `bare` не смотрит на ждущую правку → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_bare_old_peer_does_not_apply_waiting() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.rebooted().await;
    x.f.rule(NEW, Reply::Status("nope"));
    x.edit(peer_edit(&x.t(), |p| p.endpoint = NEW.into())).await;
    assert!(x.t().restart_pending() && !x.t().stale(), "{:?}", x.reason());
    x.f.clear();
    x.wg.set("nwg2", vec![live(OLD, false)]);
    x.on(Event::Hook(x.own_hook())).await;
    assert_eq!((x.posts(), x.peers(), x.t().stale()), (vec![], peer(KEY, OLD), false));
}

// Сервер сменили, пока импорт собирал запись с прежним: ядро остановили до `Edited` — новое снимает пира
// импорта. Мутация: импортированное не записано → два пира, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_edit_during_import_replaces_imported_peer() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.go();
    x.sync().await;
    x.unlink().await;
    x.f.clear_rules();
    let import = Reply::Imported { created: N, intersects: "" };
    x.f.rule("\"import\"", Reply::Delay(Duration::from_secs(2), Box::new(import)));
    x.ev(Event::Created);
    x.f.wait_reqs(|r| r.iter().any(|q| q.body.to_string().contains("\"import\""))).await;
    x.queued(whole(&x.t())).await;
    x.import_seen().await;
    x.sync().await;
    assert!(x.t().link().is_some(), "{:?}", x.reason());
    assert_eq!(x.t().on_router().map(|t| t.peer().public_key.clone()), Some(KEY.into()));
    // Фейк импорт не разбирает: пир из `.conf` — здесь.
    x.f.set_peer(N, KEY, "192.0.2.1");
    x.rebooted().await;
    assert_eq!((x.peers(), x.reason(), x.t().restart_pending()), (peer(KEY2, NEW), None, false));
}

// Первая правка сервера имени не шлёт: оно на роутере верное. Повтор шлёт. Мутация: каждая правка — как
// повтор → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r092_only_retry_sends_name() {
    let (x, old) = native("running", |_| {}).await;
    x.f.rule(NEW, Reply::Status("nope"));
    x.edit(whole(&x.t())).await;
    assert!(!x.batch_text().contains("description"), "{}", x.batch_text());
    Router::take(&mut old.clone(), &x, "");
    x.on(Event::Enable).await;
    assert!(x.batch_text().contains("description"), "{}", x.batch_text());
}
