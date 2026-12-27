mod start;
mod follow;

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
    let listen = spawn(first(fixed, &store).unwrap(), store.clone(), conns.clone(), bus.clone(), d.join("listen.json"));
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

// B6: набор адресов — и в файле, для `awgm-core status`. Мутация: файл пишется только на старте → красный.
#[tokio::test]
async fn listen_b6_addresses_in_file() {
    let p = panel("127.0.0.2").await;
    let file = || serde_json::from_slice::<Vec<SocketAddrV4>>(&std::fs::read(p.d.join("listen.json")).unwrap()).unwrap();
    assert_eq!(file(), [p.at(1), p.at(2)]);
    p.address("Bridge0", "127.0.0.3");
    p.listens(&[p.at(1), p.at(3)]).await;
    assert_eq!(file(), [p.at(1), p.at(3)]);
}
