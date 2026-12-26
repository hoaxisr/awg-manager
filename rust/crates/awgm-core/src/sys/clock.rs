//! Часы роутера.

use std::time::{SystemTime, UNIX_EPOCH};

pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Секунды с загрузки роутера вместе со сном; перевод часов их не двигает.
pub fn boot_secs() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `t` — наша живая timespec, больше вызов ничего не пишет.
    let r = unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut t) };
    assert_eq!(r, 0, "CLOCK_BOOTTIME есть в каждом Linux с 2.6.39");
    t.tv_sec as u64
}
