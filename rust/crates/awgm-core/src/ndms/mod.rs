//! Канал к NDMS: транспорт RCI (ADR-0012). Писать в NDMS мимо этого модуля нельзя —
//! `Rci::post` виден только внутри `ndms` (порт `TestNoDirectRCICallers`).

use std::future::Future;
use std::pin::Pin;

#[cfg_attr(not(test), expect(dead_code, reason = "потребители — порты на WAN и ACL интерфейса модуля"))]
pub mod acl;
pub mod bus;
pub mod facade;
pub mod firmware;
pub mod forms;
pub mod guest;
pub mod hooks;
pub mod ifaces;
pub mod save;
mod scgi;
pub mod token;
pub mod transport;
pub mod write;

/// Версия прошивки: от неё зависит выпуск токена RCI (Р1, задача 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Firmware {
    pub major: u32,
    pub minor: u32,
}

impl Firmware {
    /// Q6 (решение владельца 20.12): минимум — 5.0.x.
    pub fn supported(&self) -> bool {
        self.major >= 5
    }
}

/// Второй канал к NDMS — `ndmc -c` (rci B5); в проде — `token::SysNdmc`.
pub trait Ndmc: Send + Sync {
    fn run<'a>(&'a self, cmd: &'a str) -> Pin<Box<dyn Future<Output = Result<String, NdmcError>> + Send + 'a>>;
}

#[derive(Debug, thiserror::Error)]
pub enum NdmcError {
    #[error("ndmc: нет такой команды")]
    NoSuchCommand,
    #[error("ndmc -c {cmd:?}: {detail}")]
    Failed { cmd: String, detail: String },
    #[error("ndmc -c {cmd:?}: нет ответа")]
    Timeout { cmd: String },
}
