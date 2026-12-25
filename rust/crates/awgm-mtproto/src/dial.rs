//! Исходящее TCP-подключение напрямую (`SO_BINDTODEVICE` на Linux) и через SOCKS5
//! (RFC 1928/1929) с единым монотонным сроком (`B32`, `B35`).

use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::egress::{UpstreamKind, UpstreamSpec, is_valid_upstream_device_name};

/// Максимальная длина имени интерфейса Linux без NUL (`IFNAMSIZ - 1`).
const MAX_IFACE_NAME_LEN: usize = 15;
/// Верхняя граница одного системного ожидания; общий срок пересчитывается в цикле.
const MAX_OS_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

/// Ошибка исходящего подключения (никогда не содержит паролей и секретов).
#[derive(Debug, Error)]
pub enum DialError {
    #[error("таймаут исходящего подключения должен быть больше нуля")]
    InvalidTimeout,
    #[error("некорректное имя интерфейса для привязки сокета")]
    InvalidDevice,
    #[error("некорректный адрес SOCKS5")]
    InvalidProxyAddress,
    #[error("порт назначения не может быть нулевым")]
    InvalidTargetPort,
    #[error("привязка сокета к интерфейсу поддерживается только в Linux")]
    DeviceBindUnsupported,
    #[error("не удалось привязать сокет к интерфейсу: {0}")]
    DeviceBind(io::Error),
    #[error("ошибка исходящего сокета: {0}")]
    Io(#[from] io::Error),
    #[error("истёк срок исходящего подключения")]
    Timeout,
    #[error("SOCKS5: неожиданная версия протокола на этапе {0}")]
    Socks5Version(&'static str),
    #[error("SOCKS5: недопустимый метод аутентификации {0}")]
    Socks5Method(u8),
    #[error("SOCKS5: сервер не принял предложенные методы аутентификации")]
    Socks5NoAcceptableAuth,
    #[error("SOCKS5: сервер требует аутентификацию, но учётные данные не заданы")]
    Socks5AuthNotConfigured,
    #[error("SOCKS5: длины логина и пароля нарушают RFC 1929")]
    Socks5InvalidCredentials,
    #[error("SOCKS5: неожиданная версия ответа аутентификации {0}")]
    Socks5AuthVersion(u8),
    #[error("SOCKS5: сервер отклонил аутентификацию (статус {0})")]
    Socks5AuthStatus(u8),
    #[error("SOCKS5: сервер отклонил подключение к цели (код {0})")]
    Socks5Reply(u8),
    #[error("SOCKS5: недопустимый тип адреса {0} в ответе")]
    Socks5AddressType(u8),
    #[error("SOCKS5: ненулевой резервный байт ответа")]
    Socks5Reserved,
}

/// Подключается к `target` согласно исходящему каналу `spec` за общий срок `timeout`.
pub fn dial_upstream(
    spec: &UpstreamSpec,
    target: SocketAddr,
    timeout: Duration,
) -> Result<TcpStream, DialError> {
    if timeout.is_zero() {
        return Err(DialError::InvalidTimeout);
    }
    if target.port() == 0 {
        return Err(DialError::InvalidTargetPort);
    }
    let device = binding_device(&spec.device)?;
    let deadline = Deadline::start(timeout);

    match spec.kind {
        UpstreamKind::Direct => connect_tcp(target, device.as_deref(), &deadline),
        UpstreamKind::Socks5 => {
            let proxy_addrs = resolve_proxy_addresses(&spec.address)?;
            let auth = Socks5Auth::from_spec(spec);
            let mut last_err = None;
            let mut connected = None;
            for proxy in proxy_addrs {
                match connect_tcp(proxy, device.as_deref(), &deadline) {
                    Ok(stream) => {
                        connected = Some(stream);
                        break;
                    }
                    Err(err) => last_err = Some(err),
                }
            }
            let mut stream = connected.ok_or_else(|| last_err.unwrap_or(DialError::InvalidProxyAddress))?;
            let mut remaining = || deadline.remaining();
            socks5_negotiate(&mut stream, auth.as_ref(), target, &mut remaining)?;
            stream.set_read_timeout(None)?;
            stream.set_write_timeout(None)?;
            Ok(stream)
        }
    }
}

fn binding_device(raw: &str) -> Result<Option<Vec<u8>>, DialError> {
    let device = raw.trim();
    if device.is_empty() || device == "direct" {
        return Ok(None);
    }
    if !is_valid_upstream_device_name(device)
        || device.len() > MAX_IFACE_NAME_LEN
        || device.as_bytes().contains(&0)
    {
        return Err(DialError::InvalidDevice);
    }
    let mut bytes = Vec::with_capacity(device.len() + 1);
    bytes.extend_from_slice(device.as_bytes());
    bytes.push(0);
    Ok(Some(bytes))
}

fn resolve_proxy_addresses(raw: &str) -> Result<Vec<SocketAddr>, DialError> {
    let trimmed = raw.trim();
    if let Ok(addr) = trimmed.parse::<SocketAddr>() {
        if addr.port() == 0 {
            return Err(DialError::InvalidProxyAddress);
        }
        return Ok(vec![addr]);
    }
    let addrs: Vec<SocketAddr> = trimmed
        .to_socket_addrs()
        .map_err(|_| DialError::InvalidProxyAddress)?
        .filter(|addr| addr.port() != 0)
        .collect();
    if addrs.is_empty() {
        return Err(DialError::InvalidProxyAddress);
    }
    Ok(addrs)
}

struct Deadline {
    started: Instant,
    timeout: Duration,
}

impl Deadline {
    fn start(timeout: Duration) -> Self {
        Self {
            started: Instant::now(),
            timeout,
        }
    }

    fn remaining(&self) -> Result<Duration, DialError> {
        let remaining = self.timeout.saturating_sub(self.started.elapsed());
        if remaining.is_zero() {
            Err(DialError::Timeout)
        } else {
            Ok(remaining)
        }
    }
}

#[cfg(target_os = "linux")]
fn connect_tcp(
    addr: SocketAddr,
    device: Option<&[u8]>,
    deadline: &Deadline,
) -> Result<TcpStream, DialError> {
    linux::connect(addr, device, deadline)
}

#[cfg(not(target_os = "linux"))]
fn connect_tcp(
    addr: SocketAddr,
    device: Option<&[u8]>,
    deadline: &Deadline,
) -> Result<TcpStream, DialError> {
    if device.is_some() {
        return Err(DialError::DeviceBindUnsupported);
    }
    loop {
        let remaining = deadline.remaining()?;
        let wait = remaining.min(MAX_OS_TIMEOUT);
        match TcpStream::connect_timeout(&addr, wait) {
            Ok(stream) => return Ok(stream),
            Err(err) if is_timeout_error(&err) => {
                if remaining > MAX_OS_TIMEOUT && deadline.remaining().is_ok() {
                    continue;
                }
                return Err(DialError::Timeout);
            }
            Err(err) => return Err(DialError::Io(err)),
        }
    }
}

struct Socks5Auth<'a> {
    username: &'a [u8],
    password: &'a [u8],
}

impl<'a> Socks5Auth<'a> {
    fn from_spec(spec: &'a UpstreamSpec) -> Option<Self> {
        let password = spec
            .password
            .as_ref()
            .map_or("", |secret| secret.expose())
            .as_bytes();
        if spec.username.is_empty() && password.is_empty() {
            None
        } else {
            Some(Self {
                username: spec.username.as_bytes(),
                password,
            })
        }
    }
}

trait NegotiationStream {
    fn write_some(&mut self, buf: &[u8], timeout: Duration) -> io::Result<usize>;
    fn read_some(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize>;
}

impl NegotiationStream for TcpStream {
    fn write_some(&mut self, buf: &[u8], timeout: Duration) -> io::Result<usize> {
        self.set_write_timeout(Some(timeout))?;
        self.write(buf)
    }

    fn read_some(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.set_read_timeout(Some(timeout))?;
        self.read(buf)
    }
}

fn is_timeout_error(err: &io::Error) -> bool {
    matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

fn io_timeout(remaining: Duration) -> Duration {
    remaining.min(MAX_OS_TIMEOUT)
}

fn next_remaining<R>(remaining: &mut R) -> Result<Duration, DialError>
where
    R: FnMut() -> Result<Duration, DialError>,
{
    let value = remaining()?;
    if value.is_zero() {
        Err(DialError::Timeout)
    } else {
        Ok(value)
    }
}

fn write_all_until<S, R>(stream: &mut S, mut buf: &[u8], remaining: &mut R) -> Result<(), DialError>
where
    S: NegotiationStream + ?Sized,
    R: FnMut() -> Result<Duration, DialError>,
{
    while !buf.is_empty() {
        let rem = next_remaining(remaining)?;
        match stream.write_some(buf, io_timeout(rem)) {
            Ok(0) => {
                return Err(DialError::Io(io::Error::new(
                    ErrorKind::WriteZero,
                    "нулевая запись в исходящий поток",
                )));
            }
            Ok(written) => buf = &buf[written..],
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) if is_timeout_error(&err) => {
                if rem > MAX_OS_TIMEOUT && next_remaining(remaining).is_ok() {
                    continue;
                }
                return Err(DialError::Timeout);
            }
            Err(err) => return Err(DialError::Io(err)),
        }
    }
    Ok(())
}

fn read_exact_until<S, R>(
    stream: &mut S,
    buf: &mut [u8],
    remaining: &mut R,
) -> Result<(), DialError>
where
    S: NegotiationStream + ?Sized,
    R: FnMut() -> Result<Duration, DialError>,
{
    let mut filled = 0usize;
    while filled < buf.len() {
        let rem = next_remaining(remaining)?;
        match stream.read_some(&mut buf[filled..], io_timeout(rem)) {
            Ok(0) => {
                return Err(DialError::Io(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "поток закрыт до завершения ответа SOCKS5",
                )));
            }
            Ok(read) => filled += read,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) if is_timeout_error(&err) => {
                if rem > MAX_OS_TIMEOUT && next_remaining(remaining).is_ok() {
                    continue;
                }
                return Err(DialError::Timeout);
            }
            Err(err) => return Err(DialError::Io(err)),
        }
    }
    Ok(())
}

fn discard_exact_until<S, R>(
    stream: &mut S,
    mut count: usize,
    remaining: &mut R,
) -> Result<(), DialError>
where
    S: NegotiationStream + ?Sized,
    R: FnMut() -> Result<Duration, DialError>,
{
    let mut scratch = [0u8; 64];
    while count > 0 {
        let chunk = count.min(scratch.len());
        read_exact_until(stream, &mut scratch[..chunk], remaining)?;
        count -= chunk;
    }
    Ok(())
}

const GREETING_NO_AUTH: [u8; 3] = [0x05, 0x01, 0x00];
const GREETING_AUTH: [u8; 4] = [0x05, 0x02, 0x00, 0x02];

fn socks5_negotiate<S, R>(
    stream: &mut S,
    auth: Option<&Socks5Auth<'_>>,
    target: SocketAddr,
    remaining: &mut R,
) -> Result<(), DialError>
where
    S: NegotiationStream + ?Sized,
    R: FnMut() -> Result<Duration, DialError>,
{
    let greeting: &[u8] = if auth.is_some() {
        &GREETING_AUTH
    } else {
        &GREETING_NO_AUTH
    };
    write_all_until(stream, greeting, remaining)?;

    let mut method = [0u8; 2];
    read_exact_until(stream, &mut method, remaining)?;
    if method[0] != 0x05 {
        return Err(DialError::Socks5Version("выбора метода"));
    }
    match method[1] {
        0x00 => {}
        0x02 => {
            let Some(auth) = auth else {
                return Err(DialError::Socks5AuthNotConfigured);
            };
            socks5_authenticate(stream, auth, remaining)?;
        }
        0xff => return Err(DialError::Socks5NoAcceptableAuth),
        other => return Err(DialError::Socks5Method(other)),
    }

    let mut request = [0u8; 22];
    let len = encode_connect_request(&mut request, target);
    write_all_until(stream, &request[..len], remaining)?;
    read_connect_reply(stream, remaining)
}

fn socks5_authenticate<S, R>(
    stream: &mut S,
    auth: &Socks5Auth<'_>,
    remaining: &mut R,
) -> Result<(), DialError>
where
    S: NegotiationStream + ?Sized,
    R: FnMut() -> Result<Duration, DialError>,
{
    let ulen =
        u8::try_from(auth.username.len()).map_err(|_| DialError::Socks5InvalidCredentials)?;
    let plen =
        u8::try_from(auth.password.len()).map_err(|_| DialError::Socks5InvalidCredentials)?;
    if ulen == 0 || plen == 0 {
        return Err(DialError::Socks5InvalidCredentials);
    }

    let mut request = Vec::with_capacity(3 + usize::from(ulen) + usize::from(plen));
    request.push(0x01);
    request.push(ulen);
    request.extend_from_slice(auth.username);
    request.push(plen);
    request.extend_from_slice(auth.password);
    write_all_until(stream, &request, remaining)?;

    let mut response = [0u8; 2];
    read_exact_until(stream, &mut response, remaining)?;
    if response[0] != 0x01 {
        return Err(DialError::Socks5AuthVersion(response[0]));
    }
    if response[1] != 0x00 {
        return Err(DialError::Socks5AuthStatus(response[1]));
    }
    Ok(())
}

fn encode_connect_request(buf: &mut [u8; 22], target: SocketAddr) -> usize {
    buf[0] = 0x05;
    buf[1] = 0x01;
    buf[2] = 0x00;
    let port = target.port().to_be_bytes();
    match target.ip() {
        IpAddr::V4(ip) => {
            buf[3] = 0x01;
            buf[4..8].copy_from_slice(&ip.octets());
            buf[8..10].copy_from_slice(&port);
            10
        }
        IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                buf[3] = 0x01;
                buf[4..8].copy_from_slice(&mapped.octets());
                buf[8..10].copy_from_slice(&port);
                10
            } else {
                buf[3] = 0x04;
                buf[4..20].copy_from_slice(&ip.octets());
                buf[20..22].copy_from_slice(&port);
                22
            }
        }
    }
}

fn read_connect_reply<S, R>(stream: &mut S, remaining: &mut R) -> Result<(), DialError>
where
    S: NegotiationStream + ?Sized,
    R: FnMut() -> Result<Duration, DialError>,
{
    let mut header = [0u8; 4];
    read_exact_until(stream, &mut header, remaining)?;
    if header[0] != 0x05 {
        return Err(DialError::Socks5Version("ответа на подключение"));
    }
    if header[1] != 0x00 {
        return Err(DialError::Socks5Reply(header[1]));
    }
    if header[2] != 0x00 {
        return Err(DialError::Socks5Reserved);
    }

    let tail = match header[3] {
        0x01 => 4 + 2,
        0x04 => 16 + 2,
        0x03 => {
            let mut len = [0u8; 1];
            read_exact_until(stream, &mut len, remaining)?;
            usize::from(len[0]) + 2
        }
        other => return Err(DialError::Socks5AddressType(other)),
    };
    discard_exact_until(stream, tail, remaining)
}

#[cfg(target_os = "linux")]
mod linux {
    use std::ffi::{c_int, c_void};
    use std::io::{self, ErrorKind};
    use std::mem::{self, size_of};
    use std::net::{SocketAddr, TcpStream};
    use std::os::fd::{FromRawFd, RawFd};

    use super::{Deadline, DialError};

    const AF_INET: u16 = 2;
    const AF_INET6: u16 = 10;
    const SOCK_CLOEXEC: c_int = 0x80000;
    const F_GETFL: c_int = 3;
    const F_SETFL: c_int = 4;
    const SO_BINDTODEVICE: c_int = 25;
    const POLLOUT: i16 = 0x0004;

    #[cfg(any(target_arch = "mips", target_arch = "mips64"))]
    const SOCK_STREAM: c_int = 2;
    #[cfg(not(any(target_arch = "mips", target_arch = "mips64")))]
    const SOCK_STREAM: c_int = 1;

    #[cfg(any(target_arch = "mips", target_arch = "mips64"))]
    const SOL_SOCKET: c_int = 0xffff;
    #[cfg(not(any(target_arch = "mips", target_arch = "mips64")))]
    const SOL_SOCKET: c_int = 1;

    #[cfg(any(target_arch = "mips", target_arch = "mips64"))]
    const SO_ERROR: c_int = 0x1007;
    #[cfg(not(any(target_arch = "mips", target_arch = "mips64")))]
    const SO_ERROR: c_int = 4;

    #[cfg(any(target_arch = "mips", target_arch = "mips64"))]
    const O_NONBLOCK: c_int = 0x0080;
    #[cfg(not(any(target_arch = "mips", target_arch = "mips64")))]
    const O_NONBLOCK: c_int = 0x0800;

    #[cfg(any(target_arch = "mips", target_arch = "mips64"))]
    const EINPROGRESS: i32 = 150;
    #[cfg(not(any(target_arch = "mips", target_arch = "mips64")))]
    const EINPROGRESS: i32 = 115;

    // SAFETY: стандартные POSIX/Linux-символы libc, слинкованной со std.
    unsafe extern "C" {
        fn socket(domain: c_int, ty: c_int, protocol: c_int) -> c_int;
        #[link_name = "connect"]
        fn c_connect(fd: c_int, addr: *const c_void, addrlen: u32) -> c_int;
        fn setsockopt(
            fd: c_int,
            level: c_int,
            optname: c_int,
            optval: *const c_void,
            optlen: u32,
        ) -> c_int;
        fn getsockopt(
            fd: c_int,
            level: c_int,
            optname: c_int,
            optval: *mut c_void,
            optlen: *mut u32,
        ) -> c_int;
        fn poll(fds: *mut PollFd, nfds: usize, timeout: c_int) -> c_int;
        fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
        fn close(fd: c_int) -> c_int;
    }

    #[repr(C)]
    struct PollFd {
        fd: c_int,
        events: i16,
        revents: i16,
    }

    #[repr(C, align(4))]
    struct SockAddrBuf([u8; 28]);

    fn encode_sockaddr(addr: SocketAddr) -> (c_int, SockAddrBuf, u32) {
        let mut bytes = [0u8; 28];
        let (domain, len) = match addr {
            SocketAddr::V4(v4) => {
                bytes[..2].copy_from_slice(&AF_INET.to_ne_bytes());
                bytes[2..4].copy_from_slice(&v4.port().to_be_bytes());
                bytes[4..8].copy_from_slice(&v4.ip().octets());
                (c_int::from(AF_INET), 16)
            }
            SocketAddr::V6(v6) => {
                bytes[..2].copy_from_slice(&AF_INET6.to_ne_bytes());
                bytes[2..4].copy_from_slice(&v6.port().to_be_bytes());
                bytes[4..8].copy_from_slice(&v6.flowinfo().to_ne_bytes());
                bytes[8..24].copy_from_slice(&v6.ip().octets());
                bytes[24..28].copy_from_slice(&v6.scope_id().to_ne_bytes());
                (c_int::from(AF_INET6), 28)
            }
        };
        (domain, SockAddrBuf(bytes), len)
    }

    struct FdGuard(RawFd);

    impl FdGuard {
        fn into_raw(self) -> RawFd {
            let fd = self.0;
            mem::forget(self);
            fd
        }
    }

    impl Drop for FdGuard {
        fn drop(&mut self) {
            // SAFETY: дескриптор принадлежит `FdGuard` и не передан `TcpStream`.
            let _ = unsafe { close(self.0) };
        }
    }

    pub(super) fn connect(
        addr: SocketAddr,
        device: Option<&[u8]>,
        deadline: &Deadline,
    ) -> Result<TcpStream, DialError> {
        let (domain, sockaddr, sockaddr_len) = encode_sockaddr(addr);
        // SAFETY: `socket(2)` с корректными параметрами и `SOCK_CLOEXEC`.
        let fd = unsafe { socket(domain, SOCK_STREAM | SOCK_CLOEXEC, 0) };
        if fd < 0 {
            return Err(DialError::Io(io::Error::last_os_error()));
        }
        let guard = FdGuard(fd);

        if let Some(device) = device {
            // SAFETY: `device` — NUL-терминированная строка; `fd` валиден.
            let rc = unsafe {
                setsockopt(
                    fd,
                    SOL_SOCKET,
                    SO_BINDTODEVICE,
                    device.as_ptr().cast::<c_void>(),
                    device.len() as u32,
                )
            };
            if rc != 0 {
                return Err(DialError::DeviceBind(io::Error::last_os_error()));
            }
        }

        // SAFETY: `fd` валиден; читаем и переводим в неблокирующий режим.
        let flags = unsafe { fcntl(fd, F_GETFL) };
        if flags < 0 {
            return Err(DialError::Io(io::Error::last_os_error()));
        }
        // SAFETY: `fd` валиден.
        if unsafe { fcntl(fd, F_SETFL, flags | O_NONBLOCK) } < 0 {
            return Err(DialError::Io(io::Error::last_os_error()));
        }

        // SAFETY: `sockaddr` — выровненный буфер `sockaddr_in`/`sockaddr_in6` с точной длиной.
        let rc = unsafe { c_connect(fd, sockaddr.0.as_ptr().cast::<c_void>(), sockaddr_len) };
        if rc != 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(EINPROGRESS) && err.kind() != ErrorKind::Interrupted {
                return Err(DialError::Io(err));
            }
            wait_writable(fd, deadline)?;

            let mut so_error: c_int = 0;
            let mut len = size_of::<c_int>() as u32;
            // SAFETY: `fd` валиден; `getsockopt` пишет `c_int` в `so_error`.
            let rc = unsafe {
                getsockopt(
                    fd,
                    SOL_SOCKET,
                    SO_ERROR,
                    std::ptr::from_mut(&mut so_error).cast::<c_void>(),
                    &mut len,
                )
            };
            if rc != 0 {
                return Err(DialError::Io(io::Error::last_os_error()));
            }
            if so_error != 0 {
                return Err(DialError::Io(io::Error::from_raw_os_error(so_error)));
            }
        }

        // SAFETY: `fd` валиден; восстанавливаем исходные блокирующие флаги.
        if unsafe { fcntl(fd, F_SETFL, flags) } < 0 {
            return Err(DialError::Io(io::Error::last_os_error()));
        }

        let fd = guard.into_raw();
        // SAFETY: `fd` — подключённый блокирующий TCP-сокет в единственном владении.
        Ok(unsafe { TcpStream::from_raw_fd(fd) })
    }

    fn wait_writable(fd: RawFd, deadline: &Deadline) -> Result<(), DialError> {
        loop {
            let remaining = deadline.remaining()?;
            let millis = c_int::try_from(remaining.as_millis())
                .unwrap_or(c_int::MAX)
                .max(1);
            let mut pfd = PollFd {
                fd,
                events: POLLOUT,
                revents: 0,
            };
            // SAFETY: `pfd` — валидный массив из 1 элемента.
            let rc = unsafe { poll(&mut pfd, 1, millis) };
            if rc > 0 {
                if pfd.fd == fd && pfd.events == POLLOUT && pfd.revents != 0 {
                    return Ok(());
                }
            } else if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() != ErrorKind::Interrupted {
                    return Err(DialError::Io(err));
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use std::mem::{align_of, size_of};
        use std::net::SocketAddr;

        use super::{PollFd, SockAddrBuf, encode_sockaddr};

        #[test]
        fn sockaddr_and_pollfd_layout_matches_linux_abi() {
            assert_eq!(size_of::<PollFd>(), 8);
            assert_eq!(size_of::<SockAddrBuf>(), 28);
            assert_eq!(align_of::<SockAddrBuf>(), 4);

            let v4: SocketAddr = "127.0.0.1:1080".parse().unwrap();
            let (domain, sockaddr, len) = encode_sockaddr(v4);
            assert_eq!(domain, 2);
            assert_eq!(len, 16);
            assert_eq!(&sockaddr.0[2..4], &1080u16.to_be_bytes());
            assert_eq!(&sockaddr.0[4..8], &[127, 0, 0, 1]);
        }
    }
}
