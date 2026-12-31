//! Задержка до серверов: ICMP echo через один сокет, без внешнего `ping`.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::time::{Instant, timeout_at};

use crate::NetError;
use crate::socket::{bind_device_fd, ensure_interface_up};

const ECHO_REPLY: u8 = 0;
const ECHO_REQUEST: u8 = 8;
/// Заголовок ICMP и метка запроса: процесс, замер, номер.
const PACKET: usize = 8 + 12;
/// Промолчавших спрашивают ещё раз: один потерянный пакет — не молчание.
const ROUNDS: u32 = 2;

/// Сырой сокет видит все ответы роутера: по номеру замера узнаются свои.
static RUNS: AtomicU32 = AtomicU32::new(0);

/// Задержка до каждого ответившего адреса, мс, не меньше 1; промолчавших в ответе нет. `iface` — только
/// через этот интерфейс, без отката; `None` — как ведёт таблица маршрутов. Замер идёт не дольше `window`,
/// брошенный обрывается сразу.
pub async fn ping_v4(ips: &[Ipv4Addr], iface: Option<&str>, window: Duration) -> Result<BTreeMap<Ipv4Addr, u32>, NetError> {
    let sock = open(KIND, iface)?;
    echo(&sock, ips, window).await.map_err(|e| NetError::Io(e.kind()))
}

/// Вид сокета. Тестам прав не видать: у них (и у тестов других крейтов) — `SOCK_DGRAM`, ему root не нужен, если
/// группа входит в `net.ipv4.ping_group_range`.
#[cfg(not(any(test, feature = "testkit")))]
const KIND: libc::c_int = libc::SOCK_RAW;
#[cfg(any(test, feature = "testkit"))]
const KIND: libc::c_int = libc::SOCK_DGRAM;

/// Сокет ICMP вида `kind` (см. [`KIND`]).
fn open(kind: libc::c_int, iface: Option<&str>) -> Result<UdpSocket, NetError> {
    let io = |e: io::Error| NetError::Io(e.kind());
    // SAFETY: socket(AF_INET, …) не обращается к памяти процесса.
    let raw = unsafe { libc::socket(libc::AF_INET, kind | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK, libc::IPPROTO_ICMP) };
    if raw < 0 {
        return Err(io(io::Error::last_os_error()));
    }
    // SAFETY: raw >= 0 — новый файловый дескриптор, владение передаётся OwnedFd.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    if let Some(name) = iface {
        ensure_interface_up(name)?;
        bind_device_fd(fd.as_raw_fd(), name)?;
    }
    // Обёртка — ради `sendto` и `recvfrom`: они у сокетов AF_INET одни.
    UdpSocket::from_std(fd.into()).map_err(io)
}

async fn echo(sock: &UdpSocket, ips: &[Ipv4Addr], window: Duration) -> io::Result<BTreeMap<Ipv4Addr, u32>> {
    let ips: BTreeSet<Ipv4Addr> = ips.iter().copied().collect();
    let run = RUNS.fetch_add(1, Ordering::Relaxed);
    let mut best = BTreeMap::new();
    let mut sent: Vec<(Ipv4Addr, Instant)> = Vec::new();
    let (mut went, mut refused) = (false, None);
    // Ответы бывают длиннее запроса только у чужих пакетов: их хвост не нужен.
    let mut buf = [0u8; 128];
    for _ in 0..ROUNDS {
        let until = Instant::now() + window / ROUNDS;
        for ip in ips.iter().filter(|ip| !best.contains_key(*ip)) {
            let packet = request(run, sent.len() as u32);
            sent.push((*ip, Instant::now()));
            // Буфер сокета полон — ждать его дольше срока незачем.
            match timeout_at(until, sock.send_to(&packet, (*ip, 0))).await {
                Ok(Ok(_)) => went = true,
                Ok(Err(e)) => refused = Some(e),
                Err(_) => break,
            }
        }
        // Не ушёл ни один: дороги нет, ждать нечего.
        if !went && !ips.is_empty() {
            return Err(refused.unwrap_or_else(|| io::ErrorKind::TimedOut.into()));
        }
        while best.len() < ips.len() {
            let Ok(got) = timeout_at(until, sock.recv_from(&mut buf)).await else {
                break;
            };
            let (n, from) = got?;
            let answered = reply(&buf[..n], run).and_then(|seq| sent.get(seq as usize));
            let Some((ip, at)) = answered.filter(|(ip, _)| SocketAddr::from((*ip, 0)).ip() == from.ip()) else {
                continue;
            };
            let ms = u32::try_from(at.elapsed().as_millis()).unwrap_or(u32::MAX).max(1);
            best.entry(*ip).and_modify(|b: &mut u32| *b = ms.min(*b)).or_insert(ms);
        }
    }
    Ok(best)
}

fn request(run: u32, seq: u32) -> [u8; PACKET] {
    let mut p = [0u8; PACKET];
    p[0] = ECHO_REQUEST;
    p[4..6].copy_from_slice(&(std::process::id() as u16).to_be_bytes());
    p[6..8].copy_from_slice(&(seq as u16).to_be_bytes());
    p[8..12].copy_from_slice(&std::process::id().to_be_bytes());
    p[12..16].copy_from_slice(&run.to_be_bytes());
    p[16..].copy_from_slice(&seq.to_be_bytes());
    let sum = checksum(&p);
    p[2..4].copy_from_slice(&sum.to_be_bytes());
    p
}

/// Номер запроса, на который это ответ; чужой пакет — `None`. Сырой сокет отдаёт его с заголовком IPv4.
fn reply(b: &[u8], run: u32) -> Option<u32> {
    let head = b.first().filter(|v| **v >> 4 == 4).map_or(0, |v| usize::from(v & 15) * 4);
    let p: &[u8; PACKET] = b.get(head..head + PACKET)?.try_into().ok()?;
    let seq = u32::from_be_bytes([p[16], p[17], p[18], p[19]]);
    (p[0] == ECHO_REPLY && p[8..] == request(run, seq)[8..]).then_some(seq)
}

/// Контрольная сумма RFC 1071; байтов — чётное число.
fn checksum(b: &[u8]) -> u16 {
    let sum: u32 = b.chunks_exact(2).map(|w| u32::from(u16::from_be_bytes([w[0], w[1]]))).sum();
    let sum = (sum >> 16) + (sum & 0xffff);
    !((sum + (sum >> 16)) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LO: Ipv4Addr = Ipv4Addr::LOCALHOST;
    const WINDOW: Duration = Duration::from_secs(10);

    // Ответили все — замер кончен, срока не ждут; повтор одного адреса — один замер. Мутация: ждать `window` до
    // конца → красный.
    #[tokio::test]
    async fn echo_measures_every_address() {
        let other = Ipv4Addr::new(127, 0, 0, 2);
        let started = Instant::now();
        let got = echo(&open(libc::SOCK_DGRAM, Some("lo")).unwrap(), &[LO, other, LO], WINDOW).await.unwrap();
        assert_eq!(got.keys().copied().collect::<Vec<_>>(), [LO, other]);
        assert!(got.values().all(|ms| (1..1000).contains(ms)), "{got:?}");
        assert!(started.elapsed() < WINDOW / ROUNDS);
    }

    // Адреса, до которого дороги нет, в ответе нет, и остальным он не мешает; дороги нет ни до одного — отказ.
    // Мутация: отказ первого же / отказа нет вовсе → красный.
    #[tokio::test]
    async fn unreachable_address_is_left_out() {
        let away = Ipv4Addr::BROADCAST;
        let sock = open(libc::SOCK_DGRAM, Some("lo")).unwrap();
        let got = echo(&sock, &[LO, away], Duration::from_millis(200)).await.unwrap();
        assert_eq!(got.keys().copied().collect::<Vec<_>>(), [LO]);
        assert!(echo(&sock, &[away], WINDOW).await.is_err());
    }

    #[test]
    fn missing_interface_is_refused() {
        let e = open(libc::SOCK_DGRAM, Some("awgm-none0")).unwrap_err();
        assert!(matches!(e, NetError::InterfaceDown), "{e:?}");
    }

    // Пример из RFC 1071. Сумму сырого запроса ядро не поправит: с неверной сервер его отбросит. Мутация: без
    // обращения битов → красный.
    #[test]
    fn checksum_matches_the_rfc() {
        assert_eq!(checksum(&[0x00, 0x01, 0xf2, 0x03, 0xf4, 0xf5, 0xf6, 0xf7]), 0x220d);
        assert_eq!(checksum(&request(7, 300)), 0);
    }

    /// Ответ, каким его отдаёт сырой сокет: с заголовком IPv4 (`words` — его длина в словах).
    fn raw_reply(run: u32, seq: u32, words: u8) -> Vec<u8> {
        let mut b = vec![0u8; usize::from(words) * 4];
        b[0] = 0x40 | words;
        b.extend(request(run, seq));
        let at = usize::from(words) * 4;
        b[at] = ECHO_REPLY;
        b
    }

    // Сырой сокет видит все ICMP роутера: свой ответ узнаётся и с параметрами IP, чужой замер, свой же запрос и
    // обрывок — нет. Мутация: не снимать заголовок / считать его 20 байтами / не сверять метку или тип → красный.
    #[test]
    fn only_own_replies_count() {
        assert_eq!(reply(&raw_reply(7, 300, 5), 7), Some(300));
        assert_eq!(reply(&raw_reply(7, 300, 6), 7), Some(300));
        assert_eq!(reply(&raw_reply(8, 300, 5), 7), None);
        assert_eq!(reply(&request(7, 300), 7), None);
        let whole = raw_reply(7, 300, 5);
        assert!((0..whole.len()).all(|n| reply(&whole[..n], 7).is_none()));
    }
}
