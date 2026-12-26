//! Адреса панели (B1–B6): `127.0.0.1` — всегда, остальные — адреса выбранных интерфейсов из карты NDMS. Набор
//! слушателей ведёт одна задача: сводит его по событию выбранного интерфейса, таймеров и опроса у неё нет. На
//! `0.0.0.0` не слушаем никогда. Закрывается только слушатель: принятые им соединения живут дальше.

use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::num::NonZeroU16;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use awgm_proto::events::CoreEvent;
use tokio::sync::{mpsc, oneshot};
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
    let fail = |e: std::io::Error| format!("listen {want}: {e}");
    let at = Acceptor::bind(want.into()).map_err(fail)?;
    let SocketAddr::V4(addr) = at.local_addr().map_err(fail)? else { unreachable!("занимали IPv4") };
    Ok(First { at, addr, fixed: fixed.is_some() })
}

impl First {
    /// Любой порт `127.0.0.1` — для тестов старта ядра.
    #[cfg(test)]
    pub fn any() -> First {
        let at = Acceptor::bind((Ipv4Addr::LOCALHOST, 0).into()).unwrap();
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, at.local_addr().unwrap().port());
        First { at, addr, fixed: true }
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
    let owner = Owner { store, conns, bus, fixed, open, bare: Vec::new(), source: None, reading: None };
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
fn resolve(port: NonZeroU16, interfaces: &[String], map: &Map) -> (BTreeSet<SocketAddrV4>, Vec<String>) {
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

type Reading = Pin<Box<dyn Future<Output = Result<Map, RciError>> + Send>>;

struct Owner {
    store: StoreHandle<CoreData>,
    conns: Conns,
    bus: Bus,
    fixed: bool,
    open: BTreeMap<SocketAddrV4, JoinHandle<()>>,
    /// Интерфейсы без адреса, о которых уже сказано.
    bare: Vec<String>,
    /// Карта и её события. Нет — карты ещё нет или адрес задан флагом.
    source: Option<(Ifaces, mpsc::UnboundedReceiver<Arc<Event>>)>,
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
                            self.source = Some((ifaces, self.bus.tap()));
                            self.settle_now().await;
                        }
                        let _ = done.send(());
                    }
                    #[cfg(test)]
                    Some(Cmd::Addresses(r)) => drop(r.send(self.open.keys().copied().collect())),
                    Some(Cmd::Shutdown(done)) => break Some(done),
                    None => break None,
                },
                Some(e) = event(&mut self.source) => self.on_event(&e).await,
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

    fn ifaces(&self) -> Option<Ifaces> {
        self.source.as_ref().map(|(i, _)| i.clone())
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
        let listen = self.store.get().listen.clone();
        let (want, bare) = resolve(listen.port, &listen.interfaces, map);
        if bare != self.bare {
            for id in &bare {
                log::warn(format_args!("адрес панели: у интерфейса {id} нет адреса — на нём не слушаем"));
            }
            self.bare = bare;
        }
        let before: Vec<SocketAddrV4> = self.open.keys().copied().collect();
        for &addr in &want {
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
    }

    fn say(&self) {
        let all: Vec<String> = self.open.keys().map(ToString::to_string).collect();
        log::info(format_args!("HTTP: {}", all.join(", ")));
    }
}

async fn event(source: &mut Option<(Ifaces, mpsc::UnboundedReceiver<Arc<Event>>)>) -> Option<Arc<Event>> {
    match source {
        Some((_, events)) => events.recv().await,
        None => std::future::pending().await,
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
