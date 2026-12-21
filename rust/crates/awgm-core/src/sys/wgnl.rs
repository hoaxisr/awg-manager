//! Пиры WireGuard/AmneziaWG через generic netlink (B16, ADR-0012): рукопожатие, endpoint и
//! счётчики без `exec wg/awg show` — процесс на каждый опрос стоит дороже чтения сокета.
//! Счётчики kernel-бэкенда — `/sys/class/net/<dev>/statistics` (`iface_bytes`).
//!
//! Заголовки netlink и числа атрибутов — в порядке байт хоста (на mips — big-endian),
//! порт и адрес в `sockaddr_in*` — сетевой порядок. Разбор берёт порядок параметром
//! (`Order`), чтобы тесты на x86 проверяли и big-endian.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;

const NLMSG_HDRLEN: usize = 16;
const GENL_HDRLEN: usize = 4;
const NLMSG_NOOP: u16 = 1;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NLMSG_MIN_TYPE: u16 = 0x10;
const NLM_F_REQUEST: u16 = 1;
const NLM_F_DUMP_INTR: u16 = 0x10;
const NLM_F_DUMP: u16 = 0x300;
/// Флаги NLA_F_NESTED и NLA_F_NET_BYTEORDER в старших битах типа атрибута.
const NLA_TYPE_MASK: u16 = 0x3fff;

const GENL_ID_CTRL: u16 = 0x10;
const CTRL_CMD_GETFAMILY: u8 = 3;
const CTRL_ATTR_FAMILY_ID: u16 = 1;
const CTRL_ATTR_FAMILY_NAME: u16 = 2;

/// uapi linux/wireguard.h; у amneziawg те же номера.
const WG_GENL_VERSION: u8 = 1;
const WG_CMD_GET_DEVICE: u8 = 0;
const WGDEVICE_A_IFNAME: u16 = 2;
const WGDEVICE_A_PEERS: u16 = 8;
const WGPEER_A_PUBLIC_KEY: u16 = 1;
const WGPEER_A_ENDPOINT: u16 = 4;
const WGPEER_A_LAST_HANDSHAKE_TIME: u16 = 6;
const WGPEER_A_RX_BYTES: u16 = 7;
const WGPEER_A_TX_BYTES: u16 = 8;
const WGPEER_A_ALLOWEDIPS: u16 = 9;
const WGALLOWEDIP_A_FAMILY: u16 = 1;
const WGALLOWEDIP_A_IPADDR: u16 = 2;
const WGALLOWEDIP_A_CIDR_MASK: u16 = 3;

/// Ядро кладёт в датаграмму дампа не больше 32 КиБ (netlink_dump); больше — MSG_TRUNC.
const RECV_BUF: usize = 32 * 1024;
/// Потолок всего дампа: пир с ключом, счётчиками и десятком allowed-ips — сотни байт;
/// 4 МиБ — тысячи пиров, на роутере с 128–256 МБ дальше не читаем.
const DUMP_MAX: usize = 4 * 1024 * 1024;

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

/// Блокирующий: зовётся из `spawn_blocking`.
pub trait WgRead: Send + Sync {
    fn peers(&self, family: Family, dev: &str) -> Result<Vec<PeerStat>, WgError>;
}

/// Прод. Сокет на каждый вызов, а не общий: ответ, опоздавший к прошлому вызову после
/// срока, не попадёт в следующий, а параллельные вызовы не делят очередь приёма.
/// Id семейства тоже не кэшируется: после перезагрузки модуля amneziawg он другой.
pub struct Netlink;

impl WgRead for Netlink {
    fn peers(&self, family: Family, dev: &str) -> Result<Vec<PeerStat>, WgError> {
        let s = Sock::open()?;
        s.send(&request(GENL_ID_CTRL, NLM_F_REQUEST, CTRL_CMD_GETFAMILY, CTRL_ATTR_FAMILY_NAME, family.name())?)?;
        let id = parse_family(&s.recv()?, HOST)?;
        s.send(&request(id, NLM_F_REQUEST | NLM_F_DUMP, WG_CMD_GET_DEVICE, WGDEVICE_A_IFNAME, dev)?)?;
        parse_dump(&s.recv_dump()?)
    }
}

pub(crate) fn parse_dump(msgs: &[u8]) -> Result<Vec<PeerStat>, WgError> {
    parse_dump_in(msgs, HOST)
}

/// `rx_bytes`, `tx_bytes` устройства (счётчики kernel-бэкенда). Нет файла или не число — `None`.
pub fn iface_bytes(sysfs: &Path, dev: &str) -> Option<(u64, u64)> {
    let stats = sysfs.join(dev).join("statistics");
    let read = |f: &str| std::fs::read_to_string(stats.join(f)).ok()?.trim().parse::<u64>().ok();
    Some((read("rx_bytes")?, read("tx_bytes")?))
}

/// Порядок байт чисел netlink: в проде — хоста, в тестах — оба.
#[derive(Debug, Clone, Copy)]
struct Order {
    big: bool,
}

const HOST: Order = Order { big: cfg!(target_endian = "big") };

impl Order {
    fn u16(self, b: [u8; 2]) -> u16 {
        if self.big { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) }
    }
    fn u32(self, b: [u8; 4]) -> u32 {
        if self.big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) }
    }
    fn u64(self, b: [u8; 8]) -> u64 {
        if self.big { u64::from_be_bytes(b) } else { u64::from_le_bytes(b) }
    }
}

/// Первые `N` байт; меньше — `Malformed(what)`.
fn head<const N: usize>(b: &[u8], what: &'static str) -> Result<[u8; N], WgError> {
    b.get(..N).and_then(|h| h.try_into().ok()).ok_or(WgError::Malformed(what))
}

/// Ошибка ядра (отрицательный errno в NLMSG_ERROR/NLMSG_DONE); 0 — не ошибка,
/// положительный код ядро не шлёт.
fn errno(body: &[u8], o: Order) -> Result<(), WgError> {
    match o.u32(head(body, "код ошибки")?) as i32 {
        0 => Ok(()),
        e if e > 0 => Err(WgError::Malformed("положительный код ошибки")),
        e if e.wrapping_neg() == libc::ENOENT => Err(WgError::NoFamily),
        // EOPNOTSUPP: устройство есть, но другого семейства (wireguard ↔ amneziawg) —
        // для вызывающего это «устройства этого семейства нет».
        e if e.wrapping_neg() == libc::ENODEV || e.wrapping_neg() == libc::EOPNOTSUPP => Err(WgError::NoDevice),
        e => Err(WgError::Io(io::Error::from_raw_os_error(e.wrapping_neg()))),
    }
}

/// Следующее сообщение из `buf`: (тип, флаги, тело).
fn next_msg<'a>(buf: &mut &'a [u8], o: Order) -> Result<(u16, u16, &'a [u8]), WgError> {
    let len = o.u32(head(buf, "заголовок сообщения")?) as usize;
    if len < NLMSG_HDRLEN || len > buf.len() {
        return Err(WgError::Malformed("длина сообщения"));
    }
    let ty = o.u16([buf[4], buf[5]]);
    let flags = o.u16([buf[6], buf[7]]);
    let body = &buf[NLMSG_HDRLEN..len];
    *buf = &buf[len.next_multiple_of(4).min(buf.len())..];
    Ok((ty, flags, body))
}

/// Следующий атрибут из `buf`: (тип без флагов, значение).
fn next_attr<'a>(buf: &mut &'a [u8], o: Order) -> Result<(u16, &'a [u8]), WgError> {
    let h: [u8; 4] = head(buf, "заголовок атрибута")?;
    let len = o.u16([h[0], h[1]]) as usize;
    if len < 4 || len > buf.len() {
        return Err(WgError::Malformed("длина атрибута"));
    }
    let value = &buf[4..len];
    *buf = &buf[len.next_multiple_of(4).min(buf.len())..];
    Ok((o.u16([h[2], h[3]]) & NLA_TYPE_MASK, value))
}

/// Атрибуты genetlink-сообщения (за `genlmsghdr`).
fn genl_attrs(body: &[u8]) -> Result<&[u8], WgError> {
    body.get(GENL_HDRLEN..).ok_or(WgError::Malformed("заголовок genetlink"))
}

/// Пир дампа; поля, которых нет в сообщении, — `None`: продолжение пира их не несёт.
struct Part {
    key: [u8; 32],
    endpoint: Option<SocketAddr>,
    handshake: Option<u64>,
    rx: Option<u64>,
    tx: Option<u64>,
    allowed: Vec<(IpAddr, u8)>,
}

fn parse_peer(mut buf: &[u8], o: Order) -> Result<Part, WgError> {
    let (mut key, mut p) = (None, Part { key: [0; 32], endpoint: None, handshake: None, rx: None, tx: None, allowed: Vec::new() });
    while !buf.is_empty() {
        let (ty, v) = next_attr(&mut buf, o)?;
        match ty {
            WGPEER_A_PUBLIC_KEY => key = Some(exact(v, "длина ключа")?),
            // Значение неожиданной длины пропускается (поле остаётся None/0), как в wg-tools:
            // иное ядро не роняет весь дамп. Ключ — нет: без него пир не опознать.
            WGPEER_A_ENDPOINT => p.endpoint = endpoint(v, o),
            // Ядро кладёт __kernel_timespec (16 байт); 8 байт — timespec 32-битного ядра.
            WGPEER_A_LAST_HANDSHAKE_TIME => {
                let secs = match v.len() {
                    16 => o.u64(exact(&v[..8], "рукопожатие")?) as i64,
                    8 => i64::from(o.u32(exact(&v[..4], "рукопожатие")?) as i32),
                    _ => continue,
                };
                p.handshake = Some(u64::try_from(secs).unwrap_or(0));
            }
            WGPEER_A_RX_BYTES => p.rx = exact(v, "rx").ok().map(|b| o.u64(b)),
            WGPEER_A_TX_BYTES => p.tx = exact(v, "tx").ok().map(|b| o.u64(b)),
            WGPEER_A_ALLOWEDIPS => {
                let mut list = v;
                while !list.is_empty() {
                    if let Some(net) = allowed_ip(next_attr(&mut list, o)?.1, o)? {
                        p.allowed.push(net);
                    }
                }
            }
            _ => {}
        }
    }
    p.key = key.ok_or(WgError::Malformed("пир без ключа"))?;
    Ok(p)
}

/// Сеть пира; неполная или иного семейства — `None` (как неожиданная длина поля выше).
fn allowed_ip(mut buf: &[u8], o: Order) -> Result<Option<(IpAddr, u8)>, WgError> {
    let (mut family, mut ip, mut cidr) = (None, None, None);
    while !buf.is_empty() {
        let (ty, v) = next_attr(&mut buf, o)?;
        match ty {
            WGALLOWEDIP_A_FAMILY => family = exact(v, "семейство").ok().map(|b| i32::from(o.u16(b))),
            WGALLOWEDIP_A_IPADDR => ip = Some(v),
            WGALLOWEDIP_A_CIDR_MASK => cidr = exact::<1>(v, "длина префикса").ok().map(|b| b[0]),
            _ => {}
        }
    }
    let ip = match (family, ip) {
        (Some(libc::AF_INET), Some(v)) => exact::<4>(v, "адрес").ok().map(IpAddr::from),
        (Some(libc::AF_INET6), Some(v)) => exact::<16>(v, "адрес").ok().map(IpAddr::from),
        _ => None,
    };
    Ok(ip.zip(cidr))
}

fn exact<const N: usize>(v: &[u8], what: &'static str) -> Result<[u8; N], WgError> {
    v.try_into().map_err(|_| WgError::Malformed(what))
}

/// `sockaddr_in`/`sockaddr_in6`: семейство — порядок хоста, порт и адрес — сетевой.
/// Иное семейство или длина — `None`.
fn endpoint(v: &[u8], o: Order) -> Option<SocketAddr> {
    let family = o.u16(v.get(..2)?.try_into().ok()?);
    let port = u16::from_be_bytes(v.get(2..4)?.try_into().ok()?);
    match (i32::from(family), v.len()) {
        (libc::AF_INET, 16) => {
            let ip: [u8; 4] = v[4..8].try_into().ok()?;
            Some(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::from(ip), port)))
        }
        (libc::AF_INET6, 28) => {
            let flowinfo = u32::from_be_bytes(v[4..8].try_into().ok()?);
            let ip: [u8; 16] = v[8..24].try_into().ok()?;
            let scope = o.u32(v[24..28].try_into().ok()?);
            Some(SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::from(ip), port, flowinfo, scope)))
        }
        _ => None,
    }
}

fn parse_dump_in(msgs: &[u8], o: Order) -> Result<Vec<PeerStat>, WgError> {
    let mut parts: Vec<Part> = Vec::new();
    let mut buf = msgs;
    while !buf.is_empty() {
        let (ty, flags, body) = next_msg(&mut buf, o)?;
        // Пиры менялись во время дампа: часть могла пропасть или повториться.
        if flags & NLM_F_DUMP_INTR != 0 {
            return Err(WgError::Io(io::Error::from_raw_os_error(libc::EINTR)));
        }
        match ty {
            NLMSG_NOOP => {}
            NLMSG_ERROR => errno(body, o)?,
            NLMSG_DONE => {
                errno(body, o)?;
                return Ok(parts.into_iter().map(Part::finish).collect());
            }
            t if t < NLMSG_MIN_TYPE => return Err(WgError::Malformed("тип сообщения")),
            _ => {
                let mut attrs = genl_attrs(body)?;
                while !attrs.is_empty() {
                    let (ty, mut peers) = next_attr(&mut attrs, o)?;
                    if ty != WGDEVICE_A_PEERS {
                        continue;
                    }
                    while !peers.is_empty() {
                        let p = parse_peer(next_attr(&mut peers, o)?.1, o)?;
                        match parts.last_mut() {
                            // Пир не влез в сообщение: ядро продолжает его в следующем с тем же ключом.
                            Some(last) if last.key == p.key => last.merge(p),
                            _ => parts.push(p),
                        }
                    }
                }
            }
        }
    }
    // Без NLMSG_DONE дамп не полон.
    Err(WgError::Malformed("нет NLMSG_DONE"))
}

impl Part {
    fn merge(&mut self, next: Part) {
        self.endpoint = self.endpoint.or(next.endpoint);
        self.handshake = self.handshake.or(next.handshake);
        self.rx = self.rx.or(next.rx);
        self.tx = self.tx.or(next.tx);
        self.allowed.extend(next.allowed);
    }

    fn finish(self) -> PeerStat {
        PeerStat {
            public_key: self.key,
            endpoint: self.endpoint,
            last_handshake: self.handshake.filter(|&s| s != 0),
            rx: self.rx.unwrap_or(0),
            tx: self.tx.unwrap_or(0),
            allowed_ips: self.allowed,
        }
    }
}

/// Датаграмма закончила дамп: в ней NLMSG_DONE или NLMSG_ERROR.
fn ends_dump(mut d: &[u8], o: Order) -> Result<bool, WgError> {
    while !d.is_empty() {
        if matches!(next_msg(&mut d, o)?.0, NLMSG_DONE | NLMSG_ERROR) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Id семейства из ответа CTRL_CMD_GETFAMILY.
fn parse_family(msgs: &[u8], o: Order) -> Result<u16, WgError> {
    let mut buf = msgs;
    while !buf.is_empty() {
        let (ty, _, body) = next_msg(&mut buf, o)?;
        match ty {
            NLMSG_ERROR => errno(body, o)?,
            GENL_ID_CTRL => {
                let mut attrs = genl_attrs(body)?;
                while !attrs.is_empty() {
                    if let (CTRL_ATTR_FAMILY_ID, v) = next_attr(&mut attrs, o)? {
                        return Ok(o.u16(exact(v, "id семейства")?));
                    }
                }
            }
            _ => {}
        }
    }
    Err(WgError::Malformed("нет id семейства"))
}

/// Запрос genetlink с одним строковым атрибутом (имя семейства или устройства), порядок хоста.
fn request(ty: u16, flags: u16, cmd: u8, attr: u16, name: &str) -> Result<Vec<u8>, WgError> {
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
struct Sock(OwnedFd);

impl Sock {
    fn open() -> io::Result<Sock> {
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

    fn send(&self, req: &[u8]) -> io::Result<()> {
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
    fn recv_dump(&self) -> Result<Vec<u8>, WgError> {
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
    fn recv(&self) -> Result<Vec<u8>, WgError> {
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

/// Пиры по имени устройства; устройства нет в таблице — `NoDevice`. Семейство не различается.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct FakeWg(std::sync::Mutex<std::collections::HashMap<String, Vec<PeerStat>>>);

#[cfg(test)]
impl FakeWg {
    pub(crate) fn set(&self, dev: &str, peers: Vec<PeerStat>) {
        self.0.lock().unwrap().insert(dev.to_owned(), peers);
    }
}

#[cfg(test)]
impl WgRead for FakeWg {
    fn peers(&self, _family: Family, dev: &str) -> Result<Vec<PeerStat>, WgError> {
        self.0.lock().unwrap().get(dev).cloned().ok_or(WgError::NoDevice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::exec;
    use crate::testutil::{TmpDir, prod_sources};

    const LE: Order = Order { big: false };
    const BE: Order = Order { big: true };
    const FAMILY: u16 = 0x1b;
    const KEY_A: [u8; 32] = [0xa1; 32];
    const KEY_B: [u8; 32] = [0xb2; 32];
    const KEY_C: [u8; 32] = [0xc3; 32];
    const HS: u64 = 1_766_000_000;
    // Байты разные: перепутанный порядок даёт другое число, а не то же.
    const RX: u64 = 0x0102_0304_0506_0708;
    const TX: u64 = 0x1112_1314_1516_1718;

    fn u16b(o: Order, v: u16) -> [u8; 2] {
        if o.big { v.to_be_bytes() } else { v.to_le_bytes() }
    }
    fn u32b(o: Order, v: u32) -> [u8; 4] {
        if o.big { v.to_be_bytes() } else { v.to_le_bytes() }
    }
    fn u64b(o: Order, v: u64) -> [u8; 8] {
        if o.big { v.to_be_bytes() } else { v.to_le_bytes() }
    }

    fn attr(o: Order, ty: u16, payload: &[u8]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend(u16b(o, (4 + payload.len()) as u16));
        b.extend(u16b(o, ty));
        b.extend(payload);
        b.resize(b.len().next_multiple_of(4), 0);
        b
    }

    fn nested(o: Order, ty: u16, parts: &[Vec<u8>]) -> Vec<u8> {
        attr(o, ty | 0x8000, &parts.concat())
    }

    fn msg(o: Order, ty: u16, flags: u16, body: &[u8]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend(u32b(o, (NLMSG_HDRLEN + body.len()) as u32));
        b.extend(u16b(o, ty));
        b.extend(u16b(o, flags));
        b.extend(u32b(o, 7));
        b.extend(u32b(o, 0));
        b.extend(body);
        b
    }

    fn genl(o: Order, ty: u16, attrs: &[Vec<u8>]) -> Vec<u8> {
        let mut body = vec![WG_CMD_GET_DEVICE, WG_GENL_VERSION, 0, 0];
        body.extend(attrs.concat());
        msg(o, ty, 2 /* NLM_F_MULTI */, &body)
    }

    fn done(o: Order) -> Vec<u8> {
        msg(o, NLMSG_DONE, 2, &u32b(o, 0))
    }

    fn err(o: Order, errno: i32) -> Vec<u8> {
        let mut body = u32b(o, (-errno) as u32).to_vec();
        body.extend([0u8; NLMSG_HDRLEN]);
        msg(o, NLMSG_ERROR, 0, &body)
    }

    fn sin(o: Order, ip: [u8; 4], port: u16) -> Vec<u8> {
        let mut b = u16b(o, libc::AF_INET as u16).to_vec();
        b.extend(port.to_be_bytes());
        b.extend(ip);
        b.extend([0u8; 8]);
        b
    }

    fn sin6(o: Order, ip: Ipv6Addr, port: u16) -> Vec<u8> {
        let mut b = u16b(o, libc::AF_INET6 as u16).to_vec();
        b.extend(port.to_be_bytes());
        b.extend([0u8; 4]);
        b.extend(ip.octets());
        b.extend([0u8; 4]);
        b
    }

    fn ts16(o: Order, secs: u64) -> Vec<u8> {
        [u64b(o, secs), u64b(o, 123)].concat()
    }

    /// Пир с номером `i` в списке; `fields` — атрибуты WGPEER_A_*.
    fn peer(o: Order, i: u16, key: [u8; 32], fields: &[Vec<u8>]) -> Vec<u8> {
        let mut parts = vec![attr(o, WGPEER_A_PUBLIC_KEY, &key)];
        parts.extend_from_slice(fields);
        nested(o, i, &parts)
    }

    fn device(o: Order, peers: &[Vec<u8>]) -> Vec<u8> {
        genl(o, FAMILY, &[attr(o, 1, &u32b(o, 21)), attr(o, WGDEVICE_A_IFNAME, b"opkgtun0\0"), nested(o, WGDEVICE_A_PEERS, peers)])
    }

    fn v6() -> Ipv6Addr {
        "2001:db8::1".parse().unwrap()
    }

    fn two_peers(o: Order) -> Vec<u8> {
        let a = peer(o, 0, KEY_A, &[
            attr(o, WGPEER_A_ENDPOINT, &sin(o, [1, 2, 3, 4], 51820)),
            attr(o, WGPEER_A_LAST_HANDSHAKE_TIME, &ts16(o, HS)),
            attr(o, WGPEER_A_RX_BYTES, &u64b(o, RX)),
            attr(o, WGPEER_A_TX_BYTES, &u64b(o, TX)),
        ]);
        let b = peer(o, 1, KEY_B, &[
            attr(o, WGPEER_A_ENDPOINT, &sin6(o, v6(), 443)),
            attr(o, WGPEER_A_LAST_HANDSHAKE_TIME, &ts16(o, HS + 5)),
            attr(o, WGPEER_A_RX_BYTES, &u64b(o, TX)),
            attr(o, WGPEER_A_TX_BYTES, &u64b(o, RX)),
        ]);
        [device(o, &[a, b]), done(o)].concat()
    }

    fn want_two() -> Vec<PeerStat> {
        vec![
            PeerStat { public_key: KEY_A, endpoint: Some("1.2.3.4:51820".parse().unwrap()), last_handshake: Some(HS), rx: RX, tx: TX, allowed_ips: vec![] },
            PeerStat { public_key: KEY_B, endpoint: Some("[2001:db8::1]:443".parse().unwrap()), last_handshake: Some(HS + 5), rx: TX, tx: RX, allowed_ips: vec![] },
        ]
    }

    #[test]
    fn rci_b16_dump_parsed_two_peers() {
        for o in [LE, BE] {
            assert_eq!(parse_dump_in(&two_peers(o), o).unwrap(), want_two(), "{o:?}");
        }
        // Не холостой: кадры другого порядка дают другое (или отказ).
        assert!(parse_dump_in(&two_peers(BE), LE).ok() != Some(want_two()));
        // Прод-вход — порядок хоста.
        assert_eq!(parse_dump(&two_peers(HOST)).unwrap(), want_two());
    }

    #[test]
    fn rci_b16_handshake_zero_is_none() {
        for o in [LE, BE] {
            let p = peer(o, 0, KEY_A, &[attr(o, WGPEER_A_LAST_HANDSHAKE_TIME, &ts16(o, 0))]);
            let got = parse_dump_in(&[device(o, &[p]), done(o)].concat(), o).unwrap();
            assert_eq!(got, vec![PeerStat { public_key: KEY_A, endpoint: None, last_handshake: None, rx: 0, tx: 0, allowed_ips: vec![] }]);
        }
    }

    #[test]
    fn rci_b16_handshake_8_byte_timespec() {
        for o in [LE, BE] {
            let ts = [u32b(o, 1_700_000_000), u32b(o, 999)].concat();
            let p = peer(o, 0, KEY_A, &[attr(o, WGPEER_A_LAST_HANDSHAKE_TIME, &ts)]);
            let got = parse_dump_in(&[device(o, &[p]), done(o)].concat(), o).unwrap();
            assert_eq!(got[0].last_handshake, Some(1_700_000_000), "{o:?}");
            // Нулевые 8 байт — тоже «не было».
            let p = peer(o, 0, KEY_A, &[attr(o, WGPEER_A_LAST_HANDSHAKE_TIME, &[0u8; 8])]);
            assert_eq!(parse_dump_in(&[device(o, &[p]), done(o)].concat(), o).unwrap()[0].last_handshake, None);
        }
    }

    /// Сеть пира: WGALLOWEDIP_A_FAMILY (порядок хоста), _IPADDR (сетевой), _CIDR_MASK.
    fn allowed(o: Order, i: u16, family: i32, ip: &[u8], cidr: u8) -> Vec<u8> {
        let family = u16::try_from(family).unwrap();
        nested(o, i, &[attr(o, 1, &u16b(o, family)), attr(o, 2, ip), attr(o, 3, &[cidr])])
    }

    // Приёмка задачи 17: сети пира — из дампа, и из продолжения пира в следующем
    // сообщении; неполная запись (без адреса) пропущена. Мутация: продолжение не
    // сливается → красный.
    #[test]
    fn rci_b16_allowed_ips_parsed_across_messages() {
        let v6: Ipv6Addr = "fd00:250::".parse().unwrap();
        for o in [LE, BE] {
            let a1 = peer(o, 0, KEY_A, &[nested(o, WGPEER_A_ALLOWEDIPS, &[
                allowed(o, 0, libc::AF_INET, &[10, 250, 250, 0], 24),
                nested(o, 1, &[attr(o, 1, &u16b(o, 2))]),
            ])]);
            let a2 = peer(o, 0, KEY_A, &[nested(o, WGPEER_A_ALLOWEDIPS, &[allowed(o, 0, libc::AF_INET6, &v6.octets(), 64)])]);
            let got = parse_dump_in(&[device(o, &[a1]), device(o, &[a2]), done(o)].concat(), o).unwrap();
            assert_eq!(got.len(), 1, "{o:?}");
            assert_eq!(got[0].allowed_ips, vec![(IpAddr::from([10, 250, 250, 0]), 24), (IpAddr::V6(v6), 64)], "{o:?}");
        }
    }

    #[test]
    fn rci_b16_peer_continued_in_second_message_merged() {
        for o in [LE, BE] {
            let a = peer(o, 0, KEY_A, &[attr(o, WGPEER_A_RX_BYTES, &u64b(o, 1)), attr(o, WGPEER_A_TX_BYTES, &u64b(o, 2))]);
            let b1 = peer(o, 1, KEY_B, &[
                attr(o, WGPEER_A_ENDPOINT, &sin(o, [5, 6, 7, 8], 1000)),
                attr(o, WGPEER_A_LAST_HANDSHAKE_TIME, &ts16(o, HS)),
                attr(o, WGPEER_A_RX_BYTES, &u64b(o, RX)),
                attr(o, WGPEER_A_TX_BYTES, &u64b(o, TX)),
                nested(o, 9, &[nested(o, 0, &[attr(o, 1, &u16b(o, 2))])]),
            ]);
            // Продолжение в ядре — ключ и остаток allowed-ips (netlink.c get_peer).
            let b2 = peer(o, 0, KEY_B, &[nested(o, 9, &[nested(o, 0, &[attr(o, 1, &u16b(o, 10))])])]);
            let c = peer(o, 1, KEY_C, &[attr(o, WGPEER_A_RX_BYTES, &u64b(o, 3))]);
            let d = [device(o, &[a, b1]), device(o, &[b2, c]), done(o)].concat();
            let got = parse_dump_in(&d, o).unwrap();
            let keys: Vec<_> = got.iter().map(|p| p.public_key).collect();
            assert_eq!(keys, vec![KEY_A, KEY_B, KEY_C], "{o:?}");
            assert_eq!(
                got[1],
                PeerStat { public_key: KEY_B, endpoint: Some("5.6.7.8:1000".parse().unwrap()), last_handshake: Some(HS), rx: RX, tx: TX, allowed_ips: vec![] }
            );
            assert_eq!((got[2].rx, got[2].tx), (3, 0));
        }
    }

    // Значение неожиданной длины — поле пропущено, остальное разобрано, дамп не отвергнут.
    #[test]
    fn rci_b16_unexpected_attr_length_skipped() {
        for o in [LE, BE] {
            let odd = peer(o, 0, KEY_A, &[
                attr(o, WGPEER_A_ENDPOINT, &sin(o, [1, 2, 3, 4], 51820)[..12]),
                attr(o, WGPEER_A_LAST_HANDSHAKE_TIME, &[1u8; 12]),
                attr(o, WGPEER_A_RX_BYTES, &u32b(o, 9)),
                attr(o, WGPEER_A_TX_BYTES, &u64b(o, TX)),
            ]);
            let v6_short = peer(o, 1, KEY_B, &[
                attr(o, WGPEER_A_ENDPOINT, &sin6(o, v6(), 443)[..24]),
                attr(o, WGPEER_A_LAST_HANDSHAKE_TIME, &ts16(o, HS)),
                attr(o, WGPEER_A_RX_BYTES, &u64b(o, RX)),
                attr(o, WGPEER_A_TX_BYTES, &[0u8; 4]),
            ]);
            let ok = peer(o, 2, KEY_C, &[attr(o, WGPEER_A_ENDPOINT, &sin(o, [5, 6, 7, 8], 1000)), attr(o, WGPEER_A_RX_BYTES, &u64b(o, 3))]);
            let got = parse_dump_in(&[device(o, &[odd, v6_short, ok]), done(o)].concat(), o).unwrap();
            assert_eq!(
                got,
                vec![
                    PeerStat { public_key: KEY_A, endpoint: None, last_handshake: None, rx: 0, tx: TX, allowed_ips: vec![] },
                    PeerStat { public_key: KEY_B, endpoint: None, last_handshake: Some(HS), rx: RX, tx: 0, allowed_ips: vec![] },
                    PeerStat { public_key: KEY_C, endpoint: Some("5.6.7.8:1000".parse().unwrap()), last_handshake: None, rx: 3, tx: 0, allowed_ips: vec![] },
                ],
                "{o:?}"
            );
        }
    }

    #[test]
    fn rci_b16_truncated_or_garbage_is_malformed_not_panic() {
        for o in [LE, BE] {
            let d = two_peers(o);
            for n in 0..d.len() {
                match parse_dump_in(&d[..n], o) {
                    Err(WgError::Malformed(_)) => {}
                    other => panic!("префикс {n}/{}: {other:?}", d.len()),
                }
            }
            // Атрибут длиннее остатка сообщения.
            let mut bad = device(o, &[peer(o, 0, KEY_A, &[])]);
            let at = NLMSG_HDRLEN + GENL_HDRLEN;
            bad[at..at + 2].copy_from_slice(&u16b(o, 0xfff0));
            assert!(matches!(parse_dump_in(&[bad, done(o)].concat(), o), Err(WgError::Malformed(_))));
            // Ключ не 32 байта.
            let short = nested(o, 0, &[attr(o, WGPEER_A_PUBLIC_KEY, &[1; 31])]);
            assert!(matches!(parse_dump_in(&[device(o, &[short]), done(o)].concat(), o), Err(WgError::Malformed(_))));
        }
        let zeros = vec![0u8; 1024 * 1024];
        assert!(matches!(parse_dump(&zeros), Err(WgError::Malformed(_))));
        // Мусор: любой исход, кроме паники.
        let mut x: u32 = 0x1234_5678;
        for len in [3usize, 17, 64, 333, 4096] {
            let junk: Vec<u8> = (0..len)
                .map(|_| {
                    x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (x >> 24) as u8
                })
                .collect();
            let _ = parse_dump_in(&junk, LE);
            let _ = parse_dump_in(&junk, BE);
            let _ = parse_family(&junk, LE);
        }
    }

    #[test]
    fn rci_b16_error_message_enodev_is_no_device() {
        for o in [LE, BE] {
            assert!(matches!(parse_dump_in(&err(o, libc::ENODEV), o), Err(WgError::NoDevice)), "{o:?}");
            assert!(matches!(parse_family(&err(o, libc::ENOENT), o), Err(WgError::NoFamily)), "{o:?}");
            match parse_dump_in(&err(o, libc::EPERM), o) {
                Err(WgError::Io(e)) => assert_eq!(e.raw_os_error(), Some(libc::EPERM)),
                other => panic!("{other:?}"),
            }
            // Устройство другого семейства (wireguard ↔ amneziawg).
            assert!(matches!(parse_dump_in(&err(o, libc::EOPNOTSUPP), o), Err(WgError::NoDevice)), "{o:?}");
            // Положительный код ядро не шлёт.
            assert!(matches!(parse_dump_in(&msg(o, NLMSG_ERROR, 0, &u32b(o, 5)), o), Err(WgError::Malformed(_))));
            assert!(matches!(parse_family(&msg(o, NLMSG_ERROR, 0, &u32b(o, 5)), o), Err(WgError::Malformed(_))));
            // Код i32::MIN: смена знака переполнилась бы.
            assert!(matches!(parse_dump_in(&msg(o, NLMSG_ERROR, 0, &u32b(o, 0x8000_0000)), o), Err(WgError::Io(_))));
            // Ошибка дампа в NLMSG_DONE (netlink_dump кладёт её туда).
            let d = [device(o, &[]), msg(o, NLMSG_DONE, 2, &u32b(o, (-libc::EMSGSIZE) as u32))].concat();
            assert!(matches!(parse_dump_in(&d, o), Err(WgError::Io(_))));
            // Дамп прерван изменением пиров: данные несогласованы.
            let intr = [genl(o, FAMILY, &[]), msg(o, NLMSG_DONE, 2 | NLM_F_DUMP_INTR, &u32b(o, 0))].concat();
            assert!(matches!(parse_dump_in(&intr, o), Err(WgError::Io(_))));
            let fam = genl(o, GENL_ID_CTRL, &[attr(o, CTRL_ATTR_FAMILY_NAME, b"amneziawg\0"), attr(o, CTRL_ATTR_FAMILY_ID, &u16b(o, FAMILY))]);
            assert_eq!(parse_family(&fam, o).unwrap(), FAMILY, "{o:?}");
        }
    }

    #[test]
    fn rci_b16_iface_bytes_from_sysfs() {
        let d = TmpDir::new("wgnl");
        std::fs::create_dir_all(d.join("opkgtun0/statistics")).unwrap();
        std::fs::write(d.join("opkgtun0/statistics/rx_bytes"), "123\n").unwrap();
        std::fs::write(d.join("opkgtun0/statistics/tx_bytes"), "456\n").unwrap();
        assert_eq!(iface_bytes(&d, "opkgtun0"), Some((123, 456)));
        assert_eq!(iface_bytes(&d, "opkgtun1"), None);
        std::fs::remove_file(d.join("opkgtun0/statistics/tx_bytes")).unwrap();
        assert_eq!(iface_bytes(&d, "opkgtun0"), None);
    }

    const COUNTER_ARGS: [&str; 5] = ["\"show\"", "\"dump\"", "\"showconf\"", "\"latest-handshakes\"", "\"transfer\""];

    fn word_at(code: &str, at: usize, w: &str) -> bool {
        let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
        let b = code.as_bytes();
        (at == 0 || !ident(b[at - 1])) && b.get(at + w.len()).is_none_or(|&c| !ident(c))
    }

    /// Строки с вызовом `awg`/`wg` (имя константы или путь) с аргументом-счётчиком в окне ±3 строки.
    fn counter_exec(code: &str) -> Vec<String> {
        let lines: Vec<&str> = code.lines().collect();
        let paths = [format!("\"{}\"", exec::AWG), format!("\"{}\"", exec::WG)];
        let names = |l: &str| {
            ["AWG", "WG"].iter().any(|w| l.match_indices(w).any(|(at, _)| word_at(l, at, w))) || paths.iter().any(|p| l.contains(p.as_str()))
        };
        let mut hits = Vec::new();
        for (i, l) in lines.iter().enumerate() {
            if !names(l) {
                continue;
            }
            let win = lines[i.saturating_sub(3)..(i + 4).min(lines.len())].join("\n");
            if COUNTER_ARGS.iter().any(|a| win.contains(a)) {
                hits.push(l.trim().to_owned());
            }
        }
        hits
    }

    // B16: счётчики и рукопожатие — только netlink и sysfs, процесс `wg/awg show` не запускается.
    #[test]
    fn rci_b16_no_exec_for_counters() {
        assert_eq!(counter_exec("Cmd {\n    program: AWG,\n    args: vec![\"show\".into()],\n}").len(), 1);
        assert_eq!(counter_exec("Cmd { program: exec::WG, args: vec![dev, \"transfer\".into()] }").len(), 1);
        assert_eq!(counter_exec(&format!("let p = \"{}\";\nargs: vec![\"dump\".into()]", exec::AWG)).len(), 1);
        assert!(counter_exec("Cmd { program: AWG, args: vec![\"setconf\".into()] }").is_empty());
        assert!(counter_exec("const AWGM: &str = \"show\";").is_empty());
        let mut bad = Vec::new();
        for (rel, code) in prod_sources() {
            bad.extend(counter_exec(&code).into_iter().map(|l| format!("{rel}: {l}")));
            if rel.ends_with("wgnl.rs") {
                assert!(
                    !code.match_indices("exec").any(|(at, _)| word_at(&code, at, "exec")) && !code.contains("process::"),
                    "sys/wgnl.rs запускает процессы"
                );
            }
        }
        assert!(bad.is_empty(), "счётчики через exec (B16): {bad:?}");
    }

    // Живой сокет хоста: amneziawg тут не загружен (или нет прав на устройство) —
    // ответ ядра разобран, а не сбой сокета или разбора.
    #[test]
    fn rci_b16_socket_cloexec_and_live_roundtrip() {
        let s = match Sock::open() {
            Ok(s) => s,
            // Песочница без netlink (seccomp, контейнер): проверять нечего — тест пропускается.
            Err(e) if matches!(e.raw_os_error(), Some(libc::EAFNOSUPPORT | libc::EPERM)) => return,
            Err(e) => panic!("{e}"),
        };
        // SAFETY: fd открыт и принадлежит `s`; F_GETFD не принимает указателей.
        let fl = unsafe { libc::fcntl(s.0.as_raw_fd(), libc::F_GETFD) };
        assert!(fl >= 0 && fl & libc::FD_CLOEXEC != 0, "{fl}");
        // Запрос семейства собран верно: ядро находит само nlctrl.
        s.send(&request(GENL_ID_CTRL, NLM_F_REQUEST, CTRL_CMD_GETFAMILY, CTRL_ATTR_FAMILY_NAME, "nlctrl").unwrap()).unwrap();
        assert_eq!(parse_family(&s.recv().unwrap(), HOST).unwrap(), GENL_ID_CTRL);
        // Дамп всех семейств — несколько сообщений до NLMSG_DONE; пиров в нём нет.
        // Без атрибута: пустой атрибут типа 0 ядро отвергает (EINVAL).
        let mut dump = request(GENL_ID_CTRL, NLM_F_REQUEST | NLM_F_DUMP, CTRL_CMD_GETFAMILY, CTRL_ATTR_FAMILY_NAME, "").unwrap();
        dump.truncate(NLMSG_HDRLEN + GENL_HDRLEN);
        dump[..4].copy_from_slice(&((NLMSG_HDRLEN + GENL_HDRLEN) as u32).to_ne_bytes());
        s.send(&dump).unwrap();
        let all = s.recv_dump().unwrap();
        assert!(all.len() > 1000, "{}", all.len());
        assert_eq!(parse_dump(&all).unwrap(), vec![]);
        match Netlink.peers(Family::Amneziawg, "awgmnodev0") {
            Err(WgError::NoFamily | WgError::NoDevice) => {}
            Err(WgError::Io(e)) if e.raw_os_error() == Some(libc::EPERM) => {}
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn rci_b16_fake_answers_by_device() {
        let f = FakeWg::default();
        f.set("nwg1", want_two());
        assert_eq!(f.peers(Family::Wireguard, "nwg1").unwrap(), want_two());
        assert!(matches!(f.peers(Family::Wireguard, "nwg2"), Err(WgError::NoDevice)));
    }
}
