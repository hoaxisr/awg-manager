//! Сокет, который слушает мост домашней сети (B1, B2): AF_PACKET с фильтром в ядре роутера.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::task::{Context, Poll, ready};

use awgm_net::sockopt;
use awgm_proto::hotspot::Mac;
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

use super::filter::program;

/// Очередь сокета, байт. Переполнилась — пакеты теряет ядро, а не растёт память (B3).
const QUEUE: libc::c_int = 256 * 1024;

/// Пакет моста: от устройства или к нему, и чей у кадра адрес отправителя.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Head {
    pub to_device: bool,
    pub from: Mac,
}

pub struct Tap(AsyncFd<OwnedFd>);

/// Номер устройства сети; нет такого — `None`.
pub fn index(device: &str) -> Option<u32> {
    let name = CString::new(device).ok()?;
    // SAFETY: `name` — строка с нулём на конце, живёт весь вызов.
    Some(unsafe { libc::if_nametoindex(name.as_ptr()) }).filter(|i| *i != 0)
}

impl Tap {
    /// Сначала фильтр, потом привязка: до фильтра сокет не слышит ничего.
    pub fn open(index: u32) -> io::Result<Tap> {
        // Протокол 0 — пакетов нет, пока сокет не привязан.
        let fd = sockopt::open(libc::AF_PACKET, libc::SOCK_DGRAM, 0)?;
        attach(fd.as_fd())?;
        sockopt::set(&fd, libc::SOL_SOCKET, libc::SO_RCVBUF, QUEUE)?;
        // SAFETY: нули — годное значение sockaddr_ll.
        let mut at: libc::sockaddr_ll = unsafe { std::mem::zeroed() };
        at.sll_family = libc::AF_PACKET as u16;
        // Все протоколы: отправленное мостом ядро показывает только таким сокетам.
        at.sll_protocol = (libc::ETH_P_ALL as u16).to_be();
        at.sll_ifindex = index as i32;
        sockopt::bind(&fd, &at)?;
        // SAFETY: `fd` принадлежит `AsyncFd` и закрывается вместе с ним; другой файл под этим номером не появится.
        Ok(Tap(unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) }?))
    }

    /// Готов, когда есть что читать; прочитанное до конца `read` снимает готовность сам.
    pub fn poll_ready(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.0.poll_read_ready(cx))?.retain_ready();
        Poll::Ready(Ok(()))
    }

    /// Следующий пакет от заголовка IP; `None` — очередь пуста.
    pub fn read(&self, buf: &mut [u8]) -> io::Result<Option<(Head, usize)>> {
        match self.0.try_io(Interest::READABLE, |fd| receive(fd.as_fd(), buf)) {
            Ok(got) => Ok(Some(got)),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Сколько пакетов не поместилось в очередь с прошлого вопроса: ядро обнуляет счёт при чтении.
    pub fn lost(&self) -> u32 {
        // SAFETY: нули — годное значение tpacket_stats.
        let mut stats: libc::tpacket_stats = unsafe { std::mem::zeroed() };
        let mut len = size_of_val(&stats) as libc::socklen_t;
        // SAFETY: `stats` и `len` живут весь вызов, длина — места под ответ.
        let rc = unsafe { libc::getsockopt(self.0.as_raw_fd(), libc::SOL_PACKET, libc::PACKET_STATISTICS, (&raw mut stats).cast(), &mut len) };
        if rc == 0 { stats.tp_drops } else { 0 }
    }
}

/// Ставит фильтр. Отдельно от сокета: проверяется на любом.
pub(super) fn attach(fd: BorrowedFd<'_>) -> io::Result<()> {
    let mut lines = program();
    let prog = libc::sock_fprog { len: lines.len() as u16, filter: lines.as_mut_ptr() };
    // SAFETY: `prog` и строки, на которые он указывает, живут весь вызов; ядро их копирует.
    let rc = unsafe {
        libc::setsockopt(fd.as_raw_fd(), libc::SOL_SOCKET, libc::SO_ATTACH_FILTER, (&raw const prog).cast(), size_of_val(&prog) as libc::socklen_t)
    };
    if rc == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

fn receive(fd: BorrowedFd<'_>, buf: &mut [u8]) -> io::Result<(Head, usize)> {
    // SAFETY: нули — годное значение sockaddr_ll.
    let mut at: libc::sockaddr_ll = unsafe { std::mem::zeroed() };
    let mut len = size_of_val(&at) as libc::socklen_t;
    // SAFETY: `buf`, `at` и `len` живут весь вызов, длины — их собственные.
    let n = unsafe { libc::recvfrom(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0, (&raw mut at).cast(), &mut len) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    let [a, b, c, d, e, f, ..] = at.sll_addr;
    Ok((Head { to_device: at.sll_pkttype == libc::PACKET_OUTGOING, from: [a, b, c, d, e, f] }, n as usize))
}
