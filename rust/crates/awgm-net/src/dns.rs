//! Выделенный DNS-резолвер: только переданные серверы, без системного отката.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::ops::Range;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::{Instant, timeout};

use crate::NetError;
use crate::socket::{connect_tcp_addrs, ensure_interface_up, open_udp};

const DNS_MAX_UDP_PACKET: usize = 4096;
const DNS_MAX_TCP_PACKET: usize = 65535;
const DNS_PER_SERVER_CAP: Duration = Duration::from_secs(5);

pub const QTYPE_A: u16 = 1;
pub const QTYPE_AAAA: u16 = 28;
pub(crate) const QCLASS_IN: u16 = 1;

static TXID_COUNTER: AtomicU16 = AtomicU16::new(1);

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
            query_server(server, iface, host_bare, QTYPE_A, step_deadline, address::<4>),
            async {
                if v6 { query_server(server, iface, host_bare, QTYPE_AAAA, step_deadline, address::<16>).await } else { Ok(Vec::new()) }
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

/// Значение записи ответа: пакет и место её данных в нём. `None` — данные негодные, запись пропускается.
type Read<T> = fn(&[u8], Range<usize>) -> Option<T>;

/// Данные записи — адрес ровно из `N` байт.
fn address<const N: usize>(packet: &[u8], at: Range<usize>) -> Option<IpAddr>
where
    IpAddr: From<[u8; N]>,
{
    <[u8; N]>::try_from(packet.get(at)?).ok().map(IpAddr::from)
}

/// Один вопрос одному серверу: UDP, на обрезанный ответ — повтор по TCP.
pub(crate) async fn query_server<T>(
    server: SocketAddr,
    iface: Option<&str>,
    host: &str,
    qtype: u16,
    deadline: Instant,
    read: Read<T>,
) -> Result<Vec<T>, NetError> {
    let query = encode_query(next_txid(), host, qtype)?;
    let udp_reply = query_udp(server, iface, &query, deadline).await?;
    match parse_response(&udp_reply, query.len(), qtype, read)? {
        DnsReply::Answers(found) => Ok(found),
        DnsReply::Truncated => {
            let tcp_reply = query_tcp(server, iface, &query, deadline).await?;
            match parse_response(&tcp_reply, query.len(), qtype, read)? {
                DnsReply::Answers(found) => Ok(found),
                DnsReply::Truncated => Err(NetError::DnsFailed),
            }
        }
    }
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
    let mut stream = connect_tcp_addrs(&[server], iface, deadline).await?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(NetError::Timeout);
    }
    let reply = timeout(remaining, async {
        write_message(&mut stream, query).await?;
        read_message(&mut stream, DNS_MAX_TCP_PACKET).await
    })
    .await
    .map_err(|_| NetError::Timeout)?
    .map_err(|_| NetError::DnsFailed)?;
    if is_reply_to(query, &reply) { Ok(reply) } else { Err(NetError::DnsFailed) }
}

/// Сообщение в поток: длина и байты (RFC 1035, 4.2.2) одной записью.
pub async fn write_message(stream: &mut (impl AsyncWrite + Unpin), message: &[u8]) -> io::Result<()> {
    let len = u16::try_from(message.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
    let mut framed = Vec::with_capacity(2 + message.len());
    framed.extend_from_slice(&len.to_be_bytes());
    framed.extend_from_slice(message);
    stream.write_all(&framed).await?;
    stream.flush().await
}

/// Сообщение из потока; длиннее `max` — отказ, до чтения самого сообщения.
pub async fn read_message(stream: &mut (impl AsyncRead + Unpin), max: usize) -> io::Result<Vec<u8>> {
    let len = usize::from(stream.read_u16().await?);
    if len > max {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut message = vec![0; len];
    stream.read_exact(&mut message).await?;
    Ok(message)
}

#[derive(Debug, PartialEq, Eq)]
enum DnsReply<T> {
    Answers(Vec<T>),
    Truncated,
}

/// Собирает стандартный рекурсивный DNS-запрос (RFC 1035).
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
fn parse_response<T>(packet: &[u8], answers: usize, expected_qtype: u16, read: Read<T>) -> Result<DnsReply<T>, NetError> {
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
    let mut found = Vec::new();
    for _ in 0..ancount {
        let (Record { rtype, class, rdata, .. }, next) = record(packet, pos)?;
        pos = next;

        if class == QCLASS_IN && rtype == expected_qtype {
            found.extend(read(packet, next - rdata.len()..next));
        }
    }
    Ok(DnsReply::Answers(found))
}

/// Запись ресурса без имени: оно никому не нужно.
pub struct Record<'a> {
    pub rtype: u16,
    pub class: u16,
    pub ttl: u32,
    pub rdata: &'a [u8],
}

/// Запись, начатая в `pos`, и позиция за ней. Любые байты на входе — ответ или отказ.
pub fn record(packet: &[u8], pos: usize) -> Result<(Record<'_>, usize), NetError> {
    let pos = skip_name(packet, pos)?;
    let head = packet.get(pos..pos + 10).ok_or(NetError::DnsFailed)?;
    let end = pos + 10 + usize::from(u16::from_be_bytes([head[8], head[9]]));
    let rdata = packet.get(pos + 10..end).ok_or(NetError::DnsFailed)?;
    let rtype = u16::from_be_bytes([head[0], head[1]]);
    let class = u16::from_be_bytes([head[2], head[3]]);
    let ttl = u32::from_be_bytes([head[4], head[5], head[6], head[7]]);
    Ok((Record { rtype, class, ttl, rdata }, end))
}

/// Конец имени, начатого в `pos`. Указатель сжатия завершает имя, переходить по нему незачем — потому и
/// зациклиться не на чем. Конец может лежать за пакетом: проверяет вызывающий.
pub fn skip_name(packet: &[u8], mut pos: usize) -> Result<usize, NetError> {
    loop {
        match packet.get(pos) {
            Some(0) => return Ok(pos + 1),
            Some(&b) if b & 0xc0 == 0xc0 => return Ok(pos + 2),
            Some(&b) if b & 0xc0 == 0 => pos += 1 + usize::from(b),
            _ => return Err(NetError::DnsFailed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{build_dns_reply, serve_dns};
    use std::net::{Ipv4Addr, Ipv6Addr};
    use tokio::net::{TcpListener, UdpSocket};

    #[test]
    fn dns_parser_does_not_follow_pointers() {
        // Имя записи — указатель на самого себя: разбор не зацикливается и находит адрес за ним.
        let q = encode_query(0x1234, "api.example.test", QTYPE_A).unwrap();
        let ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
        let mut reply = build_dns_reply(&q, 0, false, &[ip]);
        reply[q.len() + 1] = q.len() as u8;
        assert_eq!(parse_response(&reply, q.len(), QTYPE_A, address::<4>).unwrap(), DnsReply::Answers(vec![ip]));
        // Недопустимый вид метки и обрезанная запись — отказ.
        reply[q.len()] = 0x80;
        assert!(matches!(parse_response(&reply, q.len(), QTYPE_A, address::<4>), Err(NetError::DnsFailed)));
        reply[q.len()] = 0xc0;
        reply.truncate(q.len() + 1);
        assert!(matches!(parse_response(&reply, q.len(), QTYPE_A, address::<4>), Err(NetError::DnsFailed)));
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
        let got = query_server(addr, None, "api.example.test", QTYPE_A, deadline, address::<4>).await.unwrap();
        assert_eq!(got, vec![own]);
        let udp = server.await.unwrap();
        assert!(udp.try_recv_from(&mut [0u8; 512]).is_err(), "запрос отправлен повторно");
    }

    // Мутации: другой порядок байтов длины; не сверять с пределом; `len >= max` → красный.
    #[tokio::test]
    async fn stream_message_is_length_and_bytes_up_to_the_limit() {
        let mut out = Vec::new();
        write_message(&mut out, &[7; 300]).await.unwrap();
        assert_eq!((&out[..2], &out[2..]), (&[1, 44][..], &[7; 300][..]));
        assert_eq!(read_message(&mut &out[..], 300).await.unwrap(), [7; 300]);
        assert_eq!(read_message(&mut &out[..], 299).await.unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(read_message(&mut &out[..301], 300).await.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        assert!(write_message(&mut out, &[0; 65536]).await.is_err());
    }

    #[tokio::test]
    async fn tcp_reply_to_other_question_is_rejected() {
        let tcp_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = tcp_l.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = tcp_l.accept().await.unwrap();
            let q = read_message(&mut s, 512).await.unwrap();
            let mut r = build_dns_reply(&q, 0, false, &[IpAddr::V4(Ipv4Addr::LOCALHOST)]);
            r[13] = b'x';
            write_message(&mut s, &r).await.unwrap();
        });
        let q = encode_query(7, "api.example.test", QTYPE_A).unwrap();
        let err = query_tcp(addr, None, &q, Instant::now() + Duration::from_secs(5)).await.unwrap_err();
        assert!(matches!(err, NetError::DnsFailed), "{err:?}");
    }

    #[tokio::test]
    async fn resolve_via_dns_handles_udp_truncation_tcp_fallback_and_failover() {
        // Первый DNS отвечает SERVFAIL, второй отдаёт TC=1 по UDP и полный ответ по TCP.
        let bad_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let bad_addr = bad_udp.local_addr().unwrap();
        tokio::spawn(serve_dns(bad_udp, move |q| build_dns_reply(q, 2, false, &[]))); // SERVFAIL

        let tcp_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let good_addr = tcp_l.local_addr().unwrap();
        let good_udp = UdpSocket::bind(good_addr).await.unwrap();
        let ips = vec![
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
        ];
        tokio::spawn(serve_dns(good_udp, move |q| build_dns_reply(q, 0, true, &[]))); // TC=1
        let ips_tcp = ips.clone();
        tokio::spawn(async move {
            for _ in 0..2 {
                let (mut s, _) = tcp_l.accept().await.unwrap();
                let q = read_message(&mut s, 512).await.unwrap();
                write_message(&mut s, &build_dns_reply(&q, 0, false, &ips_tcp)).await.unwrap();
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
        tokio::spawn(serve_dns(udp, move |q| build_dns_reply(q, 2, false, &[]))); // SERVFAIL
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
        tokio::spawn(serve_dns(udp, move |q| build_dns_reply(q, rcode, false, &[])));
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
        tokio::spawn(serve_dns(udp, move |q| {
            let rcode = if u16::from(q[q.len() - 3]) == QTYPE_A { 0 } else { 3 };
            build_dns_reply(q, rcode, false, &[ip])
        }));
        let got = resolve_via_dns("v4.example.test", 443, None, &[addr], Instant::now() + Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(got, vec![SocketAddr::new(ip, 443)]);
    }
}
