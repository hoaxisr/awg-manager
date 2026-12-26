//! Супервизор туннелей (B22, B23, B25, Q2, Q11): задача на каждую запись, команды
//! пользователя, старт ядра по устоявшемуся шлюзу, разбор хуков, удаление и перезагрузка
//! модуля ядра. Сам в NDMS не пишет — команды шлют задачи туннелей; кроме одного: снятие
//! своего маршрута до endpoint у записи, оставленной пользователю (Р24).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::Instant;

use super::checks::{LogEntry, shown};
use super::conf;
use super::observe::{Mem, Observed, admin_up, observe_on};
use super::probe::{Outcome, ProbeSpec};
use super::reason::Reason;
use super::record::{self, Backend, EndpointRoute, RecordError, Tunnel, TunnelCreate, TunnelEdit, TunnelId, WanRef};
use super::route;
use super::task::{self, Event, Notice, TaskHandle};
use super::wan::{WanChange, WanModel, Wans};
use super::world::World;
use crate::bus::Event as BusEvent;
use crate::data::CoreData;
use crate::grant::{Granted, TunnelsWrite};
use awgm_proto::check::{CheckSettings, TunnelCheck};
use awgm_proto::events::{CoreEvent, HookName};
use awgm_proto::name::ModuleName;
use crate::ndms::hooks::{Hook, HookKind};
use crate::ndms::ifaces::Iface;
use crate::store::UpdateError;
use crate::sys::netdev;

/// Старт ядра: столько WAN должен простоять поднятым без переходов, прежде чем лежащие
/// туннели получат `Boot` (B22). Одиночное ожидание, не повтор.
pub const GATEWAY_STABLE: Duration = Duration::from_secs(5);

/// Граница ожидания идущих шагов при остановке ядра (бюджет остановки — `main.rs`,
/// `HTTP_DRAIN_BOUND`). Одиночное ожидание, не повтор.
pub const TUNNELS_STOP_BOUND: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub struct TunnelView {
    pub id: TunnelId,
    pub tunnel: Tunnel,
    pub observed: Observed,
    pub check: TunnelCheck,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KmodStatus {
    pub loaded: bool,
    /// Загружен или загрузится при старте туннеля kernel (`Kmod::available`).
    pub available: bool,
    pub loaded_version: Option<String>,
    pub disk_version: Option<String>,
    pub restart_needed: bool,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum TunnelError {
    #[error(transparent)]
    Record(RecordError),
    #[error("core.json не записан: {0}")]
    Store(String),
    #[error(transparent)]
    Failed(Reason),
    #[error("туннели остановлены")]
    Closed,
}

impl From<UpdateError<RecordError>> for TunnelError {
    fn from(e: UpdateError<RecordError>) -> TunnelError {
        match e {
            UpdateError::Rejected(r) => TunnelError::Record(r),
            UpdateError::Io(e) => TunnelError::Store(e.to_string()),
            UpdateError::Closed => TunnelError::Closed,
        }
    }
}

/// Очередь цикла супервизора.
enum Msg {
    Hook(Hook),
    Stop,
    /// Все сообщения до этого разобраны.
    #[cfg(test)]
    Probe(oneshot::Sender<()>),
}

/// Строка `GET /api/wan`.
#[derive(Debug, serde::Serialize)]
pub struct WanEntry {
    pub id: String,
    /// Описание интерфейса в NDMS; пустое — id.
    pub label: String,
    pub up: bool,
}

#[derive(Clone)]
pub struct Tunnels {
    x: Arc<Inner>,
}

struct Inner {
    w: World,
    wan: Arc<Mutex<WanModel>>,
    /// Сколько раз поднимался WAN (`Tunnels::wan_ups`).
    wan_ups: watch::Sender<u64>,
    /// Выходы в интернет (`Tunnels::wans`).
    wans: watch::Sender<Wans>,
    /// `None` — остановлен (`shutdown`): приём событий закрыт.
    tasks: Mutex<Option<BTreeMap<TunnelId, TaskHandle>>>,
    notify: mpsc::UnboundedSender<Notice>,
    msgs: mpsc::UnboundedSender<Msg>,
    rand: Mutex<Box<dyn Read + Send>>,
    now: fn() -> u64,
    /// Удаления в полёте.
    deleting: Mutex<BTreeSet<TunnelId>>,
    /// Читатель приёмника хуков и цикл супервизора.
    jobs: Mutex<Option<(JoinHandle<()>, JoinHandle<()>)>>,
    /// Тела вызовов в своих задачах (`detached`): снятие и признак конца (отправитель
    /// живёт в теле — его закрытие и есть конец).
    bodies: Mutex<Vec<(AbortHandle, watch::Receiver<()>)>>,
}

/// Задача на каждую запись `core.json`, читатель хуков и цикл (нужен tokio-рантайм).
/// `hooks` — приёмник `facade::start`; `rand` — источник id (`/dev/urandom`); `now` —
/// unix-секунды для `created_at`.
pub fn spawn(w: World, hooks: mpsc::Receiver<Hook>, rand: Box<dyn Read + Send>, now: fn() -> u64) -> Tunnels {
    let (notify, notices) = mpsc::unbounded_channel();
    let (msgs, rx) = mpsc::unbounded_channel();
    let wan = Arc::new(Mutex::new(WanModel::default()));
    let tasks = w
        .store
        .get()
        .tunnels
        .iter()
        .map(|(id, _)| (id.clone(), task::spawn(id.clone(), w.clone(), wan.clone(), notify.clone())))
        .collect();
    let x = Arc::new(Inner {
        w,
        wan,
        wan_ups: watch::channel(0).0,
        wans: watch::channel(Wans::default()).0,
        tasks: Mutex::new(Some(tasks)),
        notify,
        msgs: msgs.clone(),
        rand: Mutex::new(rand),
        now,
        deleting: Mutex::new(BTreeSet::new()),
        jobs: Mutex::new(None),
        bodies: Mutex::new(Vec::new()),
    });
    let reader = tokio::spawn(read_hooks(hooks, msgs));
    let main = tokio::spawn(run(x.clone(), rx, notices));
    *lock(&x.jobs) = Some((reader, main));
    Tunnels { x }
}

/// Мьютексы супервизора не держатся через `await`; отравление — паника в коротком участке
/// без инвариантов между полями, данные годны.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Tunnels {
    /// Запись и задача; `Created` — nativewg сразу делает запись NDMS (Р13), `Enable` — запуск
    /// (R038): отказ запуска создание не отменяет.
    pub async fn create(&self, c: TunnelCreate) -> Result<TunnelId, TunnelError> {
        let me = self.clone();
        self.x.detached(async move { me.create_body(c, None).await }).await
    }

    /// Создание модулем с правом `tunnels.write`: создатель записи — `module` (ставит ядро,
    /// не тело).
    pub async fn create_by(&self, _g: &Granted<TunnelsWrite>, module: &ModuleName, c: TunnelCreate) -> Result<TunnelId, TunnelError> {
        let (me, by) = (self.clone(), module.clone());
        self.x.detached(async move { me.create_body(c, Some(by)).await }).await
    }

    async fn create_body(&self, c: TunnelCreate, by: Option<ModuleName>) -> Result<TunnelId, TunnelError> {
        self.x.open()?;
        let id = {
            let snap = self.x.w.store.get();
            let mut rand = lock(&self.x.rand);
            // Подходящего варианта `Reason` нет; ближайший — `Kernel`: источник — ядро
            // (`/dev/urandom`), а не NDMS, хранилище или DNS.
            record::generate_id(&mut **rand, &|id| snap.tunnels.get(id).is_some())
                .map_err(|e| TunnelError::Failed(Reason::Kernel(format!("случайный id: {e}"))))?
        };
        let (rid, release, now) = (id.clone(), self.x.w.release.clone(), (self.x.now)());
        let event = if c.enabled { Event::Enable } else { Event::Created };
        // `conf::check` — в мутаторе: проверяется ровно та запись, что ляжет на диск
        // (функция чистая, версия прошивки взята заранее).
        self.x
            .w
            .store
            .update(move |d| {
                record::create(d, rid.clone(), c, by, now)?;
                check(d, &rid, release.as_ref())
            })
            .await?;
        self.x.add_task(&id)?;
        self.x.send(&id, event)?;
        Ok(id)
    }

    /// Тело — в своей задаче (`detached`): правка, принятая хранилищем, без события задаче
    /// (вызов отменён — разрыв HTTP) осталась бы неприменённой и без `stale`.
    pub async fn edit(&self, id: &TunnelId, e: TunnelEdit) -> Result<(), TunnelError> {
        let (me, id) = (self.clone(), id.clone());
        self.x.detached(async move { me.edit_body(&id, e, None).await }).await
    }

    /// Правка модулем с правом `tunnels.write` — только созданного им (`NotOwned` из
    /// мутатора: запись не меняется, задаче события нет).
    pub async fn edit_by(&self, _g: &Granted<TunnelsWrite>, module: &ModuleName, id: &TunnelId, e: TunnelEdit) -> Result<(), TunnelError> {
        let (me, id, by) = (self.clone(), id.clone(), module.clone());
        self.x.detached(async move { me.edit_body(&id, e, Some(by)).await }).await
    }

    async fn edit_body(&self, id: &TunnelId, e: TunnelEdit, by: Option<ModuleName>) -> Result<(), TunnelError> {
        self.x.open()?;
        let (rid, release) = (id.clone(), self.x.w.release.clone());
        // Прежняя запись — та, на которую легла правка (из мутатора, не из снимка до него):
        // параллельная правка не подменит задаче разницу.
        let (tx, rx) = oneshot::channel();
        self.x
            .w
            .store
            .update(move |d| {
                let old = d.tunnels.get(&rid).cloned().ok_or_else(|| RecordError::NotFound(rid.clone()))?;
                record::edit(d, &rid, e, by.as_ref())?;
                check(d, &rid, release.as_ref())?;
                let _ = tx.send(old);
                Ok(())
            })
            .await?;
        let old = rx.await.map_err(|_| TunnelError::Closed)?;
        self.x.send(id, Event::Edited(Box::new(old)))
    }

    /// Намерение пишется до события (Review Focus 5); сведения не ждёт. Тело — в своей
    /// задаче: отмена вызова после записи намерения не теряет событие.
    pub async fn set_enabled(&self, id: &TunnelId, on: bool) -> Result<(), TunnelError> {
        let (me, id) = (self.clone(), id.clone());
        self.x.detached(async move { me.set_enabled_body(&id, on).await }).await
    }

    async fn set_enabled_body(&self, id: &TunnelId, on: bool) -> Result<(), TunnelError> {
        self.x.open()?;
        let rid = id.clone();
        self.x.w.store.update(move |d| record::set_enabled(d, &rid, on)).await?;
        self.x.send(id, if on { Event::Enable } else { Event::Disable })
    }

    /// B25: дети — отказ до любой команды; снос задачей; запись удаляется после сноса;
    /// `tunnel.deleted` (ADR-0010) даёт сравнение снимков (`tunnel::events`) — когда записи
    /// на диске уже нет; неудачное удаление события не даёт.
    /// Р24: запись NDMS переименована пользователем — туннель забывается без команд в NDMS.
    pub async fn delete(&self, id: &TunnelId) -> Result<(), TunnelError> {
        let (me, id) = (self.clone(), id.clone());
        self.x.detached(async move { me.delete_body(&id).await }).await
    }

    async fn delete_body(&self, id: &TunnelId) -> Result<(), TunnelError> {
        self.x.open()?;
        // Тот же отказ, что даст удаление записи, — на копии, до сноса.
        record::remove(&mut CoreData::clone(&self.x.w.store.get()), id).map_err(TunnelError::Record)?;
        // Второе удаление того же id, пока идёт первое, — записи для него уже нет: иначе
        // его `Delete` застал бы кончившуюся задачу и вернул `Closed`.
        if !lock(&self.x.deleting).insert(id.clone()) {
            return Err(TunnelError::Record(RecordError::NotFound(id.clone())));
        }
        let r = self.delete_steps(id).await;
        lock(&self.x.deleting).remove(id);
        r
    }

    async fn delete_steps(&self, id: &TunnelId) -> Result<(), TunnelError> {
        let (tx, rx) = oneshot::channel();
        self.x.send(id, Event::Delete(tx))?;
        match rx.await.map_err(|_| TunnelError::Closed)? {
            // Задача после сноса кончилась; запись не удалилась (флеш) — новая задача, иначе
            // туннель остался бы без неё до рестарта ядра.
            Ok(()) => self.forget(id).await.inspect_err(|_| drop(self.x.add_task(id))),
            Err(Reason::Foreign(n)) => {
                let dns: Vec<String> =
                    self.x.w.store.get().tunnels.get(id).map(|t| t.dns_set().iter().map(ToString::to_string).collect()).unwrap_or_default();
                self.unset_route(id).await?;
                self.forget(id).await?;
                // Серверы имён на чужой записи не снимаем (F517) — пользователю их список.
                let dns = if dns.is_empty() { String::new() } else { format!("; серверы имён остались: {}", dns.join(", ")) };
                crate::log::warn(format_args!("туннель {id}: запись {n} оставлена пользователю{dns}"));
                Ok(())
            }
            Err(r) => Err(TunnelError::Failed(r)),
        }
    }

    /// Свой маршрут до endpoint (`owned`) — чужая запись NDMS его не держит.
    async fn unset_route(&self, id: &TunnelId) -> Result<(), TunnelError> {
        let snap = self.x.w.store.get();
        let Some(r) = snap.tunnels.get(id).and_then(Tunnel::endpoint_route) else { return Ok(()) };
        let others: Vec<&EndpointRoute> =
            snap.tunnels.iter().filter(|(i, _)| *i != id).filter_map(|(_, t)| t.endpoint_route()).collect();
        route::unset(&*self.x.w.run, r, &others).await.map_err(|e| TunnelError::Failed(Reason::Kernel(e.to_string())))
    }

    async fn forget(&self, id: &TunnelId) -> Result<(), TunnelError> {
        let rid = id.clone();
        self.x.w.store.update(move |d| record::remove(d, &rid)).await?;
        // Брошенный отправитель кончает задачу (у `Foreign` она жива).
        if let Some(t) = lock(&self.x.tasks).as_mut() {
            t.remove(id);
        }
        self.x.w.checks.forget(id);
        Ok(())
    }

    /// Зависимость модуля `tunnel` (C1 ревью): включён и интерфейс поднят в NDMS
    /// (`admin_up`) по карте хуков; рукопожатие не читается.
    pub async fn is_up(&self, id: &TunnelId) -> bool {
        let Some(map) = self.map().await else { return false };
        self.x.w.store.get().tunnels.get(id).is_some_and(|t| t.enabled() && self.x.admin_up(t, &map))
    }

    /// Состояние — наблюдение на каждый вызов; карта — одна на вызов (финальное ревью I3).
    pub async fn list(&self) -> Vec<TunnelView> {
        let map = self.map().await;
        let snap = self.x.w.store.get();
        let mut out = Vec::with_capacity(snap.tunnels.len());
        for (id, t) in snap.tunnels.iter() {
            out.push(self.observed(id, t, map.as_deref()).await);
        }
        out
    }

    pub async fn view(&self, id: &TunnelId) -> Option<TunnelView> {
        let map = self.map().await;
        let snap = self.x.w.store.get();
        let t = snap.tunnels.get(id)?;
        Some(self.observed(id, t, map.as_deref()).await)
    }

    /// Карта наблюдения: `snapshot(MAX)` — её ведут хуки; `None` — NDMS не ответил.
    async fn map(&self) -> Option<Arc<BTreeMap<String, Iface>>> {
        self.x.w.ndms.ifaces().snapshot(Duration::MAX).await.ok()
    }

    async fn observed(&self, id: &TunnelId, t: &Tunnel, map: Option<&BTreeMap<String, Iface>>) -> TunnelView {
        let mem = self.x.mem(id);
        let observed = observe_on(&self.x.w, t, &mem, map).await;
        TunnelView { id: id.clone(), tunnel: t.clone(), observed, check: self.check(id, t) }
    }

    /// Состояние проверки. Его ведёт задача туннеля; правку она разбирает позже ответа на неё, а до первого
    /// запуска состояния нет вовсе — тогда настройки записи и «не идёт».
    fn check(&self, id: &TunnelId, t: &Tunnel) -> TunnelCheck {
        let counted = self.x.w.checks.view(id);
        shown(id, t, counted.as_ref().map(|(of, c)| (of, c.clone())))
    }

    /// Проверки всех туннелей (pingcheck B19) — по записям: NDMS не спрашивается.
    pub fn checks(&self) -> Vec<(TunnelId, TunnelCheck)> {
        self.x.w.store.get().tunnels.iter().map(|(id, t)| (id.clone(), self.check(id, t))).collect()
    }

    /// Журнал проверок: записи новее `after` и номер последней.
    pub fn check_log(&self, id: Option<&TunnelId>, after: u64) -> (Vec<LogEntry>, u64) {
        self.x.w.checks.log(id, after)
    }

    pub fn clear_check_log(&self) {
        self.x.w.checks.clear();
    }

    /// Внеочередная проба туннеля, `None` — всех (pingcheck B20); итога не ждёт. Кого проверять, решает задача
    /// туннеля.
    pub fn check_now(&self, id: Option<&TunnelId>) -> Result<(), TunnelError> {
        self.x.open()?;
        let snap = self.x.w.store.get();
        if let Some(id) = id {
            snap.tunnels.get(id).ok_or_else(|| TunnelError::Record(RecordError::NotFound(id.clone())))?;
            return self.x.send(id, Event::CheckNow);
        }
        for (id, _) in snap.tunnels.iter() {
            // Удаляемому — нечего.
            let _ = self.x.send(id, Event::CheckNow);
        }
        Ok(())
    }

    /// «Связность» (pingcheck B21): разовая проба по общему адресу мимо счёта и журнала. `None` — туннель не
    /// работает.
    pub async fn connectivity(&self, id: &TunnelId) -> Result<Option<Outcome>, TunnelError> {
        let t = self.x.w.store.get().tunnels.get(id).cloned().ok_or_else(|| TunnelError::Record(RecordError::NotFound(id.clone())))?;
        match ProbeSpec::of(&t, &CheckSettings::default()) {
            Some(spec) if self.is_up(id).await => Ok(Some(self.x.w.probe.run(spec).await)),
            _ => Ok(None),
        }
    }

    /// Растёт на каждом подъёме WAN. WAN, поднятый уже к старту ядра, не считается: повод тогда —
    /// сам старт.
    pub fn wan_ups(&self) -> watch::Receiver<u64> {
        self.x.wan_ups.subscribe()
    }

    /// Выходы в интернет; пусто — нет ни одного или список интерфейсов ещё не прочитан.
    pub fn wans(&self) -> watch::Receiver<Wans> {
        self.x.wans.subscribe()
    }

    /// Смещение пояса роутера — для «Обзора».
    pub async fn utc_offset(&self) -> Option<i64> {
        self.x.w.ndms.utc_offset().await
    }

    /// Выходы в интернет, какими их видит модель WAN (B26), с названиями.
    pub async fn wan_list(&self) -> Vec<WanEntry> {
        let map = self.map().await;
        let wan = lock(&self.x.wan);
        wan.all()
            .map(|w| {
                let description = map.as_ref().and_then(|m| m.get(&w.id)).map(|i| i.description.as_str()).filter(|d| !d.is_empty());
                WanEntry { id: w.id.clone(), label: description.unwrap_or(&w.id).to_owned(), up: w.up }
            })
            .collect()
    }

    pub fn kmod(&self) -> KmodStatus {
        let k = &self.x.w.kmod;
        KmodStatus {
            loaded: k.loaded(),
            available: k.available(),
            loaded_version: k.loaded_version(),
            disk_version: k.disk_version(),
            restart_needed: k.restart_needed(),
        }
    }

    /// Q11: поднятые kernel-туннели останавливаются (намерение прежнее), модуль
    /// перезагружается, kernel-туннели получают `KmodLoaded`. Отказ остановки — модуль не
    /// трогается (остановленные поднимаются обратно): выгрузка под живым устройством не
    /// пройдёт, а туннель с отказом `KmodLoaded` не поднял бы (CARRY задачи 16).
    pub async fn kmod_reload(&self) -> Result<(), TunnelError> {
        let me = self.clone();
        self.x.detached(async move { me.kmod_reload_body().await }).await
    }

    async fn kmod_reload_body(&self) -> Result<(), TunnelError> {
        self.x.open()?;
        let map = self.x.w.ndms.ifaces().snapshot(Duration::MAX).await.map_err(|e| TunnelError::Failed(Reason::Ndms(e.to_string())))?;
        let snap = self.x.w.store.get();
        let kernel: Vec<&TunnelId> = snap.tunnels.iter().filter(|(_, t)| t.backend() == Backend::Kernel).map(|(id, _)| id).collect();
        // От первого `Suspend` до цикла `KmodLoaded` возврата нет: иначе остановленные
        // остались бы без повода подняться.
        let mut replies = Vec::new();
        for id in kernel.iter().filter(|id| snap.tunnels.get(id).is_some_and(|t| self.x.admin_up(t, &map))) {
            let (tx, rx) = oneshot::channel();
            if self.x.send(id, Event::Suspend(tx)).is_ok() {
                replies.push(rx);
            }
        }
        let mut failed = None;
        for rx in replies {
            // Ответ брошен — задачи нет (запись удалена, остановка): останавливать нечего.
            if let Ok(Err(r)) = rx.await {
                failed.get_or_insert(r);
            }
        }
        let reloaded = match failed {
            Some(r) => Err(TunnelError::Failed(r)),
            None => self.x.w.kmod.reload(&*self.x.w.run).await.map_err(|e| TunnelError::Failed(Reason::NoModule(e.to_string()))),
        };
        // И при отказе: модуль мог остаться на месте — туннели поднимаются, если он есть.
        // Только kernel: у nativewg `KmodLoaded` — повод старта лежащего (ревью T6).
        for id in kernel {
            let _ = self.x.send(id, Event::KmodLoaded);
        }
        reloaded
    }

    /// B23: приём событий закрыт, идущие шаги дожидаются, задачи кончаются. Команд
    /// остановки нет, модуль не выгружается. Ожидание — не дольше `TUNNELS_STOP_BOUND`:
    /// шаг, ждущий NDMS (RCI до 30 с, очередь до 45 с), не должен съесть время сохранения
    /// до SIGKILL init-скрипта; незакончившиеся задачи и тела вызовов снимаются и
    /// перечисляются в строке W.
    pub async fn shutdown(self) {
        let deadline = Instant::now() + TUNNELS_STOP_BOUND;
        // Отправители бросаются сразу: задача не разбирает и уже стоящее в очереди.
        let tasks: Vec<_> = lock(&self.x.tasks)
            .take()
            .into_iter()
            .flat_map(BTreeMap::into_iter)
            .map(|(id, TaskHandle { mem, abort, .. })| (id, mem, abort))
            .collect();
        let _ = self.x.msgs.send(Msg::Stop);
        let jobs = lock(&self.x.jobs).take();
        let mut busy = Vec::new();
        if let Some((reader, main)) = jobs {
            // Читатель только перекладывает хуки — отменять его безопасно; брошенный
            // приёмник насос пропускает, карта ведётся дальше.
            reader.abort();
            let main_abort = main.abort_handle();
            if tokio::time::timeout_at(deadline, main).await.is_err() {
                main_abort.abort();
                busy.push("цикл супервизора".to_owned());
            }
        }
        // По границе — снятие: шаг, оставшийся жить, встал бы в очередь RCI за сохранением
        // и дошёл бы до NDMS после него (запрос брошенного вызывающего транспорт не шлёт).
        for (id, mut alive, abort) in tasks {
            // Отправитель `mem` живёт в задаче: его закрытие — конец задачи.
            if tokio::time::timeout_at(deadline, async { while alive.changed().await.is_ok() {} }).await.is_err() {
                abort.abort();
                busy.push(id.to_string());
            }
        }
        let bodies = std::mem::take(&mut *lock(&self.x.bodies));
        for (abort, mut alive) in bodies {
            if tokio::time::timeout_at(deadline, async { while alive.changed().await.is_ok() {} }).await.is_err() {
                abort.abort();
                busy.push("вызов API".to_owned());
            }
        }
        if !busy.is_empty() {
            crate::log::warn(format_args!(
                "остановка: не закончились за {TUNNELS_STOP_BOUND:?} и сняты — {}; сохранение их не ждёт",
                busy.join(", ")
            ));
        }
    }

    /// Тестовая точка синхронизации: цикл и все задачи разобрали пришедшее до неё.
    #[cfg(test)]
    pub(crate) async fn sync(&self) {
        let (tx, rx) = oneshot::channel();
        if self.x.msgs.send(Msg::Probe(tx)).is_ok() {
            let _ = rx.await;
        }
        let probes: Vec<oneshot::Receiver<()>> = lock(&self.x.tasks)
            .iter()
            .flat_map(|t| t.values())
            .map(|h| {
                let (tx, rx) = oneshot::channel();
                let _ = h.send(Event::Probe(tx));
                rx
            })
            .collect();
        for p in probes {
            let _ = p.await;
        }
        // Уведомления задач, ушедшие до их проб, опубликованы (проба цикла их разбирает).
        let (tx, rx) = oneshot::channel();
        if self.x.msgs.send(Msg::Probe(tx)).is_ok() {
            let _ = rx.await;
        }
    }
}

impl Inner {
    /// Тело вызова — в своей задаче, вызывающий только ждёт её: отмена вызова (разрыв HTTP)
    /// не рвёт снос, забывание записи, уборку `deleting`, подъём после `Suspend` и событие
    /// задаче после записи в хранилище (правка, намерение). Снять тело может только остановка
    /// ядра по своей границе (`shutdown`).
    async fn detached<T: Send + 'static>(
        &self,
        f: impl Future<Output = Result<T, TunnelError>> + Send + 'static,
    ) -> Result<T, TunnelError> {
        let (alive, done) = watch::channel(());
        let h = tokio::spawn(async move {
            let _alive = alive;
            f.await
        });
        {
            let mut b = lock(&self.bodies);
            b.retain(|(h, _)| !h.is_finished());
            b.push((h.abort_handle(), done));
        }
        match h.await {
            Ok(r) => r,
            // Паника тела — паника вызова, как без задачи.
            Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
            // Снято остановкой ядра или рантайма.
            Err(_) => Err(TunnelError::Closed),
        }
    }
}

/// Проверки записи, какой она ляжет: значения (`record`) и версия прошивки (`conf`).
fn check(d: &CoreData, id: &TunnelId, release: Option<&crate::ndms::firmware::Release>) -> Result<(), RecordError> {
    let t = d.tunnels.get(id).ok_or_else(|| RecordError::NotFound(id.clone()))?;
    conf::check(t, release).map_err(RecordError::Invalid)
}

impl Inner {
    fn open(&self) -> Result<(), TunnelError> {
        lock(&self.tasks).as_ref().map(drop).ok_or(TunnelError::Closed)
    }

    fn add_task(&self, id: &TunnelId) -> Result<(), TunnelError> {
        let mut g = lock(&self.tasks);
        let tasks = g.as_mut().ok_or(TunnelError::Closed)?;
        tasks.insert(id.clone(), task::spawn(id.clone(), self.w.clone(), self.wan.clone(), self.notify.clone()));
        Ok(())
    }

    /// Задачи нет (запись удалена) или она кончилась — событие некому разбирать.
    fn send(&self, id: &TunnelId, ev: Event) -> Result<(), TunnelError> {
        let g = lock(&self.tasks);
        let tasks = g.as_ref().ok_or(TunnelError::Closed)?;
        if let Some(h) = tasks.get(id) {
            let _ = h.send(ev);
        }
        Ok(())
    }

    /// Событие задачам, чья память отвечает `pick`.
    fn send_where(&self, pick: impl Fn(&TunnelId, &Mem) -> bool, ev: impl Fn() -> Event) {
        if let Some(tasks) = lock(&self.tasks).as_ref() {
            for (_, h) in tasks.iter().filter(|(id, h)| pick(id, &h.mem.borrow())) {
                let _ = h.send(ev());
            }
        }
    }

    fn mem(&self, id: &TunnelId) -> Mem {
        lock(&self.tasks).as_ref().and_then(|t| t.get(id)).map(TaskHandle::observed_mem).unwrap_or_default()
    }

    fn admin_up(&self, t: &Tunnel, map: &BTreeMap<String, Iface>) -> bool {
        let Some(l) = t.link() else { return false };
        admin_up(t, map.get(l.ndms()), &netdev::kind(&self.w.sysfs, l.kernel()))
    }

    /// Модель WAN по карте (B26); `own` — id NDMS всех туннелей.
    fn update_wan(&self, map: &BTreeMap<String, Iface>) -> Vec<WanChange> {
        let snap = self.w.store.get();
        let own: BTreeSet<String> = snap.tunnels.iter().filter_map(|(_, t)| t.link().map(|l| l.ndms().to_owned())).collect();
        let ifaces = self.w.ndms.ifaces();
        let mut wan = lock(&self.wan);
        let changes = wan.update(map, &own, &|i| ifaces.kernel_name(i));
        let now = wan.global();
        self.wans.send_if_modified(|was| std::mem::replace(was, now.clone()) != now);
        changes
    }

    fn count_ups(&self, changes: &[WanChange]) {
        let ups = changes.iter().filter(|c| matches!(c, WanChange::Up(_))).count() as u64;
        if ups > 0 {
            self.wan_ups.send_modify(|n| *n += ups);
        }
    }

    fn gateway_up(&self) -> bool {
        lock(&self.wan).preferred().is_some()
    }

    /// Хуки пачки на шину: сверка часов — `clock.set`, прочие — `iface.changed`; хук интерфейса туннеля (любой слой,
    /// у nativewg `link` — переход `starting ↔ running`, В12) — ещё и `tunnel.changed`.
    /// Хук к этому моменту применён к карте (контракт насоса `facade::start`): читающий по
    /// событию видит новое состояние. `tunnel.changed` — только по интерфейсу из `link`
    /// записи; хуки интерфейса в `creating` (импорт nativewg, создание OpkgTun — `link` ещё
    /// нет) покрывают уведомления задачи: начало работы, смена памяти, опустение очереди.
    /// С уведомлением «начало работы» это событие не дублирует: занятая задача начала работы
    /// не шлёт, а хук должен дойти сразу, не после её очереди.
    fn publish_hooks(&self, batch: &[Hook]) {
        let snap = self.w.store.get();
        for h in batch {
            let hook = match h.kind {
                HookKind::IfCreated => HookName::IfCreated,
                HookKind::IfDestroyed => HookName::IfDestroyed,
                HookKind::IfLayerChanged => HookName::IfLayerChanged,
                HookKind::IfIpChanged => HookName::IfIpChanged,
                HookKind::Time => {
                    self.w.bus.publish(BusEvent::Core(CoreEvent::ClockSet {}));
                    continue;
                }
            };
            self.w.bus.publish(BusEvent::Core(CoreEvent::IfaceChanged { id: h.id.clone(), hook }));
            if let Some((id, _)) = snap.tunnels.iter().find(|(_, t)| t.link().is_some_and(|l| l.ndms() == h.id)) {
                self.w.bus.publish(BusEvent::Core(CoreEvent::TunnelChanged { id: id.clone() }));
            }
        }
    }

    /// B18: родитель поднялся — детям `ParentUp`. Наблюдаемое туннеля сменилось (П2) —
    /// `tunnel.changed`.
    fn notice(&self, n: Notice) {
        match n {
            Notice::Up(parent) => {
                let snap = self.w.store.get();
                let via = WanRef::Tunnel(parent);
                for (id, _) in snap.tunnels.iter().filter(|(_, t)| *t.wan() == via) {
                    let _ = self.send(id, Event::ParentUp);
                }
            }
            Notice::Changed(id) => self.w.bus.publish(BusEvent::Core(CoreEvent::TunnelChanged { id })),
            Notice::Check(id, state) => self.w.bus.publish(BusEvent::Core(CoreEvent::TunnelCheck { id, state })),
        }
    }
}

/// Читатель приёмника хуков (контракт `facade::start`): NDMS не ждёт, только перекладывает
/// в очередь цикла — иначе медленный разбор остановил бы насос, а с ним и карту.
async fn read_hooks(mut hooks: mpsc::Receiver<Hook>, out: mpsc::UnboundedSender<Msg>) {
    while let Some(h) = hooks.recv().await {
        if out.send(Msg::Hook(h)).is_err() {
            return;
        }
    }
}

/// Старт ядра (B22): `started` — список прочитан и модель WAN построена; `waiting` ждут
/// `Boot` до `deadline` (устоявшийся шлюз).
#[derive(Default)]
struct Boot {
    started: bool,
    /// id своих записей, снесённых до снятия `link` (B21).
    gone: BTreeSet<String>,
    waiting: Vec<TunnelId>,
    deadline: Option<Instant>,
}

async fn run(x: Arc<Inner>, mut msgs: mpsc::UnboundedReceiver<Msg>, mut notices: mpsc::UnboundedReceiver<Notice>) {
    let mut boot = Boot::default();
    // WAN, поднятый к старту, — не подъём (`Tunnels::wan_ups`), а поднятый, пока ждали список, —
    // подъём: до ожидания модель молча строится по карте как есть.
    if let Ok(map) = x.w.ndms.ifaces().current().await {
        x.update_wan(&map);
    }
    boot.try_start(&x).await;
    loop {
        let at = boot.deadline;
        let stable = async move {
            match at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        // Ветви — только приём; разбор (с вызовами NDMS) идёт после выбора, не отменяется.
        tokio::select! {
            biased;
            m = msgs.recv() => {
                // Пачка: всё, что уже в очереди, — один список и одна модель на пачку, а не
                // на хук: при «грязной» карте и медленном NDMS очередь иначе росла бы.
                let mut batch = Vec::new();
                #[cfg(test)]
                let mut probes = Vec::new();
                let mut stop = false;
                let mut next = m;
                loop {
                    match next {
                        Some(Msg::Hook(h)) => batch.push(h),
                        #[cfg(test)]
                        Some(Msg::Probe(reply)) => probes.push(reply),
                        Some(Msg::Stop) | None => stop = true,
                    }
                    match msgs.try_recv() {
                        Ok(m) => next = Some(m),
                        Err(_) => break,
                    }
                }
                // С `Stop` в пачке список не спрашивается: остановку не держит медленный NDMS.
                if !batch.is_empty() && !stop {
                    boot.hooks(&x, batch).await;
                }
                #[cfg(test)]
                if !probes.is_empty() {
                    while let Ok(n) = notices.try_recv() {
                        x.notice(n);
                    }
                    for reply in probes {
                        let _ = reply.send(());
                    }
                }
                if stop {
                    return;
                }
            }
            Some(n) = notices.recv() => x.notice(n),
            () = stable => boot.stable(&x),
        }
    }
}

impl Boot {
    /// Первый список. Не прочитан — задачам ничего (состояние `error` считает `observe`,
    /// Р19); повтор — по следующему хуку любого интерфейса, не по таймеру.
    async fn try_start(&mut self, x: &Inner) {
        let Ok(map) = x.w.ndms.ifaces().snapshot(Duration::MAX).await else { return };
        self.started = true;
        // Задачам это не события: они ещё ничего не приняли, `Boot` впереди.
        x.count_ups(&x.update_wan(&map));
        let gateway = x.gateway_up();
        let snap = x.w.store.get();
        for (id, t) in snap.tunnels.iter() {
            // Поднятый — приём без перезапуска (B23). Без WAN — `Boot` сразу: задача встаёт
            // в `WanDown`, повтор по `Wan(Up)`. Выключенным — сразу: шлюз им не нужен, а
            // `Boot` нужен ради Р5 (W «поднят не нами») и полного применения `stale`.
            if !gateway || !t.enabled() || x.admin_up(t, &map) {
                let _ = x.send(id, Event::Boot);
            } else {
                self.waiting.push(id.clone());
            }
        }
        if !self.waiting.is_empty() {
            self.deadline = Some(Instant::now() + GATEWAY_STABLE);
        }
    }

    /// Пачка хуков (Q2) в порядке приёмника. Карта — одна на пачку и без списка: её ведут
    /// хуки (B14, финальное ревью I2) — «грязная» от своей записи карта иначе давала бы GET
    /// на каждую пачку шторма. Список — только по хуку существования в пачке: запись
    /// нового интерфейса (WAN) кладёт только он.
    async fn hooks(&mut self, x: &Inner, batch: Vec<Hook>) {
        x.publish_hooks(&batch);
        if !self.started {
            // Список на старте не прочитался: сети тогда могло и не быть.
            return self.try_start(x).await;
        }
        let snap = x.w.store.get();
        // Список — только на появление чужой записи: модели WAN нужны её тип и уровень
        // безопасности. Свои (`link`/`creating`) WAN не бывают (П5); снос карта убирает сама.
        let linked = |id: &str| snap.tunnels.iter().any(|(_, t)| t.link().is_some_and(|l| l.ndms() == id));
        let creating = |id: &str| snap.tunnels.iter().any(|(_, t)| t.creating() == Some(id));
        // Своя запись, снесённая до снятия `link` (B21 впереди): новая с тем же id — уже не
        // наша (пользователь создал свою), модели WAN нужен список. `imported` — свой
        // `ifcreated` в полёте импорта nativewg, до `set_link`.
        self.gone.retain(|id| linked(id));
        let mut exist = false;
        for h in &batch {
            match h.kind {
                HookKind::IfDestroyed if linked(&h.id) => {
                    self.gone.insert(h.id.clone());
                }
                HookKind::IfCreated => {
                    let gone = self.gone.remove(&h.id);
                    exist |= !(creating(&h.id) || x.w.ndms.imported(&h.id) || (linked(&h.id) && !gone));
                }
                _ => {}
            }
        }
        let ifaces = x.w.ndms.ifaces();
        let map = if exist { ifaces.snapshot(Duration::MAX).await } else { ifaces.current().await };
        if let Ok(map) = map {
            let changes = x.update_wan(&map);
            x.count_ups(&changes);
            // Переход WAN внутри срока его перезапускает; поднятого не осталось — ждём `Up`.
            if !changes.is_empty() && !self.waiting.is_empty() {
                self.deadline = x.gateway_up().then(|| Instant::now() + GATEWAY_STABLE);
            }
            for c in changes {
                x.send_where(|_, _| true, || Event::Wan(c.clone()));
            }
        }
        for h in batch {
            if let Some((id, _)) = snap.tunnels.iter().find(|(_, t)| t.link().is_some_and(|l| l.ndms() == h.id)) {
                let _ = x.send(id, Event::Hook(h));
            }
        }
        // Р27: любой хук — повод для причин `Dns`/`Ndms` и ждущей правки, остальным не нужен; один
        // на пачку.
        let waits = |id: &TunnelId| snap.tunnels.get(id).is_some_and(Tunnel::restart_pending);
        x.send_where(|id, m| matches!(m.reason, Some(Reason::Dns(_) | Reason::Ndms(_))) || waits(id), || Event::World);
    }

    fn stable(&mut self, x: &Inner) {
        self.deadline = None;
        for id in self.waiting.drain(..) {
            let _ = x.send(&id, Event::Boot);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ndms::Firmware;
    use crate::ndms::firmware::Release;
    use crate::ndms::hooks::HOOKS_CAP;
    use crate::sys::exec::{AWG, Cmd, ExecError, INSMOD, Output, RMMOD, Recorder, Reply as Run, Runner, WG};
    use std::future::Future;
    use std::pin::Pin;
    use crate::sys::wgnl::{FakeWg, PeerStat};
    use crate::testutil::{FakeNdms, Reply, TmpDir, hookcap};
    use crate::tunnel::link::{self, Link};
    use crate::tunnel::observe::State;
    use crate::tunnel::record::{InterfaceEdit, sample};
    use crate::tunnel::route::FakeResolve;
    use crate::tunnel::task::OWN_WINDOW;
    use crate::tunnel::world::test_world;
    use serde_json::{Value, json};
    use std::net::IpAddr;
    use std::sync::atomic::AtomicUsize;

    const KN1810: &str = include_str!("../ndms/testdata/show_interface_kn1810.json");
    const PRIV: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
    const HOST: &str = "vpn.example";
    const A: &str = "t-aaaaaa";
    const B: &str = "t-bbbbbb";

    /// Розыгрыш id: каждое чтение — следующее число.
    struct Seq(u32);

    impl Read for Seq {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            self.0 += 1;
            let v = (self.0 << 2).to_be_bytes();
            let n = b.len().min(4);
            b[..n].copy_from_slice(&v[..n]);
            Ok(n)
        }
    }

    struct Sx {
        f: FakeNdms,
        d: TmpDir,
        w: World,
        rec: Arc<Recorder>,
        wg: Arc<FakeWg>,
        hooks: mpsc::Sender<Hook>,
        rx: Option<mpsc::Receiver<Hook>>,
        t: Option<Tunnels>,
        resolver: Option<Arc<FakeResolve>>,
        /// Команды до этого номера `lines` не показывает.
        lines_from: usize,
    }

    /// Мир с WAN `PPPoE0` (устройство `ppp0`), записей нет, супервизор не запущен (`go`).
    async fn sx() -> Sx {
        sx_of(true).await
    }

    /// `listed: false` — старт канала списка не прочитал: карта пуста, `FailList` ещё действует.
    async fn sx_of(listed: bool) -> Sx {
        let f = FakeNdms::start(KN1810).await;
        if !listed {
            f.rule("", Reply::FailList);
        }
        f.rule("\"name\":\"PPPoE0\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"ppp0"}}}"#));
        let d = TmpDir::new("sup");
        let (mut w, rec, _dns, wg) = test_world(&f, &d).await;
        w.release = Some(Release { fw: Firmware { major: 5, minor: 2 }, stage: 'C', build: 2, model: "KN-1810".into() });
        std::fs::create_dir_all(w.sysfs.join("ppp0")).unwrap();
        rec.rule("route get", Run::Ok("192.0.2.1 via 10.1.1.1 dev ppp0 src 10.1.1.2"));
        // Имя ядра WAN — из хука (B17): первый список фейка снят до правила резолвера.
        w.ndms.ifaces().apply(layer("PPPoE0", "ppp0", "ipv4", "running"));
        let (hooks, rx) = mpsc::channel(HOOKS_CAP);
        Sx { f, d, w, rec, wg, hooks, rx: Some(rx), t: None, resolver: None, lines_from: 0 }
    }

    fn layer(id: &str, sys: &str, layer: &str, level: &str) -> Hook {
        Hook {
            kind: HookKind::IfLayerChanged,
            id: id.into(),
            system_name: sys.into(),
            layer: layer.into(),
            level: level.into(),
            address: String::new(),
        }
    }

    fn names(be: Backend, n: u8) -> (String, String) {
        match be {
            Backend::Kernel => (format!("OpkgTun{n}"), format!("opkgtun{n}")),
            Backend::NativeWg => (format!("Wireguard{n}"), format!("nwg{n}")),
        }
    }

    impl Sx {
        /// Запись `id` с `link` на свою запись NDMS (`n` — номер, `conf`; `dev` — вид
        /// устройства kernel), включённая.
        async fn add(&self, id: &str, be: Backend, n: u8, conf: &str, dev: Option<&str>, edit: impl FnOnce(&mut TunnelCreate)) {
            let (ndms, kernel) = names(be, n);
            self.iface(&ndms, &format!("tun [awgm:{id}]"), conf);
            let mut c = sample("tun");
            c.backend = be;
            c.interface.private_key = PRIV.into();
            edit(&mut c);
            let l = Link::from_system(be, ndms, kernel.clone());
            self.owned(id, move |d, id| {
                record::create(d, id.clone(), c, None, 1)?;
                record::set_enabled(d, id, true)?;
                record::set_link(d, id, Some(l))
            })
            .await;
            if let Some(k) = dev {
                self.dev(&kernel, k);
            }
            self.w.ndms.ifaces().mark_dirty();
        }

        fn iface(&self, id: &str, desc: &str, conf: &str) {
            let state = if conf == "running" { "up" } else { "down" };
            let v = json!({"description": desc, "state": state, "summary": {"layer": {"conf": conf}}, "conf-layer": conf});
            self.f.set_iface(id, v);
        }

        fn dev(&self, name: &str, kind: &str) {
            let d = self.w.sysfs.join(name);
            std::fs::create_dir_all(&d).unwrap();
            match kind {
                "amneziawg" => std::fs::write(d.join("uevent"), "DEVTYPE=amneziawg\n").unwrap(),
                "tun" => std::fs::write(d.join("tun_flags"), "0x1001\n").unwrap(),
                _ => panic!("{kind}"),
            }
        }

        async fn owned(&self, id: &str, f: impl FnOnce(&mut CoreData, &TunnelId) -> Result<(), RecordError> + Send + 'static) {
            let id: TunnelId = id.parse().unwrap();
            self.w.store.update(move |d| f(d, &id)).await.unwrap();
        }

        /// Резолвер с ответами — до `go`.
        fn dns(&mut self, answers: &[(&str, Result<Vec<IpAddr>, String>)]) {
            let answers = answers.iter().map(|(h, r)| ((*h).to_owned(), r.clone())).collect();
            let r = Arc::new(FakeResolve { answers, calls: AtomicUsize::new(0) });
            self.w.dns = r.clone();
            self.resolver = Some(r);
        }

        fn dns_calls(&self) -> usize {
            self.resolver.as_ref().unwrap().calls()
        }

        fn go(&mut self) {
            self.t = Some(spawn(self.w.clone(), self.rx.take().unwrap(), Box::new(Seq(0)), || 1));
        }

        fn t(&self) -> &Tunnels {
            self.t.as_ref().unwrap()
        }

        /// Хук как от насоса фасада: к карте, затем в приёмник.
        async fn hook(&self, h: Hook) {
            self.w.ndms.ifaces().apply(h.clone());
            self.hooks.send(h).await.unwrap();
        }

        /// WAN `PPPoE0` поднят/упал: в списке фейка и хуком.
        async fn wan(&self, up: bool) {
            let level = if up { "running" } else { "pending" };
            self.f.set_iface("PPPoE0", json!({"summary": {"layer": {"ipv4": level}}}));
            self.hook(layer("PPPoE0", "ppp0", "ipv4", level)).await;
        }

        /// Всё до этого места разобрано: приёмник хуков, супервизор, задачи.
        async fn sync(&self) {
            while self.hooks.capacity() < HOOKS_CAP {
                tokio::task::yield_now().await;
            }
            self.t().sync().await;
        }

        fn posts(&self) -> Vec<Value> {
            self.f.posts().into_iter().filter(keep).collect()
        }

        fn lines(&self) -> Vec<String> {
            self.rec.lines().split_off(self.lines_from)
        }

        fn sent(&self) -> (usize, usize) {
            (self.posts().len(), self.lines().len())
        }

        /// Счёт запросов и команд — с нуля.
        fn reset(&mut self) {
            self.f.clear();
            self.lines_from = self.rec.lines().len();
        }

        fn ups(&self) -> Vec<bool> {
            self.posts()
                .iter()
                .flat_map(|p| match p {
                    Value::Array(a) => a.clone(),
                    v => vec![v.clone()],
                })
                .filter_map(|c| c["interface"].as_object()?.values().next()?["up"].as_bool())
                .collect()
        }

        fn rec_of(&self, id: &str) -> Option<Tunnel> {
            self.w.store.get().tunnels.get(&id.parse().unwrap()).cloned()
        }

        async fn state(&self, id: &str) -> State {
            self.t().view(&id.parse().unwrap()).await.unwrap().observed.state
        }
    }

    fn keep(v: &Value) -> bool {
        *v != json!({"system":{"configuration":{"save":{}}}}) && !v.to_string().contains("system-name")
    }

    fn has(lines: &[String], s: &str) -> bool {
        lines.iter().any(|l| l.contains(s))
    }

    fn logged(level: &str, pat: &str) -> Vec<String> {
        crate::log::take_lines().into_iter().filter(|l| l.starts_with(level) && l.contains(pat)).collect()
    }

    async fn until(mut cond: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(60), async {
            while !cond() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("условие не наступило");
    }

    fn id(s: &str) -> TunnelId {
        s.parse().unwrap()
    }

    // Мутация: `wan_list` без модели (вся карта) или модель без `own`.
    #[tokio::test(start_paused = true)]
    async fn wan_list_excludes_own_tunnels() {
        let mut x = sx().await;
        x.add(A, Backend::Kernel, 0, "disabled", None, |_| {}).await;
        x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
        // Обе записи для модели — выходы в интернет; первая — наша (`link`).
        for (id, sys) in [("OpkgTun0", "eth8"), ("Other0", "eth9")] {
            x.f.set_iface(id, json!({"type": "Unknown", "security-level": "public", "state": "up"}));
            std::fs::create_dir_all(x.w.sysfs.join(sys)).unwrap();
            x.w.ndms.ifaces().apply(layer(id, sys, "ipv4", "running"));
        }
        x.w.ndms.ifaces().mark_dirty();
        x.go();
        x.sync().await;
        let ids: Vec<String> = x.t().wan_list().await.into_iter().map(|w| w.id).collect();
        assert_eq!(ids, ["Other0", "PPPoE0"]);
    }

    // --- Команды пользователя: намерение до события (Review Focus 5) ---

    // Мутация: событие задаче до `store.update` → задача видит прежнее `enabled: false`,
    // старта нет, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_intent_written_before_any_command() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
        x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
        x.go();
        // Старт ядра позади: поводом старта будет только `Enable`.
        tokio::time::sleep(GATEWAY_STABLE + Duration::from_secs(1)).await;
        x.sync().await;
        x.reset();
        // Очередь хранилища занята медленной правкой: запись намерения встаёт за ней, и
        // событие, ушедшее раньше записи, застало бы задачу с прежним `enabled: false`.
        let store = x.w.store.clone();
        let slow = tokio::spawn(async move {
            store
                .update(|_| {
                    std::thread::sleep(Duration::from_millis(100));
                    Ok::<(), RecordError>(())
                })
                .await
        });
        tokio::task::yield_now().await;
        x.t().set_enabled(&id(A), true).await.unwrap();
        slow.await.unwrap().unwrap();
        until(|| !x.posts().is_empty()).await;
        let disk: Value = serde_json::from_slice(&std::fs::read(x.d.join("core.json")).unwrap()).unwrap();
        assert_eq!(disk["tunnels"][A]["enabled"], true);
        x.sync().await;
        assert_eq!(x.ups(), [true], "{:?}", x.posts());
    }

    // Мутация: сбой записи не останавливает событие → `up:true`, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_store_failure_sends_nothing() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
        x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
        x.go();
        x.sync().await;
        x.reset();
        let before = x.w.store.get();
        std::fs::create_dir(x.d.join("core.json.part")).unwrap();
        let r = x.t().set_enabled(&id(A), true).await;
        assert!(matches!(r, Err(TunnelError::Store(_))), "{r:?}");
        tokio::time::sleep(Duration::from_secs(60)).await;
        x.sync().await;
        assert_eq!(x.sent(), (0, 0), "{:?}", x.posts());
        assert_eq!(*x.w.store.get(), *before);
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_create_returns_before_convergence_and_native_record_made() {
        let mut x = sx().await;
        x.f.rule("\"import\"", Reply::Imported { created: "Wireguard2", intersects: "" });
        x.go();
        x.sync().await;
        let mut c = sample("new");
        c.backend = Backend::NativeWg;
        let id = x.t().create(c).await.unwrap();
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        let t = x.rec_of(&id.to_string()).unwrap();
        assert!(!t.enabled());
        until(|| x.posts().iter().any(|p| p.to_string().contains("\"import\""))).await;
        x.sync().await;
        assert!(!x.ups().contains(&true), "{:?}", x.posts());
        // Отказ `conf::check` — до записи: nativewg с I1–I5 сверх ядра пропускается, а
        // нечисловой keepalive — нет.
        let mut bad = sample("bad");
        bad.peer.persistent_keepalive = Some("x".into());
        assert!(matches!(x.t().create(bad).await, Err(TunnelError::Record(RecordError::Invalid(_)))));
        assert_eq!(x.w.store.get().tunnels.len(), 1);
    }

    /// NDMS ответил на импорт: запись `Wireguard2` с хуком создания.
    async fn native_imported(x: &Sx) {
        until(|| x.posts().iter().any(|p| p.to_string().contains("\"import\""))).await;
        x.ndm(Hook { kind: HookKind::IfCreated, ..layer("Wireguard2", "nwg2", "", "") }).await;
    }

    async fn sx_native() -> Sx {
        let mut x = sx().await;
        x.f.rule("\"import\"", Reply::Imported { created: "Wireguard2", intersects: "" });
        x.f.rule("\"name\":\"Wireguard2\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"nwg2"}}}"#));
        std::fs::create_dir_all(x.w.sysfs.join("nwg2")).unwrap();
        x.go();
        x.sync().await;
        x
    }

    // Мутация: слать `Created` и включённому → запись NDMS есть, `up` не ушёл, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r038_create_enabled_starts() {
        let x = sx_native().await;
        let c = TunnelCreate { enabled: true, backend: Backend::NativeWg, ..sample("new") };
        let id = x.t().create(c).await.unwrap().to_string();
        assert!(x.rec_of(&id).unwrap().enabled());
        native_imported(&x).await;
        until(|| x.ups().contains(&true)).await;
    }

    // Запустить нельзя (WAN нет) — создание не отменено: туннель включён, причина видна, с
    // появлением WAN запускается.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r038_create_enabled_without_wan_stays_with_reason() {
        let x = sx_native().await;
        x.wan(false).await;
        x.sync().await;
        let c = TunnelCreate { enabled: true, backend: Backend::NativeWg, ..sample("new") };
        let id = x.t().create(c).await.unwrap().to_string();
        x.sync().await;
        assert_eq!(x.state(&id).await, State::Error(Reason::WanDown));
        assert!(x.rec_of(&id).unwrap().enabled());
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        x.wan(true).await;
        native_imported(&x).await;
        until(|| x.ups().contains(&true)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_r21_edit_mtu_without_private_key() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
        x.go();
        x.sync().await;
        x.reset();
        let i = x.rec_of(A).unwrap().interface().clone();
        let e = InterfaceEdit { private_key: None, addresses: i.addresses, mtu: 1380, dns: i.dns, awg: i.awg };
        x.t().edit(&id(A), TunnelEdit { interface: Some(e), ..TunnelEdit::default() }).await.unwrap();
        x.sync().await;
        let t = x.rec_of(A).unwrap();
        assert_eq!((t.interface().private_key.as_str(), t.interface().mtu), (PRIV, 1380));
        let posts = x.posts();
        assert!(posts.iter().any(|p| p.to_string().contains("1380")), "{posts:?}");
        assert!(!posts.iter().any(|p| p.to_string().contains(PRIV)), "{posts:?}");
    }

    /// Хранилище занято медленной правкой: вызов встаёт за ней и отменяется, пока его
    /// задание ждёт в очереди хранилища.
    async fn cancel_while_store_busy<F: Future<Output: Send> + Send + 'static>(x: &Sx, call: F) {
        let store = x.w.store.clone();
        let slow = tokio::spawn(async move {
            store
                .update(|_| {
                    std::thread::sleep(Duration::from_millis(100));
                    Ok::<(), RecordError>(())
                })
                .await
        });
        tokio::task::yield_now().await;
        let h = tokio::spawn(call);
        // Вызов дошёл до очереди хранилища (своя задача у тела — раньше, чем отмена).
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        h.abort();
        slow.await.unwrap().unwrap();
    }

    // Ревью T16 I1. Мутация: тело `set_enabled` без `detached` → намерение записано,
    // события нет, `up` не уходит, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_cancelled_set_enabled_still_sends_event() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
        x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
        x.go();
        tokio::time::sleep(GATEWAY_STABLE + Duration::from_secs(1)).await;
        x.sync().await;
        x.reset();
        let t = x.t().clone();
        cancel_while_store_busy(&x, async move { t.set_enabled(&id(A), true).await }).await;
        until(|| x.rec_of(A).is_some_and(|t| t.enabled())).await;
        until(|| !x.posts().is_empty()).await;
        x.sync().await;
        assert_eq!(x.ups(), [true], "{:?}", x.posts());
    }

    // Ревью T16 I1. Мутация: тело `edit` без `detached` → правка записана, задача её не
    // применяет, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_cancelled_edit_still_applied() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
        x.go();
        x.sync().await;
        x.reset();
        let i = x.rec_of(A).unwrap().interface().clone();
        let e = InterfaceEdit { private_key: None, addresses: i.addresses, mtu: 1380, dns: i.dns, awg: i.awg };
        let t = x.t().clone();
        cancel_while_store_busy(&x, async move { t.edit(&id(A), TunnelEdit { interface: Some(e), ..TunnelEdit::default() }).await })
            .await;
        until(|| x.rec_of(A).is_some_and(|t| t.interface().mtu == 1380)).await;
        until(|| x.posts().iter().any(|p| p.to_string().contains("1380"))).await;
    }

    // --- Удаление (B25, Р24, B11) ---

    // Снос до удаления записи.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b25_delete_order() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
        x.go();
        x.sync().await;
        x.t().delete(&id(A)).await.unwrap();
        assert!(x.posts().iter().any(|p| p == &json!({"interface": {"Wireguard2": {"no": true}}})), "{:?}", x.posts());
        assert!(x.rec_of(A).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_b25_delete_failure_keeps_record() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
        x.f.rule("\"no\":true", Reply::Status("interface is busy"));
        x.go();
        x.sync().await;
        let r = x.t().delete(&id(A)).await;
        assert!(matches!(r, Err(TunnelError::Failed(Reason::Rejected(_)))), "{r:?}");
        assert!(x.rec_of(A).is_some());
    }

    // Мутация: отказ `Foreign` как прочий → запись остаётся, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r24_delete_of_renamed_record_forgets_without_ndms() {
        let mut x = sx().await;
        x.add(A, Backend::Kernel, 3, "running", Some("tun"), |_| {}).await;
        x.iface("OpkgTun3", "Home VPN", "running");
        x.owned(A, |d, id| {
            let r = EndpointRoute { ip: "192.0.2.1".parse().unwrap(), dev: "ppp0".into(), wan: Some("PPPoE0".into()), guard: false };
            record::set_endpoint_route(d, id, Some(r))?;
            record::set_dns(d, id, vec!["192.0.2.53".parse().unwrap()])
        })
        .await;
        x.go();
        tokio::time::sleep(GATEWAY_STABLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(matches!(x.state(A).await, State::Error(Reason::Foreign(_))), "{:?}", x.state(A).await);
        x.reset();
        crate::log::take_lines();
        x.t().delete(&id(A)).await.unwrap();
        assert_eq!(x.posts(), Vec::<Value>::new());
        let lines = x.lines();
        assert!(has(&lines, "route del 192.0.2.1/32 dev ppp0"), "{lines:?}");
        assert!(x.rec_of(A).is_none());
        let w = logged("W ", "оставлена пользователю");
        assert_eq!(w.len(), 1);
        // Ревью M2: свои серверы имён на чужой записи не снимаются — их список пользователю.
        assert!(w[0].contains("192.0.2.53"), "{w:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_storage_b11_delete_parent_refused_before_commands() {
        let mut x = sx().await;
        x.add(B, Backend::Kernel, 4, "disabled", None, |_| {}).await;
        x.add(A, Backend::Kernel, 3, "disabled", None, |c| c.wan = WanRef::Tunnel(id(B))).await;
        x.go();
        x.sync().await;
        x.reset();
        let r = x.t().delete(&id(B)).await;
        assert!(matches!(r, Err(TunnelError::Record(RecordError::HasChildren { .. }))), "{r:?}");
        x.sync().await;
        assert_eq!(x.sent(), (0, 0));
        assert!(x.rec_of(B).is_some());
    }

    // --- Старт ядра (B22, B23) ---

    // Мутация: `Boot` всем сразу / срок не перезапускается по переходу WAN → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b22_boot_waits_5s_stable_gateway() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
        x.go();
        tokio::time::sleep(Duration::from_millis(4900)).await;
        x.sync().await;
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        tokio::time::sleep(Duration::from_millis(200)).await;
        x.sync().await;
        assert_eq!(x.ups(), [true]);

        // WAN упал на 3-й секунде, поднялся на 10-й → старт на 15-й.
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
        let t0 = tokio::time::Instant::now();
        x.go();
        tokio::time::sleep_until(t0 + Duration::from_secs(3)).await;
        x.wan(false).await;
        x.sync().await;
        tokio::time::sleep_until(t0 + Duration::from_secs(10)).await;
        x.sync().await;
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        x.wan(true).await;
        x.sync().await;
        tokio::time::sleep_until(t0 + Duration::from_millis(14900)).await;
        x.sync().await;
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        tokio::time::sleep_until(t0 + Duration::from_millis(15100)).await;
        x.sync().await;
        assert_eq!(x.ups(), [true]);
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_b22_no_wan_defers_until_wan_up() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
        x.f.set_iface("PPPoE0", json!({"summary": {"layer": {"ipv4": "pending"}}}));
        x.go();
        x.sync().await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        x.sync().await;
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        assert_eq!(x.state(A).await, State::Error(Reason::WanDown));
        x.wan(true).await;
        x.sync().await;
        assert_eq!(x.ups(), [true]);
    }

    // Мутация: несчитанный список — как прочитанный (старт без карты) → запросы за час и
    // причина у задачи, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b22_ndms_silent_at_boot_then_first_hook_starts() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
        x.f.rule("", Reply::FailList);
        x.go();
        x.sync().await;
        assert_eq!(x.state(A).await, State::Error(Reason::NdmsSilent));
        x.reset();
        tokio::time::sleep(Duration::from_secs(3600)).await;
        x.sync().await;
        assert!(x.f.requests().is_empty(), "{:?}", x.f.requests());
        x.f.clear_rules();
        let t0 = tokio::time::Instant::now();
        x.hook(layer("Bridge0", "br0", "link", "running")).await;
        x.sync().await;
        assert!(x.f.gets("/rci/show/interface") >= 1);
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        tokio::time::sleep_until(t0 + GATEWAY_STABLE + Duration::from_millis(100)).await;
        x.sync().await;
        assert_eq!(x.ups(), [true]);
    }

    // B18 установщика. Поднятый к старту WAN — не подъём. Мутации: первую модель не строить молча →
    // 1; счёт любых переходов → больше — красный.
    #[tokio::test(start_paused = true)]
    async fn wan_ups_counts_only_up() {
        let mut x = sx().await;
        x.go();
        let ups = x.t().wan_ups();
        let count = || *ups.borrow();
        x.sync().await;
        assert_eq!(count(), 0);
        x.wan(false).await;
        x.sync().await;
        assert_eq!(count(), 0);
        for _ in 0..2 {
            x.wan(true).await;
            x.sync().await;
            assert_eq!(count(), 1);
        }
        let addr = Hook { kind: HookKind::IfIpChanged, address: "203.0.113.77".into(), ..layer("PPPoE0", "ppp0", "", "") };
        x.f.set_iface("PPPoE0", json!({"address": "203.0.113.77"}));
        x.hook(addr).await;
        x.sync().await;
        assert_eq!(count(), 1);
        for up in [false, true] {
            x.wan(up).await;
            x.sync().await;
        }
        assert_eq!(count(), 2);
    }

    // Выходы в интернет — `ip global`, лежащие тоже; смена видна, лишних пробуждений нет. Мутации: слать на
    // каждом хуке; слать только по `Up`; лежащий не в `all`; без `global` → красный.
    #[tokio::test(start_paused = true)]
    async fn wan_watch_follows_model() {
        let mut x = sx().await;
        x.go();
        let mut wan = x.t().wans();
        x.sync().await;
        let ppp = |now: Option<&str>| Wans { now: now.map(str::to_owned), all: ["PPPoE0".to_owned()].into() };
        assert_eq!(*wan.borrow_and_update(), ppp(Some("PPPoE0")));
        x.wan(true).await;
        x.sync().await;
        assert!(!wan.has_changed().unwrap());
        x.wan(false).await;
        x.sync().await;
        assert!(wan.has_changed().unwrap());
        assert_eq!(*wan.borrow_and_update(), ppp(None));
    }

    // Список к старту не прочитан или устарел, а WAN поднимается, пока супервизор его ждёт: это
    // подъём — попытка старта прошла без сети. То же, когда список прочитан лишь по первому хуку.
    // Мутации: переходы первого списка не считать → 0; молча строить модель и по хуку → 0 у
    // третьего случая — красный.
    #[tokio::test(start_paused = true)]
    async fn wan_ups_counts_rise_during_first_list() {
        for listed in [false, true] {
            let mut x = sx_of(listed).await;
            x.f.clear_rules();
            x.f.set_iface("PPPoE0", json!({"summary": {"layer": {"ipv4": "pending"}}}));
            x.w.ndms.ifaces().apply(layer("PPPoE0", "ppp0", "ipv4", "pending"));
            x.w.ndms.ifaces().mark_dirty();
            x.f.list_delay(Duration::from_secs(20));
            x.f.clear();
            x.go();
            let ups = x.t().wan_ups();
            until(|| x.f.gets("/rci/show/interface") == 1).await;
            assert_eq!(*ups.borrow(), 0);
            x.hook(layer("PPPoE0", "ppp0", "ipv4", "running")).await;
            x.sync().await;
            assert_eq!((*ups.borrow(), x.f.gets("/rci/show/interface")), (1, 1), "listed: {listed}");
        }
        // Список старта не прочитан вовсе; карта знает WAN лежащим, хук поднимает его и даёт список.
        let mut x = sx().await;
        x.w.ndms.ifaces().apply(layer("PPPoE0", "ppp0", "ipv4", "pending"));
        x.w.ndms.ifaces().mark_dirty();
        x.f.rule("", Reply::FailList);
        x.go();
        x.sync().await;
        let ups = x.t().wan_ups();
        x.f.clear_rules();
        x.hook(layer("PPPoE0", "ppp0", "ipv4", "running")).await;
        x.sync().await;
        assert_eq!(*ups.borrow(), 1);
        // Карта пуста: WAN узнан только из списка по хуку.
        let mut x = sx_of(false).await;
        x.go();
        x.sync().await;
        let ups = x.t().wan_ups();
        assert_eq!(*ups.borrow(), 0);
        x.f.clear_rules();
        x.hook(layer("Bridge0", "br0", "link", "running")).await;
        x.sync().await;
        assert_eq!(*ups.borrow(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_r19_running_tunnel_not_error_once_ndms_answers() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
        x.f.rule("", Reply::FailList);
        x.go();
        x.sync().await;
        x.f.clear_rules();
        assert!(matches!(x.state(A).await, State::Starting | State::Running), "{:?}", x.state(A).await);
        assert_eq!(x.posts(), Vec::<Value>::new());
    }

    // Мутация: поднятым `Boot` — тоже после срока / холодный старт → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b23_boot_adopts_running_without_restart() {
        let mut x = sx().await;
        x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |_| {}).await;
        x.add(B, Backend::NativeWg, 2, "running", None, |_| {}).await;
        // Адрес пира в ядре — тот же, что в записи: перерезолв `Boot` команд не шлёт.
        let ep = Some("192.0.2.1:51820".parse().unwrap());
        x.wg.set("nwg2", vec![PeerStat { public_key: [0; 32], endpoint: ep, last_handshake: None, rx: 0, tx: 0, allowed_ips: vec![("0.0.0.0".parse().unwrap(), 0)] }]);
        x.go();
        x.sync().await;
        let lines = x.lines();
        assert!(has(&lines, &format!("{AWG} syncconf")), "{lines:?}");
        assert!(!has(&lines, "link del") && !has(&lines, "link add"), "{lines:?}");
        tokio::time::sleep(Duration::from_secs(60)).await;
        x.sync().await;
        assert_eq!(x.posts(), Vec::<Value>::new());
        assert_eq!(x.lines().iter().filter(|l| l.contains("syncconf")).count(), 1);
    }

    // Мутация: остановка шлёт задачам `Disable`/`Suspend` → команды, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b23_shutdown_touches_nothing() {
        let mut x = sx().await;
        x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |_| {}).await;
        x.add(B, Backend::NativeWg, 2, "running", None, |_| {}).await;
        x.dev("nwg2", "tun");
        x.go();
        x.sync().await;
        x.reset();
        let t = x.t.take().unwrap();
        let other = t.clone();
        t.shutdown().await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(x.sent(), (0, 0), "{:?} {:?}", x.posts(), x.lines());
        assert!(x.w.sysfs.join("opkgtun3").exists() && x.w.sysfs.join("nwg2").exists());
        assert!(x.w.kmod.loaded());
        assert!(matches!(other.set_enabled(&id(A), false).await, Err(TunnelError::Closed)));
        assert!(x.rec_of(A).unwrap().enabled());
    }

    // Ревью T16 I2: шаг, повисший на NDMS, не держит остановку дольше границы — сохранение
    // после неё идёт, и после сохранения в NDMS не уходит ничего: повисший `up` по сроку RCI
    // (30 с) дал бы стоп (`down`, частичный старт), а задача снята на 15 с.
    // Мутации: ожидание без границы → внешний срок; без снятия задачи → запрос после
    // сохранения. Красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b23_shutdown_bounded_with_hung_step_then_save_flushed() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
        x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
        x.f.rule("\"up\":true", Reply::Delay(Duration::from_secs(3600), Box::new(Reply::Ok)));
        x.go();
        tokio::time::sleep(GATEWAY_STABLE + Duration::from_secs(1)).await;
        x.sync().await;
        x.t().set_enabled(&id(A), true).await.unwrap();
        until(|| x.ups() == [true]).await;
        crate::log::take_lines();
        let t = x.t.take().unwrap();
        let at = Instant::now();
        tokio::time::timeout(TUNNELS_STOP_BOUND * 2, t.shutdown()).await.expect("остановка ждёт повисший шаг");
        let base = x.f.requests().len();
        assert_eq!(at.elapsed(), TUNNELS_STOP_BOUND);
        let w = logged("W ", "не закончились");
        assert!(w.len() == 1 && w[0].contains(A), "{w:?}");
        // Сохранение после остановки туннелей проходит (очередь RCI освобождает срок запроса).
        let saver = x.w.ndms.saver();
        saver.request();
        tokio::time::timeout(Duration::from_secs(600), saver.flush()).await.expect("сохранение не дождалось").unwrap();
        tokio::time::sleep(Duration::from_secs(600)).await;
        let reqs = x.f.requests();
        let save = json!({"system":{"configuration":{"save":{}}}});
        // Первое сохранение после остановки туннелей — то, что делает `flush` остановки ядра.
        let at = base + reqs[base..].iter().position(|r| r.body == save).unwrap_or_else(|| panic!("сохранения нет: {reqs:?}"));
        // Снятый шаг заказал сохранение (его запись могла примениться) — второе сохранение
        // допустимо; команд и чтений — нет.
        let after: Vec<_> =
            reqs[at + 1..].iter().filter(|r| r.body != save).map(|r| (r.method.clone(), r.path.clone(), r.body.clone())).collect();
        assert!(after.is_empty(), "после сохранения: {after:?}");
    }

    // Тело вызова API (`detached`), ждущее NDMS, снимается той же границей: перезагрузка
    // модуля ждёт список (20 с > 15 с) и после него запустила бы `rmmod`.
    // Мутация: без снятия тел → `rmmod` после остановки, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_b23_shutdown_aborts_hung_api_body() {
        let mut x = sx().await;
        x.go();
        x.sync().await;
        x.reset();
        x.f.list_delay(Duration::from_secs(20));
        x.w.ndms.ifaces().mark_dirty();
        let t = x.t().clone();
        let reload = tokio::spawn(async move { t.kmod_reload().await });
        until(|| x.f.gets("/rci/show/interface") > 0).await;
        crate::log::take_lines();
        x.t.take().unwrap().shutdown().await;
        assert!(logged("W ", "вызов API").len() == 1);
        assert!(matches!(reload.await.unwrap(), Err(TunnelError::Closed)));
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert_eq!(x.lines(), Vec::<String>::new());
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_b1_record_with_foreign_description_after_crash_untouched() {
        let mut x = sx().await;
        x.add(A, Backend::Kernel, 3, "disabled", None, |_| {}).await;
        x.iface("OpkgTun3", "Home VPN", "disabled");
        x.go();
        tokio::time::sleep(GATEWAY_STABLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(matches!(x.state(A).await, State::Error(Reason::Foreign(_))), "{:?}", x.state(A).await);
        assert_eq!(x.posts(), Vec::<Value>::new());
    }

    // --- Хуки (Q2, Р27) ---

    impl Sx {
        /// kernel `A` на `OpkgTun3` поднят до старта и принят; endpoint по имени `HOST`.
        async fn adopted_by_host(&mut self) {
            self.dns(&[(HOST, Ok(vec!["192.0.2.1".parse().unwrap()]))]);
            self.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |c| c.peer.endpoint = format!("{HOST}:51820")).await;
            self.go();
            self.sync().await;
            assert!(has(&self.lines(), "syncconf"), "{:?}", self.lines());
            self.reset();
        }
    }

    // Мутация: `Wan` на каждый хук (без модели) → перерезолв, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_q2_wan_event_only_on_transition_and_only_for_wan() {
        let mut x = sx().await;
        x.adopted_by_host().await;
        let calls = x.dns_calls();
        for (layer_, level) in [("ctrl", "running"), ("link", "running"), ("ipv4", "running"), ("conf", "running"), ("ipv4", "pending")]
            .iter()
            .cycle()
            .take(10)
        {
            x.hook(layer("Bridge0", "br0", layer_, level)).await;
        }
        x.hook(layer("PPPoE0", "ppp0", "ipv4", "running")).await;
        x.sync().await;
        assert_eq!(x.dns_calls(), calls);
        assert_eq!(x.sent(), (0, 0), "{:?} {:?}", x.posts(), x.lines());
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_q2_repeated_ifipchanged_same_address_one_resolve() {
        let mut x = sx().await;
        x.adopted_by_host().await;
        let calls = x.dns_calls();
        for (_, h) in hookcap(8..=10, Some(("Wireguard2", "PPPoE0", "ppp0"))) {
            x.hook(h).await;
        }
        x.sync().await;
        assert_eq!(x.dns_calls(), calls + 1);
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_q2_hooks_routed_by_link_only() {
        const V6: &str = "[2001:db8::1]:51820";
        let stat = |ep: &str| vec![PeerStat { public_key: [0; 32], endpoint: Some(ep.parse().unwrap()), last_handshake: None, rx: 0, tx: 0, allowed_ips: vec![("0.0.0.0".parse().unwrap(), 0)] }];
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "running", None, |c| c.peer.endpoint = V6.into()).await;
        // На `Boot` адрес в ядре верный (перерезолв молчит); затем его сбивает NDMS (B12).
        x.wg.set("nwg2", stat(V6));
        x.go();
        x.sync().await;
        x.wg.set("nwg2", stat("[2001:db8::9]:51820"));
        x.reset();
        // Чужая запись того же типа — задаче ничего: страж endpoint молчит.
        x.hook(layer("Wireguard0", "nwg0", "link", "running")).await;
        x.sync().await;
        assert_eq!(x.sent(), (0, 0), "{:?}", x.lines());
        // Своя — задаче: страж ставит адрес.
        x.hook(layer("Wireguard2", "nwg2", "link", "running")).await;
        x.sync().await;
        assert_eq!(x.lines(), [format!("{WG} set nwg2 peer AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= endpoint {V6}")]);
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_r27_world_only_to_tasks_with_dns_or_ndms_reason() {
        let mut x = sx().await;
        x.dns(&[]);
        x.add(A, Backend::Kernel, 3, "disabled", None, |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        x.add(B, Backend::NativeWg, 2, "running", None, |_| {}).await;
        x.go();
        tokio::time::sleep(GATEWAY_STABLE + OWN_WINDOW + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(matches!(x.state(A).await, State::Error(Reason::Dns(_))), "{:?}", x.state(A).await);
        assert_eq!(x.dns_calls(), 1);
        x.reset();
        x.hook(layer("Bridge0", "br0", "link", "running")).await;
        x.sync().await;
        assert_eq!(x.dns_calls(), 2);
        assert_eq!(x.sent(), (0, 0), "{:?} {:?}", x.posts(), x.lines());
    }

    // --- Родитель (B18) ---

    #[tokio::test(start_paused = true)]
    async fn tunnels_b18_children_rerouted_after_parent_up() {
        let mut x = sx().await;
        x.add(B, Backend::Kernel, 4, "disabled", None, |_| {}).await;
        x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |c| {
            c.wan = WanRef::Tunnel(id(B));
            c.peer.endpoint = "192.0.2.9:51820".into();
        })
        .await;
        x.go();
        x.sync().await;
        assert_eq!(x.state(A).await, State::Error(Reason::ParentDown));
        tokio::time::sleep(GATEWAY_STABLE + Duration::from_secs(1)).await;
        x.sync().await;
        // Уведомление родителя разбирается после его шага — второй проход.
        x.sync().await;
        let lines = x.lines();
        assert!(has(&lines, "link add dev opkgtun4"), "{lines:?}");
        assert!(has(&lines, "route replace 192.0.2.9/32 dev opkgtun4"), "{lines:?}");
        assert!(!matches!(x.state(A).await, State::Error(_)), "{:?}", x.state(A).await);
    }

    // --- Модуль ядра (Q11) ---

    impl Sx {
        /// Модуль на диске (маркер — сырой `model`), выгрузка и загрузка правят фейковый
        /// `/sys/module`.
        fn kmod_files(&self, disk: &str, loaded: &str) {
            let k = &self.w.kmod;
            std::fs::create_dir_all(&k.dir).unwrap();
            std::fs::write(k.dir.join("amneziawg.ko"), b"\x7fELF").unwrap();
            std::fs::write(k.dir.join("model"), "KN-1810\n").unwrap();
            std::fs::write(k.dir.join("version"), format!("{disk}\n")).unwrap();
            let sys = k.sys_module.join(crate::sys::kmod::MODULE);
            std::fs::write(sys.join("version"), format!("{loaded}\n")).unwrap();
            let (gone, back) = (sys.clone(), sys.clone());
            self.rec.rule(crate::sys::kmod::MODULE, Run::Call(Box::new(move || {
                if gone.exists() {
                    std::fs::remove_dir_all(&gone).unwrap();
                } else {
                    std::fs::create_dir_all(&back).unwrap();
                }
            })));
        }
    }

    /// Runner теста: `rmmod` ждёт ворот (`reached` — дошёл до них), прочее — Recorder.
    struct Gated {
        rec: Arc<Recorder>,
        gate: Mutex<Option<oneshot::Receiver<()>>>,
        reached: Arc<tokio::sync::Notify>,
    }

    impl Runner for Gated {
        fn run<'a>(&'a self, cmd: &'a Cmd) -> Pin<Box<dyn Future<Output = Result<Output, ExecError>> + Send + 'a>> {
            Box::pin(async move {
                if cmd.program == RMMOD {
                    let gate = self.gate.lock().unwrap().take();
                    if let Some(g) = gate {
                        self.reached.notify_one();
                        let _ = g.await;
                    }
                }
                self.rec.run(cmd).await
            })
        }
    }

    // Ревью I3: пока `rmmod` держат ворота, доставлены хуки остановки, прошло своё окно,
    // пришли хук-повод `World` и правка (`Edited`) — `link add` нет. Мутации: `KmodLoaded` между ответами
    // `Suspend` и `reload`; стоп без причины `NoModule` (task.rs); `Suspend` без ожидания
    // ответов; `KmodLoaded` и nativewg → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_q11_reload_suspends_kernel_only_then_restarts() {
        let mut x = sx().await;
        x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |_| {}).await;
        x.add(B, Backend::NativeWg, 2, "running", None, |_| {}).await;
        x.kmod_files("1.0.2", "1.0.1");
        let (open, gate) = oneshot::channel();
        let reached = Arc::new(tokio::sync::Notify::new());
        x.w.run = Arc::new(Gated { rec: x.rec.clone(), gate: Mutex::new(Some(gate)), reached: reached.clone() });
        x.go();
        x.sync().await;
        x.reset();
        let t = x.t().clone();
        let job = tokio::spawn(async move { t.kmod_reload().await });
        reached.notified().await;
        // К выгрузке остановка уже закончена: ответы `Suspend` дождались.
        assert!(has(&x.lines(), "link del dev opkgtun3"), "{:?}", x.lines());
        for (_, h) in hookcap(114..=117, Some(("OpkgTun0", "OpkgTun3", "opkgtun3"))) {
            x.hook(h).await;
        }
        x.sync().await;
        tokio::time::sleep(OWN_WINDOW + Duration::from_secs(1)).await;
        x.hook(layer("Bridge0", "br0", "link", "running")).await;
        // Правка — повод старта у туннеля без причины; у `NoModule` — нет (таблица причин).
        x.t().edit(&id(A), TunnelEdit { name: Some("renamed".into()), ..TunnelEdit::default() }).await.unwrap();
        x.sync().await;
        let lines = x.lines();
        assert!(!has(&lines, "link add") && !has(&lines, RMMOD), "{lines:?}");
        open.send(()).unwrap();
        job.await.unwrap().unwrap();
        x.sync().await;
        let lines = x.lines();
        let at = |s: &str| lines.iter().position(|l| l.contains(s)).unwrap_or_else(|| panic!("{s}: {lines:?}"));
        let (rmmod, insmod) = (at(RMMOD), at(INSMOD));
        assert!(at("link del dev opkgtun3") < rmmod, "{lines:?}");
        assert!(rmmod < insmod, "{lines:?}");
        assert!(!lines[..insmod].iter().any(|l| l.contains("link add")), "{lines:?}");
        assert!(lines[insmod..].iter().any(|l| l.contains("link add dev opkgtun3")), "{lines:?}");
        assert!(!x.posts().iter().any(|p| p.to_string().contains("Wireguard2")), "{:?}", x.posts());
        assert!(x.rec_of(A).unwrap().enabled() && x.rec_of(B).unwrap().enabled());
        assert!(!matches!(x.state(A).await, State::Error(_)), "{:?}", x.state(A).await);
    }

    // Ревью I2: задача кончилась (ответ `Suspend` брошен) — «туннеля нет», перезагрузка идёт
    // дальше, остальные поднимаются. Мутация: брошенный ответ — возврат `Closed` → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_q11_reload_survives_gone_task() {
        let mut x = sx().await;
        x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |_| {}).await;
        x.add(B, Backend::Kernel, 4, "running", Some("amneziawg"), |_| {}).await;
        x.kmod_files("1.0.2", "1.0.1");
        x.go();
        x.sync().await;
        // Запись B снята — задача кончается на следующем событии; запись вернули, ручка в
        // карте осталась от кончившейся задачи (удаление посреди перезагрузки).
        x.owned(B, record::remove).await;
        x.t().x.send(&id(B), Event::World).unwrap();
        let closed = || lock(&x.t().x.tasks).as_ref().unwrap()[&id(B)].is_closed();
        until(closed).await;
        let l = Link::from_system(Backend::Kernel, "OpkgTun4".into(), "opkgtun4".into());
        x.owned(B, move |d, id| {
            record::create(d, id.clone(), sample("tun"), None, 1)?;
            record::set_enabled(d, id, true)?;
            record::set_link(d, id, Some(l))
        })
        .await;
        x.reset();
        x.t().kmod_reload().await.unwrap();
        x.sync().await;
        let lines = x.lines();
        assert!(has(&lines, RMMOD) && has(&lines, INSMOD), "{lines:?}");
        assert!(has(&lines, "link add dev opkgtun3"), "{lines:?}");
        assert!(!matches!(x.state(A).await, State::Error(_)), "{:?}", x.state(A).await);
    }

    // Ревью I1, M7/M8: пачка хуков при «грязной» карте и отказе списка — один список у
    // супервизора и один повтор задачи с причиной `Ndms`. Мутация: снимок на каждый хук →
    // красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i1_hook_batch_one_list() {
        let mut x = sx().await;
        x.add(A, Backend::Kernel, 3, "disabled", None, |_| {}).await;
        x.go();
        x.sync().await;
        x.f.rule("", Reply::FailList);
        x.w.ndms.ifaces().mark_dirty();
        tokio::time::sleep(GATEWAY_STABLE + Duration::from_secs(1)).await;
        x.sync().await;
        assert!(matches!(x.t().x.mem(&id(A)).reason, Some(Reason::Ndms(_))), "{:?}", x.t().x.mem(&id(A)));
        x.reset();
        for i in 0..10 {
            let h = layer("Bridge0", "br0", "link", if i % 2 == 0 { "pending" } else { "running" });
            x.w.ndms.ifaces().apply(h.clone());
            x.hooks.try_send(h).unwrap();
        }
        x.sync().await;
        // Супервизор карту не спрашивает (финальное ревью I2); один список — повтор `Ndms`
        // задачи по `World`.
        assert_eq!(x.f.gets("/rci/show/interface"), 1, "{:?}", x.f.requests());
        assert_eq!(x.sent(), (0, 0));
    }

    // Р14, Р27: хук — повод и ждущей правке без показанной причины; остальным — нет. Мутация: повод
    // только по причине → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_r14_hook_reaches_waiting_edit_without_reason() {
        let mut x = sx().await;
        x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |_| {}).await;
        x.go();
        x.sync().await;
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.owned(A, |d, id| {
            let i = d.tunnels.get(id).unwrap().interface().clone();
            let e = record::InterfaceEdit { private_key: None, addresses: i.addresses, mtu: 1380, dns: i.dns, awg: i.awg };
            record::edit(d, id, TunnelEdit { interface: Some(e), ..TunnelEdit::default() }, None)
        })
        .await;
        assert_eq!(x.t().x.mem(&id(A)).reason, None);
        x.reset();
        x.hook(layer("Bridge0", "br0", "link", "running")).await;
        x.sync().await;
        assert_eq!(x.ups(), [false, true], "{:?}", x.posts());
        assert!(!x.rec_of(A).unwrap().restart_pending());
    }

    // Финальное ревью I2: карта «грязная» от своей записи — пачки хуков чужих слоёв списков
    // не порождают; хук существования — один список. Мутация: `snapshot` на каждую пачку →
    // GET на пачку, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i2_hook_storm_dirty_map_no_list_per_batch() {
        let mut x = sx().await;
        x.go();
        x.sync().await;
        x.w.ndms.ifaces().mark_dirty();
        let gets = x.f.gets("/rci/show/interface");
        for i in 0..5 {
            x.hook(layer("Bridge0", "br0", "link", if i % 2 == 0 { "pending" } else { "running" })).await;
            x.sync().await;
        }
        assert_eq!(x.f.gets("/rci/show/interface"), gets);
        let created = Hook { kind: HookKind::IfCreated, ..layer("UsbLte0", "usb0", "", "") };
        x.hook(created).await;
        x.sync().await;
        assert_eq!(x.f.gets("/rci/show/interface"), gets + 1);
    }

    // Ревизия П5 (п.4): своя запись снесена, `link` ещё не снят (B21 впереди), и та же id
    // создана снова — это уже чужая (пользователь создал свою), модели WAN нужен список.
    // Мутация: без учёта сноса → `link` признаёт её своей, списка нет, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_p5_recreated_id_after_own_destroy_is_foreign() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
        x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
        x.go();
        x.sync().await;
        let gets = x.f.gets("/rci/show/interface");
        let h = |kind| Hook { kind, ..layer("Wireguard2", "nwg2", "", "") };
        x.hook(h(HookKind::IfDestroyed)).await;
        x.hook(h(HookKind::IfCreated)).await;
        x.sync().await;
        // Один — свежая проверка B21 в задаче, второй — список супервизора.
        assert_eq!(x.f.gets("/rci/show/interface") - gets, 2, "{:?}", x.f.requests());
    }

    // Ревью M1: приём закрыт — стоящий в очереди `Enable` не разбирается. Мутация: без
    // проверки `is_closed` в задаче → `up:true`, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_m1_shutdown_drops_queued_events() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
        x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
        x.go();
        x.sync().await;
        x.reset();
        // Событие в очереди задачи без уступки до `shutdown`: `set_enabled` теперь ждёт свою
        // задачу (`detached`), за это время задача успела бы его разобрать.
        x.owned(A, |d, id| record::set_enabled(d, id, true)).await;
        x.t().x.send(&id(A), Event::Enable).unwrap();
        x.t.take().unwrap().shutdown().await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(x.sent(), (0, 0), "{:?}", x.posts());
        assert!(x.rec_of(A).unwrap().enabled());
    }

    // Ревью M5: выключенным `Boot` — сразу, без срока шлюза. Мутация: выключенные ждут срок
    // → W нет на нулевой секунде, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_m5_disabled_boot_immediately() {
        let mut x = sx().await;
        x.add(A, Backend::Kernel, 3, "running", Some("tun"), |_| {}).await;
        x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
        crate::log::take_lines();
        x.go();
        x.sync().await;
        assert_eq!(logged("W ", "поднят не нами").len(), 1);
        assert_eq!(x.sent(), (0, 0));
    }

    // Отмена вызова `delete` посреди сноса не рвёт удаление: запись забыта, `deleting`
    // пуст. Мутация: тело без своей задачи → запись остаётся, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_cancelled_delete_still_forgets() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
        x.f.rule("\"no\":true", Reply::Delay(Duration::from_secs(1), Box::new(Reply::Ok)));
        x.go();
        x.sync().await;
        let cut = tokio::time::timeout(Duration::from_millis(100), x.t().delete(&id(A))).await;
        assert!(cut.is_err(), "вызов не отменён");
        assert!(x.posts().iter().any(|p| p.to_string().contains("\"no\":true")), "{:?}", x.posts());
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(x.rec_of(A).is_none());
        assert!(lock(&x.t().x.deleting).is_empty());
        assert_eq!(x.t().delete(&id(A)).await, Err(TunnelError::Record(RecordError::NotFound(id(A)))));
    }

    // `Stop` в пачке — список не спрашивается. Мутация: снимок и с `Stop` → GET, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_stop_in_batch_skips_list() {
        let mut x = sx().await;
        x.go();
        x.sync().await;
        x.f.list_delay(Duration::from_secs(30));
        x.w.ndms.ifaces().mark_dirty();
        x.f.clear();
        let t = x.t.take().unwrap();
        t.x.msgs.send(Msg::Hook(layer("Bridge0", "br0", "link", "running"))).unwrap();
        t.shutdown().await;
        assert_eq!(x.f.gets("/rci/show/interface"), 0, "{:?}", x.f.requests());
    }

    // Ревью M6: второе удаление того же id, пока идёт первое, — `NotFound`. Мутация: без
    // учёта удалений в полёте → `Closed`, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_m6_second_concurrent_delete_not_found() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
        x.f.rule("\"no\":true", Reply::Delay(Duration::from_secs(1), Box::new(Reply::Ok)));
        x.go();
        x.sync().await;
        let t = x.t().clone();
        let first = tokio::spawn(async move { t.delete(&id(A)).await });
        until(|| x.posts().iter().any(|p| p.to_string().contains("\"no\":true"))).await;
        assert_eq!(x.t().delete(&id(A)).await, Err(TunnelError::Record(RecordError::NotFound(id(A)))));
        first.await.unwrap().unwrap();
        assert!(x.rec_of(A).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_q11_status_reports_mismatch() {
        let mut x = sx().await;
        x.kmod_files("1.0.2", "1.0.1");
        x.go();
        let s = x.t().kmod();
        assert_eq!(
            s,
            KmodStatus {
                loaded: true,
                available: true,
                loaded_version: Some("1.0.1".into()),
                disk_version: Some("1.0.2".into()),
                restart_needed: true,
            }
        );
    }

    // Финальное ревью I3: NDMS не отвечает — список туннелей спрашивает карту один раз, а не
    // на каждый туннель. Мутация: снимок на туннель → три GET, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_i3_list_one_snapshot_for_all() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
        x.add(B, Backend::NativeWg, 3, "disabled", None, |_| {}).await;
        x.add("t-cccccc", Backend::NativeWg, 4, "disabled", None, |_| {}).await;
        for id in [A, B, "t-cccccc"] {
            x.owned(id, |d, id| record::set_enabled(d, id, false)).await;
        }
        x.go();
        x.sync().await;
        x.f.rule("", Reply::FailList);
        x.w.ndms.ifaces().mark_dirty();
        let gets = x.f.gets("/rci/show/interface");
        let all = x.t().list().await;
        assert_eq!(all.len(), 3);
        assert!(all.iter().all(|v| v.observed.state == State::Error(Reason::NdmsSilent)), "{all:?}");
        assert_eq!(x.f.gets("/rci/show/interface"), gets + 1);
    }

    impl Sx {
        /// Хук, как его пишет скрипт NDMS: в spool (карта и ожидание создания у фасада) и
        /// в приёмник супервизора.
        async fn ndm(&self, h: Hook) {
            let kind = match h.kind {
                HookKind::IfCreated => "ifcreated",
                HookKind::IfDestroyed => "ifdestroyed",
                HookKind::IfLayerChanged => "iflayerchanged",
                HookKind::IfIpChanged => "ifipchanged",
                HookKind::Time => "time",
            };
            let line = format!("type={kind}&id={}&system_name={}&layer={}&level={}&address=&t=0.00\n", h.id, h.system_name, h.layer, h.level);
            let spool = self.d.join("spool").join(crate::ndms::hooks::SPOOL_FILE);
            std::io::Write::write_all(&mut std::fs::OpenOptions::new().append(true).open(spool).unwrap(), line.as_bytes()).unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            self.hooks.send(h).await.unwrap();
            self.sync().await;
        }
    }

    // Решение владельца 21.12 (П1–П5): GET списка интерфейсов на операцию nativewg —
    // создание 0, правка 1, 10 × список туннелей 0, стоп 1, старт 1, снос 1. Первый старт
    // после создания — 2: хук `ifcreated` своей записи делает карту грязной (появление кладёт
    // в карту только список), её снимает предпроверка шага, затем свежая проверка записи.
    // Мутации: П1–П5 по отдельности, без `imported` или без его снятия сносом, свой хук
    // импорта грязнит карту, предпроверка без сверки с картой → GET не те, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_list_gets_per_op_nativewg() {
        let mut x = sx().await;
        // NDMS шлёт `ifcreated` до ответа импорта: свой хук приходит раньше `set_link`.
        let imported = Reply::Imported { created: "Wireguard2", intersects: "" };
        x.f.rule("\"import\"", Reply::Delay(Duration::from_secs(1), Box::new(imported)));
        x.f.rule("\"name\":\"Wireguard2\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"nwg2"}}}"#));
        std::fs::create_dir_all(x.w.sysfs.join("nwg2")).unwrap();
        x.go();
        x.sync().await;
        let ex = |kind, level: &str| Hook { kind, level: level.into(), ..layer("Wireguard2", "nwg2", if level.is_empty() { "" } else { "conf" }, "") };
        let lists = |x: &Sx| x.f.requests().iter().filter(|r| r.method == "GET" && r.path == "/rci/show/interface/").count();
        let g = lists(&x);
        let mut c = sample("new");
        c.backend = Backend::NativeWg;
        let id = x.t().create(c).await.unwrap();
        until(|| x.posts().iter().any(|p| p.to_string().contains("\"import\""))).await;
        x.ndm(ex(HookKind::IfCreated, "")).await;
        until(|| x.rec_of(&id.to_string()).unwrap().link().is_some()).await;
        x.sync().await;
        let create = lists(&x) - g;
        let g = lists(&x);
        x.t().set_enabled(&id, true).await.unwrap();
        until(|| x.ups().contains(&true)).await;
        x.ndm(ex(HookKind::IfLayerChanged, "running")).await;
        let start = lists(&x) - g;
        let g = lists(&x);
        let i = x.rec_of(&id.to_string()).unwrap().interface().clone();
        let e = InterfaceEdit { private_key: None, addresses: i.addresses, mtu: 1380, dns: i.dns, awg: i.awg };
        x.t().edit(&id, TunnelEdit { interface: Some(e), ..TunnelEdit::default() }).await.unwrap();
        x.sync().await;
        let edit = lists(&x) - g;
        let g = lists(&x);
        for _ in 0..10 {
            assert_eq!(x.t().list().await.len(), 1);
        }
        let list = lists(&x) - g;
        let g = lists(&x);
        x.t().set_enabled(&id, false).await.unwrap();
        until(|| x.ups().contains(&false)).await;
        x.ndm(ex(HookKind::IfLayerChanged, "disabled")).await;
        let stop = lists(&x) - g;
        let g = lists(&x);
        x.t().set_enabled(&id, true).await.unwrap();
        until(|| x.ups().iter().filter(|u| **u).count() == 2).await;
        x.ndm(ex(HookKind::IfLayerChanged, "running")).await;
        let restart = lists(&x) - g;
        let g = lists(&x);
        x.t().delete(&id).await.unwrap();
        x.f.drop_iface("Wireguard2");
        x.ndm(ex(HookKind::IfDestroyed, "")).await;
        let delete = lists(&x) - g;
        // Тот же id после сноса — уже чужой (пользователь): засчитанное импорту снято.
        let g = lists(&x);
        x.ndm(ex(HookKind::IfCreated, "")).await;
        let foreign = lists(&x) - g;
        assert_eq!((create, start, edit, list, stop, restart, delete, foreign), (0, 1, 1, 0, 1, 1, 1, 1));
    }

    #[tokio::test(start_paused = true)]
    async fn tunnels_view_observes_each_call() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "disabled", None, |c| c.name = "view".into()).await;
        x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
        x.go();
        x.sync().await;
        assert_eq!(x.state(A).await, State::Stopped);
        x.iface("Wireguard2", &link::description("view", &id(A)), "running");
        x.w.ndms.ifaces().mark_dirty();
        assert_eq!(x.state(A).await, State::External);
        let all = x.t().list().await;
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].id.clone(), all[0].tunnel.name(), all[0].observed.state.clone()), (id(A), "view", State::External));
    }

    // --- События шины (П2, П3, В12) ---

    type Tap = mpsc::UnboundedReceiver<Arc<BusEvent>>;

    fn changed(i: &str) -> BusEvent {
        BusEvent::Core(CoreEvent::TunnelChanged { id: id(i) })
    }

    fn iface_changed(i: &str) -> BusEvent {
        BusEvent::Core(CoreEvent::IfaceChanged { id: i.into(), hook: HookName::IfLayerChanged })
    }

    /// Следующее событие; срок на приостановленных часах — только против зависания теста.
    async fn next(tap: &mut Tap) -> BusEvent {
        let e = tokio::time::timeout(Duration::from_secs(600), tap.recv()).await.expect("события нет");
        BusEvent::clone(&e.unwrap())
    }

    /// Всё, что уже на шине.
    fn drained(tap: &mut Tap) -> Vec<BusEvent> {
        std::iter::from_fn(|| tap.try_recv().ok().map(|e| BusEvent::clone(&e))).collect()
    }

    // R002, П3: `tunnel.deleted` — когда записи на диске уже нет. Мутация: публиковать из
    // `delete_body` до `forget` → запись ещё есть, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnel_events_deleted_after_record_gone() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
        x.go();
        x.sync().await;
        let mut tap = x.w.bus.tap();
        super::super::events::spawn(x.w.store.subscribe(), x.w.bus.clone());
        let t = x.t().clone();
        let job = tokio::spawn(async move { t.delete(&id(A)).await });
        loop {
            if let BusEvent::Core(CoreEvent::TunnelDeleted { id: d }) = next(&mut tap).await {
                assert_eq!(d, id(A));
                assert!(x.w.store.get().tunnels.get(&id(A)).is_none(), "событие до удаления записи");
                break;
            }
        }
        job.await.unwrap().unwrap();
    }

    // R002, П3: неудачное удаление записи не меняет — `tunnel.deleted` нет. Следующее
    // удаление (ребёнка) — граница: до его события удалений не было. Мутация: событие до
    // проверки детей → `TunnelDeleted{B}`, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnel_events_no_deleted_on_failed_delete() {
        let mut x = sx().await;
        x.add(B, Backend::Kernel, 4, "disabled", None, |_| {}).await;
        x.add(A, Backend::Kernel, 3, "disabled", None, |c| c.wan = WanRef::Tunnel(id(B))).await;
        x.go();
        x.sync().await;
        let mut tap = x.w.bus.tap();
        super::super::events::spawn(x.w.store.subscribe(), x.w.bus.clone());
        let r = x.t().delete(&id(B)).await;
        assert!(matches!(r, Err(TunnelError::Record(RecordError::HasChildren { .. }))), "{r:?}");
        x.t().delete(&id(A)).await.unwrap();
        loop {
            match next(&mut tap).await {
                BusEvent::Core(CoreEvent::TunnelDeleted { id: d }) => {
                    assert_eq!(d, id(A));
                    break;
                }
                _ => continue,
            }
        }
        assert!(x.rec_of(B).is_some());
    }

    // Хук любого интерфейса — `iface.changed`; хук интерфейса туннеля — ещё и
    // `tunnel.changed` (и второе — опустение очереди задачи). Мутация: без сравнения
    // `link.ndms == h.id` → `tunnel.changed` на чужой хук, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnel_changed_on_own_hook_and_iface_changed_always() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
        x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
        x.go();
        x.sync().await;
        let mut tap = x.w.bus.tap();
        x.hook(layer("PPPoE0", "ppp0", "link", "running")).await;
        x.hook(layer("Wireguard2", "nwg2", "ipv4", "running")).await;
        x.sync().await;
        // Хук, начало работы задачи, опустение её очереди.
        assert_eq!(drained(&mut tap), [iface_changed("PPPoE0"), iface_changed("Wireguard2"), changed(A), changed(A), changed(A)]);
    }

    // Сверка часов — на шину только `clock.set`, на каждую; список интерфейсов не перечитан.
    // Туннелям с причиной `Dns`/`Ndms` она повод, как любой хук (Р27): здесь таких нет.
    // Мутация: `iface.changed` и по этому хуку → лишнее событие с пустым id, красный.
    #[tokio::test(start_paused = true)]
    async fn clock_set_on_every_time_hook() {
        let mut x = sx().await;
        x.go();
        x.sync().await;
        let mut tap = x.w.bus.tap();
        let gets = x.f.gets("/rci/show/interface");
        for _ in 0..2 {
            x.ndm(Hook { kind: HookKind::Time, ..layer("", "", "", "") }).await;
        }
        x.sync().await;
        let set = BusEvent::Core(CoreEvent::ClockSet {});
        assert_eq!(drained(&mut tap), [set.clone(), set]);
        assert_eq!(x.f.gets("/rci/show/interface"), gets);
    }

    // Событие задаче без смены памяти и записи → ровно два `tunnel.changed` на шине (начало
    // работы и опустение; уведомление задачи → цикл супервизора). Мутация: не слать на
    // опустении → одно, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnel_changed_when_queue_drains_published() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
        x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
        x.go();
        x.sync().await;
        let mut tap = x.w.bus.tap();
        x.t().x.send(&id(A), Event::World).unwrap();
        x.sync().await;
        // Начало работы из простоя и опустение очереди.
        assert_eq!(drained(&mut tap), [changed(A), changed(A)]);
    }

    // Решение о зависимости (C1): «поднят» — включён и интерфейс поднят в NDMS, рукопожатие
    // не ждём. Мутация: `is_up` через `state == Running` → красный.
    #[tokio::test(start_paused = true)]
    async fn tunnels_is_up_ignores_handshake() {
        let mut x = sx().await;
        x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |_| {}).await;
        x.go();
        x.sync().await;
        assert_eq!(x.state(A).await, State::Starting);
        assert!(x.t().is_up(&id(A)).await);
        x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
        assert!(!x.t().is_up(&id(A)).await);
        x.owned(A, |d, id| record::set_enabled(d, id, true)).await;
        assert!(x.t().is_up(&id(A)).await);
        x.w.ndms.ifaces().apply(layer("OpkgTun3", "opkgtun3", "conf", "disabled"));
        assert!(!x.t().is_up(&id(A)).await);
        assert!(!x.t().is_up(&id(B)).await);
    }

    fn fresh_peer() -> Vec<PeerStat> {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        vec![PeerStat { public_key: [0; 32], endpoint: None, last_handshake: Some(now - 5), rx: 0, tx: 0, allowed_ips: vec![] }]
    }

    /// Хук своего интерфейса: на шине `iface.changed`, затем `tunnel.changed` от хука —
    /// состояние читается по его получении; после разбора — ещё два: начало работы задачи и
    /// опустение её очереди. Без `tunnel.changed` от хука их было бы два вместо трёх.
    async fn state_on_changed(x: &Sx, tap: &mut Tap, i: &str, h: Hook) -> State {
        let ndms = h.id.clone();
        x.hook(h).await;
        assert_eq!(next(tap).await, iface_changed(&ndms));
        assert_eq!(next(tap).await, changed(i));
        let st = x.state(i).await;
        x.sync().await;
        assert_eq!(drained(tap), [changed(i), changed(i)]);
        st
    }

    // В12: nativewg `running` — по слою `link` (его ведёт хук NDMS), не по рукопожатию;
    // переход в обе стороны — `tunnel.changed`, и читающий по событию видит новое
    // состояние. Мутации: nativewg по рукопожатию → `running` сразу; событие только на слой
    // `conf` → одно `tunnel.changed` вместо двух; `link_up` как «любой уровень» → после
    // `pending` всё ещё `running`. Красный.
    #[tokio::test(start_paused = true)]
    async fn nativewg_running_follows_link_hook() {
        let mut x = sx().await;
        x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
        x.wg.set("nwg2", fresh_peer());
        x.go();
        x.sync().await;
        assert_eq!(x.state(A).await, State::Starting);
        let mut tap = x.w.bus.tap();
        assert_eq!(state_on_changed(&x, &mut tap, A, layer("Wireguard2", "nwg2", "link", "running")).await, State::Running);
        assert_eq!(state_on_changed(&x, &mut tap, A, layer("Wireguard2", "nwg2", "link", "pending")).await, State::Starting);
    }

    // Пробел до R005: у kernel `running` — по свежему рукопожатию в момент запроса, слой
    // `link` (у OpkgTun он `running` сразу на `up`) не читается; события о переходе нет.
    // Мутация: правило `link_up` и для kernel → `running` до рукопожатия, красный.
    #[tokio::test(start_paused = true)]
    async fn kernel_running_by_handshake_not_by_link() {
        let mut x = sx().await;
        x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |_| {}).await;
        x.go();
        x.sync().await;
        x.hook(layer("OpkgTun3", "opkgtun3", "link", "running")).await;
        x.sync().await;
        assert_eq!(x.state(A).await, State::Starting);
        let mut tap = x.w.bus.tap();
        x.wg.set("opkgtun3", fresh_peer());
        assert_eq!(x.state(A).await, State::Running);
        x.sync().await;
        // R005: событие появится с уведомлением модуля ядра — тогда здесь `tunnel.changed`.
        assert_eq!(drained(&mut tap), []);
    }

    // --- Проверка туннеля (pingcheck B2–B4) ---

    use crate::tunnel::probe::FakeProbe;
    use awgm_proto::check::{CheckEdit, CheckState};

    /// Поднятый туннель `A`, его проба висит.
    async fn sx_probed() -> (Sx, Arc<FakeProbe>) {
        sx_probed_on(Backend::NativeWg, None).await
    }

    async fn sx_probed_on(be: Backend, dev: Option<&str>) -> (Sx, Arc<FakeProbe>) {
        let mut x = sx().await;
        x.add(A, be, 2, "running", dev, |_| {}).await;
        let p = Arc::new(FakeProbe::default());
        x.w.probe = p.clone();
        x.w.ndms.ifaces().snapshot(Duration::MAX).await.unwrap();
        x.go();
        x.sync().await;
        until(|| p.live() == 1).await;
        (x, p)
    }

    // B2. Мутация: `Prober` без `Drop` → проба живёт после остановки, красный.
    #[tokio::test(start_paused = true)]
    async fn stop_during_probe_does_not_wait() {
        let (mut x, p) = sx_probed().await;
        let t0 = Instant::now();
        x.t.take().unwrap().shutdown().await;
        assert!(t0.elapsed() < Duration::from_secs(7), "{:?}", t0.elapsed());
        until(|| p.live() == 0).await;
    }

    // Мутация: без `checks.forget` → красный.
    #[tokio::test(start_paused = true)]
    async fn deleted_tunnel_forgotten() {
        let (x, p) = sx_probed().await;
        // Опущенный даёт запись журнала.
        p.answer(Duration::ZERO, None);
        x.t().edit(&id(A), TunnelEdit { check: Some(CheckEdit { interval_sec: Some(60), ..CheckEdit::default() }), ..TunnelEdit::default() }).await.unwrap();
        until(|| !x.w.checks.log(None, 0).0.is_empty()).await;
        assert!(x.w.checks.view(&id(A)).is_some());
        x.t().delete(&id(A)).await.unwrap();
        assert_eq!((x.w.checks.view(&id(A)), x.w.checks.log(None, 0).0), (None, vec![]));
        tokio::time::sleep(Duration::from_secs(120)).await;
        assert_eq!((p.count(), x.w.checks.view(&id(A))), (2, None));
    }

    // Состояние в ответе — о записи в нём: правку задача разбирает позже ответа на неё. Мутация: книга без
    // сверки записи → прежний период либо причина прежнего сервера, красный.
    #[tokio::test(start_paused = true)]
    async fn view_check_is_of_the_record() {
        for endpoint in [false, true] {
            let (x, p) = sx_probed().await;
            p.answer(Duration::ZERO, Some(awgm_proto::check::CheckCause::NoLink));
            // Висящая проба — по прежнему ответу; новая — с правкой периода.
            let period = |n| TunnelEdit { check: Some(CheckEdit { interval_sec: Some(n), ..CheckEdit::default() }), ..TunnelEdit::default() };
            x.t().edit(&id(A), period(50)).await.unwrap();
            until(|| x.w.checks.log(None, 0).0.len() == 1).await;
            let v = x.t().view(&id(A)).await.unwrap();
            assert_eq!((v.check.state, v.check.last.is_some()), (CheckState::Waiting, true));
            let peer = v.tunnel.peer().clone();
            let e = if endpoint {
                let endpoint = "192.0.2.9:51820".into();
                let (public_key, allowed_ips) = (peer.public_key, peer.allowed_ips);
                let e = record::PeerEdit { public_key, preshared_key: None, endpoint, allowed_ips, persistent_keepalive: peer.persistent_keepalive };
                TunnelEdit { peer: Some(e), ..TunnelEdit::default() }
            } else {
                period(60)
            };
            x.owned(A, move |d, id| record::edit(d, id, e, None)).await;
            let c = x.t().view(&id(A)).await.unwrap().check;
            let want = if endpoint { 50 } else { 60 };
            assert_eq!((c.settings.interval_sec, c.state, c.last), (want, CheckState::Paused, None));
        }
    }

    // B17: модуль, получивший `failed`, застаёт сделанное ядром и новое состояние: сначала команды, потом
    // `tunnel.changed`, потом `tunnel.check`. Мутация: событие до лечения → красный.
    #[tokio::test(start_paused = true)]
    async fn failed_event_after_repair() {
        let (x, p) = sx_probed_on(Backend::Kernel, Some("amneziawg")).await;
        p.answer(Duration::from_secs(1), Some(awgm_proto::check::CheckCause::NoLink));
        // Висящая проба — по прежнему ответу; новая — с правкой периода.
        let e = TunnelEdit { check: Some(CheckEdit { interval_sec: Some(60), ..CheckEdit::default() }), ..TunnelEdit::default() };
        x.t().edit(&id(A), e).await.unwrap();
        let mut tap = x.w.bus.tap();
        let (w, before) = (x.w.clone(), Arc::new(std::sync::Mutex::new(None)));
        let mut early = x.w.bus.tap();
        let seen = before.clone();
        x.rec.rule(
            "listen-port 0",
            Run::Call(Box::new(move || {
                let state = w.checks.view(&id(A)).unwrap().1.state;
                let sent = drained(&mut early).iter().any(|e| matches!(e, BusEvent::Core(CoreEvent::TunnelCheck { .. })));
                *seen.lock().unwrap() = Some((state, sent));
            })),
        );
        let (mut changed, t0) = (false, Instant::now());
        loop {
            assert!(t0.elapsed() < Duration::from_secs(600), "`tunnel.check` нет");
            match next(&mut tap).await {
                BusEvent::Core(CoreEvent::TunnelChanged { .. }) => changed = x.w.checks.view(&id(A)).unwrap().1.state == CheckState::Down,
                BusEvent::Core(CoreEvent::TunnelCheck { id: i, state }) => {
                    assert_eq!((i, state), (id(A), awgm_proto::check::CheckEvent::Failed));
                    break;
                }
                _ => {}
            }
        }
        assert!(changed, "`tunnel.changed` с новым состоянием — раньше");
        assert_eq!(*before.lock().unwrap(), Some((CheckState::Waiting, false)));
    }
}
