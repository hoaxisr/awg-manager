//! Модули ядра: реестр установленных (манифесты, состояние, pid процессов), действия и список.
//! Процесс модуля, сроки и коды выхода ведёт задача-владелец (`sup.rs`); здесь — то, что
//! читают `core.sock` (опознание по pid) и HTTP (список, действия).

pub mod exclusive;
mod orphan;
pub mod proxy;
mod sup;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use awgm_proto::events::{Dep, ModuleState};
use awgm_proto::manifest::Manifest;
use awgm_proto::name::ModuleName;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::bus::Bus;
use crate::tunnel::supervisor::Tunnels;
use sup::Cmd;
#[cfg(test)]
pub(crate) use sup::tests::module as test_module;

/// Установленный модуль: манифест и каталог распакованного архива.
pub struct Installed {
    pub manifest: Arc<Manifest>,
    pub dir: PathBuf,
}

/// Каталоги модулей: `run` — сокеты и рабочие каталоги (`/var/run/awgm-core`), `data` —
/// файлы данных (`<data-dir>/modules`, общий с модулем ядра, В11).
pub struct Paths {
    pub run: PathBuf,
    pub data: PathBuf,
}

/// Сокет модуля `mod-<имя>.sock` в каталоге `run`: его слушает модуль, туда ходит прокси.
pub fn sock_path(run: &Path, name: &ModuleName) -> PathBuf {
    run.join(awgm_proto::module_sock_file(name))
}

/// Строка списка модулей (`GET /api/modules`, В9).
#[derive(Debug, Clone)]
pub struct ModuleInfo {
    pub manifest: Arc<Manifest>,
    pub state: ModuleState,
    pub reason: Option<String>,
    pub waiting_for: Option<Dep>,
    pub stderr_tail: Vec<String>,
    /// «Запустить» применимо (F3): `stopped`/`failed` и ожидание по `/blocked`; ожидание
    /// `requires.modules` — нет (П16).
    pub startable: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReadyError {
    /// Модуль собран не с этой версией ядра (MODULES.md §4): 409 `version_mismatch`.
    VersionMismatch,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ActionError {
    NotFound,
    Conflict(ModuleState),
    /// Модули остановлены (`shutdown`).
    Closed,
    /// Файл данных не удалён.
    Io(String),
}

/// То, что видят читатели реестра; пишет только задача-владелец модуля.
pub(crate) struct Shared {
    state: ModuleState,
    reason: Option<String>,
    waiting_for: Option<Dep>,
    startable: bool,
    tail: VecDeque<String>,
    pid: Option<i32>,
}

impl Shared {
    fn new(pid: Option<i32>) -> Shared {
        Shared { state: ModuleState::Stopped, reason: None, waiting_for: None, startable: false, tail: VecDeque::new(), pid }
    }
}

pub(crate) struct Slot {
    installed: Installed,
    sock: PathBuf,
    sh: Mutex<Shared>,
}

/// Замок не держится через `await`; отравление — паника в коротком участке, данные годны.
fn lock(m: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone)]
pub struct Modules {
    x: Arc<Inner>,
}

struct Inner {
    /// По имени: порядок списка.
    slots: Arc<[Slot]>,
    /// Очереди задач-владельцев, по индексу `slots`; `None` — реестр без процессов (тесты).
    txs: Vec<Option<mpsc::UnboundedSender<Cmd>>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

/// Задача-владелец на каждый модуль; запуск — в ней. `tap` шины берётся здесь, до возврата:
/// события после `spawn` владелец не пропустит.
pub fn spawn(mut installed: Vec<Installed>, paths: Paths, bus: Bus, tunnels: Tunnels) -> Modules {
    installed.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
    let slots: Arc<[Slot]> = installed
        .into_iter()
        .map(|i| {
            let sock = sock_path(&paths.run, &i.manifest.name);
            Slot { installed: i, sock, sh: Mutex::new(Shared::new(None)) }
        })
        .collect();
    let paths = Arc::new(paths);
    let mut txs = Vec::with_capacity(slots.len());
    let mut tasks = Vec::with_capacity(slots.len());
    for me in 0..slots.len() {
        let (tx, rx) = mpsc::unbounded_channel();
        txs.push(Some(tx));
        let owner = sup::Owner::new(me, slots.clone(), paths.clone(), bus.clone(), tunnels.clone(), rx, bus.tap());
        tasks.push(tokio::spawn(owner.run()));
    }
    Modules { x: Arc::new(Inner { slots, txs, tasks: Mutex::new(tasks) }) }
}

impl Modules {
    fn find(&self, name: &str) -> Option<usize> {
        self.x.slots.iter().position(|s| s.installed.manifest.name.as_str() == name)
    }

    fn slot(&self, name: &str) -> Option<&Slot> {
        self.find(name).map(|i| &self.x.slots[i])
    }

    pub fn manifest(&self, name: &str) -> Option<Arc<Manifest>> {
        self.slot(name).map(|s| s.installed.manifest.clone())
    }

    /// pid процесса модуля, запущенного ядром; `None` — не запущен. Владелец снимает pid под
    /// тем же замком, что и подбирает процесс: повторно выданный номер опознание не пройдёт.
    pub fn pid(&self, name: &str) -> Option<i32> {
        self.slot(name).and_then(|s| lock(&s.sh).pid)
    }

    pub fn list(&self) -> Vec<ModuleInfo> {
        self.x
            .slots
            .iter()
            .map(|s| {
                let sh = lock(&s.sh);
                ModuleInfo {
                    manifest: s.installed.manifest.clone(),
                    state: sh.state,
                    reason: sh.reason.clone(),
                    waiting_for: sh.waiting_for.clone(),
                    stderr_tail: sh.tail.iter().cloned().collect(),
                    startable: sh.startable,
                }
            })
            .collect()
    }

    pub fn state(&self, name: &str) -> Option<ModuleState> {
        self.slot(name).map(|s| lock(&s.sh).state)
    }

    /// Путь `mod-<имя>.sock`.
    pub fn sock(&self, name: &str) -> Option<PathBuf> {
        self.slot(name).map(|s| s.sock.clone())
    }

    /// Команда владельцу и его ответ; владельца нет (остановлены) — `Closed`.
    async fn act(&self, name: &str, cmd: fn(oneshot::Sender<Result<(), ActionError>>) -> Cmd) -> Result<(), ActionError> {
        let i = self.find(name).ok_or(ActionError::NotFound)?;
        let (tx, rx) = oneshot::channel();
        let sent = self.x.txs[i].as_ref().is_some_and(|t| t.send(cmd(tx)).is_ok());
        if !sent {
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

    /// Остановка всех модулей одновременно; ожидание зависимостей и запуск по событию
    /// прекращаются. Команда уходит владельцам в момент вызова, ожидание — в возвращённом
    /// будущем: вызвавший до закрытия шины знает, что `Shutdown` в очереди раньше любого
    /// выхода модуля, вызванного концом потока событий.
    pub fn shutdown(self) -> impl Future<Output = ()> {
        for tx in self.x.txs.iter().flatten() {
            let _ = tx.send(Cmd::Shutdown);
        }
        let tasks = std::mem::take(&mut *self.x.tasks.lock().unwrap_or_else(PoisonError::into_inner));
        async move {
            for t in tasks {
                let _ = t.await;
            }
        }
    }

    /// `POST /ready`: версия модуля — версия ядра (выпуск один); переход `starting → running`
    /// сделан к возврату.
    pub async fn ready(&self, name: &ModuleName, version: &str) -> Result<(), ReadyError> {
        if version != crate::VERSION {
            return Err(ReadyError::VersionMismatch);
        }
        let Some(tx) = self.find(name.as_str()).and_then(|i| self.x.txs[i].as_ref()) else { return Ok(()) };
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
        let Some(tx) = self.find(name.as_str()).and_then(|i| self.x.txs[i].as_ref()) else { return };
        let (ack, done) = oneshot::channel();
        if tx.send(Cmd::Blocked(dep, ack)).is_ok() {
            let _ = done.await;
        }
    }

    /// Владельцы разобрали всё, что пришло до вызова, включая проверки туннелей в полёте.
    #[cfg(test)]
    pub(crate) async fn sync(&self) {
        for tx in self.x.txs.iter().flatten() {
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
        let i = self.find(name).unwrap();
        let _ = self.x.txs[i].as_ref().unwrap().send(Cmd::Hold(rx));
        tx
    }

    /// Реестр, чей владелец не кончается: процесс модуля пережил SIGKILL (завис в ядре ОС).
    #[cfg(test)]
    pub(crate) fn stuck() -> Modules {
        let m = Modules::fixed(Vec::new());
        m.x.tasks.lock().unwrap().push(tokio::spawn(std::future::pending()));
        m
    }

    /// Реестр без процессов: манифесты и заданные pid. Тесты `coresock_*`.
    #[cfg(test)]
    pub(crate) fn fixed(mods: Vec<(Installed, Option<i32>)>) -> Modules {
        let slots: Arc<[Slot]> =
            mods.into_iter().map(|(i, pid)| Slot { installed: i, sock: PathBuf::new(), sh: Mutex::new(Shared::new(pid)) }).collect();
        let txs = slots.iter().map(|_| None).collect();
        Modules { x: Arc::new(Inner { slots, txs, tasks: Mutex::default() }) }
    }
}
