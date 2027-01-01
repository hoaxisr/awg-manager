//! Пиры WireGuard/AmneziaWG через generic netlink (B16, ADR-0012): рукопожатие, endpoint и
//! счётчики без `exec wg/awg show` — процесс на каждый опрос стоит дороже чтения сокета.
//! Счётчики kernel-бэкенда — `/sys/class/net/<dev>/statistics` (`iface_bytes`).
//!
//! Заголовки netlink и числа атрибутов — в порядке байт хоста (на mips — big-endian),
//! порт и адрес в `sockaddr_in*` — сетевой порядок. Разбор берёт порядок параметром
//! (`Order`), чтобы тесты на x86 проверяли и big-endian.

mod keys;
mod parse;
mod sock;

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;

pub use keys::{Keys, PeerKeys, WgKeys};
use keys::parse_keys;
use parse::*;
use sock::*;

use crate::nl::NlError;
#[cfg(test)]
use crate::nl::NLMSG_HDRLEN;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Wireguard,
    Amneziawg,
}

impl Family {
    fn name(self) -> &'static str {
        match self {
            Family::Wireguard => "wireguard",
            Family::Amneziawg => "amneziawg",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerStat {
    pub public_key: [u8; 32],
    pub endpoint: Option<SocketAddr>,
    /// Unix-секунды; 0 (рукопожатия не было) → `None`.
    pub last_handshake: Option<u64>,
    pub rx: u64,
    pub tx: u64,
    /// Сети пира (адрес, длина префикса) — как их поставил владелец устройства (у nativewg
    /// — NDMS): по ним полное применение снимает лишние (приёмка задачи 17).
    pub allowed_ips: Vec<(IpAddr, u8)>,
}

#[derive(Debug, thiserror::Error)]
pub enum WgError {
    /// Семейства нет: модуль не загружен (`ENOENT` на запрос семейства).
    #[error("семейство generic netlink не найдено")]
    NoFamily,
    #[error("устройства нет")]
    NoDevice,
    #[error("netlink: {0}")]
    Io(#[from] io::Error),
    #[error("netlink: разбор ответа: {0}")]
    Malformed(&'static str),
}

impl From<NlError> for WgError {
    fn from(e: NlError) -> WgError {
        match e {
            NlError::Io(e) => WgError::Io(e),
            NlError::Malformed(what) => WgError::Malformed(what),
        }
    }
}

/// Рукопожатие моложе — пир на связи: WireGuard обновляет его не реже раза в ~2 минуты трафика.
pub const HANDSHAKE_FRESH: std::time::Duration = std::time::Duration::from_secs(180);

/// Блокирующий: зовётся из `spawn_blocking`.
pub trait WgRead: Send + Sync {
    fn peers(&self, family: Family, dev: &str) -> Result<Vec<PeerStat>, WgError>;
}

/// Прод. Сокет на каждый вызов, а не общий: ответ, опоздавший к прошлому вызову после
/// срока, не попадёт в следующий, а параллельные вызовы не делят очередь приёма.
/// Id семейства тоже не кэшируется: после перезагрузки модуля amneziawg он другой.
pub struct Netlink;

impl Netlink {
    fn dump(&self, family: Family, dev: &str) -> Result<Vec<u8>, WgError> {
        let s = Sock::open()?;
        s.send(&request(GENL_ID_CTRL, NLM_F_REQUEST, CTRL_CMD_GETFAMILY, CTRL_ATTR_FAMILY_NAME, family.name())?)?;
        let id = parse_family(&s.recv()?, HOST)?;
        s.send(&request(id, NLM_F_REQUEST | NLM_F_DUMP, WG_CMD_GET_DEVICE, WGDEVICE_A_IFNAME, dev)?)?;
        s.recv_dump()
    }
}

impl WgRead for Netlink {
    fn peers(&self, family: Family, dev: &str) -> Result<Vec<PeerStat>, WgError> {
        parse_dump(&self.dump(family, dev)?)
    }
}

impl WgKeys for Netlink {
    fn keys(&self, family: Family, dev: &str) -> Result<Keys, WgError> {
        parse_keys(&self.dump(family, dev)?, HOST)
    }
}

/// `rx_bytes`, `tx_bytes` устройства (счётчики kernel-бэкенда). Нет файла или не число — `None`.
pub fn iface_bytes(sysfs: &Path, dev: &str) -> Option<(u64, u64)> {
    let stats = sysfs.join(dev).join("statistics");
    let read = |f: &str| std::fs::read_to_string(stats.join(f)).ok()?.trim().parse::<u64>().ok();
    Some((read("rx_bytes")?, read("tx_bytes")?))
}

/// Пиры по имени устройства; устройства нет в таблице — `NoDevice`. Семейство не различается.
#[cfg(any(test, feature = "testkit"))]
#[derive(Default)]
pub struct FakeWg {
    devs: std::sync::Mutex<std::collections::HashMap<String, Vec<PeerStat>>>,
    keys: std::sync::Mutex<std::collections::HashMap<String, Keys>>,
    reads: std::sync::atomic::AtomicUsize,
    broken: std::sync::atomic::AtomicBool,
}

#[cfg(any(test, feature = "testkit"))]
impl FakeWg {
    pub fn set(&self, dev: &str, peers: Vec<PeerStat>) {
        self.devs.lock().unwrap().insert(dev.to_owned(), peers);
    }

    pub fn set_keys(&self, dev: &str, keys: Keys) {
        self.keys.lock().unwrap().insert(dev.to_owned(), keys);
    }

    /// Сколько раз читали.
    pub fn reads(&self) -> usize {
        self.reads.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Чтения отказывают, пока `true`.
    pub fn broken(&self, broken: bool) {
        self.broken.store(broken, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(any(test, feature = "testkit"))]
impl WgRead for FakeWg {
    fn peers(&self, _family: Family, dev: &str) -> Result<Vec<PeerStat>, WgError> {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.broken.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(WgError::Malformed("сломан"));
        }
        self.devs.lock().unwrap().get(dev).cloned().ok_or(WgError::NoDevice)
    }
}

#[cfg(any(test, feature = "testkit"))]
impl WgKeys for FakeWg {
    fn keys(&self, _family: Family, dev: &str) -> Result<Keys, WgError> {
        self.keys.lock().unwrap().get(dev).cloned().ok_or(WgError::NoDevice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    mod harness;
    mod dump;
    mod keys;
    mod system;

    use std::net::Ipv6Addr;
    use std::os::fd::AsRawFd;

    use awgm_devkit::TmpDir;
    use harness::*;
}
