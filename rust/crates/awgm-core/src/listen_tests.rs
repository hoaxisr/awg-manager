use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::net::TcpListener;

use awgm_devkit::{FakeNdms, KN1810, Reply, TmpDir, free_port};
use awgm_proto::events::HookName;
use awgm_proto::name::ModuleName;
use awgm_proto::ports::Proto;
use awgm_proto::publications::{Route, Target};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::time::advance;

use super::plan::Shut;
use super::*;
use crate::conn::Limits;
use crate::conn::tests::{client, closed, reads, settle, streaming, until};
use crate::data::CORE_SCHEMA;
use crate::grant::granted;
use crate::module::ports::{self, PortKey};
use crate::module::publications;
use crate::module::{Installed, Modules, Source};
use crate::ndms::hooks::{Hook, HookKind};
use crate::ndms::ifaces::tests::hook;
use crate::ndms::transport::{self, RciConfig};
use crate::testutil::{by_itself, lines, warns};

const LIST: &str = "/rci/show/interface/";

pub(crate) fn lo(n: u8, port: u16) -> SocketAddrV4 {
    SocketAddrV4::new(Ipv4Addr::new(127, 0, 0, n), port)
}

/// `core.json` с разделом `listen` — в хранилище.
fn stored(d: &TmpDir, listen: Value) -> StoreHandle<CoreData> {
    std::fs::write(d.join("core.json"), json!({"schema": CORE_SCHEMA, "listen": listen}).to_string()).unwrap();
    crate::test_env(d).store
}

/// Панель на `Bridge0`; карта — от фейка RCI, где адрес `Bridge0` — `address`.
pub(crate) struct Panel {
    pub f: FakeNdms,
    pub listen: Listen,
    pub ifaces: Ifaces,
    pub bus: Bus,
    pub store: StoreHandle<CoreData>,
    pub conns: Conns,
    pub port: u16,
    chunks: mpsc::UnboundedSender<&'static str>,
    pub d: TmpDir,
}

pub(crate) async fn unattached(address: &str, fixed: Option<SocketAddrV4>, port: u16) -> Panel {
    let d = TmpDir::new("listen");
    let f = FakeNdms::start(KN1810).await;
    f.set_iface("Bridge0", json!({"address": address}));
    let ifaces = crate::ndms::ifaces::spawn(transport::spawn(RciConfig { addr: f.addr(), ..RciConfig::router() }), d.join("sysfs"));
    let store = stored(&d, json!({"port": port, "interfaces": ["Bridge0"]}));
    let (chunks, rx) = mpsc::unbounded_channel();
    let bus = Bus::new("x".into());
    log::take_lines();
    let conns = Conns::new(streaming(rx), Limits::PANEL);
    let listen = spawn(first(fixed, &store).unwrap(), store.clone(), conns.clone(), bus.clone());
    Panel { f, listen, ifaces, bus, store, conns, port, chunks, d }
}

/// То же после первого списка, как в `serve_with`.
pub(crate) async fn panel_on(address: &str, port: u16) -> Panel {
    let p = unattached(address, None, port).await;
    p.ifaces.snapshot(Duration::ZERO).await.unwrap();
    p.listen.attach(p.ifaces.clone()).await;
    p.f.clear();
    p
}

pub(crate) async fn panel(address: &str) -> Panel {
    panel_on(address, free_port()).await
}

/// Первый список роутер не отдал и дальше не отдаёт.
pub(super) async fn first_list_failed() -> Panel {
    let p = unattached("127.0.0.2", None, free_port()).await;
    p.f.get_rule(LIST, Reply::Http { status: 500, detail: "" });
    assert!(p.ifaces.snapshot(Duration::ZERO).await.is_err());
    p.listen.attach(p.ifaces.clone()).await;
    assert_eq!(p.addresses().await, [p.at(1)]);
    p
}

impl Panel {
    pub fn at(&self, n: u8) -> SocketAddrV4 {
        lo(n, self.port)
    }

    /// Хук — в карту, затем событие, как в ядре.
    pub fn hook(&self, kind: HookKind, name: HookName, id: &str, address: &str) {
        self.ifaces.apply(hook(kind, id, "", "", address));
        self.changed(id, name);
    }

    fn changed(&self, id: &str, name: HookName) {
        self.bus.publish(Event::Core(CoreEvent::IfaceChanged { id: id.into(), hook: name }));
    }

    fn layer(&self, id: &str, layer: &str, level: &str) {
        self.ifaces.apply(hook(HookKind::IfLayerChanged, id, layer, level, ""));
        self.changed(id, HookName::IfLayerChanged);
    }

    fn lists(&self) -> usize {
        self.f.requests().iter().filter(|r| r.path == LIST).count()
    }

    /// Роутер принял запрос списка.
    pub async fn list_asked(&self) {
        until(|| (self.lists() > 0).then_some(())).await;
    }

    pub fn address(&self, id: &str, address: &str) {
        self.hook(HookKind::IfIpChanged, HookName::IfIpChanged, id, address);
    }

    pub async fn addresses(&self) -> Vec<SocketAddrV4> {
        self.listen.view().await.unwrap().addresses
    }

    /// Выбор — сразу в файл, мимо смены.
    pub async fn choose(&self, interfaces: &[&str]) {
        let to: Vec<String> = interfaces.iter().map(|i| (*i).to_owned()).collect();
        self.edit(|c| c.listen.interfaces = to).await;
    }

    pub async fn edit(&self, f: impl FnOnce(&mut CoreData) + Send + 'static) {
        let done = self.store.update(|c| {
            f(c);
            Ok::<(), std::convert::Infallible>(())
        });
        done.await.unwrap();
    }

    /// Запись роутера изменилась, и список прочитал кто-то другой; события нет.
    pub async fn relisted(&self, id: &str, patch: Value) {
        self.f.set_iface(id, patch);
        self.ifaces.confirm_all().await.unwrap();
    }

    pub async fn listens(&self, want: &[SocketAddrV4]) {
        let want = want.iter().copied().collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>();
        let bound = std::time::Instant::now();
        while self.addresses().await != want {
            assert!(bound.elapsed() < Duration::from_secs(10), "не дождались {want:?}: {:?}", self.addresses().await);
            tokio::task::yield_now().await;
        }
    }
}

/// `None` — адрес не слушается.
fn get(at: SocketAddrV4, path: &str) -> Option<TcpStream> {
    match client(at.into(), &format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n")) {
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => None,
        r => Some(r.unwrap()),
    }
}

pub(crate) async fn serves(at: SocketAddrV4) {
    let c = get(at, "/").unwrap_or_else(|| panic!("{at} не слушается"));
    assert!(reads(&c, "ok").await.starts_with("HTTP/1.1 200 "));
}

pub(crate) fn refuses(at: SocketAddrV4) {
    by_itself(|| get(at, "/").is_none());
}

// B1. Мутации: пустой список по умолчанию; писать значение по умолчанию → красный.
#[test]
fn listen_default_bridge0_loopback_2222() {
    let d = CoreData::default();
    assert_eq!((d.listen.port.get(), &d.listen.interfaces[..]), (2222, &["Bridge0".to_owned()][..]));
    assert_eq!(serde_json::to_value(&d).unwrap().get("listen"), None);
    // Список роутера как есть.
    let map: Map = Arc::new(crate::ndms::ifaces::map_from_fixture(KN1810));
    let (want, shut) = resolve(&d.listen, &map);
    assert_eq!(want, ["127.0.0.1:2222", "192.168.0.1:2222"].map(|a| a.parse().unwrap()).into());
    assert!(shut.is_empty());
}

// B2. Мутации: `0.0.0.0` запасным адресом; брать адрес интерфейса как есть → красный.
#[tokio::test(start_paused = true)]
async fn listen_never_wildcard() {
    for address in ["", "0.0.0.0", "127.0.0.1", "fe80::1", "нет интерфейса"] {
        let p = unattached(address, None, free_port()).await;
        if address == "нет интерфейса" {
            p.f.drop_iface("Bridge0");
        }
        let map = p.ifaces.snapshot(Duration::ZERO).await.unwrap();
        let (want, shut) = resolve(&p.store.get().listen, &map);
        assert_eq!((want, shut), ([p.at(1)].into(), [("Bridge0".to_owned(), Shut::NoAddress)].into()), "{address}");
        p.listen.attach(p.ifaces.clone()).await;
        assert_eq!(p.addresses().await, [p.at(1)]);
        refuses(p.at(2));
        serves(p.at(1)).await;
        let w = warns();
        assert!(matches!(&w[..], [w] if w.contains("Bridge0")), "{address}: {w:?}");
    }
}

// B4. Мутация: отказ проглочен → красный.
#[tokio::test]
async fn listen_loopback_busy_fails_start() {
    let (d, port) = (TmpDir::new("listen-busy"), free_port());
    let store = stored(&d, json!({"port": port}));
    let _busy = TcpListener::bind(lo(1, port)).unwrap();
    let e = first(None, &store).err().expect("порт занят");
    assert!(e.starts_with(&format!("listen 127.0.0.1:{port}: ")), "{e}");
}

// B4. Мутации: повтор по таймеру; не сводить по событию → красный.
#[tokio::test(start_paused = true)]
async fn listen_interface_busy_core_works_retry_on_event() {
    let port = free_port();
    let busy = TcpListener::bind(lo(2, port)).unwrap();
    let p = panel_on("127.0.0.2", port).await;
    assert_eq!(p.addresses().await, [p.at(1)]);
    serves(p.at(1)).await;
    let e = lines("E ");
    assert!(matches!(&e[..], [e] if e.contains(&p.at(2).to_string())), "{e:?}");
    drop(busy);
    for _ in 0..12 {
        advance(Duration::from_secs(10)).await;
        settle().await;
    }
    refuses(p.at(2));
    p.address("Bridge0", "127.0.0.2");
    p.listens(&[p.at(1), p.at(2)]).await;
    serves(p.at(2)).await;
    assert_eq!(lines("I "), [format!("I HTTP: {}, {}", p.at(1), p.at(2))]);
}

// B3. Мутации: не закрывать прежний; обрывать его соединения → красный.
#[tokio::test(start_paused = true)]
async fn listen_follows_address_change_keeps_connections() {
    let p = panel("127.0.0.2").await;
    let stream = get(p.at(2), "/stream").unwrap();
    reads(&stream, "\r\n\r\n").await;
    p.address("Bridge0", "127.0.0.3");
    p.listens(&[p.at(1), p.at(3)]).await;
    serves(p.at(3)).await;
    refuses(p.at(2));
    settle().await;
    assert!(!closed(&stream), "поток оборван");
    p.chunks.send("next").unwrap();
    reads(&stream, "4\r\nnext\r\n").await;
}

/// `Bridge0`, выключенная к первому списку: адреса в нём нет.
async fn panel_down() -> Panel {
    let p = panel("").await;
    p.relisted("Bridge0", json!({"summary": {"layer": {"conf": "disabled", "link": "disabled", "ipv4": "disabled", "ctrl": "disabled"}}})).await;
    settle().await;
    p.f.clear();
    p
}

const RAISED: [(&str, &str); 4] = [("conf", "running"), ("link", "pending"), ("ipv4", "pending"), ("ctrl", "pending")];

// B3. `up` с прежним адресом: `ifipchanged` нет. Мутации: списка не читать; отдать карту, какая есть; читать на каждый
// хук → красный.
#[tokio::test(start_paused = true)]
async fn listen_raised_interface_reads_one_list() {
    for batch in [false, true] {
        let p = panel_down().await;
        p.f.set_iface("Bridge0", json!({"address": "127.0.0.2", "summary": {"layer": {"ipv4": "pending"}}}));
        for (layer, level) in RAISED {
            if batch {
                p.ifaces.apply(hook(HookKind::IfLayerChanged, "Bridge0", layer, level, ""));
            } else {
                p.layer("Bridge0", layer, level);
            }
        }
        if batch {
            for _ in RAISED {
                p.changed("Bridge0", HookName::IfLayerChanged);
            }
        }
        p.listens(&[p.at(1), p.at(2)]).await;
        serves(p.at(2)).await;
        settle().await;
        assert_eq!(p.lists(), 1, "{batch}");
    }
}

// Хук во время чтения: список мог быть снят раньше. Мутация: хук во время чтения не замечать → красный.
#[tokio::test(start_paused = true)]
async fn listen_hook_during_list_reads_one_more() {
    let p = panel_down().await;
    p.f.list_delay(Duration::from_secs(1));
    p.f.set_iface("Bridge0", json!({"summary": {"layer": {"ipv4": "pending"}}}));
    p.layer("Bridge0", "ipv4", "pending");
    p.list_asked().await;
    p.f.set_iface("Bridge0", json!({"address": "127.0.0.2"}));
    p.layer("Bridge0", "link", "running");
    p.layer("Bridge0", "ctrl", "running");
    settle().await;
    p.f.list_delay(Duration::ZERO);
    advance(Duration::from_secs(1)).await;
    p.listens(&[p.at(1), p.at(2)]).await;
    settle().await;
    assert_eq!(p.lists(), 2);
}

// Выключенная и пустая сеть списков не просит. Мутация: не смотреть на слой → красный.
#[tokio::test(start_paused = true)]
async fn listen_disabled_interface_reads_no_list() {
    let p = panel_down().await;
    for layer in ["ctrl", "ipv4", "link", "conf"] {
        p.layer("Bridge0", layer, "disabled");
    }
    settle().await;
    assert_eq!((p.addresses().await, p.lists()), (vec![p.at(1)], 0));
}

// B3. `no ip address`: после `disabled` приходит старый адрес. Мутация: взять его → красный.
#[tokio::test(start_paused = true)]
async fn listen_removed_address_closes_listener() {
    let p = panel("127.0.0.2").await;
    p.f.set_iface("Bridge0", json!({"address": ""}));
    p.layer("Bridge0", "ipv4", "disabled");
    p.address("Bridge0", "127.0.0.2");
    p.listens(&[p.at(1)]).await;
    settle().await;
    refuses(p.at(2));
    assert_eq!(p.lists(), 0);
    // Адрес на пустом интерфейсе: сначала слой, затем адрес.
    p.f.set_iface("Bridge0", json!({"address": "127.0.0.3"}));
    p.layer("Bridge0", "ipv4", "pending");
    p.address("Bridge0", "127.0.0.3");
    p.listens(&[p.at(1), p.at(3)]).await;
    serves(p.at(3)).await;
}

// B3. IPv6 добавлен: хук слоя; адрес IPv6, если и придёт, — не наш. Мутация: брать из хука адрес IPv6 → красный.
#[tokio::test(start_paused = true)]
async fn listen_ipv6_hook_keeps_listener() {
    let p = panel("127.0.0.2").await;
    p.layer("Bridge0", "ipv6", "running");
    p.address("Bridge0", "fe80::1");
    settle().await;
    assert_eq!((p.addresses().await, p.lists()), (vec![p.at(1), p.at(2)], 0));
    serves(p.at(2)).await;
}

// B3. Мутация: оставить слушатель → красный.
#[tokio::test(start_paused = true)]
async fn listen_destroyed_interface_closes_listener() {
    let p = panel("127.0.0.2").await;
    serves(p.at(2)).await;
    log::take_lines();
    p.hook(HookKind::IfDestroyed, HookName::IfDestroyed, "Bridge0", "");
    p.listens(&[p.at(1)]).await;
    refuses(p.at(2));
    serves(p.at(1)).await;
    let w = warns();
    assert!(matches!(&w[..], [w] if w.contains("Bridge0")), "{w:?}");
}

// Решение 3. Мутация: по событию — только `current()` → красный.
#[tokio::test(start_paused = true)]
async fn listen_first_list_failed_reads_on_event() {
    let p = first_list_failed().await;
    // Список не прочитался и по событию: работаем с тем, что есть, до следующего.
    log::take_lines();
    p.address("Bridge0", "127.0.0.2");
    until(|| log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("список интерфейсов")).then_some(())).await;
    assert_eq!(p.addresses().await, [p.at(1)]);
    p.f.clear_rules();
    p.address("Bridge0", "127.0.0.2");
    p.listens(&[p.at(1), p.at(2)]).await;
    serves(p.at(2)).await;
}

// B4. Мутация: не слушать о списках → красный.
#[tokio::test(start_paused = true)]
async fn listen_first_list_failed_opens_on_list_read_by_other() {
    let p = first_list_failed().await;
    p.f.clear_rules();
    settle().await;
    p.f.clear();
    p.ifaces.snapshot(Duration::ZERO).await.unwrap();
    p.listens(&[p.at(1), p.at(2)]).await;
    serves(p.at(2)).await;
    // Прочитал один раз тот, другой.
    assert_eq!(p.lists(), 1);
}

// Мутация: сводить по каждому списку → занятый адрес пробуется снова, красный.
#[tokio::test(start_paused = true)]
async fn listen_same_list_changes_nothing() {
    let sockets = |port: u16| crate::sys::listen::listening(&std::fs::read_to_string("/proc/net/tcp").unwrap(), Proto::Tcp, port.try_into().unwrap());
    let p = panel("127.0.0.2").await;
    let port = free_port();
    let _busy = TcpListener::bind(lo(2, port)).unwrap();
    let q = panel_on("127.0.0.2", port).await;
    let before = [p.port, port].map(sockets);
    assert_eq!(before.each_ref().map(|s| s.len()), [2, 2]);
    log::take_lines();
    for p in [&p, &q] {
        p.ifaces.confirm_all().await.unwrap();
        settle().await;
    }
    assert_eq!(log::take_lines(), [""; 0]);
    assert_eq!([p.port, port].map(sockets), before);
    serves(p.at(2)).await;
}

// B3. Мутация: по списку — только если адреса не было → красный.
#[tokio::test(start_paused = true)]
async fn listen_follows_address_changed_in_list_read_by_other() {
    let p = panel("127.0.0.2").await;
    p.relisted("Bridge0", json!({"address": "127.0.0.3"})).await;
    p.listens(&[p.at(1), p.at(3)]).await;
    serves(p.at(3)).await;
    refuses(p.at(2));
}

// B3. Мутации: не смотреть на уровень; закрывать и по `ip global`; причина — «нет адреса» → красный.
#[tokio::test(start_paused = true)]
async fn listen_public_interface_closes_until_private() {
    let p = panel("127.0.0.2").await;
    p.relisted("Bridge0", json!({"global": true})).await;
    settle().await;
    assert_eq!(p.addresses().await, [p.at(1), p.at(2)]);
    for level in ["private", "protected"] {
        log::take_lines();
        p.relisted("Bridge0", json!({"security-level": "public"})).await;
        p.listens(&[p.at(1)]).await;
        refuses(p.at(2));
        let w = warns();
        assert!(matches!(&w[..], [w] if w.contains("Bridge0") && w.contains("public")), "{w:?}");
        p.relisted("Bridge0", json!({"security-level": level})).await;
        p.listens(&[p.at(1), p.at(2)]).await;
        serves(p.at(2)).await;
    }
}

// Запись после импорта: адрес из хука уже есть, а уровня ещё нет. Мутации: слушать с неизвестным уровнем; не читать
// список → красный.
#[tokio::test(start_paused = true)]
async fn listen_unread_level_waits_for_list() {
    let p = panel("127.0.0.2").await;
    p.choose(&["Bridge0", "Wireguard7"]).await;
    p.ifaces.apply_imported(Hook { system_name: "nwg7".into(), ..hook(HookKind::IfCreated, "Wireguard7", "", "", "") });
    p.f.set_iface("Wireguard7", json!({"address": "127.0.0.3", "security-level": "private"}));
    p.f.list_delay(Duration::from_secs(1));
    p.address("Wireguard7", "127.0.0.3");
    p.list_asked().await;
    assert_eq!(p.addresses().await, [p.at(1), p.at(2)]);
    advance(Duration::from_secs(1)).await;
    p.listens(&[p.at(1), p.at(2), p.at(3)]).await;
    assert_eq!(p.lists(), 1);
}

// Давно удалённый интерфейс чужого адреса не держит. Мутация: сводить после списка → красный.
#[tokio::test(start_paused = true)]
async fn listen_known_address_does_not_wait_for_list() {
    let p = panel("127.0.0.2").await;
    p.choose(&["Bridge0", "Gone0"]).await;
    p.f.list_delay(Duration::from_secs(20));
    p.ifaces.mark_dirty();
    let from = tokio::time::Instant::now();
    p.address("Bridge0", "127.0.0.3");
    p.list_asked().await;
    assert_eq!(p.addresses().await, [p.at(1), p.at(3)]);
    assert_eq!(from.elapsed(), Duration::ZERO);
}

// Остановка не ждёт списка, который роутер не отдаёт. Мутация: ждать чтение на месте → красный.
#[tokio::test(start_paused = true)]
async fn listen_shutdown_does_not_wait_for_list() {
    let p = unattached("127.0.0.2", None, free_port()).await;
    p.listen.attach(p.ifaces.clone()).await;
    p.f.list_delay(Duration::from_secs(20));
    p.address("Bridge0", "127.0.0.2");
    p.list_asked().await;
    let from = tokio::time::Instant::now();
    p.listen.clone().shutdown().await;
    assert_eq!(from.elapsed(), Duration::ZERO);
    by_itself(|| TcpListener::bind(p.at(1)).is_ok());
    // Второй раз — не зависает.
    p.listen.shutdown().await;
}

// Мутация: `confirm` на каждое событие → красный.
#[tokio::test(start_paused = true)]
async fn listen_event_with_known_address_asks_no_rci() {
    let p = panel("127.0.0.2").await;
    p.address("Bridge0", "127.0.0.3");
    p.listens(&[p.at(1), p.at(3)]).await;
    settle().await;
    assert_eq!(p.f.requests().len(), 0);
}

// Мутация: не смотреть на id → запрос списка, красный.
#[tokio::test(start_paused = true)]
async fn listen_foreign_event_does_nothing() {
    let p = unattached("127.0.0.2", None, free_port()).await;
    p.listen.attach(p.ifaces.clone()).await;
    p.address("Wireguard9", "127.0.0.3");
    settle().await;
    assert_eq!(p.f.requests().len(), 0);
    assert_eq!(p.addresses().await, [p.at(1)]);
}

// B5. Мутации: добавлять loopback; читать выбор → красный.
#[tokio::test(start_paused = true)]
async fn listen_fixed_serves_exactly_it() {
    let port = free_port();
    let p = unattached("127.0.0.3", Some(lo(2, port)), port).await;
    assert_eq!(lines("I "), [format!("I HTTP: {}", p.at(2))]);
    p.ifaces.snapshot(Duration::ZERO).await.unwrap();
    p.listen.attach(p.ifaces.clone()).await;
    for _ in 0..2 {
        assert_eq!(p.addresses().await, [p.at(2)]);
        serves(p.at(2)).await;
        refuses(p.at(1));
        refuses(p.at(3));
        p.address("Bridge0", "127.0.0.3");
        settle().await;
    }
}

// Обратная сторона `publication_target`: порт панели — действующий и ждущий подтверждения — модулю не отдаётся ни
// публикацией, ни портом на WAN. Таблицы — настоящего `/proc`: свой сокет ядро сокетом модуля не считает.
// Мутации: сокеты процесса ядра — как модуля; новый порт на время ожидания не открыт → красный.
#[tokio::test]
async fn listen_panel_port_is_foreign_to_modules() {
    let p = panel("127.0.0.2").await;
    let d = TmpDir::new("listen-modules");
    let (mut w, ..) = crate::tunnel::world::test_world(&p.f, &d).await;
    w.proc = "/proc".into();
    let name: ModuleName = "hello".parse().unwrap();
    let mut manifest = crate::grant::manifest(&["ports", "publications"]);
    manifest.name = name.clone();
    let installed = Installed { manifest: Arc::new(manifest), dir: Default::default(), source: Source::Disk, bare: false };
    // Группа модуля — не группа ядра.
    let modules = Modules::fixed(vec![(installed, Some(i32::MAX))]);
    let (ports, publications) = (crate::testutil::ports_over(&w, modules.clone()), crate::testutil::publications_over(&w, modules));
    let claim = async |port: u16| {
        let port = port.try_into().unwrap();
        let open = ports.claim(&granted(), &name, PortKey { proto: Proto::Tcp, port }).await;
        let route = Route { path_prefix: "/".parse().unwrap(), target: Target::Port(port), long_uploads: false };
        let publish = publications.claim(&granted(), &name, "cloud".parse().unwrap(), vec![route]).await;
        (open.map(drop), publish.map(drop))
    };
    let new = free_port();
    let got = p.listen.change(data::Listen { port: new.try_into().unwrap(), interfaces: vec!["Bridge0".into()] }, p.at(1).into()).await;
    assert!(got.is_ok(), "{got:?}");
    for port in [p.port, new] {
        assert_eq!(claim(port).await, (Err(ports::Refusal::Listening), Err(publications::Refusal::Listening)), "{port}");
    }
    // Свободный порт берётся обоими: отказ выше — из-за слушателя.
    assert_eq!(claim(free_port()).await, (Ok(()), Ok(())));
}
