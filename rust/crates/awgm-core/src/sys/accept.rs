//! Слушающий сокет TCP, которому нехватка дескрипторов приёма не останавливает и не крутит.

use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::task::{Context, Poll, ready};

use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

pub struct Acceptor(AsyncFd<TcpListener>);

impl Acceptor {
    pub fn bind(addr: SocketAddr) -> io::Result<Acceptor> {
        let l = TcpListener::bind(addr)?;
        l.set_nonblocking(true)?;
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
