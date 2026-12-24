//! Общий замок изменяющих операций модуля (B33): установка, обновление, удаление, запуск,
//! остановка, перезапуск, передача и возврат владения идут по одной.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Изменяющая операция модуля.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Install,
    Upgrade,
    Uninstall,
    Enable,
    Disable,
    Restart,
    Adopt,
    Return,
}

/// Наблюдаемое состояние операции; читается, не дожидаясь её конца.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OpStatus {
    pub busy: bool,
    pub action: Option<Action>,
    /// Ошибка последней операции — до начала следующей.
    pub error: Option<String>,
}

/// Один на модуль: все изменяющие операции берут его, а не заводят свой.
#[derive(Debug, Default)]
pub struct OpLock {
    status: Mutex<OpStatus>,
}

impl OpLock {
    pub fn status(&self) -> OpStatus {
        self.lock().clone()
    }

    /// Занять замок; `None` — идёт другая операция, её состояние не меняется.
    pub fn begin(&self, action: Action) -> Option<OpGuard<'_>> {
        self.try_mark_busy(action).then_some(OpGuard {
            lock: self,
            error: None,
        })
    }

    /// Занять замок со счётчиком ссылок, чтобы передать охрану в фоновую задачу.
    pub fn begin_owned(self: &Arc<Self>, action: Action) -> Option<OwnedOpGuard> {
        self.try_mark_busy(action).then_some(OwnedOpGuard {
            lock: Arc::clone(self),
            error: None,
        })
    }

    fn try_mark_busy(&self, action: Action) -> bool {
        let mut status = self.lock();
        if status.busy {
            return false;
        }
        *status = OpStatus {
            busy: true,
            action: Some(action),
            error: None,
        };
        true
    }

    fn release(&self, error: Option<String>) {
        *self.lock() = OpStatus {
            busy: false,
            action: None,
            error,
        };
    }

    fn lock(&self) -> MutexGuard<'_, OpStatus> {
        self.status.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Идущая операция: конец значения — конец операции.
#[must_use = "замок держится, пока живо значение"]
#[derive(Debug)]
pub struct OpGuard<'a> {
    lock: &'a OpLock,
    error: Option<String>,
}

impl OpGuard<'_> {
    /// Операция кончится отказом: с её концом текст попадёт в [`OpStatus::error`].
    pub fn fail(&mut self, error: String) {
        self.error = Some(error);
    }
}

impl Drop for OpGuard<'_> {
    fn drop(&mut self) {
        self.lock.release(self.error.take());
    }
}

/// Владеющая охрана для фоновой задачи; семантика та же, что у [`OpGuard`].
#[must_use = "замок держится, пока живо значение"]
#[derive(Debug)]
pub struct OwnedOpGuard {
    lock: Arc<OpLock>,
    error: Option<String>,
}

impl OwnedOpGuard {
    /// Операция кончится отказом: с её концом текст попадёт в [`OpStatus::error`].
    pub fn fail(&mut self, error: String) {
        self.error = Some(error);
    }
}

impl Drop for OwnedOpGuard {
    fn drop(&mut self) {
        self.lock.release(self.error.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // B33: общий замок не пускает вторую операцию и не меняет состояние текущей.
    #[test]
    fn b33_owned_guard_serializes_with_borrowed_and_keeps_error() {
        let lock = Arc::new(OpLock::default());
        let mut owned = lock.begin_owned(Action::Enable).expect("замок свободен");
        assert_eq!(
            lock.status(),
            OpStatus {
                busy: true,
                action: Some(Action::Enable),
                error: None,
            }
        );
        assert!(lock.begin(Action::Install).is_none());
        assert!(lock.begin_owned(Action::Disable).is_none());
        assert_eq!(lock.status().action, Some(Action::Enable));

        owned.fail("отказ запуска".to_owned());
        drop(owned);
        assert_eq!(
            lock.status(),
            OpStatus {
                busy: false,
                action: None,
                error: Some("отказ запуска".to_owned()),
            }
        );

        let guard = lock.begin(Action::Disable).expect("замок освобождён");
        assert_eq!(
            lock.status(),
            OpStatus {
                busy: true,
                action: Some(Action::Disable),
                error: None,
            }
        );
        drop(guard);
        assert_eq!(lock.status(), OpStatus::default());
    }

    // B33: все действия lifecycle и пакетов можно сериализовать одним замком.
    #[test]
    fn b33_all_actions_acquire_and_release_cleanly() {
        let lock = Arc::new(OpLock::default());
        for action in [
            Action::Install,
            Action::Upgrade,
            Action::Uninstall,
            Action::Enable,
            Action::Disable,
            Action::Restart,
            Action::Adopt,
            Action::Return,
        ] {
            let guard = lock.begin_owned(action).expect("замок свободен");
            assert_eq!(lock.status().action, Some(action));
            drop(guard);
            assert!(!lock.status().busy);
        }
    }
}
