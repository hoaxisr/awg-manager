//! Адреса панели (B1–B6): `127.0.0.1` — всегда, остальные — адреса выбранных интерфейсов из карты NDMS. Набор
//! слушателей ведёт одна задача: сводит его по событию выбранного интерфейса, таймеров и опроса у неё нет. На
//! `0.0.0.0` не слушаем никогда. Закрывается только слушатель: принятые им соединения живут дальше.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use awgm_proto::events::CoreEvent;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::bus::{Bus, Event};
use crate::conn::Conns;
use crate::data::{self, CoreData};
use crate::log;
use crate::ndms::ifaces::{Iface, Ifaces, Map};
use crate::ndms::transport::RciError;
use crate::store::StoreHandle;
use crate::sys::accept::Acceptor;

pub mod change;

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
    Change(data::Listen, SocketAddr, oneshot::Sender<Result<change::Changed, change::Refusal>>),
    Confirm(String, SocketAddr, oneshot::Sender<Result<bool, change::Refusal>>),
    View(oneshot::Sender<change::View>),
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
    let mut owner = Owner {
        store,
        conns,
        bus,
        urandom: File::open("/dev/urandom").expect("/dev/urandom есть всегда: его читает и старт ядра"),
        fixed,
        open,
        said: Vec::new(),
        plan: Plan::default(),
        trial: None,
        source: None,
        reading: None,
    };
    owner.say();
    tokio::spawn(owner.run(rx));
    Listen { cmds }
}

impl Listen {
    /// Задачи нет, отвечать некому — для `App` тестов, которым адрес панели не нужен.
    #[cfg(test)]
    pub fn idle() -> Listen {
        Listen { cmds: mpsc::unbounded_channel().0 }
    }

    /// Открывает адреса интерфейсов по карте, какая есть, и дальше следует за ней.
    pub async fn attach(&self, ifaces: Ifaces) {
        self.ask(|r| Cmd::Attach(ifaces, r)).await;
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
type Plan = (BTreeSet<SocketAddrV4>, BTreeSet<String>);

fn resolve(choice: &data::Listen, map: &Map) -> Plan {
    let at = |ip| SocketAddrV4::new(ip, choice.port.get());
    let (mut want, mut bare) = (BTreeSet::from([at(Ipv4Addr::LOCALHOST)]), BTreeSet::new());
    for id in &choice.interfaces {
        match map.get(id).and_then(address) {
            Some(ip) => drop(want.insert(at(ip))),
            None => drop(bare.insert(id.clone())),
        }
    }
    (want, bare)
}

/// Адрес, на котором можно слушать.
fn address(i: &Iface) -> Option<Ipv4Addr> {
    i.address.parse().ok().filter(|ip: &Ipv4Addr| !ip.is_unspecified() && *ip != Ipv4Addr::LOCALHOST)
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
    urandom: File,
    fixed: bool,
    open: BTreeMap<SocketAddrV4, JoinHandle<()>>,
    /// Адреса, названные в журнале последними.
    said: Vec<SocketAddrV4>,
    /// По чему слушатели сведены: об интерфейсах без адреса уже сказано, незанятые адреса уже пробовали.
    plan: Plan,
    /// Пока смена ждёт подтверждения, слушаем оба набора.
    trial: Option<change::Trial>,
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
                            let map = self.map().await;
                            self.settle(&map).await;
                        }
                        let _ = done.send(());
                    }
                    Some(Cmd::Change(to, at, r)) => drop(r.send(self.change(to, at).await)),
                    Some(Cmd::Confirm(token, at, r)) => drop(r.send(self.confirm(&token, at).await)),
                    Some(Cmd::View(r)) => {
                        let map = self.map().await;
                        let _ = r.send(self.view(&map));
                    }
                    Some(Cmd::Shutdown(done)) => break Some(done),
                    None => break None,
                },
                Some(cause) = cause(&mut self.source) => match cause {
                    Cause::Event(e) => self.on_event(&e).await,
                    Cause::List => self.on_list().await,
                },
                () = change::expired(self.trial.as_ref()) => self.expire().await,
                r = read(&mut self.reading) => {
                    self.reading = None;
                    match r {
                        Ok(map) => self.settle(&map).await,
                        Err(e) => {
                            log::warn(format_args!("адрес панели: список интерфейсов: {e}"));
                            let map = self.map().await;
                            self.settle(&map).await;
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
        let mut chosen = self.store.get().listen.interfaces.clone();
        chosen.extend(self.trial.iter().flat_map(|t| t.to.interfaces.iter().cloned()));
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
        let (mut want, mut bare) = resolve(&self.store.get().listen, map);
        if let Some(t) = &self.trial {
            let new = resolve(&t.to, map);
            want.extend(new.0);
            bare.extend(new.1);
        }
        (want, bare)
    }

    /// Карта, какая есть, без запроса к роутеру; ещё не дана — пустая.
    fn map(&self) -> impl Future<Output = Map> + use<> {
        let ifaces = self.ifaces();
        async {
            match ifaces {
                Some(i) => i.current().await.unwrap_or_default(),
                None => Map::default(),
            }
        }
    }

    /// Слушатели — по карте. Не занятый адрес ждёт следующего события.
    async fn settle(&mut self, map: &Map) {
        let (want, bare) = self.planned(map);
        if bare != self.plan.1 {
            for id in &bare {
                log::warn(format_args!("адрес панели: у интерфейса {id} нет адреса — на нём не слушаем"));
            }
        }
        for addr in want {
            if self.open.contains_key(&addr) {
                continue;
            }
            match Acceptor::bind(addr.into()) {
                Ok(at) => drop(self.open.insert(addr, self.conns.accept(at))),
                Err(e) => log::error(format_args!("адрес панели: {addr}: {e}")),
            }
        }
        self.trim(map).await;
    }

    /// Лишнее закрыть; недостающего не открывать.
    async fn trim(&mut self, map: &Map) {
        self.plan = self.planned(map);
        let extra: Vec<SocketAddrV4> = self.open.keys().copied().filter(|a| !self.plan.0.contains(a)).collect();
        for addr in extra {
            if let Some(task) = self.open.remove(&addr) {
                close(task).await;
            }
        }
        self.say();
    }

    fn say(&mut self) {
        if !self.open.keys().eq(&self.said) {
            self.said = self.open.keys().copied().collect();
            log::info(format_args!("HTTP: {}", change::list(&self.said)));
        }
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
pub(crate) mod tests;
