//! Выделенный DNS-резолвер и привязка сокетов к сетевому интерфейсу Linux.
//!
//! Когда заданы интерфейс и серверы DNS, все пакеты (DNS и TCP) уходят строго через
//! `SO_BINDTODEVICE` на указанный интерфейс, без отката на системный DNS или прямой маршрут.

mod dns;
mod guard;
#[cfg(any(test, feature = "testkit"))]
mod replies;
mod socket;
pub mod wgnl;

pub use dns::{QTYPE_A, QTYPE_AAAA, Record, record, resolve_v4_via_dns, resolve_via_dns, skip_name};
pub use guard::{is_outside, own_addrs};
#[cfg(any(test, feature = "testkit"))]
pub use replies::{build_dns_reply, serve_dns};
pub use socket::{connect_tcp_addrs, validate_interface};

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("неверное имя интерфейса")]
    InvalidInterface,
    #[error("интерфейс не поднят")]
    InterfaceDown,
    #[error("неверное доменное имя")]
    InvalidDomain,
    #[error("dns не ответил")]
    DnsFailed,
    #[error("имя не найдено")]
    NameNotFound,
    #[error("таймаут")]
    Timeout,
    #[error("сеть: {0}")]
    Io(std::io::ErrorKind),
}
