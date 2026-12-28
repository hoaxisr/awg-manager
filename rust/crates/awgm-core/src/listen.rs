//! Адреса панели (B1–B6): `127.0.0.1` — всегда, остальные — адреса выбранных интерфейсов из карты NDMS. Набор
//! слушателей ведёт одна задача: сводит его по событию выбранного интерфейса, таймеров и опроса у неё нет. На
//! `0.0.0.0` не слушаем никогда. Закрывается только слушатель: принятые им соединения живут дальше.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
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
use crate::ndms::ifaces::{Ifaces, Map};
use crate::ndms::transport::RciError;
use crate::store::StoreHandle;
use crate::sys::accept::Acceptor;
use crate::sys::tmpfs;

pub mod change;
mod plan;

use plan::{Plan, resolve, unread};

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

    /// Адрес, заданный флагом.
    pub fn fixed(&self) -> Option<SocketAddrV4> {
        self.fixed.then_some(self.addr)
    }

    /// Порт — настоящий, даже если просили любой.
    pub fn addr(&self) -> SocketAddrV4 {
        self.addr
    }
}

enum Cmd {
    Attach(Ifaces, oneshot::Sender<()>),
    Begin(data::Listen, oneshot::Sender<Result<(Ifaces, bool), change::Refusal>>),
    Settle(oneshot::Sender<()>),
    Change(data::Listen, SocketAddr, oneshot::Sender<Result<change::Changed, change::Refusal>>),
    Confirm(String, SocketAddr, oneshot::Sender<Result<bool, change::Refusal>>),
    Ifaces(oneshot::Sender<Option<Ifaces>>),
    View(oneshot::Sender<change::View>),
    Shutdown(oneshot::Sender<()>),
}

#[derive(Clone)]
pub struct Listen {
    cmds: mpsc::UnboundedSender<Cmd>,
}

/// Приём на `first` идёт сразу; адреса интерфейсов — с `attach`. Набор адресов — ещё и в `file`.
pub fn spawn(first: First, store: StoreHandle<CoreData>, conns: Conns, bus: Bus, file: PathBuf) -> Listen {
    let (cmds, rx) = mpsc::unbounded_channel();
    tokio::spawn(Owner::new(first, store, conns, bus, file).run(rx));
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
    /// Они же — для `awgm-core status`: строку `I` надзор никуда не пишет.
    file: PathBuf,
    /// По чему слушатели сведены: об интерфейсах, где не слушаем, уже сказано, все адреса уже пробовали занять.
    plan: Plan,
    /// Пока смена ждёт подтверждения, слушаем оба набора.
    trial: Option<change::Trial>,
    /// Нет — карты ещё нет или адрес задан флагом.
    source: Option<Source>,
    /// Список, в котором ждём выбранный интерфейс или его адрес.
    reading: Option<Reading>,
    /// Интерфейсы, о которых событие пришло во время чтения: оно могло начаться раньше их правки.
    late: BTreeSet<String>,
}

impl Owner {
    fn new(first: First, store: StoreHandle<CoreData>, conns: Conns, bus: Bus, file: PathBuf) -> Owner {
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
            file,
            plan: Plan::default(),
            trial: None,
            source: None,
            reading: None,
            late: BTreeSet::new(),
        };
        owner.say();
        owner
    }

    async fn run(mut self, mut cmds: mpsc::UnboundedReceiver<Cmd>) {
        let done = loop {
            tokio::select! {
                // Поводы карты — раньше просьб: показ после прочитанного списка уже видит его слушателей.
                biased;
                Some(cause) = cause(&mut self.source) => match cause {
                    Cause::Event(e) => self.on_event(&e).await,
                    Cause::List => self.on_list().await,
                },
                cmd = cmds.recv() => match cmd {
                    Some(Cmd::Attach(ifaces, done)) => {
                        self.attach(ifaces).await;
                        let _ = done.send(());
                    }
                    Some(Cmd::Begin(to, r)) => drop(r.send(self.begin(&to))),
                    Some(Cmd::Settle(done)) => {
                        let map = self.map().await;
                        self.settle(&map).await;
                        let _ = done.send(());
                    }
                    Some(Cmd::Change(to, at, r)) => drop(r.send(self.change(to, at).await)),
                    Some(Cmd::Confirm(token, at, r)) => drop(r.send(self.confirm(&token, at).await)),
                    Some(Cmd::Ifaces(r)) => drop(r.send(self.ifaces())),
                    Some(Cmd::View(r)) => {
                        let map = self.map().await;
                        let _ = r.send(self.view(&map));
                    }
                    Some(Cmd::Shutdown(done)) => break Some(done),
                    None => break None,
                },
                () = change::expired(self.trial.as_ref()) => self.expire().await,
                r = read(&mut self.reading) => {
                    self.reading = None;
                    // Прочитанный список придёт поводом `List`.
                    if let Err(e) = r {
                        log::warn(format_args!("адрес панели: список интерфейсов: {e}"));
                    }
                    let (late, map) = (std::mem::take(&mut self.late), self.map().await);
                    self.reread(&map, &late);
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

    async fn attach(&mut self, ifaces: Ifaces) {
        if !self.fixed {
            // Подписка — до чтения карты: событие между ними не теряется.
            self.source = Some(Source { events: self.bus.tap(), lists: ifaces.lists(), ifaces });
            let map = self.map().await;
            self.settle(&map).await;
        }
    }

    /// Хук к этому времени применён к карте. Известные адреса сводятся, не дожидаясь списка.
    async fn on_event(&mut self, e: &Event) {
        let Event::Core(CoreEvent::IfaceChanged { id, .. }) = e else { return };
        if !self.chosen().contains(id) {
            return;
        }
        let map = self.map().await;
        self.settle(&map).await;
        if self.reading.is_some() {
            self.late.insert(id.clone());
        } else {
            self.reread(&map, &BTreeSet::from([id.clone()]));
        }
    }

    fn chosen(&self) -> BTreeSet<String> {
        let now = self.store.get();
        now.listen.interfaces.iter().chain(self.trial.iter().flat_map(|t| &t.to.interfaces)).cloned().collect()
    }

    /// Список — после события о `ids`: выбранного интерфейса в карте нет или у этих она не знает адреса. Один на пачку
    /// хуков.
    fn reread(&mut self, map: &Map, ids: &BTreeSet<String>) {
        let Some(ifaces) = self.ifaces().filter(|_| !ids.is_empty()) else { return };
        if ids.iter().filter_map(|id| map.get(id)).any(unread) {
            // Карта при этом чистая: `snapshot` вернул бы её же.
            self.reading = Some(Box::pin(async move { ifaces.confirm_all().await }));
        } else if !self.chosen().iter().all(|id| map.contains_key(id)) {
            self.reading = Some(Box::pin(async move { ifaces.snapshot(Duration::MAX).await }));
        }
    }

    /// Прочитанный список — кем угодно — повод, только если меняет набор: по тому же набору занятый адрес ждёт события.
    async fn on_list(&mut self) {
        let map = self.map().await;
        if self.planned(&map) != self.plan {
            self.settle(&map).await;
        }
    }

    fn ifaces(&self) -> Option<Ifaces> {
        self.source.as_ref().map(|s| s.ifaces.clone())
    }

    fn planned(&self, map: &Map) -> Plan {
        let (mut want, mut shut) = resolve(&self.store.get().listen, map);
        if let Some(t) = &self.trial {
            let new = resolve(&t.to, map);
            want.extend(new.0);
            shut.extend(new.1);
        }
        (want, shut)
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
        for addr in self.planned(map).0 {
            self.plan.0.insert(addr);
            if self.open.contains_key(&addr) {
                continue;
            }
            match Acceptor::bind_ahead(addr.into()) {
                Ok(at) => drop(self.open.insert(addr, self.conns.accept(at))),
                Err(e) => log::error(format_args!("адрес панели: {addr}: {e}")),
            }
        }
        self.trim(map).await;
    }

    /// Лишнее закрыть; недостающего не открывать: его адреса в `plan` нет, и ближайший повод его займёт.
    async fn trim(&mut self, map: &Map) {
        let (mut want, shut) = self.planned(map);
        for (id, why) in shut.iter().filter(|(id, why)| self.plan.1.get(*id) != Some(*why)) {
            log::warn(format_args!("адрес панели: интерфейс {id}: {why} — на нём не слушаем"));
        }
        let extra: Vec<SocketAddrV4> = self.open.keys().copied().filter(|a| !want.contains(a)).collect();
        for addr in extra {
            if let Some(task) = self.open.remove(&addr) {
                close(task).await;
            }
        }
        want.retain(|a| self.open.contains_key(a) || self.plan.0.contains(a));
        self.plan = (want, shut);
        self.say();
    }

    fn say(&mut self) {
        if !self.open.keys().eq(&self.said) {
            self.said = self.open.keys().copied().collect();
            log::info(format_args!("HTTP: {}", change::list(&self.said)));
            let written = serde_json::to_vec(&self.said).map_err(io::Error::from).and_then(|b| tmpfs::write(&self.file, &b));
            if let Err(e) = written {
                log::warn(format_args!("{}: {e}", self.file.display()));
            }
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
pub(crate) mod tests;
