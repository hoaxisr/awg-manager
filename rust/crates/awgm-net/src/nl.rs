//! Netlink: сокет, заголовки сообщений и атрибуты. Общее у чтения пиров WireGuard ([`crate::wgnl`]) и удаления записей
//! conntrack ([`crate::ctnl`]).

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

pub(crate) const NLMSG_HDRLEN: usize = 16;
pub(crate) const NLMSG_ERROR: u16 = 2;
pub(crate) const NLM_F_REQUEST: u16 = 1;
pub(crate) const NLM_F_ACK: u16 = 4;
/// Вложенный атрибут: флаг в типе.
pub(crate) const NLA_F_NESTED: u16 = 0x8000;

/// Ядро кладёт в датаграмму дампа не больше 32 КиБ (netlink_dump); больше — MSG_TRUNC.
const RECV_BUF: usize = 32 * 1024;

#[derive(Debug, thiserror::Error)]
pub(crate) enum NlError {
    #[error("netlink: {0}")]
    Io(#[from] io::Error),
    #[error("netlink: разбор ответа: {0}")]
    Malformed(&'static str),
}

impl From<NlError> for io::Error {
    fn from(e: NlError) -> io::Error {
        match e {
            NlError::Io(e) => e,
            NlError::Malformed(_) => io::Error::new(io::ErrorKind::InvalidData, e),
        }
    }
}

/// Порядок байт чисел netlink: в проде — хоста, в тестах — оба.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Order {
    pub(crate) big: bool,
}

pub(crate) const HOST: Order = Order { big: cfg!(target_endian = "big") };

impl Order {
    pub(crate) fn u16(self, b: [u8; 2]) -> u16 {
        if self.big { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) }
    }
    pub(crate) fn u32(self, b: [u8; 4]) -> u32 {
        if self.big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) }
    }
    pub(crate) fn u64(self, b: [u8; 8]) -> u64 {
        if self.big { u64::from_be_bytes(b) } else { u64::from_le_bytes(b) }
    }
}

/// Первые `N` байт; меньше — `Malformed(what)`.
pub(crate) fn head<const N: usize>(b: &[u8], what: &'static str) -> Result<[u8; N], NlError> {
    b.get(..N).and_then(|h| h.try_into().ok()).ok_or(NlError::Malformed(what))
}

/// Код из `NLMSG_ERROR` или `NLMSG_DONE`: 0 — не ошибка (подтверждение), иначе errno. Положительный код ядро не шлёт.
pub(crate) fn errno(body: &[u8], o: Order) -> Result<i32, NlError> {
    match o.u32(head(body, "код ошибки")?) as i32 {
        e if e > 0 => Err(NlError::Malformed("положительный код ошибки")),
        e => Ok(e.wrapping_neg()),
    }
}

/// Следующее сообщение из `buf`: (тип, флаги, тело).
pub(crate) fn next_msg<'a>(buf: &mut &'a [u8], o: Order) -> Result<(u16, u16, &'a [u8]), NlError> {
    let len = o.u32(head(buf, "заголовок сообщения")?) as usize;
    if len < NLMSG_HDRLEN || len > buf.len() {
        return Err(NlError::Malformed("длина сообщения"));
    }
    let ty = o.u16([buf[4], buf[5]]);
    let flags = o.u16([buf[6], buf[7]]);
    let body = &buf[NLMSG_HDRLEN..len];
    *buf = &buf[len.next_multiple_of(4).min(buf.len())..];
    Ok((ty, flags, body))
}

/// Сообщение с заголовком, порядок хоста.
pub(crate) fn message(ty: u16, flags: u16, body: &[u8]) -> Vec<u8> {
    let total = NLMSG_HDRLEN + body.len();
    let mut b = Vec::with_capacity(total);
    b.extend((total as u32).to_ne_bytes());
    b.extend(ty.to_ne_bytes());
    b.extend(flags.to_ne_bytes());
    b.extend(1u32.to_ne_bytes()); // seq: на сокете один запрос за раз
    b.extend(0u32.to_ne_bytes()); // pid: адрес назначает ядро
    b.extend(body);
    b
}

/// Атрибут, дополненный до 4 байт, порядок хоста.
pub(crate) fn attr(ty: u16, value: &[u8]) -> Result<Vec<u8>, NlError> {
    let len = u16::try_from(4 + value.len()).map_err(|_| NlError::Malformed("длина атрибута"))?;
    let mut b = Vec::with_capacity(usize::from(len).next_multiple_of(4));
    b.extend(len.to_ne_bytes());
    b.extend(ty.to_ne_bytes());
    b.extend(value);
    b.resize(b.len().next_multiple_of(4), 0);
    Ok(b)
}

/// Сокет netlink с `SOCK_CLOEXEC`: процесс, запущенный во время вызова, его не унаследует.
pub(crate) struct Sock(OwnedFd);

impl Sock {
    /// `protocol` — `NETLINK_*`.
    pub(crate) fn open(protocol: i32) -> io::Result<Sock> {
        // SAFETY: socket не принимает указателей; результат проверяется ниже.
        let fd = unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, protocol) };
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

    pub(crate) fn send(&self, req: &[u8]) -> io::Result<()> {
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

    /// Одна датаграмма. `MSG_TRUNC`: recv вернёт полную длину, обрезку видно.
    pub(crate) fn recv(&self) -> Result<Vec<u8>, NlError> {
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
            return Err(NlError::Malformed("датаграмма больше буфера"));
        }
        buf.truncate(n);
        Ok(buf)
    }
}

impl AsRawFd for Sock {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}
