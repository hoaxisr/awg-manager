//! Общий замок изменяющих операций модуля (B33): установка, обновление, удаление, запуск,
//! остановка, перезапуск, передача и возврат владения идут по одной. Инвалидации,
//! опубликованные во время операции, уходят только после её конца, когда `busy` уже false.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;

/// Изменяющая операция модуля.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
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
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpStatus {
    pub busy: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
    /// Ошибка последней операции — до начала следующей.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

type Publisher = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// Один на модуль: все изменяющие операции берут его, а не заводят свой.
#[derive(Default)]
pub struct OpLock {
    status: Mutex<OpStatus>,
    deferred: Mutex<Vec<(String, String)>>,
    publisher: Mutex<Option<Publisher>>,
}

impl fmt::Debug for OpLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpLock").field("status", &self.status).finish_non_exhaustive()
    }
}

impl OpLock {
    pub fn status(&self) -> OpStatus {
        self.lock().clone()
    }

    /// Занять замок; `None` — идёт другая операция, её состояние не меняется.
    pub fn begin(&self, action: Action) -> Option<OpGuard<'_>> {
        self.try_mark_busy(action).then(|| OpGuard {
            lock: self,
            error: None,
        })
    }

    /// Занять замок со счётчиком ссылок, чтобы передать охрану в фоновую задачу.
    pub fn begin_owned(self: &Arc<Self>, action: Action) -> Option<OwnedOpGuard> {
        self.try_mark_busy(action).then(|| OwnedOpGuard {
            lock: Arc::clone(self),
            error: None,
        })
    }

    /// Публикатор инвалидаций модуля. Устанавливает `Manager` при создании.
    pub(crate) fn set_publisher(&self, publisher: Publisher) {
        *self.publisher.lock().unwrap_or_else(PoisonError::into_inner) = Some(publisher);
    }

    /// Публикует инвалидацию сразу, а во время идущей операции откладывает до её конца:
    /// иначе панель прочла бы `op.busy: true` и второго события уже не было бы.
    pub(crate) fn publish_status(&self, resource: &str, reason: &str) {
        let status = self.lock();
        if status.busy {
            self.deferred
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((resource.to_owned(), reason.to_owned()));
            return;
        }
        drop(status);
        self.emit(resource, reason);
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
        let mut status = self.lock();
        *status = OpStatus {
            busy: false,
            action: None,
            error,
        };
        let deferred = std::mem::take(
            &mut *self
                .deferred
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        drop(status);
        for (resource, reason) in deferred {
            self.emit(&resource, &reason);
        }
    }

    fn emit(&self, resource: &str, reason: &str) {
        let publisher = self
            .publisher
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(publisher) = publisher {
            publisher(resource, reason);
        }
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
    use std::sync::Mutex as StdMutex;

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

    // B40: инвалидация во время операции ждёт её конца и видит уже `busy: false`.
    #[test]
    fn b40_status_invalidation_waits_for_guard_release() {
        let lock = Arc::new(OpLock::default());
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let s = Arc::clone(&seen);
        let l = Arc::clone(&lock);
        lock.set_publisher(Arc::new(move |resource, reason| {
            s.lock().unwrap().push((resource.to_owned(), reason.to_owned(), l.status().busy));
        }));
        lock.publish_status("firc.status", "outside");
        assert_eq!(*seen.lock().unwrap(), [("firc.status".to_owned(), "outside".to_owned(), false)]);

        let mut guard = lock.begin_owned(Action::Adopt).expect("замок свободен");
        lock.publish_status("firc.status", "adopt");
        assert_eq!(seen.lock().unwrap().len(), 1, "во время операции событие отложено");
        guard.fail("отказ".to_owned());
        drop(guard);
        assert_eq!(
            *seen.lock().unwrap(),
            [
                ("firc.status".to_owned(), "outside".to_owned(), false),
                ("firc.status".to_owned(), "adopt".to_owned(), false),
            ]
        );
        assert_eq!(lock.status().error.as_deref(), Some("отказ"));
    }
}
