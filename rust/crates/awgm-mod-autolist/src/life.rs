//! Жизнь модуля: что Shoes и роутер говорят о себе, когда слушать домашнюю сеть и кому сообщать о переменах.

use std::convert::Infallible;
use std::future::pending;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use awgm_proto::clock::unix_now;
use awgm_proto::core::Core;
use awgm_proto::events::{CoreEvent, Publish};
use awgm_proto::fetch::client::FetchClient;
use awgm_proto::invalidate::invalidate;
use awgm_proto::{log, start};
use awgm_store::{StoreHandle, UpdateError};
use tokio::sync::watch;

use crate::capture::{self, Bridge, Watch};
use crate::check::{self, Routed, Verdict};
use crate::data::{Data, Mode};
use crate::desk::{Desk, Job, Problem};
use crate::shoes::{self, Exit};
use crate::{api, card};

/// Ключ, который читает Shoes; он же — в `shares` манифеста.
pub const SITES: &str = "autolist.sites";

pub struct App {
    pub core: Core,
    pub store: StoreHandle<Data>,
    pub desk: Desk,
    /// Мосты домашней сети; `None` — список ещё не прочитан.
    bridges: Mutex<Option<Vec<Bridge>>>,
    /// Что слушать; `None` — ничего.
    target: watch::Sender<Option<Vec<Bridge>>>,
    fetch: Option<PathBuf>,
}

pub type St = Arc<App>;

impl App {
    pub fn new(core: Core, store: StoreHandle<Data>, fetch: Option<PathBuf>) -> St {
        Arc::new(App { core, store, desk: Desk::default(), bridges: Mutex::default(), target: watch::Sender::new(None), fetch })
    }

    async fn read_bridges(&self) {
        let all = match self.core.ndms_interfaces(false).await {
            Ok(all) => all,
            // Прежний список остаётся: о новом мосте скажет следующее событие.
            Err(e) => return log::warn(format_args!("интерфейсы роутера не прочитаны: {e}")),
        };
        let home = all.iter().filter(|i| i.is_home());
        let now: Vec<Bridge> = home.filter_map(|i| Some(Bridge { id: i.id.as_str().into(), index: capture::index(i.kernel.as_deref()?)? })).collect();
        *self.bridges.lock().expect("список цел") = Some(now);
        self.retarget();
    }

    async fn read_shoes(&self) {
        self.desk.set_shoes(shoes::read(&self.core).await);
        self.retarget();
    }

    /// B1: слушать есть смысл, когда поиск включён и найденное есть чем проверить.
    fn retarget(&self) {
        let on = self.store.get().enabled && self.desk.ready();
        let now = self.bridges.lock().expect("список цел").clone().filter(|_| on);
        self.target.send_if_modified(|was| {
            let changed = *was != now;
            *was = now;
            changed
        });
    }

    /// Настройки записаны.
    pub fn settings_changed(&self) {
        self.desk.settings_changed(self.store.get().enabled);
        self.retarget();
    }

    /// B14: найденное добавляется сразу. Правку решает файл, а не то, что было до проверки; отказ — сайт остаётся найденным.
    async fn add_found(&self, job: &Job) {
        let domain = job.suspect.domain.clone();
        let add = move |d: &mut Data| if d.add_found(&domain, unix_now()) { Ok(()) } else { Err(()) };
        match self.store.update(add).await {
            Ok(_) => self.desk.lists_changed(&self.store.get()),
            Err(UpdateError::Rejected(()) | UpdateError::Closed) => {}
            Err(UpdateError::Io(e)) => log::error(e),
        }
    }
}

/// Шаги MODULES.md §4 после сокета; кончается только отказом ядра, с кодом выхода.
pub async fn run(st: St) -> Result<Infallible, u8> {
    let mut events = start::connected(&st.core).await?;
    tokio::join!(st.read_shoes(), st.read_bridges());
    start::ready(&st.core).await?;
    let listen = async {
        loop {
            match start::next(&mut events).await? {
                CoreEvent::Connected { .. } => drop(tokio::join!(st.read_shoes(), st.read_bridges())),
                CoreEvent::SharedChanged { key } if key == shoes::KEY => st.read_shoes().await,
                CoreEvent::IfaceChanged { id, .. } if id.starts_with("Bridge") => st.read_bridges().await,
                _ => {}
            }
        }
    };
    // Проверок разом две, у каждой свой `awgm-fetch`.
    tokio::select! {
        done = listen => done,
        gone = observe(&st) => match gone {},
        gone = publish(&st) => match gone {},
        gone = verify(&st) => match gone {},
        gone = verify(&st) => match gone {},
    }
}

/// B1: слушает домашнюю сеть, пока есть что слушать; иначе сокетов нет и процессор не тратится.
async fn observe(st: &App) -> Infallible {
    let mut target = st.target.subscribe();
    let mut buf = capture::buffer();
    loop {
        let list = target.borrow_and_update().clone();
        tokio::select! {
            // Отправитель живёт в самом `App`.
            _ = target.changed() => {}
            gone = listen(st, list, &mut buf) => match gone {},
        }
    }
}

/// Отказ сокета — состояние, а не повтор: слушать снова начнём, когда сменятся мосты, настройки или Shoes.
async fn listen(st: &App, bridges: Option<Vec<Bridge>>, buf: &mut [u8]) -> Infallible {
    let state = match bridges {
        None => Ok(false),
        Some(list) if list.is_empty() => Err(Problem::NoBridges),
        Some(list) => {
            let Err(e) = hear(st, &list, buf).await;
            log::error(format_args!("домашняя сеть не слушается: {e}"));
            Err(Problem::Capture)
        }
    };
    st.desk.set_watching(state);
    pending().await
}

async fn hear(st: &App, bridges: &[Bridge], buf: &mut [u8]) -> io::Result<Infallible> {
    let mut watch = Watch::open(bridges)?;
    st.desk.set_watching(Ok(true));
    loop {
        for s in watch.next(buf).await? {
            st.desk.suspect(s, &st.store.get(), unix_now());
        }
        st.desk.set_counts(watch.counts());
    }
}

/// B10: проверки по одной. Устройства и домены в журнал не идут.
async fn verify(st: &App) -> Infallible {
    let fetch = FetchClient::new(st.fetch.clone(), None);
    loop {
        let (job, exit) = st.desk.job().await;
        let verdict = verdict(st, &fetch, &exit, &job).await;
        if st.desk.settle(&job, verdict, unix_now()) && st.store.get().mode == Mode::Add {
            st.add_found(&job).await;
        }
    }
}

async fn verdict(st: &App, fetch: &FetchClient, exit: &Exit, job: &Job) -> Verdict {
    let routed = match st.core.policies().await {
        Ok(all) => Routed::from(all),
        Err(e) => {
            log::warn(format_args!("политики доступа не прочитаны: {e}"));
            return Verdict::Unclear;
        }
    };
    let aside = routed.has(&job.suspect);
    st.desk.set_routed(routed);
    match awgm_net::own_addrs() {
        _ if aside => Verdict::Policy,
        Ok(own) => check::site(fetch, exit, &job.suspect, &own).await,
        Err(e) => {
            log::warn(format_args!("адреса роутера не прочитаны: {e}"));
            Verdict::Unclear
        }
    }
}

/// B19: о переменах — панели и соседу.
async fn publish(st: &App) -> Infallible {
    loop {
        let changes = st.desk.changes().await;
        for resource in [api::STATE, card::RESOURCE] {
            invalidate(&st.core, resource, "changed").await;
        }
        if changes.lists {
            invalidate(&st.core, api::LISTS, "saved").await;
            if let Err(e) = st.core.publish(&Publish::Shared { shared: SITES.into() }).await {
                log::warn(format_args!("{SITES}: сосед о переменах не узнал: {e}"));
            }
        }
    }
}
