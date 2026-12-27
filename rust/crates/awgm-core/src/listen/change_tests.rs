use std::os::unix::fs::PermissionsExt;

use awgm_devkit::{Reply, free_port};
use awgm_proto::events::HookName;
use serde_json::{Value, json};
use tokio::time::advance;

use super::*;
use crate::conn::tests::settle;
use crate::listen::tests::{Panel, first_list_failed, lo, panel, panel_on, refuses, serves, unattached};
use crate::listen::{first, spawn};
use crate::ndms::hooks::HookKind;

fn choice(port: u16, interfaces: &[&str]) -> data::Listen {
    data::Listen { port: port.try_into().unwrap(), interfaces: interfaces.iter().map(|i| (*i).to_owned()).collect() }
}

/// Открыты оба набора: `127.0.0.1` и `127.0.0.2` на прежнем порту и на `port`.
struct Changing {
    p: Panel,
    port: u16,
    token: String,
}

/// Панель на `Bridge0` = `127.0.0.2`, порт которой просят сменить.
async fn changing() -> Changing {
    let (p, port) = (panel("127.0.0.2").await, free_port());
    let Ok(Changed::Pending { token, .. }) = p.listen.change(choice(port, &["Bridge0"]), p.at(1).into()).await else { panic!("смена не началась") };
    Changing { p, port, token: token.as_str().to_owned() }
}

impl Changing {
    fn at(&self, n: u8) -> SocketAddrV4 {
        lo(n, self.port)
    }

    async fn confirm(&self, token: &str, at: SocketAddrV4) -> bool {
        self.p.listen.confirm(token, at.into()).await.unwrap()
    }

    async fn both(&self) {
        self.p.listens(&[self.p.at(1), self.p.at(2), self.at(1), self.at(2)]).await;
    }

    async fn reverted(&self) {
        self.p.listens(&[self.p.at(1), self.p.at(2)]).await;
        serves(self.p.at(2)).await;
        refuses(self.at(1));
        refuses(self.at(2));
        assert_eq!(self.p.view().await.pending, None);
    }
}

/// Модуль `hello` назвал порт целью публикации.
pub(crate) fn publish(c: &mut data::CoreData, port: u16) {
    let claims = json!({"home": {"hello": [{"pathPrefix": "/", "target": {"port": port}}]}});
    c.publications = serde_json::from_value(json!({"claims": claims})).unwrap();
}

/// Модуль `hello` открыл порт на WAN.
pub(crate) fn open_port(c: &mut data::CoreData, proto: &str, port: u16) {
    c.ports.insert(format!("{proto}/{port}").parse().unwrap(), serde_json::from_value(json!({"module": "hello"})).unwrap());
}

async fn pass(secs: u64) {
    advance(Duration::from_secs(secs)).await;
    settle().await;
}

impl Panel {
    fn file(&self) -> String {
        std::fs::read_to_string(self.d.join("core.json")).unwrap()
    }

    async fn view(&self) -> View {
        self.listen.view().await.unwrap()
    }
}

// B7. Мутации: закрыть прежние сразу; писать файл до подтверждения → красный.
#[tokio::test(start_paused = true)]
async fn listen_change_opens_new_keeps_old() {
    let (p, port) = (panel("127.0.0.2").await, free_port());
    let file = p.file();
    let got = p.listen.change(choice(port, &["Bridge0"]), p.at(1).into()).await.unwrap();
    let Changed::Pending { token, left, addresses, stays } = got else { panic!("{got:?}") };
    assert_eq!((left, addresses, stays), (Duration::from_secs(60), vec![lo(1, port), lo(2, port)], false));
    assert!(token.as_str().len() == 64 && token.as_str().bytes().all(|b| b.is_ascii_hexdigit()));
    for at in [p.at(1), p.at(2), lo(1, port), lo(2, port)] {
        serves(at).await;
    }
    assert_eq!(p.file(), file);
    let view = p.view().await;
    assert_eq!((view.choice, view.pending, view.fixed), (choice(p.port, &["Bridge0"]), Some(Duration::from_secs(60)), false));
    assert_ne!(changing().await.token, token.as_str());
}

// Мутации: `stays` всегда ложно; по прежнему набору → красный.
#[tokio::test(start_paused = true)]
async fn listen_change_says_if_address_stays() {
    for (n, want) in [(1, true), (2, false)] {
        let p = panel("127.0.0.2").await;
        p.f.set_iface("Bridge1", json!({"address": "127.0.0.3", "security-level": "private"}));
        p.ifaces.confirm_all().await.unwrap();
        let got = p.listen.change(choice(p.port, &["Bridge1"]), p.at(n).into()).await.unwrap();
        assert!(matches!(got, Changed::Pending { stays, .. } if stays == want), "{got:?}");
        p.listens(&[p.at(1), p.at(2), p.at(3)]).await;
    }
}

// B7, B9. Мутации: не закрывать прежние; токен многоразовый; не писать файл → красный.
#[tokio::test(start_paused = true)]
async fn listen_confirm_writes_and_closes_old() {
    let c = changing().await;
    assert!(c.confirm(&c.token, c.at(2)).await);
    let file: Value = serde_json::from_str(&c.p.file()).unwrap();
    assert_eq!(file["listen"], json!({"port": c.port, "interfaces": ["Bridge0"]}));
    refuses(c.p.at(1));
    refuses(c.p.at(2));
    serves(c.at(1)).await;
    serves(c.at(2)).await;
    assert!(!c.confirm(&c.token, c.at(2)).await);
    // Срок снят вместе с ожиданием.
    pass(61).await;
    serves(c.at(2)).await;
}

// B7. Мутации: срок 120 с; не закрывать новые → красный.
#[tokio::test(start_paused = true)]
async fn listen_change_expires_after_60s() {
    let c = changing().await;
    let file = c.p.file();
    pass(59).await;
    serves(c.at(2)).await;
    assert_eq!(c.p.view().await.pending, Some(Duration::from_secs(1)));
    pass(2).await;
    c.reverted().await;
    assert_eq!(c.p.file(), file);
    assert!(!c.confirm(&c.token, c.at(2)).await);
}

// B9, B10. Мутации: принимать с любого адреса; любой токен; неверная попытка отменяет смену; сдвигает срок → красный.
#[tokio::test(start_paused = true)]
async fn listen_confirm_needs_token_and_new_address() {
    for right in [false, true] {
        let c = changing().await;
        pass(50).await;
        assert!(!c.confirm(&c.token, c.p.at(2)).await, "с прежнего адреса");
        let last = if c.token.ends_with('0') { "1" } else { "0" };
        assert!(!c.confirm(&format!("{}{last}", &c.token[..63]), c.at(2)).await, "токен чужой");
        assert!(!c.confirm("", c.at(2)).await);
        c.both().await;
        if right {
            pass(9).await;
            assert!(c.confirm(&c.token, c.at(2)).await);
        } else {
            pass(11).await;
            c.reverted().await;
        }
    }
}

// B8. Мутации: снять проверку — по одной; оставить открытое при отказе → красный.
#[tokio::test(start_paused = true)]
async fn listen_change_refusals_touch_nothing() {
    let d = panel("127.0.0.2").await;
    let taken = free_port();
    let opened = free_port();
    d.edit(move |c| {
        publish(c, taken);
        open_port(c, "tcp", opened);
    })
    .await;
    for (id, iface) in [
        ("Global0", json!({"address": "127.0.0.3", "security-level": "private", "global": true})),
        ("Public0", json!({"address": "127.0.0.3", "security-level": "public"})),
        ("Bare0", json!({"address": "", "security-level": "private"})),
        ("Unread0", json!({"address": "127.0.0.3"})),
    ] {
        d.f.set_iface(id, iface);
    }
    d.ifaces.confirm_all().await.unwrap();
    let port = free_port();
    let busy = std::net::TcpListener::bind(lo(2, port)).unwrap();
    let (file, free) = (d.file(), free_port());
    let ids = |id: &str| choice(free, &["Bridge0", id]);
    for (to, want, reason) in [
        (choice(port, &["Bridge0"]), Refusal::PortBusy(lo(2, port)), "port_busy"),
        (ids("Nope0"), Refusal::Unknown("Nope0".into()), "interface_unknown"),
        (ids("Global0"), Refusal::External("Global0".into()), "interface_external"),
        (ids("Public0"), Refusal::External("Public0".into()), "interface_external"),
        (ids("Bare0"), Refusal::NoAddress("Bare0".into()), "interface_no_address"),
        (ids("Unread0"), Refusal::Unread("Unread0".into()), "interface_unread"),
        (choice(free, &[]), Refusal::Empty, "interfaces_empty"),
        (choice(taken, &["Bridge0"]), Refusal::PublicationTarget, "publication_target"),
        (choice(opened, &["Bridge0"]), Refusal::ModulePort, "module_port"),
        (choice(9009, &["Bridge0"]), Refusal::IngressPort, "ingress_port"),
    ] {
        assert_eq!(want.reason(), reason);
        let new = lo(1, to.port.get());
        assert_eq!(d.listen.change(to, d.at(1).into()).await.unwrap_err(), want);
        if new.port() != 9009 {
            refuses(new);
        }
        let view = d.view().await;
        assert_eq!((view.addresses, view.pending), (vec![d.at(1), d.at(2)], None), "{reason}");
        assert_eq!(d.file(), file, "{reason}");
    }
    drop(busy);

    let c = changing().await;
    let e = c.p.listen.change(choice(free, &["Bridge0"]), c.p.at(1).into()).await.unwrap_err();
    assert_eq!((e.reason(), e), ("pending", Refusal::Pending));
    c.both().await;
    assert!(c.confirm(&c.token, c.at(2)).await);

    let f = unattached("127.0.0.2", Some(lo(3, free)), port).await;
    f.ifaces.snapshot(Duration::ZERO).await.unwrap();
    f.listen.attach(f.ifaces.clone()).await;
    let e = f.listen.change(choice(port, &["Bridge0"]), lo(3, free).into()).await.unwrap_err();
    assert_eq!((e.reason(), e), ("fixed", Refusal::Fixed));
    let view = f.view().await;
    assert_eq!((view.addresses, view.fixed), (vec![lo(3, free)], true));
}

// Q1. Мутации: внешние — в список; без адреса — все; без адреса — никто; только мосты; только выбранные → красный.
#[tokio::test(start_paused = true)]
async fn listen_view_offers_inner_networks() {
    let p = panel("127.0.0.2").await;
    p.choose(&["Bridge0", "Wireguard0", "Wireguard1", "Wireguard2"]).await;
    for (id, iface) in [
        ("Bridge0", json!({"description": "Домашняя сеть"})),
        ("Bridge5", json!({"type": "Bridge", "security-level": "protected", "description": "Гости"})),
        ("Bridge6", json!({"type": "Bridge", "security-level": "public"})),
        ("Bridge7", json!({"type": "Bridge", "address": "127.0.0.3", "description": "", "security-level": "private"})),
        ("WifiMaster0/AccessPoint0", json!({"security-level": "private"})),
        ("PPPoE0", json!({"address": "127.0.0.4", "security-level": "private", "global": true})),
        ("Wireguard0", json!({"description": "Сервер", "security-level": "private"})),
        ("Wireguard1", json!({"type": "Wireguard", "description": "", "address": "127.0.0.5"})),
        ("Wireguard2", json!({"type": "Wireguard", "address": "127.0.0.6", "security-level": "public"})),
        ("Wireguard3", json!({"type": "Wireguard", "security-level": "private"})),
    ] {
        p.f.set_iface(id, iface);
    }
    p.ifaces.confirm_all().await.unwrap();
    let item = |id: &str, label: &str, n: Option<u8>| Choice { id: id.into(), label: label.into(), address: n.map(|n| Ipv4Addr::new(127, 0, 0, n)) };
    assert_eq!(
        p.view().await.choices,
        [
            item("Bridge0", "Домашняя сеть", Some(2)),
            item("Bridge5", "Гости", None),
            item("Bridge7", "Bridge7", Some(3)),
            item("Wireguard0", "Сервер", None),
            item("Wireguard1", "Wireguard1", None),
        ]
    );
    // Без адреса выбрать нельзя.
    let e = p.listen.change(choice(free_port(), &["Bridge0", "Bridge5"]), p.at(1).into()).await.unwrap_err();
    assert_eq!(e, Refusal::NoAddress("Bridge5".into()));
}

// B3, B8. Мутации: `ip global` мешает и выбранному; не мешает никому → красный.
#[tokio::test(start_paused = true)]
async fn listen_change_keeps_chosen_global_interface() {
    let (p, port) = (panel("127.0.0.2").await, free_port());
    p.f.set_iface("Bridge0", json!({"global": true}));
    p.relisted("Bridge7", json!({"address": "127.0.0.3", "security-level": "private", "global": true})).await;
    let offered: Vec<String> = p.view().await.choices.into_iter().map(|c| c.id).collect();
    assert!(offered.iter().any(|id| id == "Bridge0") && offered.iter().all(|id| id != "Bridge7"), "{offered:?}");
    assert_eq!(p.listen.change(choice(port, &["Bridge0", "Bridge7"]), p.at(1).into()).await.unwrap_err(), Refusal::External("Bridge7".into()));
    assert!(matches!(p.listen.change(choice(port, &["Bridge0"]), p.at(1).into()).await, Ok(Changed::Pending { .. })));
}

// B8. Мутации: решать по карте, какая есть; читать список ещё и во владельце → красный.
#[tokio::test(start_paused = true)]
async fn listen_change_reads_fresh_list() {
    for patch in [json!({"global": true}), json!({"security-level": "public"})] {
        let (p, port) = (panel("127.0.0.2").await, free_port());
        p.relisted("Bridge1", json!({"address": "127.0.0.3", "security-level": "private"})).await;
        assert!(p.view().await.choices.iter().any(|c| c.id == "Bridge1"));
        p.f.set_iface("Bridge1", patch);
        let before = p.f.requests().len();
        let e = p.listen.change(choice(port, &["Bridge0", "Bridge1"]), p.at(1).into()).await.unwrap_err();
        assert_eq!(e, Refusal::External("Bridge1".into()));
        assert_eq!(p.f.requests().len(), before + 1);
        refuses(lo(3, port));
    }
}

// B8. Мутация: отказ роутера не замечать → красный.
#[tokio::test(start_paused = true)]
async fn listen_change_refused_without_list() {
    let (p, port) = (panel("127.0.0.2").await, free_port());
    p.f.get_rule("/rci/show/interface/", Reply::Http { status: 500, detail: "" });
    let e = p.listen.change(choice(port, &["Bridge0"]), p.at(1).into()).await.unwrap_err();
    assert!(matches!(&e, Refusal::Router(_)) && e.reason() == "router", "{e:?}");
    assert_eq!(p.view().await.pending, None);
    refuses(lo(1, port));
}

// Мутация: список читает владелец → остановка ждёт роутер, красный.
#[tokio::test(start_paused = true)]
async fn listen_shutdown_does_not_wait_for_change() {
    let (p, port) = (panel("127.0.0.2").await, free_port());
    p.f.list_delay(Duration::from_secs(20));
    let (listen, at) = (p.listen.clone(), p.at(1).into());
    let change = tokio::spawn(async move { listen.change(choice(port, &["Bridge0"]), at).await });
    p.f.wait_reqs(|r| !r.is_empty()).await;
    let from = Instant::now();
    p.listen.clone().shutdown().await;
    assert_eq!(from.elapsed(), Duration::ZERO);
    refuses(p.at(1));
    assert!(matches!(change.await.unwrap(), Err(Refusal::Store(_))));
}

// B8. Мутации: не сверять заявки при записи; сверять и UDP → красный.
#[tokio::test(start_paused = true)]
async fn listen_confirm_refuses_port_claimed_meanwhile() {
    for (claim, want) in [(publish as fn(&mut data::CoreData, u16), Refusal::PublicationTarget), (|c, port| open_port(c, "tcp", port), Refusal::ModulePort)] {
        let c = changing().await;
        let port = c.port;
        c.p.edit(move |c| claim(c, port)).await;
        let file = c.p.file();
        assert_eq!(c.p.listen.confirm(&c.token, c.at(2).into()).await, Err(want));
        assert_eq!(c.p.file(), file);
        c.both().await;
        pass(61).await;
        c.reverted().await;
    }
    let c = changing().await;
    let port = c.port;
    c.p.edit(move |c| open_port(c, "udp", port)).await;
    assert!(c.confirm(&c.token, c.at(2)).await);
}

/// Владелец без своей задачи: поводы — в том порядке, в каком их даёт тест.
async fn owner() -> (Panel, Owner) {
    let mut p = unattached("127.0.0.2", None, free_port()).await;
    p.ifaces.snapshot(Duration::ZERO).await.unwrap();
    p.listen.clone().shutdown().await;
    // Порт другой: копию закрытого слушателя может ещё держать процесс, который запускает соседний тест.
    let port = free_port();
    p.edit(move |c| c.listen.port = port.try_into().unwrap()).await;
    p.port = port;
    let mut o = Owner::new(first(None, &p.store).unwrap(), p.store.clone(), p.conns.clone(), p.bus.clone());
    o.attach(p.ifaces.clone()).await;
    assert!(o.open.contains_key(&p.at(2)));
    (p, o)
}

// Адрес сменился в списке, а команда обогнала повод о нём: адрес откроет повод. Мутация: в плане — всё, что нужно, а
// не то, что пробовали → красный.
#[tokio::test(start_paused = true)]
async fn listen_address_from_list_survives_change_confirm_expire() {
    for step in ["change", "confirm", "expire"] {
        let ((p, mut o), port) = (owner().await, free_port());
        let new = json!({"address": "127.0.0.3"});
        let to = choice(port, &["Bridge0"]);
        if step == "change" {
            p.relisted("Bridge0", new.clone()).await;
        }
        let Ok(Changed::Pending { token, .. }) = o.change(to, p.at(1).into()).await else { panic!("смена не началась") };
        if step != "change" {
            p.relisted("Bridge0", new).await;
        }
        let want = match step {
            "change" => vec![p.at(1), lo(1, port), p.at(3), lo(3, port)],
            "confirm" => {
                assert!(o.confirm(token.as_str(), lo(1, port).into()).await.unwrap());
                vec![lo(1, port), lo(3, port)]
            }
            _ => {
                o.expire().await;
                vec![p.at(1), p.at(3)]
            }
        };
        o.on_list().await;
        assert_eq!(o.open.keys().copied().collect::<BTreeSet<_>>(), want.into_iter().collect(), "{step}");
    }
}

// B11. Мутация: сравнивать после проверки интерфейсов или списка → красный.
#[tokio::test(start_paused = true)]
async fn listen_same_choice_needs_no_interface_and_no_router() {
    let p = panel("127.0.0.2").await;
    p.f.drop_iface("Bridge0");
    p.ifaces.confirm_all().await.unwrap();
    p.listens(&[p.at(1)]).await;
    p.f.get_rule("/rci/show/interface/", Reply::Http { status: 500, detail: "" });
    p.f.clear();
    assert!(matches!(p.listen.change(choice(p.port, &["Bridge0"]), p.at(1).into()).await, Ok(Changed::Same)));
    assert_eq!(p.f.requests().len(), 0);
}

// B11. Мутации: сравнивать списки как есть; не сводить → красный.
#[tokio::test(start_paused = true)]
async fn listen_change_same_set_is_noop() {
    let port = free_port();
    let busy = std::net::TcpListener::bind(lo(2, port)).unwrap();
    let p = panel_on("127.0.0.2", port).await;
    p.listens(&[p.at(1)]).await;
    drop(busy);
    refuses(p.at(2));
    let file = p.file();
    assert!(matches!(p.listen.change(choice(port, &["Bridge0", "Bridge0"]), p.at(1).into()).await, Ok(Changed::Same)));
    let view = p.view().await;
    assert_eq!((view.addresses, view.pending), (vec![p.at(1), p.at(2)], None));
    serves(p.at(2)).await;
    assert_eq!(p.file(), file);
}

// B11. Первый список не прочитался — повтор из настроек читает его сам. Мутации: сводить по карте, какая есть;
// отказ роутера не замечать → красный.
#[tokio::test(start_paused = true)]
async fn listen_same_choice_reads_unread_map() {
    let p = first_list_failed().await;
    let same = || p.listen.change(choice(p.port, &["Bridge0"]), p.at(1).into());
    assert!(matches!(same().await, Err(Refusal::Router(_))));
    p.f.clear_rules();
    assert!(matches!(same().await, Ok(Changed::Same)));
    assert_eq!(p.view().await.addresses, [p.at(1), p.at(2)]);
}

// B7. Срок вышел, а владелец этого ещё не заметил. Мутация: не смотреть на срок → красный.
#[tokio::test(start_paused = true)]
async fn listen_confirm_after_deadline_is_refused() {
    for (wait, want) in [(59, true), (60, false)] {
        let ((p, mut o), port) = (owner().await, free_port());
        let Ok(Changed::Pending { token, .. }) = o.change(choice(port, &["Bridge0"]), p.at(1).into()).await else { panic!("смена не началась") };
        advance(Duration::from_secs(wait)).await;
        assert_eq!(o.confirm(token.as_str(), lo(1, port).into()).await, Ok(want), "{wait}");
    }
}

// B12. Мутация: писать при смене → красный.
#[tokio::test(start_paused = true)]
async fn listen_restart_during_pending_returns_old() {
    let c = changing().await;
    c.p.listen.clone().shutdown().await;
    let store = crate::test_env(&c.p.d).store;
    let listen = spawn(first(None, &store).unwrap(), store, c.p.conns.clone(), c.p.bus.clone());
    listen.attach(c.p.ifaces.clone()).await;
    assert_eq!(listen.view().await.unwrap().addresses, [c.p.at(1), c.p.at(2)]);
    serves(c.p.at(2)).await;
    refuses(c.at(1));
    refuses(c.at(2));
}

// B9. Мутация: закрыть прежние до записи → красный.
#[tokio::test(start_paused = true)]
async fn listen_confirm_store_failure_keeps_pending() {
    let c = changing().await;
    let mode = |m| std::fs::set_permissions(&*c.p.d, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o500);
    let r = c.p.listen.confirm(&c.token, c.at(2).into()).await;
    mode(0o700);
    assert!(matches!(&r, Err(e @ Refusal::Store(_)) if e.reason() == "store"), "{r:?}");
    c.both().await;
    serves(c.p.at(2)).await;
    assert!(c.confirm(&c.token, c.at(2)).await);
    refuses(c.p.at(2));
}

// B3 в ожидании. Мутация: сводить только действующий выбор → красный.
#[tokio::test(start_paused = true)]
async fn listen_pending_follows_address_change() {
    let c = changing().await;
    c.p.address("Bridge0", "127.0.0.3");
    c.p.listens(&[c.p.at(1), c.p.at(3), c.at(1), c.at(3)]).await;
    serves(c.at(3)).await;
    // Прежний адрес уже не из нового набора.
    assert!(!c.confirm(&c.token, c.at(2)).await);
    assert!(c.confirm(&c.token, c.at(3)).await);
}

// Интерфейс только из новой смены — тоже выбранный. Мутация: смотреть лишь на действующий выбор → красный.
#[tokio::test(start_paused = true)]
async fn listen_pending_interface_event_counts() {
    let (p, port) = (panel("127.0.0.2").await, free_port());
    p.f.set_iface("Bridge1", json!({"address": "127.0.0.3", "security-level": "private"}));
    p.ifaces.confirm_all().await.unwrap();
    p.listen.change(choice(port, &["Bridge1"]), p.at(1).into()).await.unwrap();
    p.listens(&[p.at(1), p.at(2), lo(1, port), lo(3, port)]).await;
    p.address("Bridge1", "127.0.0.4");
    p.listens(&[p.at(1), p.at(2), lo(1, port), lo(4, port)]).await;
}

// B3 в ожидании. Мутация: не закрывать → красный.
#[tokio::test(start_paused = true)]
async fn listen_pending_interface_destroyed_closes_it() {
    let (p, port) = (panel("127.0.0.2").await, free_port());
    p.f.set_iface("Bridge1", json!({"address": "127.0.0.3", "security-level": "private"}));
    p.listen.change(choice(port, &["Bridge1"]), p.at(1).into()).await.unwrap();
    serves(lo(3, port)).await;
    p.f.drop_iface("Bridge1");
    p.hook(HookKind::IfDestroyed, HookName::IfDestroyed, "Bridge1", "");
    p.listens(&[p.at(1), p.at(2), lo(1, port)]).await;
    refuses(lo(3, port));
    pass(61).await;
    p.listens(&[p.at(1), p.at(2)]).await;
}

// B13. Мутация: токен в строке или в `Debug` → красный.
#[tokio::test(start_paused = true)]
async fn listen_log_and_events_carry_no_token() {
    for confirmed in [true, false] {
        let (p, port) = (panel("127.0.0.2").await, free_port());
        let mut tap = p.bus.tap();
        log::take_lines();
        let got = p.listen.change(choice(port, &["Bridge0"]), p.at(1).into()).await.unwrap();
        let debug = format!("{got:?}");
        let Changed::Pending { token, .. } = got else { panic!("{debug}") };
        if confirmed {
            assert!(p.listen.confirm(token.as_str(), lo(2, port).into()).await.unwrap());
        } else {
            pass(61).await;
            p.listens(&[p.at(1), p.at(2)]).await;
        }
        let (old, new) = (format!("{}, {}", p.at(1), p.at(2)), format!("{}, {}", lo(1, port), lo(2, port)));
        let (end, reason) = if confirmed { ("подтверждена".to_owned(), "confirmed") } else { (format!("не подтверждена — возврат к {old}"), "reverted") };
        let all = log::take_lines();
        let own: Vec<&String> = all.iter().filter(|l| l.contains("адрес панели")).collect();
        assert_eq!(own, [&format!("I адрес панели: смена на {new} — ждёт подтверждения 60 с"), &format!("I адрес панели: смена на {new} {end}")]);
        let mut events = Vec::new();
        while let Ok(e) = tap.try_recv() {
            events.push(e);
        }
        let event = |reason: &str| Event::Invalidated { resource: Resource::Listen.into(), reason: reason.into() };
        assert_eq!(events.iter().map(|e| &**e).collect::<Vec<_>>(), [&event("pending"), &event(reason)]);
        assert!(!format!("{all:?}{events:?}{debug}").contains(token.as_str()));
    }
}

// Не «занят»: иное дело — и иной отказ. Мутация: любой отказ привязки — `PortBusy` → красный.
#[tokio::test(start_paused = true)]
async fn listen_change_bind_error_is_not_busy() {
    let p = panel("127.0.0.2").await;
    // Порт ниже 1024 без root не занять.
    let got = p.listen.change(choice(1, &["Bridge0"]), p.at(1).into()).await;
    assert!(matches!(&got, Err(Refusal::Bind(at, why)) if *at == lo(1, 1) && !why.is_empty()), "{got:?}");
    assert_eq!(p.addresses().await, [p.at(1), p.at(2)]);
}
