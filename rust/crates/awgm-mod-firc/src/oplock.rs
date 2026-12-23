//! Общий замок изменяющих операций модуля (B33): установка, обновление, удаление, запуск и
//! остановка идут по одной.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Изменяющая операция модуля.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Install,
    Upgrade,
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
        let mut status = self.lock();
        if status.busy {
            return None;
        }
        *status = OpStatus {
            busy: true,
            action: Some(action),
            error: None,
        };
        Some(OpGuard {
            lock: self,
            error: None,
        })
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
        *self.lock.lock() = OpStatus {
            busy: false,
            action: None,
            error: self.error.take(),
        };
    }
}
