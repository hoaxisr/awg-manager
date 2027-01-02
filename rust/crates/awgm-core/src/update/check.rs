//! Проверка новой версии ядра и списка компонентов (B28): только по поводу — старт ядра, подъём WAN, первый зритель
//! панели, просьба, смена канала или туннеля загрузок, его подъём (`ready`). На повод — одна попытка; пришедшие во
//! время проверки дают одну следующую. Таймера нет.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use awgm_proto::catalog::Catalog;
use awgm_proto::error::{Code, ErrorBody, WireCode};
use awgm_proto::events::CoreEvent;
use awgm_proto::fetch::client::{FetchClient, FetchRequest};
use awgm_proto::opkg::compare_versions;
use awgm_proto::tunnel::TunnelId;
use serde::Serialize;
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, spawn_blocking};

use super::components::{self, Listing};
use super::feed::{self, Channel, Feed};
use super::index::{self, Entry};
use super::install::Operation;
use super::outcome;
use super::package;
use super::ready;
use super::via::Via;
use crate::auth::access::detached;
use crate::bus::{Bus, Event, Resource};
use crate::http::ApiError;
use crate::log;
use crate::ndms::write::escape;
use crate::sys::sync::lock;

#[derive(Clone)]
pub struct Updates(pub(super) Arc<Inner>);

pub(super) struct Inner {
    /// Корень системы.
    pub root: PathBuf,
    /// Помощник `awgm-fetch`.
    pub fetch: PathBuf,
    pub via: Via,
    pub bus: Bus,
    pub now: fn() -> u64,
    pub state: Mutex<State>,
    /// Проверка — одна за раз.
    checks: tokio::sync::Mutex<FetchClient>,
    /// Просьба проверить.
    want: watch::Sender<()>,
    /// Путь загрузок появился.
    pub ready: watch::Sender<u64>,
    listing: watch::Sender<Listing>,
    /// Повод поставить негодные компоненты.
    listed: watch::Sender<u64>,
    stop: watch::Sender<bool>,
    /// Раздел `updates` меняет один за раз.
    writing: tokio::sync::Mutex<()>,
    task: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Default)]
pub(super) struct State {
    checking: bool,
    last: Option<Checked>,
    pub operation: Option<Operation>,
    /// Чем кончилось последнее обновление.
    pub result: Option<outcome::Outcome>,
}

/// Итог одной проверки.
pub(super) struct Found {
    pub feed: Option<Feed>,
    pub outcome: Outcome,
}

struct Checked {
    at: u64,
    /// Чей это итог: адрес в `awgm.conf` сменили — он ни о чём. `None` — адрес не прочитан.
    feed: Option<Feed>,
    /// Через что спрашивали: отказ прежнего пути о новом не говорит.
    via: Option<TunnelId>,
    outcome: Outcome,
}

#[derive(Clone)]
pub(super) enum Outcome {
    Newer(Entry),
    UpToDate,
    /// Пакета `awgm` в индексе нет.
    Absent,
    Failed(ErrorBody),
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CheckCode {
    DownloadFailed,
    /// Индекса по адресу нет или он негоден; негоден сам адрес.
    BadIndex,
    /// Списка компонентов по адресу нет или он негоден.
    BadCatalog,
}

impl WireCode for CheckCode {}

/// `GET /api/update`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    current: &'static str,
    /// `null` — в `awgm.conf` свой адрес.
    channel: Option<Channel>,
    /// `null` — напрямую.
    via: Option<TunnelId>,
    /// Почему загрузки сейчас не идут.
    #[serde(skip_serializing_if = "Option::is_none")]
    via_down: Option<String>,
    checking: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    checked_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    latest: Option<Latest>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    absent: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    check_error: Option<ErrorBody>,
    #[serde(skip_serializing_if = "Option::is_none")]
    operation: Option<Operation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_result: Option<outcome::Outcome>,
    /// Прежнюю установку оборвали: у `opkg` записана не та версия, что работает.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    incomplete: bool,
}

#[derive(Serialize)]
struct Latest {
    version: String,
    size: u64,
}

pub(super) fn changed(reason: &str) -> Event {
    Event::Invalidated { resource: Resource::Update.into(), reason: reason.to_owned() }
}

/// Старт ядра — первый повод. `fetch` — `awgm-fetch`, `wan_ups` — `Tunnels::wan_ups`.
pub async fn spawn(root: PathBuf, fetch: PathBuf, via: Via, bus: Bus, wan_ups: watch::Receiver<u64>, now: fn() -> u64) -> Updates {
    let u = Updates::new(root, fetch, via, bus, now);
    u.0.resume().await;
    let client = u.0.checks.lock().await.clone();
    let checks = run(u.0.clone(), client, u.0.want.subscribe(), u.0.ready.subscribe(), u.0.bus.tap());
    let me = u.clone();
    let reasons = ready::watch(u.0.via.clone(), wan_ups, u.0.bus.tap(), u.0.ready.clone(), move || me.check());
    // Конец один — остановка: её видит `run`.
    let task = tokio::spawn(async move { tokio::select! { biased; () = checks => {}, () = reasons => {} } });
    *lock(&u.0.task) = Some(task);
    u
}

async fn run(x: Arc<Inner>, client: FetchClient, mut want: watch::Receiver<()>, mut ready: watch::Receiver<u64>, mut tap: mpsc::UnboundedReceiver<Arc<Event>>) {
    // Старт — тоже повод для компонентов.
    let mut way = true;
    loop {
        way |= ready.has_changed().unwrap_or(false);
        // Эта проверка — на все поводы до неё; пришедшие позже дадут следующую.
        want.mark_unchanged();
        ready.mark_unchanged();
        while tap.try_recv().is_ok() {}
        x.check(std::mem::take(&mut way)).await;
        loop {
            tokio::select! {
                biased;
                () = client.stopped() => return,
                Ok(()) = want.changed() => break,
                Ok(()) = ready.changed() => {
                    way = true;
                    break;
                }
                Some(e) = tap.recv() => if matches!(*e, Event::Core(CoreEvent::Viewers { present: true })) { break },
            }
        }
    }
}

impl Inner {
    /// `None` — прервана остановкой ядра: итога нет. `way` — путь загрузок только что появился: повод и для
    /// компонентов, чья загрузка прежде не удалась.
    pub async fn check(&self, way: bool) -> Option<Found> {
        let client = &*self.checks.lock().await;
        lock(&self.state).checking = true;
        self.bus.publish(changed("checking"));
        let via = self.via.setting();
        let interface = tokio::select! {
            biased;
            () = client.stopped() => return None,
            r = self.via.interface(via.as_ref()) => r,
        };
        let feed = self.feed().await;
        let path = match (&feed, interface) {
            (Ok(feed), Ok(interface)) => Ok((client.bound(interface), feed)),
            (Ok(_), Err(e)) => Err(ErrorBody::new(CheckCode::DownloadFailed, e.to_string())),
            (Err(e), _) => Err(ErrorBody::new(CheckCode::BadIndex, e.clone())),
        };
        let components = self.components(&path).await;
        if client.is_stopped() {
            return None;
        }
        // Раньше индекса: компоненты его не ждут.
        let unlisted = components.as_ref().err().cloned();
        self.list(components, way);
        let outcome = match &path {
            Ok((client, feed)) => ask(client, feed).await,
            Err(e) => Outcome::Failed(e.clone()),
        };
        if client.is_stopped() {
            return None;
        }
        let feed = feed.ok();
        let warn = |what: &str, e: &ErrorBody| {
            let at = feed.as_ref().map(|f| format!(" на {}", f.shown())).unwrap_or_default();
            log::warn(format_args!("{what}{at}: {}", escape(&e.message)));
        };
        let failure = if let Outcome::Failed(e) = &outcome { Some(e) } else { None };
        if let Some(e) = failure {
            warn("проверка обновления", e);
        }
        // Одна причина на оба запроса — одна строка.
        if let Some(e) = unlisted.filter(|e| failure.is_none_or(|f| f.message != e.message)) {
            warn("список компонентов", &e);
        }
        let found = Found { feed: feed.clone(), outcome: outcome.clone() };
        {
            let mut s = lock(&self.state);
            (s.checking, s.last) = (false, Some(Checked { at: (self.now)(), feed, via, outcome }));
        }
        self.bus.publish(changed("checked"));
        Some(found)
    }

    async fn components(&self, path: &Result<(FetchClient, &Feed), ErrorBody>) -> Result<Catalog, ErrorBody> {
        #[cfg(feature = "dev")]
        if let Some(c) = components::local(&self.root) {
            return c;
        }
        let (client, feed) = path.as_ref().map_err(Clone::clone)?;
        components::ask(client, feed).await
    }

    /// Ответ сервера — в `listing`; отказ прежнего списка не стирает. Компонентам повод — новый список, а прежнему —
    /// только `way`: иначе каждый зритель панели повторял бы не удавшуюся загрузку.
    fn list(&self, got: Result<Catalog, ErrorBody>, way: bool) {
        let mut go = way;
        self.listing.send_modify(|l| match got {
            Ok(c) => {
                if *l.catalog != c {
                    (l.catalog, go) = (Arc::new(c), true);
                }
                (l.at, l.error) = (Some((self.now)()), None);
            }
            Err(e) => l.error = Some(e),
        });
        if go {
            self.listed.send_modify(|n| *n += 1);
        }
        self.bus.publish(Event::Invalidated { resource: Resource::Modules.into(), reason: "catalog".to_owned() });
    }

    /// Адрес — из файла каждый раз: его меняют и мимо панели.
    async fn feed(&self) -> Result<Feed, String> {
        let root = self.root.clone();
        spawn_blocking(move || feed::read(&root)).await.unwrap_or_else(|e| Err(e.into())).map_err(|e| e.to_string())
    }

    /// `false` — канал уже этот.
    async fn write_channel(&self, channel: Channel) -> Result<bool, ApiError> {
        let root = self.root.clone();
        spawn_blocking(move || feed::write(&root, channel)).await.unwrap_or_else(|e| Err(e.into())).map_err(|e| {
            log::error(format_args!("канал обновлений не записан: {e}"));
            ApiError::new(Code::Internal, format!("канал обновлений не записан: {e}"))
        })
    }
}

/// Тело файла репозитория; `what` — чего именно, в родительном падеже, `bad` — код, когда сервер ответил не им.
pub(super) async fn get(client: &FetchClient, url: &str, bad: CheckCode, what: &str) -> Result<String, ErrorBody> {
    let r = client.request(FetchRequest { method: "GET", url, headers: &[], body: "", route: None, timeout_sec: None, max_bytes: None }).await;
    match r {
        Ok((200, _, text)) => Ok(text),
        Ok((status, ..)) => Err(ErrorBody::new(bad, format!("вместо {what} сервер ответил кодом {status}"))),
        Err(e) => Err(ErrorBody::new(CheckCode::DownloadFailed, e.message())),
    }
}

async fn ask(client: &FetchClient, feed: &Feed) -> Outcome {
    let text = match get(client, &feed.index_url(), CheckCode::BadIndex, "списка пакетов").await {
        Ok(text) => text,
        Err(e) => return Outcome::Failed(e),
    };
    match index::newest(text.as_bytes()) {
        Ok(Some(e)) if compare_versions(&e.version, crate::VERSION).is_gt() => Outcome::Newer(e),
        Ok(Some(_)) => Outcome::UpToDate,
        Ok(None) => Outcome::Absent,
        Err(why) => Outcome::Failed(ErrorBody::new(CheckCode::BadIndex, why)),
    }
}

impl Updates {
    fn new(root: PathBuf, fetch: PathBuf, via: Via, bus: Bus, now: fn() -> u64) -> Updates {
        let (want, ready, stop) = (watch::channel(()).0, watch::channel(0).0, watch::channel(false).0);
        let (listing, listed) = (watch::channel(Listing::default()).0, watch::channel(0).0);
        let checks = tokio::sync::Mutex::new(FetchClient::new(Some(fetch.clone()), Some(stop.subscribe())));
        Updates(Arc::new(Inner { root, fetch, via, bus, now, state: Mutex::default(), checks, want, ready, listing, listed, stop, writing: Default::default(), task: Mutex::default() }))
    }

    pub async fn view(&self) -> View {
        let (feed, via) = (self.0.feed().await.ok(), self.via());
        let via_down = self.0.via.interface(via.as_ref()).await.err().map(|e| e.to_string());
        let root = self.0.root.clone();
        let incomplete = spawn_blocking(move || package::incomplete(&root)).await.unwrap_or(false);
        let s = lock(&self.0.state);
        let last = s.last.as_ref().filter(|c| c.feed == feed && (c.via == via || !matches!(c.outcome, Outcome::Failed(_))));
        let mut v = View {
            current: crate::VERSION,
            channel: feed.as_ref().and_then(Feed::channel),
            via,
            via_down,
            checking: s.checking,
            checked_at: last.map(|c| c.at),
            latest: None,
            absent: false,
            check_error: None,
            // Пока идёт сценарий, расхождение законно.
            incomplete: incomplete && s.operation.is_none(),
            operation: s.operation.clone(),
            last_result: s.result.clone(),
        };
        match last.map(|c| c.outcome.clone()) {
            Some(Outcome::Newer(e)) => v.latest = Some(Latest { version: e.version, size: e.size }),
            Some(Outcome::Absent) => v.absent = true,
            Some(Outcome::Failed(e)) => v.check_error = Some(e),
            Some(Outcome::UpToDate) | None => {}
        }
        v
    }

    /// `None` — в `awgm.conf` свой адрес либо файл не прочитан.
    pub async fn channel(&self) -> Option<Channel> {
        self.0.feed().await.ok()?.channel()
    }

    /// Туннель загрузок; `None` — напрямую.
    pub fn via(&self) -> Option<TunnelId> {
        self.0.via.setting()
    }

    pub fn listing(&self) -> watch::Receiver<Listing> {
        self.0.listing.subscribe()
    }

    /// Растёт, когда компоненты стоит поставить: список получен новый либо путь загрузок появился. Список к этому
    /// времени уже спрошен и лежит в `listing`.
    pub fn listed(&self) -> watch::Receiver<u64> {
        self.0.listed.subscribe()
    }

    /// Просьба: проверку не ждёт.
    pub fn check(&self) {
        self.0.want.send_replace(());
    }

    /// Раздел `updates` настроек. `channel: None` — адрес в `awgm.conf` не менять. Обрыв клиента правку не
    /// прерывает. Что бы ни сменилось — проверка одна; не сменилось ничего — ни записи, ни проверки.
    pub async fn edit(&self, channel: Option<Channel>, via: Option<TunnelId>) -> Result<(), ApiError> {
        let me = self.clone();
        detached(async move {
            let _one = me.0.writing.lock().await;
            // Первым: незнакомый туннель не меняет ничего.
            let routed = me.0.via.set(via).await?;
            let moved = match channel {
                Some(c) => me.0.write_channel(c).await,
                None => Ok(false),
            };
            let rechannelled = matches!(moved, Ok(true));
            if rechannelled {
                me.0.bus.publish(Event::Invalidated { resource: Resource::Settings.into(), reason: "changed".to_owned() });
            }
            if routed || rechannelled {
                me.0.bus.publish(changed("settings"));
            }
            // О новом пути проверку просит `ready::watch`: вторая была бы лишней.
            if rechannelled && !routed {
                me.check();
            }
            moved.map(drop)
        })
        .await
    }

    /// Идущая проверка прерывается.
    pub async fn shutdown(&self) {
        self.0.stop.send_replace(true);
        let task = lock(&self.0.task).take();
        if let Some(t) = task {
            let _ = t.await;
        }
    }

    /// Без проверок: ни событий, ни запусков.
    #[cfg(test)]
    pub(crate) fn idle(root: PathBuf, via: Via, bus: Bus) -> Updates {
        Updates::new(root, PathBuf::new(), via, bus, || 1)
    }
}

#[cfg(test)]
#[path = "check_tests.rs"]
pub(crate) mod tests;
