//! Адреса панели (B1–B6): `127.0.0.1` — всегда, остальные — адреса выбранных интерфейсов из карты NDMS. Набор
//! слушателей ведёт одна задача: сводит его по событию выбранного интерфейса, таймеров и опроса у неё нет. На
//! `0.0.0.0` не слушаем никогда. Закрывается только слушатель: принятые им соединения живут дальше.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::num::NonZeroU16;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use awgm_proto::events::CoreEvent;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::bus::{Bus, Event};
use crate::conn::Conns;
use crate::data::CoreData;
use crate::log;
use crate::ndms::ifaces::{Ifaces, Map};
use crate::ndms::transport::RciError;
use crate::store::StoreHandle;
use crate::sys::accept::Acceptor;

/// Первый адрес, уже занятый: без него ядро не стартует.
pub struct First {
    at: Acceptor,
    addr: SocketAddrV4,
    /// Адрес задан флагом: слушаем ровно его (B5).
    fixed: bool,
}

/// `fixed` (флаг `--listen`) либо `127.0.0.1` с портом из настроек.
pub fn first(fixed: Option<SocketAddrV4>, store: &StoreHandle<CoreData>) -> Result<First, String> {
    let want = fixed.unwrap_or_else(|| SocketAddrV4::new(Ipv4Addr::LOCALHOST, store.get().listen.port.get()));
    First::bind(want, fixed.is_some()).map_err(|e| format!("listen {want}: {e}"))
}

impl First {
    fn bind(want: SocketAddrV4, fixed: bool) -> io::Result<First> {
        let at = Acceptor::bind(want.into())?;
        let addr = SocketAddrV4::new(*want.ip(), at.local_addr()?.port());
        Ok(First { at, addr, fixed })
    }

    /// Любой порт `127.0.0.1` — для тестов старта ядра.
    #[cfg(test)]
    pub fn any() -> First {
        First::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0), true).unwrap()
    }

    /// Порт — настоящий, даже если просили любой.
    pub fn addr(&self) -> SocketAddrV4 {
        self.addr
    }
}

enum Cmd {
    Attach(Ifaces, oneshot::Sender<()>),
    #[cfg(test)]
    Addresses(oneshot::Sender<Vec<SocketAddrV4>>),
    Shutdown(oneshot::Sender<()>),
}

#[derive(Clone)]
pub struct Listen {
    cmds: mpsc::UnboundedSender<Cmd>,
}

/// Приём на `first` идёт сразу; адреса интерфейсов — с `attach`.
pub fn spawn(first: First, store: StoreHandle<CoreData>, conns: Conns, bus: Bus) -> Listen {
    let (cmds, rx) = mpsc::unbounded_channel();
    let First { at, addr, fixed } = first;
    let open = BTreeMap::from([(addr, conns.accept(at))]);
    let owner = Owner { store, conns, bus, fixed, open, plan: Plan::default(), source: None, reading: None };
    owner.say();
    tokio::spawn(owner.run(rx));
    Listen { cmds }
}

impl Listen {
    /// Открывает адреса интерфейсов по карте, какая есть, и дальше следует за ней.
    pub async fn attach(&self, ifaces: Ifaces) {
        self.ask(|r| Cmd::Attach(ifaces, r)).await;
    }

    #[cfg(test)]
    pub async fn addresses(&self) -> Vec<SocketAddrV4> {
        self.ask(Cmd::Addresses).await.unwrap()
    }

    /// Все слушатели закрыты, порты свободны.
    pub async fn shutdown(self) {
        self.ask(Cmd::Shutdown).await;
    }

    /// `None` — задача кончилась: её уже остановили.
    async fn ask<T>(&self, cmd: impl FnOnce(oneshot::Sender<T>) -> Cmd) -> Option<T> {
        let (tx, rx) = oneshot::channel();
        self.cmds.send(cmd(tx)).ok()?;
        rx.await.ok()
    }
}

/// Что слушать; второе — интерфейсы, у которых адреса нет.
type Plan = (BTreeSet<SocketAddrV4>, Vec<String>);

fn resolve(port: NonZeroU16, interfaces: &[String], map: &Map) -> Plan {
    let at = |ip| SocketAddrV4::new(ip, port.get());
    let (mut want, mut bare) = (BTreeSet::from([at(Ipv4Addr::LOCALHOST)]), Vec::new());
    for id in interfaces {
        let ip = map.get(id).and_then(|i| i.address.parse::<Ipv4Addr>().ok());
        match ip.filter(|ip| !ip.is_unspecified() && *ip != Ipv4Addr::LOCALHOST) {
            Some(ip) => drop(want.insert(at(ip))),
            None => bare.push(id.clone()),
        }
    }
    (want, bare)
}

/// Карта и поводы свести по ней слушатели.
struct Source {
    ifaces: Ifaces,
    events: mpsc::UnboundedReceiver<Arc<Event>>,
    lists: watch::Receiver<()>,
}

enum Cause {
    Event(Arc<Event>),
    /// Карта прочитана заново — кем угодно.
    List,
}

type Reading = Pin<Box<dyn Future<Output = Result<Map, RciError>> + Send>>;

struct Owner {
    store: StoreHandle<CoreData>,
    conns: Conns,
    bus: Bus,
    fixed: bool,
    open: BTreeMap<SocketAddrV4, JoinHandle<()>>,
    /// По чему слушатели сведены: об интерфейсах без адреса уже сказано, незанятые адреса уже пробовали.
    plan: Plan,
    /// Нет — карты ещё нет или адрес задан флагом.
    source: Option<Source>,
    /// Список, в котором ждём выбранный интерфейс.
    reading: Option<Reading>,
}

impl Owner {
    async fn run(mut self, mut cmds: mpsc::UnboundedReceiver<Cmd>) {
        let done = loop {
            tokio::select! {
                cmd = cmds.recv() => match cmd {
                    Some(Cmd::Attach(ifaces, done)) => {
                        if !self.fixed {
                            // Подписка — до чтения карты: событие между ними не теряется.
                            self.source = Some(Source { events: self.bus.tap(), lists: ifaces.lists(), ifaces });
                            self.settle_now().await;
                        }
                        let _ = done.send(());
                    }
                    #[cfg(test)]
                    Some(Cmd::Addresses(r)) => drop(r.send(self.open.keys().copied().collect())),
                    Some(Cmd::Shutdown(done)) => break Some(done),
                    None => break None,
                },
                Some(cause) = cause(&mut self.source) => match cause {
                    Cause::Event(e) => self.on_event(&e).await,
                    Cause::List => self.on_list().await,
                },
                r = read(&mut self.reading) => {
                    self.reading = None;
                    match r {
                        Ok(map) => self.settle(&map).await,
                        Err(e) => {
                            log::warn(format_args!("адрес панели: список интерфейсов: {e}"));
                            self.settle_now().await;
                        }
                    }
                }
            }
        };
        for task in std::mem::take(&mut self.open).into_values() {
            close(task).await;
        }
        if let Some(done) = done {
            let _ = done.send(());
        }
    }

    /// Хук к этому времени применён к карте: список нужен, только если выбранного интерфейса в ней нет.
    async fn on_event(&mut self, e: &Event) {
        let Event::Core(CoreEvent::IfaceChanged { id, .. }) = e else { return };
        let chosen = self.store.get().listen.interfaces.clone();
        if !chosen.contains(id) {
            return;
        }
        // Прежнее чтение начато до события: его итог уже не годится.
        self.reading = None;
        let Some(ifaces) = self.ifaces() else { return };
        // Владелец карты живёт, пока жив `ifaces`: отказа не бывает ни здесь, ни ниже.
        let Ok(map) = ifaces.current().await else { return };
        if chosen.iter().all(|id| map.contains_key(id)) {
            self.settle(&map).await;
        } else {
            self.reading = Some(Box::pin(async move { ifaces.snapshot(Duration::MAX).await }));
        }
    }

    /// Список, который прочитал кто-то другой, — повод, только если меняет набор: по тому же набору занятый адрес
    /// ждёт события. Своё чтение сводит само.
    async fn on_list(&mut self) {
        if self.reading.is_none()
            && let Some(ifaces) = self.ifaces()
            && let Ok(map) = ifaces.current().await
            && self.planned(&map) != self.plan
        {
            self.settle(&map).await;
        }
    }

    fn ifaces(&self) -> Option<Ifaces> {
        self.source.as_ref().map(|s| s.ifaces.clone())
    }

    fn planned(&self, map: &Map) -> Plan {
        let listen = &self.store.get().listen;
        resolve(listen.port, &listen.interfaces, map)
    }

    /// По карте, какая есть, без запроса к роутеру.
    async fn settle_now(&mut self) {
        if let Some(ifaces) = self.ifaces()
            && let Ok(map) = ifaces.current().await
        {
            self.settle(&map).await;
        }
    }

    /// Слушатели — по карте. Не занятый адрес ждёт следующего события.
    async fn settle(&mut self, map: &Map) {
        let plan = self.planned(map);
        let (want, bare) = &plan;
        if *bare != self.plan.1 {
            for id in bare {
                log::warn(format_args!("адрес панели: у интерфейса {id} нет адреса — на нём не слушаем"));
            }
        }
        let before: Vec<SocketAddrV4> = self.open.keys().copied().collect();
        for &addr in want {
            if self.open.contains_key(&addr) {
                continue;
            }
            match Acceptor::bind(addr.into()) {
                Ok(at) => drop(self.open.insert(addr, self.conns.accept(at))),
                // В карте адрес есть, а у системы его нет — то же, что нет адреса.
                Err(e) if e.kind() == ErrorKind::AddrNotAvailable => log::warn(format_args!("адрес панели: {addr}: {e}")),
                Err(e) => log::error(format_args!("адрес панели: {addr}: {e}")),
            }
        }
        for addr in before.iter().filter(|a| !want.contains(a)) {
            if let Some(task) = self.open.remove(addr) {
                close(task).await;
            }
        }
        if !self.open.keys().eq(&before) {
            self.say();
        }
        self.plan = plan;
    }

    fn say(&self) {
        let all: Vec<String> = self.open.keys().map(ToString::to_string).collect();
        log::info(format_args!("HTTP: {}", all.join(", ")));
    }
}

async fn cause(source: &mut Option<Source>) -> Option<Cause> {
    let Some(s) = source else { return std::future::pending().await };
    tokio::select! {
        e = s.events.recv() => e.map(Cause::Event),
        r = s.lists.changed() => r.ok().map(|()| Cause::List),
    }
}

async fn read(reading: &mut Option<Reading>) -> Result<Map, RciError> {
    match reading {
        Some(r) => r.await,
        None => std::future::pending().await,
    }
}

/// Порт свободен, когда задача приёма кончилась.
async fn close(accept: JoinHandle<()>) {
    accept.abort();
    let _ = accept.await;
}

#[cfg(test)]
#[path = "listen_tests.rs"]
mod tests;
