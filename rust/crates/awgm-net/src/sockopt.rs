//! Сокет и его числовая настройка.

use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};

/// Новый сокет: неблокирующий, дочерним процессам не достаётся.
pub fn open(family: libc::c_int, kind: libc::c_int, protocol: libc::c_int) -> io::Result<OwnedFd> {
    // SAFETY: socket() не обращается к памяти процесса.
    let raw = unsafe { libc::socket(family, kind | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK, protocol) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: raw — новый дескриптор, владение передаётся.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

/// Привязка к адресу ядра — `sockaddr_in`, `sockaddr_ll`; годность его семейству проверяет само ядро.
pub fn bind<A>(s: &impl AsFd, at: &A) -> io::Result<()> {
    // SAFETY: дескриптор открыт, пока жив `s`; `at` живёт весь вызов, длина — его.
    let rc = unsafe { libc::bind(s.as_fd().as_raw_fd(), (at as *const A).cast(), size_of_val(at) as libc::socklen_t) };
    if rc == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

pub fn set(s: &impl AsFd, level: libc::c_int, name: libc::c_int, value: libc::c_int) -> io::Result<()> {
    // SAFETY: дескриптор открыт, пока жив `s`; `value` живёт весь вызов, длина — его.
    let rc = unsafe { libc::setsockopt(s.as_fd().as_raw_fd(), level, name, (&raw const value).cast(), size_of_val(&value) as libc::socklen_t) };
    if rc == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}
