//! Выделенный DNS-резолвер и привязка сокетов к сетевому интерфейсу Linux.
//!
//! Когда заданы интерфейс и серверы DNS, все пакеты (DNS и TCP) уходят строго через
//! `SO_BINDTODEVICE` на указанный интерфейс, без отката на системный DNS или прямой маршрут.
//! Слушающие сокеты, общие у ядра и модулей, — [`accept`] и [`bind_udp_ahead`].

pub mod accept;
pub mod ctnl;
mod dns;
mod guard;
mod lookup;
mod nl;
mod ping;
#[cfg(any(test, feature = "testkit"))]
mod replies;
mod socket;
pub mod sockopt;
pub mod wgnl;

pub use dns::{QTYPE_A, QTYPE_AAAA, Record, read_message, record, resolve_v4_via_dns, resolve_via_dns, skip_name, write_message};
pub use guard::{device_addrs, is_outside, own_addrs};
pub use lookup::{name, ptr, reversed, txt};
pub use ping::ping_v4;
#[cfg(any(test, feature = "testkit"))]
pub use replies::{build_dns_reply, build_records_reply, serve_dns};
pub use socket::{bind_udp_ahead, connect_tcp_addrs, validate_interface};

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("неверное имя интерфейса")]
    InvalidInterface,
    #[error("интерфейс не поднят")]
    InterfaceDown,
    #[error("неверный домен")]
    InvalidDomain,
    #[error("dns не ответил")]
    DnsFailed,
    #[error("домен не найден")]
    NameNotFound,
    #[error("таймаут")]
    Timeout,
    #[error("{}", said(.0))]
    Io(std::io::ErrorKind),
}

/// Отказы соединения видит человек: в карточке туннеля, в журнале, при загрузке.
fn said(kind: &std::io::ErrorKind) -> String {
    use std::io::ErrorKind as K;
    match kind {
        K::NetworkUnreachable | K::NetworkDown => awgm_proto::net::NO_ROUTE.into(),
        K::HostUnreachable => "узел недоступен".into(),
        K::ConnectionRefused => "в соединении отказано".into(),
        K::ConnectionReset | K::ConnectionAborted => "соединение сброшено".into(),
        K::TimedOut => "таймаут".into(),
        k => format!("сеть: {k}"),
    }
}
