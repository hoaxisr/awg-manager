//! Протокол готовности `--ready-fd <fd>` по контракту `MODULES.md §3`.
//!
//! Исполнитель открывает все слушатели и сокет статистики, после чего пишет
//! ровно один байт `'1'` (`0x31`) в дескриптор `<fd>` и немедленно закрывает его.
//! При любой ошибке дескриптор закрывается в `Drop` без записи байта (родитель
//! видит EOF и фиксирует отказ запуска без опроса портов и сокетов).

use std::io;
use std::os::fd::RawFd;

/// Владелец переданного родителем дескриптора готовности (`--ready-fd`).
pub struct ReadyFd {
    fd: Option<RawFd>,
}

impl ReadyFd {
    /// Проверяет номер дескриптора (`>= 3`, открыт в процессе) и принимает владение.
    pub fn from_raw(raw: i32) -> Result<Self, &'static str> {
        if raw < 3 {
            return Err("invalid_config");
        }
        // SAFETY: `fcntl(F_GETFD)` не изменяет состояние процесса и безопасно
        // проверяет, открыт ли дескриптор в текущем процессе.
        let rc = unsafe { libc::fcntl(raw, libc::F_GETFD) };
        if rc == -1 {
            return Err("invalid_config");
        }
        Ok(Self { fd: Some(raw) })
    }

    /// Пишет ровно один байт `'1'` (`0x31`) и закрывает дескриптор.
    pub fn notify_ready(&mut self) -> Result<(), &'static str> {
        let Some(fd) = self.fd.take() else {
            return Err("start_failed");
        };
        let byte: u8 = b'1';
        let write_ok = loop {
            // SAFETY: `fd` проверен в `from_raw` и принадлежит `Self`; буфер
            // указывает на 1 валидный байт на стеке.
            let n = unsafe { libc::write(fd, std::ptr::from_ref(&byte).cast::<libc::c_void>(), 1) };
            if n == 1 {
                break true;
            }
            if n < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break false;
        };
        // SAFETY: `fd` взят из `self.fd` и больше никому не принадлежит.
        let _ = unsafe { libc::close(fd) };
        if write_ok {
            Ok(())
        } else {
            Err("start_failed")
        }
    }
}

impl Drop for ReadyFd {
    fn drop(&mut self) {
        if let Some(fd) = self.fd.take() {
            // SAFETY: `fd` принадлежит `Self` и не был закрыт в `notify_ready`.
            let _ = unsafe { libc::close(fd) };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::os::fd::IntoRawFd;

    use super::ReadyFd;

    #[test]
    fn ready_fd_rejects_stdio_and_closed_descriptors() {
        assert_eq!(ReadyFd::from_raw(-1).err(), Some("invalid_config"));
        assert_eq!(ReadyFd::from_raw(0).err(), Some("invalid_config"));
        assert_eq!(ReadyFd::from_raw(1).err(), Some("invalid_config"));
        assert_eq!(ReadyFd::from_raw(2).err(), Some("invalid_config"));

        let (_rx, tx) = std::io::pipe().expect("pipe");
        let raw = tx.into_raw_fd();
        // SAFETY: дескриптор принадлежит тесту и закрывается намеренно для проверки EBADF.
        unsafe { libc::close(raw) };
        assert_eq!(ReadyFd::from_raw(raw).err(), Some("invalid_config"));
    }

    #[test]
    fn ready_fd_writes_single_byte_one_and_closes() {
        let (mut rx, tx) = std::io::pipe().expect("pipe");
        let mut ready = ReadyFd::from_raw(tx.into_raw_fd()).expect("valid fd");
        ready.notify_ready().expect("notify");

        let mut buf = Vec::new();
        rx.read_to_end(&mut buf).expect("read to eof");
        assert_eq!(buf, b"1");
    }

    #[test]
    fn ready_fd_drop_closes_without_writing_any_byte() {
        let (mut rx, tx) = std::io::pipe().expect("pipe");
        {
            let _ready = ReadyFd::from_raw(tx.into_raw_fd()).expect("valid fd");
        }
        let mut buf = Vec::new();
        rx.read_to_end(&mut buf).expect("read to eof");
        assert!(buf.is_empty());
    }
}
