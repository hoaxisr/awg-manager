//! Внутреннее состояние менеджера: фаза, снимок, сигнал выхода и учёт активных операций.

use super::*;

/// Фаза принадлежащего модулю процесса `fircd`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Stopped,
    Starting,
    Running,
    Stopping,
    Failed,
}

/// Наблюдаемое состояние интеграции без блокировки на операции (B33).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub owner: Owner,
    pub phase: Phase,
    pub last_error: Option<String>,
}

impl Snapshot {
    /// Запущен ли принадлежащий модулю `fircd` (и сообщил готовность).
    pub fn running(&self) -> bool {
        self.phase == Phase::Running
    }
}

pub(super) struct State {
    pub(super) snapshot: Snapshot,
    pub(super) process: Option<ManagedProcess>,
    pub(super) next_run: u64,
    /// Модуль снял свой `fircd` SIGKILL: его правила могли остаться, пока не
    /// подтверждён `--release` или не готов новый `fircd` (B25, B28).
    pub(super) killed: bool,
}

pub(super) struct ManagedProcess {
    pub(super) run: u64,
    pub(super) pid: u32,
    pub(super) control: ProcessControl,
    pub(super) signal: Arc<ExitSignal>,
    pub(super) stop_requested: bool,
}

#[derive(Debug, Clone)]
pub(super) enum ExitResult {
    Exited(ExitInfo),
    WaitFailed(String),
}

#[derive(Debug)]
pub(super) struct ExitSignal {
    exit: Mutex<Option<ExitResult>>,
    cv: Condvar,
}

impl ExitSignal {
    pub(super) fn new() -> Self {
        Self {
            exit: Mutex::new(None),
            cv: Condvar::new(),
        }
    }

    pub(super) fn set(&self, result: ExitResult) {
        *self.exit.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
        self.cv.notify_all();
    }

    pub(super) fn wait_until(&self, deadline: Instant) -> Option<ExitResult> {
        let mut guard = self.exit.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(result) = guard.clone() {
                return Some(result);
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (next, _) = self
                .cv
                .wait_timeout(guard, deadline.saturating_duration_since(now))
                .unwrap_or_else(PoisonError::into_inner);
            guard = next;
        }
    }
}

pub(super) struct Active {
    pub(super) count: usize,
    pub(super) stopping: bool,
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct TestHooks {
    /// Точка аварийного завершения операции (panic); воспроизводит гибель процесса.
    pub(super) crash_after: Option<&'static str>,
    /// Метка следующей записи данных, которая должна упасть до записи на диск.
    pub(super) fail_write: Option<&'static str>,
    /// Сигнал о том, что `shutdown` дошёл до ожидания активных операций.
    pub(super) shutdown_waiting: Option<tokio::sync::oneshot::Sender<()>>,
}

pub(super) struct Inner {
    pub(super) state: Mutex<State>,
    pub(super) active: Mutex<Active>,
    pub(super) active_cv: Condvar,
    pub(super) armed: AtomicBool,
    /// Абсолютный срок остановки модуля для активных операций и shutdown-очистки.
    pub(super) shutdown_deadline: Mutex<Option<Instant>>,
    #[cfg(test)]
    pub(super) fail_reaper_spawn: AtomicBool,
    #[cfg(test)]
    pub(super) hooks: Mutex<TestHooks>,
    #[cfg(test)]
    pub(super) observed_budgets: Mutex<Vec<(&'static str, Duration)>>,
}

pub(super) struct ActiveGuard<'a> {
    pub(super) inner: &'a Inner,
}

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        let mut active = self.inner.active.lock().unwrap_or_else(PoisonError::into_inner);
        active.count = active.count.saturating_sub(1);
        if active.count == 0 {
            self.inner.active_cv.notify_all();
        }
    }
}
