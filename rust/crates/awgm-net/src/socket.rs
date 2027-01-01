//! Сокеты через заданный интерфейс: проверка имени, `SO_BINDTODEVICE`, MSS (B12).

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::Path;

use tokio::net::{TcpSocket, TcpStream, UdpSocket};
use tokio::time::{Instant, timeout};

use crate::{NetError, sockopt};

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
pub(crate) fn ensure_interface_up(iface: &str) -> Result<(), NetError> {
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

pub(crate) fn bind_device_fd(fd: RawFd, iface: &str) -> Result<(), NetError> {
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

/// Сокет UDP на `address`, порт выбирает ядро. Адреса у системы может ещё не быть, как у
/// [`crate::accept::Acceptor::bind_ahead`].
pub fn bind_udp_ahead(address: Ipv4Addr) -> io::Result<UdpSocket> {
    // SAFETY: socket() не обращается к памяти процесса.
    let raw = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK, 0) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: raw >= 0 — новый файловый дескриптор, владение передаётся OwnedFd.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    sockopt::set(&fd, libc::IPPROTO_IP, libc::IP_FREEBIND, 1)?;
    // SAFETY: libc::sockaddr_in — C-структура без инвариантов, нули валидны (порт 0 — любой).
    let mut at: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    at.sin_family = libc::AF_INET as libc::sa_family_t;
    at.sin_addr.s_addr = u32::from(address).to_be();
    // SAFETY: дескриптор открыт; at живёт весь вызов, длина — его.
    let rc = unsafe { libc::bind(fd.as_raw_fd(), (&raw const at).cast(), size_of_val(&at) as libc::socklen_t) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    UdpSocket::from_std(fd.into())
}

pub(crate) async fn open_udp(server: SocketAddr, iface: Option<&str>) -> Result<UdpSocket, NetError> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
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

    // Мутации: без `IP_FREEBIND`; не тот порядок байтов адреса → красный.
    /// Мутация: печатать сам `ErrorKind` → «connection refused».
    #[tokio::test]
    async fn refused_connection_is_told_in_plain_words() {
        let addr = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        let e = connect_tcp_addrs(&[addr], None, Instant::now() + Duration::from_secs(10)).await.unwrap_err();
        assert_eq!(e.to_string(), "в соединении отказано");
    }

    #[tokio::test]
    async fn udp_binds_ahead_of_address() {
        // TEST-NET-1: ни у одной машины его нет.
        let address = Ipv4Addr::new(192, 0, 2, 7);
        let at = bind_udp_ahead(address).unwrap().local_addr().unwrap();
        assert!(at.ip() == address && at.port() != 0, "{at}");
    }

    #[test]
    fn missing_interface_fails_closed() {
        let err = ensure_interface_up("awgm_no_such0").unwrap_err();
        assert!(matches!(err, NetError::InterfaceDown | NetError::Io(_)), "{err:?}");
    }
}
