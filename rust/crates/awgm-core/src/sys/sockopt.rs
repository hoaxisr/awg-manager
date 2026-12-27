//! Числовая настройка сокета.

use std::io;
use std::os::fd::{AsFd, AsRawFd};

pub fn set(s: &impl AsFd, level: libc::c_int, name: libc::c_int, value: libc::c_int) -> io::Result<()> {
    // SAFETY: дескриптор открыт, пока жив `s`; `value` живёт весь вызов, длина — его.
    let rc = unsafe { libc::setsockopt(s.as_fd().as_raw_fd(), level, name, (&raw const value).cast(), size_of_val(&value) as libc::socklen_t) };
    if rc == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}
