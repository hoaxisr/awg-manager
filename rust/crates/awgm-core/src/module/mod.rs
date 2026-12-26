//! Модули ядра: реестр установленных (манифесты, состояние, pid процессов), действия и список.
//! Процесс модуля, сроки и коды выхода ведёт задача-владелец (`sup.rs`); здесь — то, что
//! читают `core.sock` (опознание по pid) и HTTP (список, действия).

pub mod disk;
pub mod exclusive;
pub mod install;
pub(crate) mod orphan;
pub mod ports;
pub mod proxy;
pub mod publications;
mod sup;

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use awgm_proto::CONTRACT;
use awgm_proto::events::{Dep, ModuleState};
use awgm_proto::manifest::{Foreign, Manifest};
use awgm_proto::name::ModuleName;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::bus::{Bus, Event, Resource};
use crate::log;
use crate::tunnel::supervisor::Tunnels;
use sup::Cmd;
#[cfg(test)]
pub(crate) use awgm_devkit::fifo as mkfifo;
#[cfg(test)]
pub(crate) use sup::tests::{hold as hold_clock, module as test_module};

/// Откуда модуль.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Каталог модулей (`disk`).
    Disk,
    /// `serve --module` dev-сборки.
    #[cfg(feature = "dev")]
    Flag,
}

/// Установленный модуль: манифест и каталог распакованного архива.
#[derive(Debug, Clone)]
pub struct Installed {
    pub manifest: Arc<Manifest>,
    pub dir: PathBuf,
    pub source: Source,
    /// От прежней версии остался один манифест (П9): запускать нечего.
    pub bare: bool,
}

/// Модуль установлен, но файлы его негодны (B14): в списке он `failed` с этой причиной.
#[derive(Debug, Clone)]
pub struct Broken {
    pub name: ModuleName,
    /// `None` — манифест не прочитан.
    pub version: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub enum Found {
    Ok(Installed),
    Broken(Broken),
    /// Сторонний под другой контракт, манифест целиком не разобрать (Q11): в списке он `outdated`.
    Foreign(Foreign),
}

impl Found {
    pub fn name(&self) -> &ModuleName {
        match self {
            Found::Ok(i) => &i.manifest.name,
            Found::Broken(b) => &b.name,
            Found::Foreign(f) => &f.name,
        }
    }

    /// `None` — файлы повреждены или контракт чужой.
    fn installed(&self) -> Option<&Installed> {
        if let Found::Ok(i) = self { Some(i) } else { None }
    }

    /// Хук удаления запустить нечем.
    fn hookless(&self) -> bool {
        self.installed().is_none_or(|i| i.bare)
    }

    /// `None` — не прочитана.
    fn version(&self) -> Option<&str> {
        match self {
            Found::Ok(i) => Some(&i.manifest.version),
            Found::Broken(b) => b.version.as_deref(),
            Found::Foreign(f) => f.version.as_deref(),
        }
    }

    /// Чем негоден; у исправного — `None`.
    fn reason(&self) -> Option<String> {
        match self {
            Found::Ok(_) => None,
            Found::Broken(b) => Some(b.reason.clone()),
            Found::Foreign(_) => Some(wrong_contract()),
        }
    }
}

const NO_KMOD: &str = "компоненту нужен модуль ядра роутера: это не поддерживается";

/// Причина `outdated` стороннего модуля (Q11).
pub(crate) fn wrong_contract() -> String {
    format!("нужна версия компонента для контракта {CONTRACT}")
}

/// Установленные модули: одна карта на надзор и право группы. Замок не держится через `await`;
/// под ним берутся замки `Shared`, владельцев и шины, но не наоборот.
#[derive(Clone)]
pub struct Registry(Arc<Mutex<Reg>>);

struct Reg {
    /// По имени: порядок списка.
    slots: BTreeMap<ModuleName, Arc<Slot>>,
    /// `Modules::shutdown` вызван: новых записей нет.
    closed: bool,
}

impl Registry {
    /// Одно имя дважды — отказ: у двух модулей был бы один сокет.
    pub fn new(found: Vec<Found>) -> Result<Registry, String> {
        let mut slots = BTreeMap::new();
        for f in found {
            let s = Slot::new(f);
            if let Some(old) = slots.insert(s.name().clone(), Arc::new(s)) {
                return Err(format!("модуль {} задан дважды", old.name()));
            }
        }
        Ok(Registry(Arc::new(Mutex::new(Reg { slots, closed: false }))))
    }

    /// Манифест модуля с годными файлами.
    pub fn manifest(&self, name: &str) -> Option<Arc<Manifest>> {
        Some(self.slot(name)?.found.installed()?.manifest.clone())
    }

    fn slot(&self, name: &str) -> Option<Arc<Slot>> {
        self.lock().slots.values().find(|s| s.name().as_str() == name).cloned()
    }

    fn slots(&self) -> Vec<Arc<Slot>> {
        self.lock().slots.values().cloned().collect()
    }

    fn lock(&self) -> MutexGuard<'_, Reg> {
        lock(&self.0)
    }

    #[cfg(test)]
    pub(crate) fn of(mods: Vec<Installed>) -> Registry {
        Registry::new(mods.into_iter().map(Found::Ok).collect()).unwrap()
    }
}

/// Каталоги модулей: `run` — сокеты и рабочие каталоги (`/var/run/awgm-core`), `data` —
/// файлы данных (`<data-dir>/modules`, общий с модулем ядра, В11). `fetch` — бинарь `awgm-fetch`:
/// модулю и установщику один и тот же.
pub struct Paths {
    pub run: PathBuf,
    pub data: PathBuf,
    pub fetch: PathBuf,
}

/// Сокет модуля `mod-<имя>.sock` в каталоге `run`: его слушает модуль, туда ходит прокси.
pub fn sock_path(run: &Path, name: &ModuleName) -> PathBuf {
    run.join(awgm_proto::module_sock_file(name))
}

/// Строка списка модулей (`GET /api/modules`, В9).
#[derive(Debug, Clone)]
pub struct ModuleInfo {
    pub name: ModuleName,
    /// `None` — файлы повреждены или манифест чужого контракта.
    pub manifest: Option<Arc<Manifest>>,
    pub version: Option<String>,
    pub source: Source,
    pub state: ModuleState,
    pub reason: Option<String>,
    pub waiting_for: Option<Dep>,
    pub stderr_tail: Vec<String>,
    /// «Запустить» применимо (F3): `stopped`/`failed` и ожидание по `/blocked`; ожидание
    /// `requires.modules` — нет (П16).
    pub startable: bool,
    /// Хук удаления запустить нечем: удаление обойдётся без него.
    pub hookless: bool,
    /// Каталог версии стороннего, годного ядру: в его `ui/` — вход страницы (panel B25).
    pub pages: Option<PathBuf>,
}

impl ModuleInfo {
    /// Файлы повреждены (B14); чужой контракт — не порча.
    pub fn broken(&self) -> bool {
        self.manifest.is_none() && self.state == ModuleState::Failed
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReadyError {
    /// Модуль собран не с этой версией ядра, сторонний — не с этим контрактом (MODULES.md §4): 409 `version_mismatch`.
    VersionMismatch,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ActionError {
    NotFound,
    Conflict(ModuleState),
    /// Прежний процесс держит замок и не снялся; готовая причина.
    Prior(ModuleState, String),
    /// Модули остановлены (`shutdown`).
    Closed,
    /// Отказ системы: файл данных не удалён; не проверить, жив ли прежний процесс.
    Io(String),
}

/// Чем не удался хук удаления (`Claim::hook`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookError {
    /// Причина — для панели: последняя строка `E ` хука, иначе код, сигнал, срок или отказ
    /// запуска.
    Failed(String),
    /// Ядро останавливается.
    Closed,
}

/// То, что видят читатели реестра; пишет только задача-владелец модуля, `claimed` — `Claim`.
pub(crate) struct Shared {
    state: ModuleState,
    reason: Option<String>,
    waiting_for: Option<Dep>,
    startable: bool,
    tail: VecDeque<String>,
    pid: Option<i32>,
    /// Модуль занят (`Modules::claim`): владелец его не запускает.
    claimed: bool,
}

impl Shared {
    fn new(pid: Option<i32>) -> Shared {
        Shared { state: ModuleState::Stopped, reason: None, waiting_for: None, startable: false, tail: VecDeque::new(), pid, claimed: false }
    }
}

pub(crate) struct Slot {
    /// Не `Ok` — состояние всегда `failed` или `outdated`, владелец (`sup::broken`) только снимает
    /// процесс прежнего ядра.
    found: Found,
    sh: Mutex<Shared>,
}

impl Slot {
    fn new(f: Found) -> Slot {
        let state = match &f {
            Found::Ok(_) => ModuleState::Stopped,
            Found::Broken(_) => ModuleState::Failed,
            Found::Foreign(_) => ModuleState::Outdated,
        };
        let sh = Shared { state, reason: f.reason(), ..Shared::new(None) };
        Slot { found: f, sh: Mutex::new(sh) }
    }

    fn name(&self) -> &ModuleName {
        self.found.name()
    }

    fn state(&self) -> ModuleState {
        lock(&self.sh).state
    }

    /// Повреждённый — причиной в журнал.
    fn log_broken(&self) {
        if let Found::Broken(b) = &self.found {
            log::error(format_args!("модуль {}: {}", b.name, lock(&self.sh).reason.as_deref().unwrap_or_default()));
        }
    }
}

/// Модуль отпущен: состояние прежнее, а «Запустить» снова применимо.
fn released() -> Event {
    Event::Invalidated { resource: Resource::Modules.into(), reason: "released".to_owned() }
}

/// Замок не держится через `await`; отравление — паника в коротком участке, данные годны.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone)]
pub struct Modules {
    x: Arc<Inner>,
}

struct Inner {
    reg: Registry,
    /// Задачи-владельцы; меняется только под замком `reg`. Не в `Registry`: его держит и сам
    /// владелец, и конец всех `Modules` не закрыл бы его очередь.
    hands: Mutex<BTreeMap<ModuleName, Hand>>,
    /// `None` — реестр без процессов (тесты).
    env: Option<Env>,
}

/// Владелец модуля: очередь и задача.
struct Hand {
    tx: mpsc::UnboundedSender<Cmd>,
    task: JoinHandle<()>,
}

/// Окружение владельца.
struct Env {
    paths: Arc<Paths>,
    bus: Bus,
    /// `None` — зависимость `tunnel` не выполнена.
    tunnels: Option<Tunnels>,
    boot: Boot,
}

impl Env {
    /// Задача-владелец записи; начинает, когда прежний владелец этого имени (`old`) кончен: файлы
    /// сокета и замка у них общие.
    fn owner(&self, slot: &Arc<Slot>, reg: &Registry, old: Option<Hand>) -> Hand {
        let (tx, rx) = mpsc::unbounded_channel();
        let (me, reg) = (slot.clone(), reg.clone());
        let ended = async move {
            if let Some(h) = old {
                let _ = h.tx.send(Cmd::Shutdown);
                let _ = h.task.await;
            }
        };
        let task = match slot.found.installed() {
            Some(i) => {
                let o = sup::Owner::new(i.clone(), me, reg, self, rx);
                tokio::spawn(async move {
                    ended.await;
                    o.run().await;
                })
            }
            None => {
                let (paths, bus) = (self.paths.clone(), self.bus.clone());
                tokio::spawn(async move {
                    ended.await;
                    sup::broken(me, reg, paths, bus, rx).await;
                })
            }
        };
        Hand { tx, task }
    }
}

/// Запускать ли модули.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Boot {
    Run,
    /// Никогда — ни на старте, ни по просьбе, ни по событию (`awgm-core cleanup`). Процесс прежнего
    /// ядра снимается, занять модуль и выполнить хук удаления можно.
    Held,
}

/// Записи реестра — через `adopt`: задача-владелец на каждый модуль, запуск — в ней.
pub fn spawn(reg: Registry, paths: Paths, bus: Bus, tunnels: Option<Tunnels>, boot: Boot) -> Modules {
    let env = Env { paths: Arc::new(paths), bus, tunnels, boot };
    let m = Modules { x: Arc::new(Inner { reg, hands: Mutex::default(), env: Some(env) }) };
    for s in m.x.reg.slots() {
        // Отказа нет: имя в реестре одно, `shutdown` звать ещё некому.
        let _ = m.adopt(s.found.clone());
    }
    m
}

impl Modules {
    /// Новая запись и владелец; годный модуль стартует. Имя занято — `Conflict`, после `shutdown`
    /// — `Closed`. Проверка «закрыт», запись и её очередь — под одним замком: `shutdown` либо
    /// увидит владельца, либо не даст ему появиться. `tap` шины берётся здесь, до возврата:
    /// события после него владелец не пропустит.
    pub fn adopt(&self, f: Found) -> Result<(), ActionError> {
        let Some(env) = &self.x.env else { return Err(ActionError::Closed) };
        let slot = Arc::new(Slot::new(f));
        {
            let mut r = self.x.reg.lock();
            if r.closed {
                return Err(ActionError::Closed);
            }
            let mut hands = lock(&self.x.hands);
            // Запись без владельца — из `spawn`: он её сейчас и получает.
            if let Some(old) = r.slots.get(slot.name())
                && hands.contains_key(slot.name())
            {
                return Err(ActionError::Conflict(old.state()));
            }
            hands.insert(slot.name().clone(), env.owner(&slot, &self.x.reg, None));
            r.slots.insert(slot.name().clone(), slot.clone());
        }
        slot.log_broken();
        env.bus.publish(Event::Invalidated { resource: Resource::Modules.into(), reason: "added".to_owned() });
        Ok(())
    }

    pub fn manifest(&self, name: &str) -> Option<Arc<Manifest>> {
        self.x.reg.manifest(name)
    }

    /// Пути, доступные без входа (ADR-0024 п.4), — из манифестов модулей с годными файлами.
    pub fn public_paths(&self) -> Vec<String> {
        self.x.reg.slots().iter().filter_map(|s| s.found.installed()).flat_map(|i| i.manifest.public.iter().cloned()).collect()
    }

    /// Чьи `ui/` отдавать (`Ui::serve`): годные этому ядру (B2), по алфавиту; у стороннего — версия, не прочитана
    /// она — отдавать нечего. По манифесту, а не по состоянию: `outdated` владелец ставит позже.
    pub fn live_ui(&self) -> Vec<(ModuleName, Option<String>)> {
        let of = |s: &Arc<Slot>| match s.name().is_third_party() {
            true => Some((s.name().clone(), Some(s.found.version()?.to_owned()))),
            false => Some((s.name().clone(), None)),
        };
        let fits = |s: &&Arc<Slot>| match &s.found {
            Found::Ok(i) => i.manifest.compatible(crate::VERSION),
            Found::Broken(_) => true,
            Found::Foreign(_) => false,
        };
        self.x.reg.slots().iter().filter(fits).filter_map(of).collect()
    }

    /// pid процесса модуля, запущенного ядром; `None` — не запущен. Владелец снимает pid под
    /// тем же замком, что и подбирает процесс: повторно выданный номер опознание не пройдёт.
    /// Есть в реестре, и повреждённый тоже.
    pub fn has(&self, name: &ModuleName) -> bool {
        self.x.reg.slot(name.as_str()).is_some()
    }

    pub fn pid(&self, name: &str) -> Option<i32> {
        self.x.reg.slot(name).and_then(|s| lock(&s.sh).pid)
    }

    pub fn list(&self) -> Vec<ModuleInfo> {
        self.x
            .reg
            .slots()
            .iter()
            .map(|s| {
                let sh = lock(&s.sh);
                ModuleInfo {
                    name: s.name().clone(),
                    manifest: s.found.installed().map(|i| i.manifest.clone()),
                    version: s.found.version().map(str::to_owned),
                    source: s.found.installed().map_or(Source::Disk, |i| i.source),
                    state: sh.state,
                    reason: sh.reason.clone(),
                    waiting_for: sh.waiting_for.clone(),
                    stderr_tail: sh.tail.iter().cloned().collect(),
                    // Процесс при `startable` — только хук, брошенный вызвавшим.
                    startable: sh.startable && !sh.claimed && sh.pid.is_none(),
                    hookless: s.found.hookless(),
                    pages: s
                        .found
                        .installed()
                        // Вне каталога модулей (`serve --module`) раздача версию не найдёт.
                        .filter(|i| s.name().is_third_party() && i.source == Source::Disk && i.manifest.compatible(crate::VERSION))
                        .map(|i| i.dir.with_file_name(&i.manifest.version)),
                }
            })
            .collect()
    }

    pub fn state(&self, name: &str) -> Option<ModuleState> {
        self.x.reg.slot(name).map(|s| s.state())
    }

    /// Путь `mod-<имя>.sock`.
    pub fn sock(&self, name: &str) -> Option<PathBuf> {
        let s = self.x.reg.slot(name)?;
        Some(sock_path(&self.x.env.as_ref()?.paths.run, s.name()))
    }

    /// `AWGM_RUN_DIR` модуля; `None` — реестр без процессов (тесты).
    pub fn run_dir(&self, name: &ModuleName) -> Option<PathBuf> {
        Some(sup::run_path(&self.x.env.as_ref()?.paths, name))
    }

    fn tx(&self, name: &str) -> Option<mpsc::UnboundedSender<Cmd>> {
        lock(&self.x.hands).iter().find(|(n, _)| n.as_str() == name).map(|(_, h)| h.tx.clone())
    }

    /// Команда владельцу и его ответ; владельца нет — остановлены, `Closed`.
    async fn act(&self, name: &str, cmd: fn(oneshot::Sender<Result<(), ActionError>>) -> Cmd) -> Result<(), ActionError> {
        let Some(owner) = self.tx(name) else {
            return Err(if self.x.reg.slot(name).is_some() { ActionError::Closed } else { ActionError::NotFound });
        };
        let (tx, rx) = oneshot::channel();
        if owner.send(cmd(tx)).is_err() {
            return Err(ActionError::Closed);
        }
        rx.await.unwrap_or(Err(ActionError::Closed))
    }

    /// «Запустить»: `stopped`/`failed`, ожидание по `/blocked`. Ожидание `requires.modules` —
    /// `Conflict` (П16).
    pub async fn start(&self, name: &str) -> Result<(), ActionError> {
        self.act(name, Cmd::Start).await
    }

    /// «Остановить»: из `starting`, `running`, `waiting`; возврат — когда процесса уже нет.
    /// Перезапуск ядра остановку не помнит.
    pub async fn stop(&self, name: &str) -> Result<(), ActionError> {
        self.act(name, Cmd::Stop).await
    }

    /// «Сбросить настройки модуля»: только без процесса; удаляет `<имя>.json`, состояние не
    /// меняется.
    pub async fn reset(&self, name: &str) -> Result<(), ActionError> {
        self.act(name, Cmd::Reset).await
    }

    /// Остановить и занять: пока `Claim` жив, модуль не запускают ни «Запустить», ни событие, и
    /// настройки не сбрасывают. Ответ — когда процесса нет. Занят уже — `Conflict`; процесс прежнего
    /// ядра не снялся — `Prior`, не проверить его — `Io`; после `shutdown` — `Closed`. Отмена:
    /// начатая остановка доводится до конца, модуль свободен и остаётся `stopped`.
    pub async fn claim(&self, name: &str) -> Result<Claim, ActionError> {
        let claim = {
            let r = self.x.reg.lock();
            let slot = r.slots.values().find(|s| s.name().as_str() == name).ok_or(ActionError::NotFound)?;
            if r.closed {
                return Err(ActionError::Closed);
            }
            let mut sh = lock(&slot.sh);
            if sh.claimed {
                return Err(ActionError::Conflict(sh.state));
            }
            sh.claimed = true;
            // До ожидания: брошенное будущее отпускает модуль само.
            Claim { m: self.clone(), slot: slot.clone(), retired: false }
        };
        self.act(name, Cmd::Claim).await?;
        // Остановка ядра, начатая за время ожидания: дальше занявшему делать нечего.
        if self.x.reg.lock().closed { Err(ActionError::Closed) } else { Ok(claim) }
    }

    /// Остановка всех модулей одновременно; ожидание зависимостей и запуск по событию
    /// прекращаются, новых модулей нет (`adopt` — `Closed`). Команда уходит владельцам в момент
    /// вызова, ожидание — в возвращённом будущем: вызвавший до закрытия шины знает, что
    /// `Shutdown` в очереди раньше любого выхода модуля, вызванного концом потока событий.
    pub fn shutdown(self) -> impl Future<Output = ()> {
        let hands = {
            let mut r = self.x.reg.lock();
            r.closed = true;
            std::mem::take(&mut *lock(&self.x.hands))
        };
        for h in hands.values() {
            let _ = h.tx.send(Cmd::Shutdown);
        }
        async move {
            for h in hands.into_values() {
                let _ = h.task.await;
            }
        }
    }

    /// `POST /ready`: версия модуля — версия ядра (выпуск один), у стороннего сверяется номер
    /// контракта (Q11); переход `starting → running` сделан к возврату.
    pub async fn ready(&self, name: &ModuleName, version: &str, contract: u32) -> Result<(), ReadyError> {
        let fits = if name.is_third_party() { contract == CONTRACT } else { version == crate::VERSION };
        if !fits {
            return Err(ReadyError::VersionMismatch);
        }
        let Some(tx) = self.tx(name.as_str()) else { return Ok(()) };
        let (ack, done) = oneshot::channel();
        if tx.send(Cmd::Ready(ack)).is_ok() {
            let _ = done.await;
        }
        Ok(())
    }

    /// `POST /blocked`: ожидание зависимости регистрируется сейчас (П7) и сделано к возврату:
    /// модуль выходит с 69 сразу после 204, и выход не должен обогнать регистрацию.
    /// Состояние зависимости читает владелец.
    pub async fn blocked(&self, name: &ModuleName, dep: Dep) {
        let Some(tx) = self.tx(name.as_str()) else { return };
        let (ack, done) = oneshot::channel();
        if tx.send(Cmd::Blocked(dep, ack)).is_ok() {
            let _ = done.await;
        }
    }

    /// Владельцы разобрали всё, что пришло до вызова, включая проверки туннелей в полёте.
    #[cfg(test)]
    pub(crate) async fn sync(&self) {
        let txs: Vec<_> = lock(&self.x.hands).values().map(|h| h.tx.clone()).collect();
        for tx in txs {
            let (ack, done) = oneshot::channel();
            if tx.send(Cmd::Sync(ack)).is_ok() {
                let _ = done.await;
            }
        }
    }

    /// Владелец `name` не берёт событий, пока отправитель не отпущен (или брошен).
    #[cfg(test)]
    pub(crate) fn hold(&self, name: &str) -> oneshot::Sender<()> {
        let (tx, rx) = oneshot::channel();
        let _ = self.tx(name).unwrap().send(Cmd::Hold(rx));
        tx
    }

    /// Реестр, чей владелец не кончается: процесс модуля пережил SIGKILL (завис в ядре ОС).
    #[cfg(test)]
    pub(crate) fn stuck() -> Modules {
        let m = Modules::fixed(Vec::new());
        let hand = Hand { tx: mpsc::unbounded_channel().0, task: tokio::spawn(std::future::pending()) };
        lock(&m.x.hands).insert("stuck".parse().unwrap(), hand);
        m
    }

    /// Реестр без процессов: манифесты и заданные pid. Тесты `coresock_*`.
    #[cfg(test)]
    pub(crate) fn fixed(mods: Vec<(Installed, Option<i32>)>) -> Modules {
        let (installed, pids): (Vec<_>, Vec<_>) = mods.into_iter().map(|(i, pid)| { let n = i.manifest.name.clone(); (i, (n, pid)) }).unzip();
        let reg = Registry::of(installed);
        for (name, pid) in pids {
            lock(&reg.slot(name.as_str()).unwrap().sh).pid = pid;
        }
        Modules { x: Arc::new(Inner { reg, hands: Mutex::default(), env: None }) }
    }
}

/// Занятый модуль (`Modules::claim`): процесса нет и без `hook` не будет. Брошен — модуль
/// свободен и остаётся остановленным, панель узнаёт об этом инвалидацией `modules`. О самом
/// занятии публикует вызвавший — вместе с началом своей операции.
pub struct Claim {
    m: Modules,
    slot: Arc<Slot>,
    /// Этой записи в реестре уже нет: владелец доживает занятым и ничего не запустит.
    retired: bool,
}

impl Claim {
    /// Хук удаления (MODULES.md §4): `bin uninstall`, срок `HOOK_BOUND`, код 0 — `Ok`. Отмена
    /// хук не прерывает: он идёт под надзором владельца до конца или срока, до тех пор модуль
    /// не запустить; повторный вызов ждёт его же, `claim` и `retire` — снимают. Запустить
    /// нечем (`ModuleInfo::hookless`) — `Ok` и строка `W`.
    pub async fn hook(&self) -> Result<(), HookError> {
        if self.m.x.reg.lock().closed {
            return Err(HookError::Closed);
        }
        // Владельца нет или он кончился, не ответив, — ядро останавливается.
        let owner = self.m.tx(self.slot.name().as_str()).ok_or(HookError::Closed)?;
        let (tx, rx) = oneshot::channel();
        let _ = owner.send(Cmd::Hook(tx));
        rx.await.unwrap_or(Err(HookError::Closed))
    }

    /// Запись заменена одной операцией (П5), имя в `f` то же: ни список, ни право группы не видят
    /// модуль отсутствующим. Новый владелец запускает модуль, как при старте ядра. После
    /// `shutdown` — `Closed`, запись прежняя.
    pub async fn replace(mut self, f: Found) -> Result<(), ActionError> {
        let x = self.m.x.clone();
        // Записи без окружения занять нельзя: `claim` ждёт владельца.
        let Some(env) = &x.env else { return Err(ActionError::Closed) };
        let slot = Arc::new(Slot::new(f));
        {
            let mut r = x.reg.lock();
            if r.closed {
                return Err(ActionError::Closed);
            }
            let mut hands = lock(&x.hands);
            let old = hands.remove(slot.name());
            hands.insert(slot.name().clone(), env.owner(&slot, &x.reg, old));
            r.slots.insert(slot.name().clone(), slot.clone());
            self.retired = true;
        }
        slot.log_broken();
        env.bus.publish(Event::Invalidated { resource: Resource::Modules.into(), reason: "replaced".to_owned() });
        Ok(())
    }

    /// Модуля больше нет: владелец кончен, имя свободно. Право группы и файлы — дело
    /// вызвавшего. После `shutdown` — `Closed`, запись остаётся. Запись убирается одним
    /// участком после того, как процесса нет: до него отмена оставляет модуль установленным и
    /// свободным, после — ничего не меняет. Файлы сокета и замка прежний владелец больше не
    /// трогает — они уже могут быть у новой записи с тем же именем.
    pub async fn retire(mut self) -> Result<(), ActionError> {
        // Хук, брошенный вызвавшим.
        self.m.act(self.slot.name().as_str(), Cmd::Claim).await?;
        let x = self.m.x.clone();
        let hand = {
            let mut r = x.reg.lock();
            if r.closed {
                return Err(ActionError::Closed);
            }
            r.slots.remove(self.slot.name());
            self.retired = true;
            lock(&x.hands).remove(self.slot.name())
        };
        if let Some(env) = &x.env {
            env.bus.publish(Event::Invalidated { resource: Resource::Modules.into(), reason: "removed".to_owned() });
        }
        if let Some(h) = hand {
            let _ = h.tx.send(Cmd::Shutdown);
            let _ = h.task.await;
        }
        Ok(())
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if !self.retired {
            lock(&self.slot.sh).claimed = false;
            if let Some(env) = &self.m.x.env {
                env.bus.publish(released());
            }
        }
    }
}
