//! Сокет generic netlink и запрос к нему.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use super::WgError;
use super::parse::*;

/// Ядро кладёт в датаграмму дампа не больше 32 КиБ (netlink_dump); больше — MSG_TRUNC.
const RECV_BUF: usize = 32 * 1024;
/// Потолок всего дампа: пир с ключом, счётчиками и десятком allowed-ips — сотни байт;
/// 4 МиБ — тысячи пиров, на роутере с 128–256 МБ дальше не читаем.
const DUMP_MAX: usize = 4 * 1024 * 1024;

/// Запрос genetlink с одним строковым атрибутом (имя семейства или устройства), порядок хоста.
pub(super) fn request(ty: u16, flags: u16, cmd: u8, attr: u16, name: &str) -> Result<Vec<u8>, WgError> {
    let alen = u16::try_from(4 + name.len() + 1).map_err(|_| WgError::Malformed("длина имени"))?;
    let total = NLMSG_HDRLEN + GENL_HDRLEN + usize::from(alen).next_multiple_of(4);
    let mut b = Vec::with_capacity(total);
    b.extend((total as u32).to_ne_bytes());
    b.extend(ty.to_ne_bytes());
    b.extend(flags.to_ne_bytes());
    b.extend(1u32.to_ne_bytes()); // seq: на сокете один запрос за раз
    b.extend(0u32.to_ne_bytes()); // pid: адрес назначает ядро
    // Версия: у ctrl ядро её не проверяет, у wireguard — WG_GENL_VERSION.
    b.extend([cmd, WG_GENL_VERSION, 0, 0]);
    b.extend(alen.to_ne_bytes());
    b.extend(attr.to_ne_bytes());
    b.extend(name.as_bytes());
    b.push(0);
    b.resize(total, 0);
    Ok(b)
}

/// Сокет netlink с `SOCK_CLOEXEC`: процесс, запущенный во время вызова, его не унаследует.
pub(super) struct Sock(pub(super) OwnedFd);

impl Sock {
    pub(super) fn open() -> io::Result<Sock> {
        // SAFETY: socket не принимает указателей; результат проверяется ниже.
        let fd = unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, libc::NETLINK_GENERIC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fd только что создан, открыт и больше никому не принадлежит.
        let sock = Sock(unsafe { OwnedFd::from_raw_fd(fd) });
        // Срок ответа ядра на один recv — 2 с: одиночное ожидание, не повтор. Литерал, а не
        // константа `time_t`: тип устарел в libc для musl (32/64 бита), `timeval` и
        // `SO_RCVTIMEO` крейта согласованы между собой на каждой цели.
        let tv = libc::timeval { tv_sec: 2, tv_usec: 0 };
        // SAFETY: указатель на `tv` живёт на время вызова, длина — размер `timeval`.
        let r = unsafe {
            libc::setsockopt(
                sock.0.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                (&raw const tv).cast(),
                size_of::<libc::timeval>() as libc::socklen_t,
            )
        };
        if r < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(sock)
    }

    pub(super) fn send(&self, req: &[u8]) -> io::Result<()> {
        loop {
            // SAFETY: указатель и длина — срез `req`, живой на время вызова.
            let r = unsafe { libc::send(self.0.as_raw_fd(), req.as_ptr().cast(), req.len(), 0) };
            if r >= 0 {
                // Датаграмма netlink уходит целиком или никак.
                return Ok(());
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
    }

    /// Датаграммы дампа подряд, до той, что его заканчивает.
    pub(super) fn recv_dump(&self) -> Result<Vec<u8>, WgError> {
        let mut all = Vec::new();
        loop {
            let d = self.recv()?;
            all.extend_from_slice(&d);
            if all.len() > DUMP_MAX {
                return Err(WgError::Malformed("дамп больше 4 МиБ"));
            }
            if ends_dump(&d, HOST)? {
                return Ok(all);
            }
        }
    }

    /// Одна датаграмма. `MSG_TRUNC`: recv вернёт полную длину, обрезку видно.
    pub(super) fn recv(&self) -> Result<Vec<u8>, WgError> {
        let mut buf = vec![0u8; RECV_BUF];
        let n = loop {
            // SAFETY: указатель и длина — `buf`, живой и изменяемый на время вызова.
            let r = unsafe { libc::recv(self.0.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), libc::MSG_TRUNC) };
            if r >= 0 {
                break r as usize;
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e.into());
            }
        };
        if n > buf.len() {
            return Err(WgError::Malformed("датаграмма больше буфера"));
        }
        buf.truncate(n);
        Ok(buf)
    }
}
