//! Сокет generic netlink и запрос к нему.

use std::io;

use super::WgError;
use super::parse::*;
use crate::nl;

/// Потолок всего дампа: пир с ключом, счётчиками и десятком allowed-ips — сотни байт;
/// 4 МиБ — тысячи пиров, на роутере с 128–256 МБ дальше не читаем.
const DUMP_MAX: usize = 4 * 1024 * 1024;

/// Запрос genetlink с одним строковым атрибутом (имя семейства или устройства), порядок хоста.
pub(super) fn request(ty: u16, flags: u16, cmd: u8, attr: u16, name: &str) -> Result<Vec<u8>, WgError> {
    // Версия: у ctrl ядро её не проверяет, у wireguard — WG_GENL_VERSION.
    let mut body = vec![cmd, WG_GENL_VERSION, 0, 0];
    body.extend(nl::attr(attr, &[name.as_bytes(), &[0]].concat())?);
    Ok(nl::message(ty, flags, &body))
}

pub(super) struct Sock(pub(super) nl::Sock);

impl Sock {
    pub(super) fn open() -> io::Result<Sock> {
        nl::Sock::open(libc::NETLINK_GENERIC).map(Sock)
    }

    pub(super) fn send(&self, req: &[u8]) -> io::Result<()> {
        self.0.send(req)
    }

    pub(super) fn recv(&self) -> Result<Vec<u8>, WgError> {
        Ok(self.0.recv()?)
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
}
