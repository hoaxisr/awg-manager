//! Оркестрация жизненного цикла FIRC (B5–B13, B25, B28, B32, B33, B35–B39).
//!
//! Менеджер владеет дочерним `fircd` явно (через [`FircdProcess`] и
//! [`ProcessControl`]), держит единственного владельца в файле данных
//! `awgm-store`, приводит систему к желаемому состоянию на старте и выполняет
//! изменяющие операции под уже взятым [`OpLock`] (B33). Методы синхронны и
//! блокирующие: модуль зовёт их из `spawn_blocking`, а пакетный слой D3 — из
//! своей фоновой задачи под тем же `OwnedOpGuard`. Свой `OpLock` менеджер не
//! берёт.
//!
//! Никаких периодических опросов, TTL-кэшей и таймерных повторов здесь нет:
//! состояние пакета читается в момент решения (B12), готовность процесса
//! ждётся через readiness-FD с одним сроком (B35), завершение — по событию от
//! reaper-потока с ограниченным сроком на SIGTERM и SIGKILL.

use std::convert::Infallible;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use awgm_proto::core::Core;
use awgm_proto::log;
use awgm_proto::exclusive::ExclusiveState;
use awgm_store::StoreHandle;
use serde::Serialize;
use tokio::runtime::Handle;
use tokio::sync::mpsc;

use crate::data::{Data, Owner, Pending};
use crate::oplock::OpLock;
use crate::package::{self, MINIMUM_VERSION, PackageInfo, PackageStateError};
use crate::process::{
    ExitInfo, ExitWatcher, FircdProcess, LaunchRefused, LaunchSpec, ProcessControl,
    ReadyCancel, TerminateError,
};
use crate::system::{
    self, MIN_START_STANDALONE_TIMEOUT, MIN_STOP_STANDALONE_TIMEOUT, InitError, ReleaseError,
    ReleaseOutcome, StartOutcome, StopOutcome,
};
use awgm_proto::spawn::SpawnError;

/// Ключ инвалидации статуса интеграции; тот же — в `resources` манифеста.
pub const RESOURCE_STATUS: &str = "firc.status";

const MODULE_NAME: &str = "firc";
const CONFIG_PATH: &str = "opt/etc/firc/firc.conf";
const DISABLED_PATH: &str = "opt/etc/firc/disabled";

/// Сколько ждать готовности `fircd` по readiness-FD в пользовательской операции (B35).
const READY_OPERATION_TIMEOUT: Duration = Duration::from_secs(65);
/// Общий абсолютный дедлайн стартового сведения: ядро ждёт `POST /ready` 60 с
/// (MODULES.md §4), поэтому recovery, готовность и cleanup укладываются в 50 с.
const START_BUDGET: Duration = Duration::from_secs(50);
/// Часть стартового дедлайна, заранее оставленная на cleanup неготового процесса,
/// SIGKILL/reap, `--release` и восстановление состояния.
const START_CLEANUP_RESERVE: Duration = Duration::from_secs(5);
/// Короткое ожидание SIGTERM неготового процесса на старте до SIGKILL.
const STOP_START_GRACE: Duration = Duration::from_secs(2);
/// Сколько ждать штатного завершения `fircd` после SIGTERM в disable/return/restart:
/// `fircd` чистит туннели и правила, `S99firc` ждёт до 60 с; ядро эти операции не торопит.
const STOP_OPERATION_GRACE: Duration = Duration::from_secs(60);
/// Весь shutdown модуля: ядро убивает группу через `STOP_BOUND` = 5 с (MODULES.md §4).
const STOP_SHUTDOWN_BUDGET: Duration = Duration::from_secs(5);
/// Часть `STOP_BOUND`, зарезервированная для `fircd --release` после остановки процесса.
const SHUTDOWN_RELEASE_RESERVE: Duration = Duration::from_secs(2);
/// Срок `fircd --release` до принудительного снятия (B25).
const RELEASE_TIMEOUT: Duration = Duration::from_secs(60);
/// Сколько ждать после SIGKILL, прежде чем вернуть ошибку, сохранив владение.
const KILL_GRACE: Duration = Duration::from_secs(1);
/// Сколько ждать `fircd` после SIGTERM при остановке модуля: здоровый до 5 с ждёт
/// свои туннели и только потом сохраняет `pool.state`, поэтому ему отдано всё, что
/// остаётся от `STOP_BOUND`: 5 с − 2 с на `--release` − 1 с на SIGKILL и reap = 2 с.
const SHUTDOWN_STOP_GRACE: Duration = STOP_SHUTDOWN_BUDGET
    .saturating_sub(SHUTDOWN_RELEASE_RESERVE)
    .saturating_sub(KILL_GRACE);
/// Срок `S99firc stop`: скрипт ждёт до 60 с и добивает хвост.
const STOP_STANDALONE_TIMEOUT: Duration = MIN_STOP_STANDALONE_TIMEOUT;
/// Срок `S99firc start`/`restart` в обычных операциях (отдельный от `stop` бюджета).
const START_STANDALONE_TIMEOUT: Duration = MIN_START_STANDALONE_TIMEOUT;

/// Тайминги менеджера; в тестах уменьшаются, в выпуске — константы выше.
#[derive(Debug, Clone)]
pub(crate) struct Timings {
    pub(crate) ready_operation: Duration,
    pub(crate) start_budget: Duration,
    pub(crate) start_cleanup_reserve: Duration,
    pub(crate) stop_start_grace: Duration,
    pub(crate) stop_operation: Duration,
    pub(crate) stop_shutdown: Duration,
    pub(crate) shutdown_release_reserve: Duration,
    pub(crate) shutdown_stop_grace: Duration,
    pub(crate) release: Duration,
    pub(crate) stop_standalone: Duration,
    pub(crate) start_standalone: Duration,
    pub(crate) kill_grace: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            ready_operation: READY_OPERATION_TIMEOUT,
            start_budget: START_BUDGET,
            start_cleanup_reserve: START_CLEANUP_RESERVE,
            stop_start_grace: STOP_START_GRACE,
            stop_operation: STOP_OPERATION_GRACE,
            stop_shutdown: STOP_SHUTDOWN_BUDGET,
            shutdown_release_reserve: SHUTDOWN_RELEASE_RESERVE,
            shutdown_stop_grace: SHUTDOWN_STOP_GRACE,
            release: RELEASE_TIMEOUT,
            stop_standalone: STOP_STANDALONE_TIMEOUT,
            start_standalone: START_STANDALONE_TIMEOUT,
            kill_grace: KILL_GRACE,
        }
    }
}

pub use failure::Failure;
pub(crate) use failure::RecoveryFailure;
pub use state::{Phase, Snapshot};
use failure::{
    init_failure, release_error_failure, release_failure, spawn_failure, with_message, with_reason,
};
use state::{Active, ActiveGuard, ExitResult, ExitSignal, Inner, ManagedProcess, State};
use support::{holder_is_firc, holder_is_firc_value, right_conflict};

mod converge;
mod failure;
mod ownership;
mod process;
mod recovery;
mod state;
mod status;
mod support;
mod switching;

#[cfg(test)]
mod tests;

/// Владелец жизненного цикла FIRC. Клонируется как разделяемая ручка.
#[derive(Clone)]
pub struct Manager {
    root: PathBuf,
    run_dir: PathBuf,
    store: StoreHandle<Data>,
    core: Core,
    lock: Arc<OpLock>,
    rt: Handle,
    cancel: ReadyCancel,
    inner: Arc<Inner>,
    crash_tx: mpsc::UnboundedSender<ExitInfo>,
    timings: Timings,
}

impl Manager {
    /// Создаёт менеджер и канал аварийного выхода принадлежащего `fircd` (B11).
    ///
    /// Канал получает `ExitInfo`, когда принадлежащий модулю `fircd` падает
    /// после готовности модуля (сигнал или ненулевой код). Обычная остановка
    /// извне (код 0) и остановки по просьбе модуля событие не дают (B37).
    pub fn new(
        root: PathBuf,
        run_dir: PathBuf,
        store: StoreHandle<Data>,
        core: Core,
        lock: Arc<OpLock>,
        rt: Handle,
    ) -> Result<(Manager, mpsc::UnboundedReceiver<ExitInfo>), String> {
        Self::with_timings(root, run_dir, store, core, lock, rt, Timings::default())
    }

    pub(crate) fn with_timings(
        root: PathBuf,
        run_dir: PathBuf,
        store: StoreHandle<Data>,
        core: Core,
        lock: Arc<OpLock>,
        rt: Handle,
        timings: Timings,
    ) -> Result<(Manager, mpsc::UnboundedReceiver<ExitInfo>), String> {
        let cancel = ReadyCancel::new().map_err(|e| format!("pipe отмены: {e}"))?;
        let (crash_tx, crash_rx) = mpsc::unbounded_channel();
        let snapshot = Snapshot {
            owner: store.get().owner,
            phase: Phase::Stopped,
            last_error: None,
        };
        let inner = Arc::new(Inner {
            state: Mutex::new(State {
                snapshot,
                process: None,
                next_run: 0,
                killed: false,
            }),
            active: Mutex::new(Active {
                count: 0,
                stopping: false,
            }),
            active_cv: Condvar::new(),
            armed: AtomicBool::new(false),
            shutdown_deadline: Mutex::new(None),
            #[cfg(test)]
            fail_reaper_spawn: AtomicBool::new(false),
            #[cfg(test)]
            hooks: Mutex::new(Default::default()),
            #[cfg(test)]
            observed_budgets: Mutex::new(Vec::new()),
        });
        // Одна фоновая задача публикатора на менеджер: Drop охраны лишь кладёт
        // событие в очередь и безопасен в синхронном и асинхронном контексте.
        let (status_tx, mut status_rx) = mpsc::unbounded_channel::<(String, String)>();
        let publisher_core = core.clone();
        rt.spawn(async move {
            while let Some((resource, reason)) = status_rx.recv().await {
                awgm_proto::invalidate::invalidate(&publisher_core, &resource, &reason).await;
            }
        });
        lock.set_publisher(Arc::new(move |resource, reason| {
            if status_tx
                .send((resource.to_owned(), reason.to_owned()))
                .is_err()
            {
                log::warn(format_args!(
                    "событие {resource} ({reason}) не опубликовано: публикатор остановлен"
                ));
            }
        }));
        Ok((
            Manager {
                root,
                run_dir,
                store,
                core,
                lock,
                rt,
                cancel,
                inner,
                crash_tx,
                timings,
            },
            crash_rx,
        ))
    }
}
