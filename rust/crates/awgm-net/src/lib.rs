//! Выделенный DNS-резолвер и привязка сокетов к сетевому интерфейсу Linux.
//!
//! Когда заданы интерфейс и серверы DNS, все пакеты (DNS и TCP) уходят строго через
//! `SO_BINDTODEVICE` на указанный интерфейс, без отката на системный DNS или прямой маршрут.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::net::{IpAddr, SocketAddr};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream, UdpSocket};
use tokio::time::{Instant, timeout};

const DNS_MAX_UDP_PACKET: usize = 4096;
const DNS_MAX_TCP_PACKET: usize = 65535;
const DNS_PER_SERVER_CAP: Duration = Duration::from_secs(5);

const QTYPE_A: u16 = 1;
const QTYPE_AAAA: u16 = 28;
const QCLASS_IN: u16 = 1;

static TXID_COUNTER: AtomicU16 = AtomicU16::new(1);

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

/// Проверка имени сетевого интерфейса Linux (IFNAMSIZ - 1, безопасный ASCII).
pub fn validate_interface(name: &str) -> Result<(), NetError> {
    let valid = !name.is_empty()
        && name.len() < 16
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    if valid { Ok(()) } else { Err(NetError::InvalidInterface) }
}

/// Проверяет, что интерфейс существует и поднят (`IFF_UP`).
fn ensure_interface_up(iface: &str) -> Result<(), NetError> {
    validate_interface(iface)?;
    // SAFETY: socket(AF_INET, SOCK_DGRAM | SOCK_CLOEXEC, 0) не обращается к памяти процесса.
    let raw = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
    if raw < 0 {
        return Err(NetError::Io(std::io::Error::last_os_error().kind()));
    }
    // SAFETY: raw >= 0 — новый файловый дескриптор, владение передаётся OwnedFd.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    // SAFETY: libc::ifreq — C-структура без инвариантов, нули валидны.
    let mut req: libc::ifreq = unsafe { std::mem::zeroed() };
    // SAFETY: validate_interface гарантирует iface.len() < 16 == IFNAMSIZ, последний байт остаётся 0.
    unsafe {
        std::ptr::copy_nonoverlapping(iface.as_ptr(), req.ifr_name.as_mut_ptr().cast::<u8>(), iface.len());
    }
    // На glibc SIOCGIFFLAGS и libc::Ioctl имеют один тип (c_ulong), а на musl (mips/mipsel/aarch64)
    // SIOCGIFFLAGS шире c_int (libc::Ioctl), поэтому явное приведение необходимо для кросс-сборки.
    #[allow(clippy::unnecessary_cast)]
    let cmd = libc::SIOCGIFFLAGS as libc::Ioctl;
    // SAFETY: fd открыт, req валиден и содержит NUL-терминированное имя интерфейса.
    let rc = unsafe { libc::ioctl(fd.as_raw_fd(), cmd, &mut req) };
    if rc < 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ENODEV) {
            return Err(NetError::InterfaceDown);
        }
        return Err(NetError::Io(err.kind()));
    }
    // SAFETY: после успешного SIOCGIFFLAGS ядро заполнило поле ifru_flags.
    let flags = i32::from(unsafe { req.ifr_ifru.ifru_flags });
    if (flags & libc::IFF_UP) == 0 {
        return Err(NetError::InterfaceDown);
    }
    Ok(())
}

fn bind_device_fd(fd: RawFd, iface: &str) -> Result<(), NetError> {
    validate_interface(iface)?;
    let mut buf = [0u8; libc::IFNAMSIZ];
    let bytes = iface.as_bytes();
    buf[..bytes.len()].copy_from_slice(bytes);
    let len = libc::socklen_t::try_from(bytes.len() + 1).map_err(|_| NetError::InvalidInterface)?;
    // SAFETY: fd — открытый дескриптор сокета; buf — NUL-терминированная строка длиной len <= IFNAMSIZ.
    let rc = unsafe {
        libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_BINDTODEVICE, buf.as_ptr().cast(), len)
    };
    if rc == 0 {
        Ok(())
    } else {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ENODEV) {
            Err(NetError::InterfaceDown)
        } else {
            Err(NetError::Io(err.kind()))
        }
    }
}

/// MSS для MTU интерфейса; `None` — ужимать нечего.
fn mss_for(mtu: u32, v6: bool) -> Option<u32> {
    // Заголовки IPv4 + TCP; у IPv6 на 20 байт больше.
    let headers = if v6 { 60 } else { 40 };
    (mtu < 1500).then(|| mtu.saturating_sub(headers))
}

/// Объявить MSS по MTU интерфейса (B12): ядро берёт его по маршруту, а не по привязке, и ответы крупнее
/// MTU туннеля терялись бы. `sysfs` — `/sys/class/net`.
fn clamp_mss(fd: RawFd, sysfs: &Path, iface: &str, v6: bool) -> Result<(), NetError> {
    let mtu = std::fs::read_to_string(sysfs.join(iface).join("mtu")).map_err(|e| NetError::Io(e.kind()))?;
    let mtu = mtu.trim().parse().map_err(|_| NetError::Io(std::io::ErrorKind::InvalidData))?;
    let Some(mss) = mss_for(mtu, v6) else { return Ok(()) };
    let len = size_of_val(&mss) as libc::socklen_t;
    // SAFETY: fd — открытый дескриптор сокета; mss живёт до конца вызова, len — его размер.
    let rc = unsafe { libc::setsockopt(fd, libc::IPPROTO_TCP, libc::TCP_MAXSEG, (&raw const mss).cast(), len) };
    if rc == 0 { Ok(()) } else { Err(NetError::Io(std::io::Error::last_os_error().kind())) }
}

/// Устанавливает TCP-соединение через указанный интерфейс (при `iface = Some`) без отката.
pub async fn connect_tcp_addrs(
    addrs: &[SocketAddr],
    iface: Option<&str>,
    deadline: Instant,
) -> Result<TcpStream, NetError> {
    let mut last: Option<NetError> = None;
    for &addr in addrs {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(NetError::Timeout);
        }
        let sock = match addr {
            SocketAddr::V4(_) => TcpSocket::new_v4(),
            SocketAddr::V6(_) => TcpSocket::new_v6(),
        }
        .map_err(|e| NetError::Io(e.kind()))?;
        if let Some(name) = iface {
            // Ошибка привязки немедленно прерывает подключение: отката на прямой путь нет.
            bind_device_fd(sock.as_raw_fd(), name)?;
            clamp_mss(sock.as_raw_fd(), Path::new("/sys/class/net"), name, addr.is_ipv6())?;
        }
        match timeout(remaining, sock.connect(addr)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(e)) => last = Some(NetError::Io(e.kind())),
            Err(_) => return Err(NetError::Timeout),
        }
    }
    Err(last.unwrap_or(NetError::Io(std::io::ErrorKind::NotConnected)))
}

/// Разрешает имя узла строго через переданный список DNS-серверов (`servers`),
/// привязывая каждый сокет к `iface` (если задан). Системный резолвер не вызывается.
pub async fn resolve_via_dns(
    host_bare: &str,
    port: u16,
    iface: Option<&str>,
    servers: &[SocketAddr],
    deadline: Instant,
) -> Result<Vec<SocketAddr>, NetError> {
    resolve(host_bare, port, iface, servers, deadline, true).await
}

/// [`resolve_via_dns`] для тех, кому IPv6 не нужен: спрашивается только `A`. Иначе потерянный ответ `AAAA`
/// держал бы до срока сервера, а потерянный `A` при пришедшем `AAAA` оставил бы без адреса IPv4. Имя есть, но
/// без `A`, — пустой список, а не [`NetError::NameNotFound`].
pub async fn resolve_v4_via_dns(
    host_bare: &str,
    port: u16,
    iface: Option<&str>,
    servers: &[SocketAddr],
    deadline: Instant,
) -> Result<Vec<SocketAddr>, NetError> {
    resolve(host_bare, port, iface, servers, deadline, false).await
}

async fn resolve(
    host_bare: &str,
    port: u16,
    iface: Option<&str>,
    servers: &[SocketAddr],
    deadline: Instant,
    v6: bool,
) -> Result<Vec<SocketAddr>, NetError> {
    if let Some(name) = iface {
        ensure_interface_up(name)?;
    }
    if let Ok(ip) = host_bare.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    if servers.is_empty() {
        return Err(NetError::DnsFailed);
    }
    // Проверяем доменное имя заранее, до сети.
    encode_query(0, host_bare, QTYPE_A)?;

    for &server in servers {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(NetError::Timeout);
        }
        let step_deadline = Instant::now() + remaining.min(DNS_PER_SERVER_CAP);
        let (a_res, aaaa_res) = tokio::join!(
            query_server(server, iface, host_bare, QTYPE_A, step_deadline),
            async {
                if v6 { query_server(server, iface, host_bare, QTYPE_AAAA, step_deadline).await } else { Ok(Vec::new()) }
            },
        );
        // Если привязка к интерфейсу отказала, не пробуем другие серверы.
        for r in [&a_res, &aaaa_res] {
            match r {
                Err(NetError::InterfaceDown) => return Err(NetError::InterfaceDown),
                Err(NetError::InvalidInterface) => return Err(NetError::InvalidInterface),
                _ => {}
            }
        }
        let a_answered = a_res.is_ok();
        let not_found = [&a_res, &aaaa_res].iter().any(|r| matches!(r, Err(NetError::NameNotFound))) || (a_res.is_ok() && aaaa_res.is_ok());
        let mut addrs: Vec<SocketAddr> = Vec::new();
        for ips in [a_res, aaaa_res].into_iter().flatten() {
            for ip in ips {
                let sa = SocketAddr::new(ip, port);
                if !addrs.contains(&sa) {
                    addrs.push(sa);
                }
            }
        }
        if !addrs.is_empty() || (!v6 && a_answered) {
            return Ok(addrs);
        }
        // NXDOMAIN или имя без адресов — ответ, а не сбой сервера: следующего не спрашиваем. Адрес из второго
        // ответа важнее: есть серверы, отвечающие на AAAA так, когда записи есть только у A.
        if not_found {
            return Err(NetError::NameNotFound);
        }
    }
    if Instant::now() >= deadline {
        Err(NetError::Timeout)
    } else {
        Err(NetError::DnsFailed)
    }
}

fn next_txid() -> u16 {
    let seq = TXID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mix = RandomState::new().hash_one(seq);
    (mix as u16) ^ ((mix >> 16) as u16) ^ seq
}

async fn query_server(
    server: SocketAddr,
    iface: Option<&str>,
    host: &str,
    qtype: u16,
    deadline: Instant,
) -> Result<Vec<IpAddr>, NetError> {
    let query = encode_query(next_txid(), host, qtype)?;
    let udp_reply = query_udp(server, iface, &query, deadline).await?;
    match parse_response(&udp_reply, query.len(), qtype)? {
        DnsReply::Answers(ips) => Ok(ips),
        DnsReply::Truncated => {
            let tcp_reply = query_tcp(server, iface, &query, deadline).await?;
            match parse_response(&tcp_reply, query.len(), qtype)? {
                DnsReply::Answers(ips) => Ok(ips),
                DnsReply::Truncated => Err(NetError::DnsFailed),
            }
        }
    }
}

async fn open_udp(server: SocketAddr, iface: Option<&str>) -> Result<UdpSocket, NetError> {
    let bind_addr = match server {
        SocketAddr::V4(_) => "0.0.0.0:0",
        SocketAddr::V6(_) => "[::]:0",
    };
    let sock = UdpSocket::bind(bind_addr).await.map_err(|e| NetError::Io(e.kind()))?;
    if let Some(name) = iface {
        bind_device_fd(sock.as_raw_fd(), name)?;
    }
    sock.connect(server).await.map_err(|e| NetError::Io(e.kind()))?;
    Ok(sock)
}

async fn query_udp(
    server: SocketAddr,
    iface: Option<&str>,
    query: &[u8],
    deadline: Instant,
) -> Result<Vec<u8>, NetError> {
    let sock = open_udp(server, iface).await?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(NetError::Timeout);
    }
    timeout(remaining, sock.send(query))
        .await
        .map_err(|_| NetError::Timeout)?
        .map_err(|e| NetError::Io(e.kind()))?;

    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(NetError::Timeout);
    }
    let mut buf = vec![0u8; DNS_MAX_UDP_PACKET];
    // Чужой пакет не обрывает запрос: ждём свой ответ до общего срока.
    let n = timeout(remaining, async {
        loop {
            let n = sock.recv(&mut buf).await?;
            if is_reply_to(query, &buf[..n]) {
                return Ok::<usize, std::io::Error>(n);
            }
        }
    })
    .await
    .map_err(|_| NetError::Timeout)?
    .map_err(|e| NetError::Io(e.kind()))?;
    buf.truncate(n);
    Ok(buf)
}

async fn query_tcp(
    server: SocketAddr,
    iface: Option<&str>,
    query: &[u8],
    deadline: Instant,
) -> Result<Vec<u8>, NetError> {
    let len = u16::try_from(query.len()).map_err(|_| NetError::InvalidDomain)?;
    let mut stream = connect_tcp_addrs(&[server], iface, deadline).await?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(NetError::Timeout);
    }
    let reply = timeout(remaining, async {
        stream.write_all(&len.to_be_bytes()).await?;
        stream.write_all(query).await?;
        stream.flush().await?;
        let mut hdr = [0u8; 2];
        stream.read_exact(&mut hdr).await?;
        let resp_len = usize::from(u16::from_be_bytes(hdr));
        if !(12..=DNS_MAX_TCP_PACKET).contains(&resp_len) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "bad dns length"));
        }
        let mut buf = vec![0u8; resp_len];
        stream.read_exact(&mut buf).await?;
        Ok::<Vec<u8>, std::io::Error>(buf)
    })
    .await
    .map_err(|_| NetError::Timeout)?
    .map_err(|_| NetError::DnsFailed)?;
    if is_reply_to(query, &reply) { Ok(reply) } else { Err(NetError::DnsFailed) }
}

#[derive(Debug, PartialEq, Eq)]
enum DnsReply {
    Answers(Vec<IpAddr>),
    Truncated,
}

/// Собирает стандартный рекурсивный DNS-запрос (RFC 1035) для `A` или `AAAA`.
fn encode_query(id: u16, host: &str, qtype: u16) -> Result<Vec<u8>, NetError> {
    let trimmed = host.strip_suffix('.').unwrap_or(host);
    if trimmed.is_empty() {
        return Err(NetError::InvalidDomain);
    }
    let mut qname = Vec::with_capacity(trimmed.len() + 2);
    for label in trimmed.split('.') {
        if label.is_empty()
            || label.len() > 63
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(NetError::InvalidDomain);
        }
        qname.push(label.len() as u8);
        qname.extend_from_slice(label.as_bytes());
    }
    qname.push(0);
    if qname.len() > 255 {
        return Err(NetError::InvalidDomain);
    }

    let mut out = Vec::with_capacity(12 + qname.len() + 4);
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&0x0100u16.to_be_bytes()); // RD = 1
    out.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT = 1
    out.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT = 0
    out.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT = 0
    out.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT = 0
    out.extend_from_slice(&qname);
    out.extend_from_slice(&qtype.to_be_bytes());
    out.extend_from_slice(&QCLASS_IN.to_be_bytes());
    Ok(out)
}

/// Ответ именно на `query`: ID, QR = 1 и один вопрос с тем же именем (без учёта регистра),
/// типом и классом.
fn is_reply_to(query: &[u8], packet: &[u8]) -> bool {
    packet.len() >= query.len()
        && packet[..2] == query[..2]
        && packet[2] & 0x80 != 0
        && packet[4..6] == query[4..6]
        && packet[12..query.len()].eq_ignore_ascii_case(&query[12..])
}

/// Разбирает ответ, прошедший [`is_reply_to`]; записи начинаются с `answers`, сразу за вопросом.
fn parse_response(packet: &[u8], answers: usize, expected_qtype: u16) -> Result<DnsReply, NetError> {
    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    // TC = 1: ответ обрезан, нужен повтор по TCP на тот же сервер.
    if (flags & 0x0200) != 0 {
        return Ok(DnsReply::Truncated);
    }
    let rcode = flags & 0x000f;
    if rcode == 3 {
        return Err(NetError::NameNotFound);
    }
    if rcode != 0 {
        return Err(NetError::DnsFailed);
    }

    let ancount = u16::from_be_bytes([packet[6], packet[7]]);
    let mut pos = answers;
    let mut ips = Vec::new();
    for _ in 0..ancount {
        pos = skip_name(packet, pos)?;
        if pos + 10 > packet.len() {
            return Err(NetError::DnsFailed);
        }
        let rtype = u16::from_be_bytes([packet[pos], packet[pos + 1]]);
        let rclass = u16::from_be_bytes([packet[pos + 2], packet[pos + 3]]);
        let rdlen = usize::from(u16::from_be_bytes([packet[pos + 8], packet[pos + 9]]));
        pos += 10;
        if pos + rdlen > packet.len() {
            return Err(NetError::DnsFailed);
        }
        let rdata = &packet[pos..pos + rdlen];
        pos += rdlen;

        if rclass == QCLASS_IN && rtype == expected_qtype {
            if rtype == QTYPE_A && rdlen == 4 {
                let ip = std::net::Ipv4Addr::new(rdata[0], rdata[1], rdata[2], rdata[3]);
                ips.push(IpAddr::V4(ip));
            } else if rtype == QTYPE_AAAA && rdlen == 16 {
                let mut octets = [0u8; 16];
                octets.copy_from_slice(rdata);
                ips.push(IpAddr::V6(std::net::Ipv6Addr::from(octets)));
            }
        }
    }
    Ok(DnsReply::Answers(ips))
}

/// Конец имени, начатого в `pos`. Указатель сжатия завершает имя, переходить по нему незачем.
fn skip_name(packet: &[u8], mut pos: usize) -> Result<usize, NetError> {
    loop {
        match packet.get(pos) {
            Some(0) => return Ok(pos + 1),
            Some(&b) if b & 0xc0 == 0xc0 => return Ok(pos + 2),
            Some(&b) if b & 0xc0 == 0 => pos += 1 + usize::from(b),
            _ => return Err(NetError::DnsFailed),
        }
    }
}

/// Собирает DNS-ответ на `query` с указанным `rcode`, флагом `tc` и списком IP.
#[cfg(any(test, feature = "testkit"))]
pub fn build_dns_reply(query: &[u8], rcode: u16, tc: bool, ips: &[IpAddr]) -> Vec<u8> {
    let id = u16::from_be_bytes([query[0], query[1]]);
    let qend = skip_name(query, 12).unwrap() + 4;
    let question = &query[12..qend];
    let qtype = u16::from_be_bytes([query[qend - 4], query[qend - 3]]);
    let mut matched: Vec<IpAddr> = ips
        .iter()
        .copied()
        .filter(|ip| matches!((ip, qtype), (IpAddr::V4(_), QTYPE_A) | (IpAddr::V6(_), QTYPE_AAAA)))
        .collect();
    if tc {
        matched.clear();
    }
    let mut flags: u16 = 0x8180 | (rcode & 0x000f);
    if tc {
        flags |= 0x0200;
    }
    let mut out = Vec::new();
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&flags.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
    out.extend_from_slice(&(matched.len() as u16).to_be_bytes()); // ANCOUNT
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(question);
    for ip in matched {
        out.extend_from_slice(&[0xc0, 0x0c]); // указатель на QNAME
        match ip {
            IpAddr::V4(v4) => {
                out.extend_from_slice(&QTYPE_A.to_be_bytes());
                out.extend_from_slice(&QCLASS_IN.to_be_bytes());
                out.extend_from_slice(&60u32.to_be_bytes());
                out.extend_from_slice(&4u16.to_be_bytes());
                out.extend_from_slice(&v4.octets());
            }
            IpAddr::V6(v6) => {
                out.extend_from_slice(&QTYPE_AAAA.to_be_bytes());
                out.extend_from_slice(&QCLASS_IN.to_be_bytes());
                out.extend_from_slice(&60u32.to_be_bytes());
                out.extend_from_slice(&16u16.to_be_bytes());
                out.extend_from_slice(&v6.octets());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};
    use tokio::net::TcpListener;

    // B12. Видит узел: он режет ответ по MSS, объявленному клиентом. Мутации: не ставить `TCP_MAXSEG`;
    // отдавать MTU без вычета → красный.
    #[tokio::test]
    async fn mss_clamped_to_interface_mtu() {
        assert_eq!([(1280, false), (1420, false), (1280, true), (1500, false), (65536, false)].map(|(m, v6)| mss_for(m, v6)), [Some(1240), Some(1380), Some(1220), None, None]);
        let sysfs = awgm_devkit::TmpDir::new("mss");
        std::fs::create_dir_all(sysfs.join("wg0")).unwrap();
        std::fs::write(sysfs.join("wg0/mtu"), "1280\n").unwrap();
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let sock = TcpSocket::new_v4().unwrap();
        clamp_mss(sock.as_raw_fd(), &sysfs, "wg0", false).unwrap();
        let _client = sock.connect(l.local_addr().unwrap()).await.unwrap();
        let (server, _) = l.accept().await.unwrap();
        let (mut mss, mut len) = (0u32, size_of::<u32>() as libc::socklen_t);
        // SAFETY: дескриптор открыт; mss и len живут до конца вызова.
        let rc = unsafe { libc::getsockopt(server.as_raw_fd(), libc::IPPROTO_TCP, libc::TCP_MAXSEG, (&raw mut mss).cast(), &raw mut len) };
        // Опции TCP вычитаются из того же: на метку времени — 12 байт.
        assert!(rc == 0 && (1200..=1240).contains(&mss), "{rc} {mss}");
        assert!(clamp_mss(server.as_raw_fd(), &sysfs, "none", false).is_err());
    }

    #[test]
    fn interface_name_validation_rejects_bad_names() {
        for ok in ["eth3", "opkgtun10", "wg_0-1.2", "a", "0123456789abcde"] {
            assert!(validate_interface(ok).is_ok(), "{ok}");
        }
        for bad in ["", ".", "..", "eth 3", "eth/3", "eth\n3", "eth\0 3", "eth:3", "0123456789abcdef", "имя"] {
            assert!(matches!(validate_interface(bad), Err(NetError::InvalidInterface)), "{bad:?}");
        }
    }

    #[test]
    fn dns_parser_does_not_follow_pointers() {
        // Имя записи — указатель на самого себя: разбор не зацикливается и находит адрес за ним.
        let q = encode_query(0x1234, "api.example.test", QTYPE_A).unwrap();
        let ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
        let mut reply = build_dns_reply(&q, 0, false, &[ip]);
        reply[q.len() + 1] = q.len() as u8;
        assert_eq!(parse_response(&reply, q.len(), QTYPE_A).unwrap(), DnsReply::Answers(vec![ip]));
        // Недопустимый вид метки и обрезанная запись — отказ.
        reply[q.len()] = 0x80;
        assert!(matches!(parse_response(&reply, q.len(), QTYPE_A), Err(NetError::DnsFailed)));
        reply[q.len()] = 0xc0;
        reply.truncate(q.len() + 1);
        assert!(matches!(parse_response(&reply, q.len(), QTYPE_A), Err(NetError::DnsFailed)));
    }

    #[tokio::test]
    async fn udp_skips_foreign_packets_without_resending() {
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = udp.local_addr().unwrap();
        let foreign = IpAddr::V4(Ipv4Addr::new(10, 6, 6, 6));
        let own = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
        let server = tokio::spawn(async move {
            let mut buf = [0u8; 512];
            let (n, peer) = udp.recv_from(&mut buf).await.unwrap();
            let q = &buf[..n];
            let mut bad_id = build_dns_reply(q, 0, false, &[foreign]);
            bad_id[0] ^= 0xff;
            let mut not_reply = build_dns_reply(q, 0, false, &[foreign]);
            not_reply[2] &= 0x7f; // QR = 0
            let mut other_name = build_dns_reply(q, 0, false, &[foreign]);
            other_name[13] = b'x';
            let mut other_type = build_dns_reply(q, 0, false, &[foreign]);
            other_type[n - 3] = QTYPE_AAAA as u8;
            let mut no_question = build_dns_reply(q, 0, false, &[foreign]);
            no_question[5] = 0;
            for p in [&b"x"[..], &bad_id, &not_reply, &other_name, &other_type, &no_question] {
                udp.send_to(p, peer).await.unwrap();
            }
            // Регистр имени в вопросе ответа сервер вправе менять.
            let mut reply = build_dns_reply(q, 0, false, &[own]);
            reply[12..n].make_ascii_uppercase();
            udp.send_to(&reply, peer).await.unwrap();
            udp
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let got = query_server(addr, None, "api.example.test", QTYPE_A, deadline).await.unwrap();
        assert_eq!(got, vec![own]);
        let udp = server.await.unwrap();
        assert!(udp.try_recv_from(&mut [0u8; 512]).is_err(), "запрос отправлен повторно");
    }

    #[tokio::test]
    async fn tcp_reply_to_other_question_is_rejected() {
        let tcp_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = tcp_l.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = tcp_l.accept().await.unwrap();
            let mut q = vec![0u8; usize::from(s.read_u16().await.unwrap())];
            s.read_exact(&mut q).await.unwrap();
            let mut r = build_dns_reply(&q, 0, false, &[IpAddr::V4(Ipv4Addr::LOCALHOST)]);
            r[13] = b'x';
            s.write_u16(r.len() as u16).await.unwrap();
            s.write_all(&r).await.unwrap();
        });
        let q = encode_query(7, "api.example.test", QTYPE_A).unwrap();
        let err = query_tcp(addr, None, &q, Instant::now() + Duration::from_secs(5)).await.unwrap_err();
        assert!(matches!(err, NetError::DnsFailed), "{err:?}");
    }

    fn bound_device(fd: RawFd) -> Vec<u8> {
        let mut buf = [0u8; libc::IFNAMSIZ];
        let mut len = buf.len() as libc::socklen_t;
        // SAFETY: fd открыт, buf и len живут весь вызов, len — размер buf.
        let rc = unsafe {
            libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_BINDTODEVICE, buf.as_mut_ptr().cast(), &mut len)
        };
        assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
        buf[..len as usize].to_vec()
    }

    #[tokio::test]
    async fn tcp_and_udp_sockets_are_bound_to_interface() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let tcp = connect_tcp_addrs(&[addr], Some("lo"), deadline).await.unwrap();
        assert_eq!(bound_device(tcp.as_raw_fd()), b"lo\0");
        let udp = open_udp(addr, Some("lo")).await.unwrap();
        assert_eq!(bound_device(udp.as_raw_fd()), b"lo\0");
    }

    #[tokio::test]
    async fn resolve_via_dns_handles_udp_truncation_tcp_fallback_and_failover() {
        // Первый DNS отвечает SERVFAIL, второй отдаёт TC=1 по UDP и полный ответ по TCP.
        let bad_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let bad_addr = bad_udp.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            for _ in 0..2 {
                let (n, peer) = bad_udp.recv_from(&mut buf).await.unwrap();
                let r = build_dns_reply(&buf[..n], 2, false, &[]); // SERVFAIL
                let _ = bad_udp.send_to(&r, peer).await;
            }
        });

        let tcp_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let good_addr = tcp_l.local_addr().unwrap();
        let good_udp = UdpSocket::bind(good_addr).await.unwrap();
        let ips = vec![
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
        ];
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            for _ in 0..2 {
                let (n, peer) = good_udp.recv_from(&mut buf).await.unwrap();
                let r = build_dns_reply(&buf[..n], 0, true, &[]); // TC=1
                let _ = good_udp.send_to(&r, peer).await;
            }
        });
        let ips_tcp = ips.clone();
        tokio::spawn(async move {
            for _ in 0..2 {
                let (mut s, _) = tcp_l.accept().await.unwrap();
                let mut hdr = [0u8; 2];
                s.read_exact(&mut hdr).await.unwrap();
                let len = usize::from(u16::from_be_bytes(hdr));
                let mut q = vec![0u8; len];
                s.read_exact(&mut q).await.unwrap();
                let r = build_dns_reply(&q, 0, false, &ips_tcp);
                let rlen = (r.len() as u16).to_be_bytes();
                s.write_all(&rlen).await.unwrap();
                s.write_all(&r).await.unwrap();
                let _ = s.shutdown().await;
            }
        });

        let got = resolve_via_dns(
            "api.example.test",
            8443,
            None,
            &[bad_addr, good_addr],
            Instant::now() + Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_eq!(
            got,
            vec![
                SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 8443),
                SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 8443),
            ]
        );
    }

    #[tokio::test]
    async fn resolve_via_dns_fails_closed_without_system_fallback() {
        // Даже для "localhost" при отказе выделенного DNS отката на системный резолвер нет.
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = udp.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            for _ in 0..2 {
                let (n, peer) = udp.recv_from(&mut buf).await.unwrap();
                let r = build_dns_reply(&buf[..n], 2, false, &[]); // SERVFAIL
                let _ = udp.send_to(&r, peer).await;
            }
        });
        let err = resolve_via_dns("localhost", 443, None, &[addr], Instant::now() + Duration::from_secs(5))
            .await
            .unwrap_err();
        assert!(matches!(err, NetError::DnsFailed), "{err:?}");
    }

    #[tokio::test]
    async fn no_address_fails_without_asking_next_server() {
        for rcode in [3, 0] {
            no_address(rcode).await;
        }
    }

    async fn no_address(rcode: u16) {
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let next = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let servers = [udp.local_addr().unwrap(), next.local_addr().unwrap()];
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            for _ in 0..2 {
                let (n, peer) = udp.recv_from(&mut buf).await.unwrap();
                let r = build_dns_reply(&buf[..n], rcode, false, &[]);
                udp.send_to(&r, peer).await.unwrap();
            }
        });
        let err = resolve_via_dns("no.example.test", 443, None, &servers, Instant::now() + Duration::from_secs(5))
            .await
            .unwrap_err();
        assert!(matches!(err, NetError::NameNotFound), "{err:?}");
        assert!(next.try_recv_from(&mut [0u8; 512]).is_err(), "следующий сервер опрошен");
    }

    #[tokio::test]
    async fn address_wins_over_nxdomain_for_other_type() {
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = udp.local_addr().unwrap();
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            for _ in 0..2 {
                let (n, peer) = udp.recv_from(&mut buf).await.unwrap();
                let rcode = if u16::from(buf[n - 3]) == QTYPE_A { 0 } else { 3 };
                let r = build_dns_reply(&buf[..n], rcode, false, &[ip]);
                udp.send_to(&r, peer).await.unwrap();
            }
        });
        let got = resolve_via_dns("v4.example.test", 443, None, &[addr], Instant::now() + Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(got, vec![SocketAddr::new(ip, 443)]);
    }

    #[test]
    fn missing_interface_fails_closed() {
        let err = ensure_interface_up("awgm_no_such0").unwrap_err();
        assert!(matches!(err, NetError::InterfaceDown | NetError::Io(_)), "{err:?}");
    }
}
