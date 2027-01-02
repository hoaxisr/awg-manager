//! Модули ядра: реестр установленных (манифесты, состояние, pid процессов), действия и список.
//! Процесс модуля, сроки и коды выхода ведёт задача-владелец (`sup.rs`); здесь — то, что
//! читают `core.sock` (опознание по pid) и HTTP (список, действия).

mod types;
mod reason;
mod registry;
mod errors;
mod handle;
mod bound;
mod claim;

use types::*;

pub(crate) mod ask;
pub mod disk;
pub mod exclusive;
pub mod install;
pub(crate) mod orphan;
pub mod ports;
pub mod proxy;
pub mod publications;
mod sup;
pub mod unrestored;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use awgm_proto::CONTRACT;
use awgm_proto::events::{Dep, ModuleState};
use awgm_proto::manifest::{Foreign, Manifest, Misfit};
use awgm_proto::name::ModuleName;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::bus::{Bus, Event, Resource};
use crate::log;
use crate::sys::sync::lock;
use crate::tunnel::supervisor::Tunnels;
use sup::{Cmd, Said, Verb};
pub use types::{Source, Installed, Broken, Found};
pub use reason::{Reason, ReasonCode};
pub(crate) use reason::no_version;
pub use registry::{Registry, Paths, data_path, sock_path, ModuleInfo};
pub use errors::{ReadyError, ActionError, HookError};
pub use claim::Claim;

#[cfg(test)]
pub(crate) use sup::tests::{alive, await_exit, hold as hold_clock, module as test_module};

/// То, что видят читатели реестра; пишет только задача-владелец модуля, `claimed` — `Claim`.
pub(crate) struct Shared {
    state: ModuleState,
    reason: Option<Reason>,
    waiting_for: Option<Dep>,
    startable: bool,
    tail: VecDeque<String>,
    pid: Option<i32>,
    /// Модуль занят (`Modules::claim`): владелец его не запускает.
    claimed: bool,
    /// Держится до конца процесса `pid` (`Modules::until_exit`).
    bound: Option<Box<dyn Send>>,
}

impl Shared {
    fn new(pid: Option<i32>) -> Shared {
        Shared { state: ModuleState::Stopped, reason: None, waiting_for: None, startable: false, tail: VecDeque::new(), pid, claimed: false, bound: None }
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

    pub(super) fn name(&self) -> &ModuleName {
        self.found.name()
    }

    fn state(&self) -> ModuleState {
        lock(&self.sh).state
    }

    /// Повреждённый — причиной в журнал.
    fn log_broken(&self) {
        if let Found::Broken(b) = &self.found {
            let sh = lock(&self.sh);
            log::error(format_args!("модуль {}: {}", b.name, sh.reason.as_ref().map_or("", |r| &r.message)));
        }
    }
}

/// Модуль отпущен: состояние прежнее, а «Запустить» снова применимо.
fn released() -> Event {
    Event::Invalidated { resource: Resource::Modules.into(), reason: "released".to_owned() }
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
