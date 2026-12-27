//! Замок без отравления — один на всё ядро.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Замок не держится через `await`; отравление — паника в коротком участке, данные годны.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
