//! Внутренние утилиты исполнителя MTProto: разбор цели, декодирование hex,
//! таймауты, отмена и vectored I/O.

use std::fmt;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

use portable_atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;
use tokio_util::sync::{CancellationToken, DropGuard};

/// Адрес назначения (числовой IP или домен с портом) для исходящего подключения.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TargetAddr {
    Ip(SocketAddr),
    Domain(String, u16),
}

impl TargetAddr {
    /// Создаёт цель из имени хоста (или IP в квадратных скобках/без) и порта.
    pub fn from_host_port(host: &str, port: u16) -> Self {
        if let Some(inner) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if let Ok(v6) = inner.parse::<Ipv6Addr>() {
                return Self::Ip(SocketAddr::new(IpAddr::V6(v6), port));
            }
        } else if let Ok(ip) = host.parse::<IpAddr>() {
            return Self::Ip(SocketAddr::new(ip, port));
        }
        Self::Domain(host.to_owned(), port)
    }

    /// Строго разбирает `host:port` (IPv4, `[IPv6]` без `scope_id` или домен).
    pub fn parse_host_port(s: &str) -> io::Result<Self> {
        if let Ok(sa) = s.parse::<SocketAddr>() {
            if s.contains('%') || matches!(sa, SocketAddr::V6(v6) if v6.scope_id() != 0) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "IPv6 scope_id не допускается в адресе назначения",
                ));
            }
            return Ok(Self::Ip(sa));
        }
        if let Some(rest) = s.strip_prefix('[') {
            let (ip_str, tail) = rest.split_once(']').ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "некорректный адрес назначения")
            })?;
            let port_str = tail.strip_prefix(':').ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "некорректный порт назначения")
            })?;
            let ip: Ipv6Addr = ip_str.parse().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "некорректный IPv6-адрес")
            })?;
            let port = parse_port(port_str)?;
            return Ok(Self::Ip(SocketAddr::new(IpAddr::V6(ip), port)));
        }
        let (host, port_str) = s.rsplit_once(':').ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "некорректный адрес назначения")
        })?;
        if host.is_empty()
            || host.len() > 255
            || host.bytes().any(|b| {
                b <= 0x20
                    || b >= 0x7f
                    || matches!(
                        b,
                        b':' | b'[' | b']' | b'@' | b'/' | b'?' | b'#' | b'\\' | b'%'
                    )
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "некорректный хост назначения",
            ));
        }
        let port = parse_port(port_str)?;
        Ok(Self::from_host_port(host, port))
    }
}

impl fmt::Display for TargetAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ip(sa) => write!(f, "{sa}"),
            Self::Domain(host, port) => write!(f, "{host}:{port}"),
        }
    }
}

fn parse_port(port_str: &str) -> io::Result<u16> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "некорректный порт назначения",
        ));
    }
    port_str.parse::<u16>().map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidInput, "некорректный порт назначения")
    })
}

/// Декодирует чётную ASCII hex-строку в байты без сторонних крейтов.
pub(crate) fn decode_hex(raw: &str) -> Option<Vec<u8>> {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Записывает набор срезов через `write_vectored`, объединяя заголовок и полезную нагрузку.
pub(crate) async fn write_all_vectored<W: AsyncWrite + Unpin>(
    w: &mut W,
    slices: &[&[u8]],
) -> io::Result<()> {
    let mut idx = 0usize;
    let mut offset = 0usize;
    while idx < slices.len() {
        if offset >= slices[idx].len() {
            idx += 1;
            offset = 0;
            continue;
        }
        let mut io_slices = [io::IoSlice::new(&[]); 4];
        let mut count = 0usize;
        for (i, s) in slices[idx..].iter().enumerate() {
            if count >= io_slices.len() {
                break;
            }
            let slice = if i == 0 { &s[offset..] } else { *s };
            if !slice.is_empty() {
                io_slices[count] = io::IoSlice::new(slice);
                count += 1;
            }
        }
        if count == 0 {
            break;
        }
        let n = w.write_vectored(&io_slices[..count]).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "нулевая запись при vectored I/O",
            ));
        }
        let mut rem = n;
        while rem > 0 && idx < slices.len() {
            let avail = slices[idx].len() - offset;
            if rem < avail {
                offset += rem;
                rem = 0;
            } else {
                rem -= avail;
                idx += 1;
                offset = 0;
            }
        }
    }
    Ok(())
}

/// Монотонный счётчик времени простоя (безопасен на 32-битном MIPS через `portable_atomic`).
pub(crate) struct IdleTracker {
    origin: Instant,
    last_activity_ms: AtomicU64,
}

impl IdleTracker {
    pub(crate) fn new() -> Self {
        Self {
            origin: Instant::now(),
            last_activity_ms: AtomicU64::new(0),
        }
    }

    pub(crate) fn touch(&self) {
        let elapsed = self.origin.elapsed().as_millis().min(u64::MAX as u128) as u64;
        self.last_activity_ms.store(elapsed, Ordering::Release);
    }

    pub(crate) fn remaining(&self, idle_timeout: Duration) -> Option<Duration> {
        let now_ms = self.origin.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let last_ms = self.last_activity_ms.load(Ordering::Acquire);
        let idle_ms = now_ms.saturating_sub(last_ms);
        let limit_ms = idle_timeout.as_millis().min(u64::MAX as u128) as u64;
        if idle_ms >= limit_ms {
            None
        } else {
            Some(Duration::from_millis((limit_ms - idle_ms).max(1)))
        }
    }
}

/// Ожидает истечения простоя `idle_timeout` или ранней отмены `stop`.
pub(crate) async fn wait_idle_expired(
    tracker: &IdleTracker,
    idle_timeout: Duration,
    stop: &CancellationToken,
) {
    loop {
        let Some(rem) = tracker.remaining(idle_timeout) else {
            return;
        };
        tokio::select! {
            biased;
            _ = stop.cancelled() => return,
            _ = tokio::time::sleep(rem) => {}
        }
    }
}

/// Связывает два токена отмены в один с `DropGuard`, чтобы фоновая задача всегда завершалась.
pub(crate) fn link_cancellation(
    a: CancellationToken,
    b: CancellationToken,
) -> (CancellationToken, DropGuard) {
    let combined = CancellationToken::new();
    let guard = combined.clone().drop_guard();
    if a.is_cancelled() || b.is_cancelled() {
        combined.cancel();
        return (combined, guard);
    }
    let c1 = combined.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = a.cancelled() => c1.cancel(),
            _ = b.cancelled() => c1.cancel(),
            _ = c1.cancelled() => {}
        }
    });
    (combined, guard)
}

/// Выполняет I/O-операцию с ограничением по отмене и таймауту.
pub(crate) async fn cancel_or_timeout<F, T>(
    dur: Duration,
    cancel: &CancellationToken,
    fut: F,
) -> Option<io::Result<T>>
where
    F: Future<Output = io::Result<T>>,
{
    tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        res = timeout(dur, fut) => match res {
            Ok(inner) => Some(inner),
            Err(_) => Some(Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "истёк таймаут операции ввода-вывода",
            ))),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{TargetAddr, decode_hex};

    #[test]
    fn decode_hex_parses_valid_and_rejects_malformed() {
        assert_eq!(decode_hex("0011aAff"), Some(vec![0x00, 0x11, 0xaa, 0xff]));
        assert_eq!(decode_hex(""), None);
        assert_eq!(decode_hex("abc"), None);
        assert_eq!(decode_hex("zzzz"), None);
    }

    #[test]
    fn target_addr_rejects_ipv6_scope_and_invalid_host() {
        assert!(TargetAddr::parse_host_port("149.154.175.50:443").is_ok());
        assert!(TargetAddr::parse_host_port("[2001:b28:f23d:f001::a]:443").is_ok());
        assert!(TargetAddr::parse_host_port("ya.ru:443").is_ok());
        assert!(TargetAddr::parse_host_port("[fe80::1%eth0]:443").is_err());
        assert!(TargetAddr::parse_host_port("bad/host:443").is_err());
    }
}
