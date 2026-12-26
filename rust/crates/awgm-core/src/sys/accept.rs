//! Слушающий сокет TCP, которому нехватка дескрипторов приёма не останавливает и не крутит.

use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::task::{Context, Poll, ready};

use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::net::TcpSocket;

use super::sockopt;

/// Столько соединений ждёт приёма; как у `TcpListener::bind`.
const QUEUE: u32 = 128;

pub struct Acceptor(AsyncFd<TcpListener>);

impl Acceptor {
    /// IPv4. Адреса у системы может ещё не быть: хук роутера приходит и раньше, чем адрес появится в ядре Linux.
    pub fn bind(addr: SocketAddr) -> io::Result<Acceptor> {
        let s = TcpSocket::new_v4()?;
        s.set_reuseaddr(true)?;
        sockopt::set(&s, libc::IPPROTO_IP, libc::IP_FREEBIND, 1)?;
        s.bind(addr)?;
        // Неблокирующий.
        let l = s.listen(QUEUE)?.into_std()?;
        // SAFETY: слушатель отдан AsyncFd во владение и наружу не выходит: дескриптор не закрывается и не
        // подменяется, пока жив AsyncFd, а `as_raw_fd` всегда возвращает его же.
        Ok(Acceptor(unsafe { AsyncFd::register_with_interest(l, Interest::READABLE) }?))
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.0.get_ref().local_addr()
    }

    pub fn poll_accept(&self, cx: &mut Context<'_>) -> Poll<(TcpStream, SocketAddr)> {
        loop {
            // Проба — на каждое пробуждение: ждать может и соединение, на которое не хватило дескрипторов или
            // памяти. Повтор ему — со следующим соединением или с концом принятого (его ждёт владелец), а не
            // сразу по кругу; остаток — освободилось не у него: об этом не узнать.
            if let Ok(got) = self.0.get_ref().accept() {
                return Poll::Ready(got);
            }
            // Отказ — только без рантайма.
            let Ok(mut on) = ready!(self.0.poll_read_ready(cx)) else { return Poll::Pending };
            on.clear_ready();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // B3. Мутация: без `IP_FREEBIND` → красный.
    #[tokio::test]
    async fn acceptor_binds_address_system_lacks() {
        // TEST-NET-1: ни у одной машины его нет.
        let addr: SocketAddr = "192.0.2.7:0".parse().unwrap();
        assert_eq!(TcpListener::bind(addr).unwrap_err().kind(), io::ErrorKind::AddrNotAvailable);
        assert_eq!(Acceptor::bind(addr).unwrap().local_addr().unwrap().ip(), addr.ip());
    }
}
