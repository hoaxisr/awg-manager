//! Часы роутера.

use std::time::UNIX_EPOCH;

/// Секунды Unix; часы до 1970 года — ноль.
pub fn unix_now() -> u64 {
    UNIX_EPOCH.elapsed().map_or(0, |d| d.as_secs())
}
