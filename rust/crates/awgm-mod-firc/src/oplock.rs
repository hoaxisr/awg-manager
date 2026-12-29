//! Общий замок изменяющих операций модуля (B33): установка, обновление, удаление, запуск,
//! остановка, перезапуск, передача и возврат владения идут по одной. Инвалидации,
//! опубликованные во время операции, уходят только после её конца, когда `busy` уже false.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use serde::Serialize;
use tokio::sync::watch;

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

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Upgrade => "upgrade",
            Self::Uninstall => "uninstall",
            Self::Enable => "enable",
            Self::Disable => "disable",
            Self::Restart => "restart",
            Self::Adopt => "adopt",
            Self::Return => "return",
        }
    }
}

/// Причина события о начале операции; у события о конце — её имя.
const STARTED: &str = "op_started";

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

type Publisher = Arc<dyn Fn(&str) + Send + Sync>;

/// Один на модуль: все изменяющие операции берут его, а не заводят свой.
#[derive(Default)]
pub struct OpLock {
    status: watch::Sender<OpStatus>,
    publisher: Mutex<Option<Publisher>>,
}

impl fmt::Debug for OpLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpLock").field("status", &self.status).finish_non_exhaustive()
    }
}

impl OpLock {
    pub fn status(&self) -> OpStatus {
        self.status.borrow().clone()
    }

    /// Начала и концы операций.
    pub(crate) fn subscribe(&self) -> watch::Receiver<OpStatus> {
        self.status.subscribe()
    }

    /// Занять замок; `None` — идёт другая операция, её состояние не меняется. Охрана со счётчиком
    /// ссылок: её передают в фоновую задачу.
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

    /// Состояние сменилось само. Во время операции отдельного события нет: о её конце оно уходит
    /// всегда, уже без `busy`.
    pub(crate) fn publish_status(&self, reason: &str) {
        if !self.status().busy {
            self.emit(reason);
        }
    }

    fn try_mark_busy(&self, action: Action) -> bool {
        let started = self.status.send_if_modified(|status| {
            if status.busy {
                return false;
            }
            *status = OpStatus {
                busy: true,
                action: Some(action),
                error: None,
            };
            true
        });
        if started {
            self.emit(STARTED);
        }
        started
    }

    fn release(&self, error: Option<String>) {
        let done = self.status.send_replace(OpStatus { error, ..OpStatus::default() });
        if let Some(action) = done.action {
            self.emit(action.as_str());
        }
    }

    fn emit(&self, reason: &str) {
        let publisher = self
            .publisher
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(publisher) = publisher {
            publisher(reason);
        }
    }
}

/// Идущая операция: конец значения — конец операции. Пакетные операции требуют ссылку на неё:
/// без замка их не начать, а отпустить его, пока они идут, нельзя.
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
    fn b33_guard_serializes_operations_and_keeps_error() {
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
        assert!(lock.begin_owned(Action::Install).is_none());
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

        let guard = lock.begin_owned(Action::Disable).expect("замок освобождён");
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

    // B18, B40: о начале — уже с `busy`, о конце — уже без него и с отказом операции; посреди неё отдельных
    // событий нет, отказ «занято» событий не шлёт.
    #[test]
    fn b40_operation_is_announced_at_both_ends() {
        let lock = Arc::new(OpLock::default());
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let s = Arc::clone(&seen);
        let l = Arc::clone(&lock);
        lock.set_publisher(Arc::new(move |reason| {
            let status = l.status();
            s.lock().unwrap().push((reason.to_owned(), status.busy, status.error));
        }));
        lock.publish_status("outside");
        let mut guard = lock.begin_owned(Action::Adopt).expect("замок свободен");
        lock.publish_status("exit");
        assert!(lock.begin_owned(Action::Enable).is_none());
        guard.fail("отказ".to_owned());
        drop(guard);
        assert_eq!(
            *seen.lock().unwrap(),
            [
                ("outside".to_owned(), false, None),
                ("op_started".to_owned(), true, None),
                ("adopt".to_owned(), false, Some("отказ".to_owned())),
            ]
        );
    }
}
