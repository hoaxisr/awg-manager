//! Разбор ответов netlink: заголовки и атрибуты, дамп пиров, id семейства.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};

use super::{PeerStat, WgError};

pub(super) const NLMSG_HDRLEN: usize = 16;
pub(super) const GENL_HDRLEN: usize = 4;
pub(super) const NLMSG_NOOP: u16 = 1;
pub(super) const NLMSG_ERROR: u16 = 2;
pub(super) const NLMSG_DONE: u16 = 3;
pub(super) const NLMSG_MIN_TYPE: u16 = 0x10;
pub(super) const NLM_F_REQUEST: u16 = 1;
pub(super) const NLM_F_DUMP_INTR: u16 = 0x10;
pub(super) const NLM_F_DUMP: u16 = 0x300;
/// Флаги NLA_F_NESTED и NLA_F_NET_BYTEORDER в старших битах типа атрибута.
pub(super) const NLA_TYPE_MASK: u16 = 0x3fff;

pub(super) const GENL_ID_CTRL: u16 = 0x10;
pub(super) const CTRL_CMD_GETFAMILY: u8 = 3;
pub(super) const CTRL_ATTR_FAMILY_ID: u16 = 1;
pub(super) const CTRL_ATTR_FAMILY_NAME: u16 = 2;

/// uapi linux/wireguard.h; у amneziawg те же номера.
pub(super) const WG_GENL_VERSION: u8 = 1;
pub(super) const WG_CMD_GET_DEVICE: u8 = 0;
pub(super) const WGDEVICE_A_IFNAME: u16 = 2;
pub(super) const WGDEVICE_A_PRIVATE_KEY: u16 = 3;
pub(super) const WGDEVICE_A_PEERS: u16 = 8;
pub(super) const WGPEER_A_PUBLIC_KEY: u16 = 1;
pub(super) const WGPEER_A_PRESHARED_KEY: u16 = 2;
pub(super) const WGPEER_A_ENDPOINT: u16 = 4;
pub(super) const WGPEER_A_LAST_HANDSHAKE_TIME: u16 = 6;
pub(super) const WGPEER_A_RX_BYTES: u16 = 7;
pub(super) const WGPEER_A_TX_BYTES: u16 = 8;
pub(super) const WGPEER_A_ALLOWEDIPS: u16 = 9;
pub(super) const WGALLOWEDIP_A_FAMILY: u16 = 1;
pub(super) const WGALLOWEDIP_A_IPADDR: u16 = 2;
pub(super) const WGALLOWEDIP_A_CIDR_MASK: u16 = 3;

pub(super) fn parse_dump(msgs: &[u8]) -> Result<Vec<PeerStat>, WgError> {
    parse_dump_in(msgs, HOST)
}

/// Порядок байт чисел netlink: в проде — хоста, в тестах — оба.
#[derive(Debug, Clone, Copy)]
pub(super) struct Order {
    pub(super) big: bool,
}

pub(super) const HOST: Order = Order { big: cfg!(target_endian = "big") };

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
pub(super) fn next_attr<'a>(buf: &mut &'a [u8], o: Order) -> Result<(u16, &'a [u8]), WgError> {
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

pub(super) fn exact<const N: usize>(v: &[u8], what: &'static str) -> Result<[u8; N], WgError> {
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

pub(super) fn parse_dump_in(msgs: &[u8], o: Order) -> Result<Vec<PeerStat>, WgError> {
    let mut parts: Vec<Part> = Vec::new();
    device_attrs(msgs, o, |ty, mut peers| {
        while ty == WGDEVICE_A_PEERS && !peers.is_empty() {
            let p = parse_peer(next_attr(&mut peers, o)?.1, o)?;
            match parts.last_mut() {
                // Пир не влез в сообщение: ядро продолжает его в следующем с тем же ключом.
                Some(last) if last.key == p.key => last.merge(p),
                _ => parts.push(p),
            }
        }
        Ok(())
    })?;
    Ok(parts.into_iter().map(Part::finish).collect())
}

/// Атрибуты устройства из всех сообщений дампа по порядку; дамп не полон — отказ.
pub(super) fn device_attrs(msgs: &[u8], o: Order, mut each: impl FnMut(u16, &[u8]) -> Result<(), WgError>) -> Result<(), WgError> {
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
            NLMSG_DONE => return errno(body, o),
            t if t < NLMSG_MIN_TYPE => return Err(WgError::Malformed("тип сообщения")),
            _ => {
                let mut attrs = genl_attrs(body)?;
                while !attrs.is_empty() {
                    let (ty, v) = next_attr(&mut attrs, o)?;
                    each(ty, v)?;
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
pub(super) fn ends_dump(mut d: &[u8], o: Order) -> Result<bool, WgError> {
    while !d.is_empty() {
        if matches!(next_msg(&mut d, o)?.0, NLMSG_DONE | NLMSG_ERROR) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Id семейства из ответа CTRL_CMD_GETFAMILY.
pub(super) fn parse_family(msgs: &[u8], o: Order) -> Result<u16, WgError> {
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
