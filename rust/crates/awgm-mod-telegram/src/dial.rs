//! Исходящее TCP-подключение напрямую и через SOCKS5 с обязательной привязкой к интерфейсу.
//!
//! Покрывает пункты `B32` и `B35`: прямой выход (с опциональным Linux-интерфейсом)
//! и выход через SOCKS5 (RFC 1928/1929) с общим сроком на подключение и переговоры.
//! API принимает только уже разрешённые числовые IP-адреса (`SocketAddr` и `IP:port`
//! в поле `address`); DNS-разрешение не выполняется.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::egress::{UpstreamKind, UpstreamSpec};

/// Максимальная длина имени интерфейса Linux без завершающего NUL (`IFNAMSIZ - 1`).
const MAX_IFACE_NAME_LEN: usize = 15;

/// Верхняя граница одного системного ожидания; общий срок пересчитывается в цикле.
const MAX_OS_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

/// Ошибка исходящего подключения. Не содержит логинов, паролей и иных секретов.
#[derive(Debug, Error)]
pub enum DialError {
    /// Нулевой срок подключения недопустим.
    #[error("таймаут исходящего подключения должен быть больше нуля")]
    InvalidTimeout,
    /// Имя сетевого интерфейса некорректно или слишком длинно для Linux.
    #[error("некорректное имя интерфейса для привязки сокета")]
    InvalidDevice,
    /// Адрес SOCKS5-прокси не является литеральным `IP:port`.
    #[error("адрес SOCKS5 должен быть литеральным IP:port без DNS-имени")]
    InvalidProxyAddress,
    /// Порт назначения равен нулю.
    #[error("порт назначения не может быть нулевым")]
    InvalidTargetPort,
    /// Привязка к интерфейсу недоступна на данной ОС.
    #[error("привязка сокета к интерфейсу поддерживается только в Linux")]
    DeviceBindUnsupported,
    /// Не удалось привязать сокет к интерфейсу.
    #[error("не удалось привязать сокет к интерфейсу: {0}")]
    DeviceBind(io::Error),
    /// Ошибка сокета или потока.
    #[error("ошибка исходящего сокета: {0}")]
    Io(#[from] io::Error),
    /// Истёк общий срок подключения и переговоров.
    #[error("истёк срок исходящего подключения")]
    Timeout,
    /// SOCKS5: неожиданная версия протокола.
    #[error("SOCKS5: неожиданная версия протокола на этапе {0}")]
    Socks5Version(&'static str),
    /// SOCKS5: недопустимый код метода аутентификации.
    #[error("SOCKS5: недопустимый метод аутентификации {0}")]
    Socks5Method(u8),
    /// SOCKS5: сервер не принял ни один из предложенных методов.
    #[error("SOCKS5: сервер не принял предложенные методы аутентификации")]
    Socks5NoAcceptableAuth,
    /// SOCKS5: сервер потребовал аутентификацию по логину и паролю, но они не заданы.
    #[error("SOCKS5: сервер требует аутентификацию, но учётные данные не заданы")]
    Socks5AuthNotConfigured,
    /// SOCKS5: длины логина и пароля нарушают RFC 1929.
    #[error("SOCKS5: логин и пароль для RFC 1929 должны быть непустыми и не длиннее 255 байт")]
    Socks5InvalidCredentials,
    /// SOCKS5: неожиданная версия ответа аутентификации.
    #[error("SOCKS5: неожиданная версия ответа аутентификации {0}")]
    Socks5AuthVersion(u8),
    /// SOCKS5: сервер отклонил логин или пароль.
    #[error("SOCKS5: сервер отклонил аутентификацию (статус {0})")]
    Socks5AuthStatus(u8),
    /// SOCKS5: сервер отклонил подключение к цели.
    #[error("SOCKS5: сервер отклонил подключение к цели (код {0})")]
    Socks5Reply(u8),
    /// SOCKS5: недопустимый тип адреса в ответе.
    #[error("SOCKS5: недопустимый тип адреса {0} в ответе")]
    Socks5AddressType(u8),
    /// SOCKS5: ненулевой резервный байт ответа.
    #[error("SOCKS5: ненулевой резервный байт в ответе")]
    Socks5Reserved,
}

/// Подключается к `target` согласно исходящему каналу `spec` за общий срок `timeout`.
///
/// Для `Direct` соединение открывается напрямую (с привязкой к `spec.device`, если интерфейс
/// задан). Для `Socks5` сначала открывается TCP-соединение с прокси из `spec.address`
/// (литеральный `IP:port`, с той же привязкой к `spec.device`), затем выполняются
/// приветствие, при необходимости RFC 1929 и запрос `CONNECT` к `target` (IPv4/IPv6).
/// Срок `timeout` один на всё подключение и переговоры, включая пофрагментное чтение.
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
            let proxy = parse_proxy_address(&spec.address)?;
            let auth = Socks5Auth::from_spec(spec);
            let mut stream = connect_tcp(proxy, device.as_deref(), &deadline)?;
            let mut remaining = || deadline.remaining();
            socks5_negotiate(&mut stream, auth.as_ref(), target, &mut remaining)?;
            stream.set_read_timeout(None)?;
            stream.set_write_timeout(None)?;
            Ok(stream)
        }
    }
}

/// Открывает прямое TCP-соединение с `addr` за срок `timeout`.
///
/// Если `device` пуст или равен `"direct"`, привязка не выполняется. Иначе сокет обязан
/// быть привязан к Linux-интерфейсу `SO_BINDTODEVICE` до `connect`; при отказе привязки
/// или на ОС без поддержки возвращается ошибка без незабинженного запасного подключения.
pub fn connect_device(
    addr: SocketAddr,
    device: &str,
    timeout: Duration,
) -> Result<TcpStream, DialError> {
    if timeout.is_zero() {
        return Err(DialError::InvalidTimeout);
    }
    if addr.port() == 0 {
        return Err(DialError::InvalidTargetPort);
    }
    let device = binding_device(device)?;
    let deadline = Deadline::start(timeout);
    connect_tcp(addr, device.as_deref(), &deadline)
}

/// Проверяет имя интерфейса до открытия сокета и готовит NUL-терминированные байты для `setsockopt`.
fn binding_device(raw: &str) -> Result<Option<Vec<u8>>, DialError> {
    let device = raw.trim();
    if device.is_empty() || device == "direct" {
        return Ok(None);
    }
    if !crate::egress::is_valid_upstream_device_name(device)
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

/// Разбирает адрес SOCKS5-прокси только как литеральный `IP:port` с ненулевым портом.
fn parse_proxy_address(raw: &str) -> Result<SocketAddr, DialError> {
    let addr: SocketAddr = raw
        .trim()
        .parse()
        .map_err(|_| DialError::InvalidProxyAddress)?;
    if addr.port() == 0 {
        return Err(DialError::InvalidProxyAddress);
    }
    Ok(addr)
}

/// Единый монотонный срок на подключение и переговоры.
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

/// Учётные данные SOCKS5. Намеренно не реализует `Debug`, чтобы пароль не попал в отладочный вывод.
struct Socks5Auth<'a> {
    username: &'a [u8],
    password: &'a [u8],
}

impl<'a> Socks5Auth<'a> {
    /// Как в Go (`u.Username != "" || u.Password != ""`): аутентификация предлагается при любом
    /// непустом поле; пустые оба поля означают отсутствие учётных данных.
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

/// Поток переговоров с ограничением времени на каждую операцию чтения/записи.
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

/// Записывает весь буфер, пересчитывая остаток общего срока перед каждой операцией.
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
                // Если системное ожидание было ограничено сверху, а общий срок ещё жив,
                // продолжаем ждать остаток; иначе срок действительно истёк.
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

/// Читает ровно `buf.len()` байт, пересчитывая остаток общего срока перед каждой операцией.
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

/// Пропускает ровно `count` байт через фиксированный буфер, не выделяя память под размер ответа.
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

/// Выполняет переговоры SOCKS5 (RFC 1928) поверх абстрактного потока.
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
    // Как в Go x/net/proxy: при заданных учётных данных предлагаются методы 0x00 и 0x02.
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

/// RFC 1929: `VER=1, ULEN, UNAME, PLEN, PASSWD`, затем ответ `VER=1, STATUS=0`.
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

/// Кодирует запрос `CONNECT` только с числовым адресом: IPv4 (включая IPv4-mapped IPv6) или IPv6.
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

/// Читает ответ на `CONNECT`: заголовок 4 байта и не более 257 байт адреса с портом.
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

/// Linux-реализация прямого подключения с `SO_BINDTODEVICE` до `connect`.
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

    // MIPS musl/linux UAPI: SOCK_STREAM = 2, SOL_SOCKET = 0xffff, SO_ERROR = 0x1007,
    // O_NONBLOCK = 0x80; в остальных Linux-ABI: 1, 1, 4 и 0x800 соответственно.
    // SO_BINDTODEVICE = 25 и SOCK_CLOEXEC = 0x80000 везде (включая MIPS).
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

    // SAFETY: объявления соответствуют стабильному C ABI POSIX/Linux libc,
    // уже слинкованной со std; вызовы обёрнуты безопасными проверками ниже.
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

    /// Выровненный под `sockaddr_in`/`sockaddr_in6` буфер (28 байт, `align(4)`).
    #[repr(C, align(4))]
    struct SockAddrBuf([u8; 28]);

    /// Кодирует `sockaddr_in` (16 байт) или `sockaddr_in6` (28 байт) Linux:
    /// семейство и числовые поля в порядке байтов хоста, порт — в сетевом порядке.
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

    /// Закрывает дескриптор при любом выходе по ошибке до передачи владения `TcpStream`.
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
            // SAFETY: дескриптор принадлежит этому guard и ещё не передан `TcpStream`.
            let _ = unsafe { close(self.0) };
        }
    }

    pub(super) fn connect(
        addr: SocketAddr,
        device: Option<&[u8]>,
        deadline: &Deadline,
    ) -> Result<TcpStream, DialError> {
        let (domain, sockaddr, sockaddr_len) = encode_sockaddr(addr);
        // SAFETY: socket(2) с корректными доменом и типом; SOCK_CLOEXEC атомарно помечает
        // новый дескриптор как close-on-exec; возвращает новый дескриптор или -1.
        let fd = unsafe { socket(domain, SOCK_STREAM | SOCK_CLOEXEC, 0) };
        if fd < 0 {
            return Err(DialError::Io(io::Error::last_os_error()));
        }
        let guard = FdGuard(fd);

        if let Some(device) = device {
            // SAFETY: device — непустая NUL-терминированная строка (проверена до открытия
            // сокета), fd валиден; setsockopt читает optlen байт по указателю.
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

        // SAFETY: fd валиден; F_GETFL возвращает текущие флаги дескриптора.
        let flags = unsafe { fcntl(fd, F_GETFL) };
        if flags < 0 {
            return Err(DialError::Io(io::Error::last_os_error()));
        }
        // SAFETY: fd валиден; F_SETFL устанавливает флаги дескриптора.
        let rc = unsafe { fcntl(fd, F_SETFL, flags | O_NONBLOCK) };
        if rc < 0 {
            return Err(DialError::Io(io::Error::last_os_error()));
        }

        // SAFETY: sockaddr — локальный выровненный (align(4)) буфер sockaddr_in/sockaddr_in6
        // с корректной длиной, живущий до конца функции; fd валиден и переведён в неблокирующий режим.
        let rc = unsafe { c_connect(fd, sockaddr.0.as_ptr().cast::<c_void>(), sockaddr_len) };
        if rc != 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(EINPROGRESS) && err.kind() != ErrorKind::Interrupted {
                return Err(DialError::Io(err));
            }
            wait_writable(fd, deadline)?;

            let mut so_error: c_int = 0;
            let mut len = size_of::<c_int>() as u32;
            // SAFETY: fd валиден; getsockopt записывает c_int в so_error и его размер в len.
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

        // SAFETY: fd валиден; восстанавливаем исходные блокирующие флаги перед передачей в TcpStream.
        let rc = unsafe { fcntl(fd, F_SETFL, flags) };
        if rc < 0 {
            return Err(DialError::Io(io::Error::last_os_error()));
        }

        let fd = guard.into_raw();
        // SAFETY: fd — валидный подключённый TCP-сокет в блокирующем режиме; других владельцев нет.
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
            // SAFETY: pfd — валидный массив из одного элемента; poll не сохраняет указатель.
            let rc = unsafe { poll(&mut pfd, 1, millis) };
            if rc > 0 {
                // Ядро заполняет revents; убеждаемся, что запрошенный дескриптор и события целы.
                if pfd.fd == fd && pfd.events == POLLOUT && pfd.revents != 0 {
                    return Ok(());
                }
            } else if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() != ErrorKind::Interrupted {
                    return Err(DialError::Io(err));
                }
            }
            // rc == 0 или EINTR: следующий круг пересчитает остаток общего срока.
        }
    }

    #[cfg(test)]
    mod tests {
        use std::mem::{align_of, size_of};
        use std::net::SocketAddr;

        use super::{PollFd, SockAddrBuf, encode_sockaddr};

        // B35: раскладка sockaddr_in/sockaddr_in6 и pollfd для Linux-ABI (без сокетов).
        #[test]
        fn sockaddr_and_pollfd_layout_matches_linux_abi() {
            assert_eq!(size_of::<PollFd>(), 8);
            assert_eq!(size_of::<SockAddrBuf>(), 28);
            assert_eq!(align_of::<SockAddrBuf>(), 4);

            let v4: SocketAddr = "127.0.0.1:1080".parse().unwrap();
            let (domain, sockaddr, len) = encode_sockaddr(v4);
            let bytes = sockaddr.0;
            assert_eq!(domain, 2);
            assert_eq!(len, 16);
            assert_eq!(&bytes[..2], &2u16.to_ne_bytes()[..]);
            assert_eq!(&bytes[2..4], &1080u16.to_be_bytes()[..]);
            assert_eq!(&bytes[4..8], &[127, 0, 0, 1][..]);
            assert_eq!(&bytes[8..16], &[0u8; 8][..]);

            let v6: SocketAddr = "[2001:db8::1]:443".parse().unwrap();
            let (domain, sockaddr, len) = encode_sockaddr(v6);
            let bytes = sockaddr.0;
            assert_eq!(domain, 10);
            assert_eq!(len, 28);
            assert_eq!(&bytes[..2], &10u16.to_ne_bytes()[..]);
            assert_eq!(&bytes[2..4], &443u16.to_be_bytes()[..]);
            assert_eq!(&bytes[4..8], &0u32.to_ne_bytes()[..]);
            assert_eq!(
                &bytes[8..24],
                &[0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1][..]
            );
            assert_eq!(&bytes[24..28], &0u32.to_ne_bytes()[..]);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::{self, ErrorKind};
    use std::rc::Rc;
    use std::time::Duration;

    use super::*;
    use crate::secret::SecretString;

    const TEST_TIMEOUT_NANOS: u64 = 5_000_000_000;

    /// Офлайн-поток переговоров: читает заранее заданные байты порциями и копит записанные.
    /// Виртуальные часы позволяют детерминированно проверять общий срок без реального времени.
    struct FakeStream {
        incoming: Vec<u8>,
        position: usize,
        outgoing: Vec<u8>,
        read_chunk: usize,
        write_chunk: usize,
        clock_nanos: Rc<Cell<u64>>,
        read_cost_nanos: u64,
        write_cost_nanos: u64,
        interrupt_reads: usize,
        interrupt_writes: usize,
        read_error: Option<ErrorKind>,
        write_error: Option<ErrorKind>,
    }

    impl FakeStream {
        fn new(incoming: &[u8], clock_nanos: Rc<Cell<u64>>) -> Self {
            Self {
                incoming: incoming.to_vec(),
                position: 0,
                outgoing: Vec::new(),
                read_chunk: usize::MAX,
                write_chunk: usize::MAX,
                clock_nanos,
                read_cost_nanos: 0,
                write_cost_nanos: 0,
                interrupt_reads: 0,
                interrupt_writes: 0,
                read_error: None,
                write_error: None,
            }
        }

        fn unread(&self) -> &[u8] {
            &self.incoming[self.position..]
        }
    }

    impl NegotiationStream for FakeStream {
        fn write_some(&mut self, buf: &[u8], _timeout: Duration) -> io::Result<usize> {
            if self.interrupt_writes > 0 {
                self.interrupt_writes -= 1;
                return Err(io::Error::from(ErrorKind::Interrupted));
            }
            if let Some(kind) = self.write_error.take() {
                return Err(io::Error::from(kind));
            }
            let count = buf.len().min(self.write_chunk);
            if count == 0 {
                return Ok(0);
            }
            self.outgoing.extend_from_slice(&buf[..count]);
            let next = self
                .clock_nanos
                .get()
                .saturating_add(self.write_cost_nanos);
            self.clock_nanos.set(next);
            Ok(count)
        }

        fn read_some(&mut self, buf: &mut [u8], _timeout: Duration) -> io::Result<usize> {
            if self.interrupt_reads > 0 {
                self.interrupt_reads -= 1;
                return Err(io::Error::from(ErrorKind::Interrupted));
            }
            if let Some(kind) = self.read_error.take() {
                return Err(io::Error::from(kind));
            }
            let count = self
                .unread()
                .len()
                .min(buf.len())
                .min(self.read_chunk);
            if count == 0 {
                return Ok(0);
            }
            buf[..count].copy_from_slice(&self.incoming[self.position..self.position + count]);
            self.position += count;
            let next = self.clock_nanos.get().saturating_add(self.read_cost_nanos);
            self.clock_nanos.set(next);
            Ok(count)
        }
    }

    fn fake_remaining(
        clock_nanos: Rc<Cell<u64>>,
        timeout_nanos: u64,
    ) -> impl FnMut() -> Result<Duration, DialError> {
        move || {
            let elapsed = clock_nanos.get();
            if elapsed >= timeout_nanos {
                Err(DialError::Timeout)
            } else {
                Ok(Duration::from_nanos(timeout_nanos - elapsed))
            }
        }
    }

    fn run_handshake(
        stream: &mut FakeStream,
        auth: Option<&Socks5Auth<'_>>,
        target: SocketAddr,
        timeout_nanos: u64,
    ) -> Result<(), DialError> {
        let clock = Rc::clone(&stream.clock_nanos);
        let mut remaining = fake_remaining(clock, timeout_nanos);
        socks5_negotiate(stream, auth, target, &mut remaining)
    }

    fn handshake_error(
        incoming: &[u8],
        auth: Option<&Socks5Auth<'_>>,
        target: SocketAddr,
    ) -> (DialError, Vec<u8>) {
        let clock = Rc::new(Cell::new(0));
        let mut stream = FakeStream::new(incoming, clock);
        let error = run_handshake(&mut stream, auth, target, TEST_TIMEOUT_NANOS).unwrap_err();
        (error, stream.outgoing)
    }

    fn target_v4() -> SocketAddr {
        SocketAddr::from(([203, 0, 113, 7], 443))
    }

    fn socks_spec(address: &str, device: &str) -> UpstreamSpec {
        UpstreamSpec {
            id: "s".to_owned(),
            kind: UpstreamKind::Socks5,
            device: device.to_owned(),
            address: address.to_owned(),
            username: String::new(),
            password: None,
            weight: 1,
            enabled: true,
        }
    }

    // B32, B35: проверка параметров до открытия сокета; тест не создаёт соединений.
    #[test]
    fn dial_validates_inputs_before_any_socket() {
        let target = target_v4();

        assert!(matches!(
            dial_upstream(
                &socks_spec("127.0.0.1:1080", ""),
                target,
                Duration::ZERO
            ),
            Err(DialError::InvalidTimeout)
        ));
        assert!(matches!(
            dial_upstream(
                &socks_spec("127.0.0.1:0", ""),
                target,
                Duration::from_secs(1)
            ),
            Err(DialError::InvalidProxyAddress)
        ));
        for bad in [
            "proxy.example:1080",
            "localhost:1080",
            "::1:1080",
            "127.0.0.1",
            "",
        ] {
            assert!(
                matches!(
                    dial_upstream(
                        &socks_spec(bad, ""),
                        target,
                        Duration::from_secs(1)
                    ),
                    Err(DialError::InvalidProxyAddress)
                ),
                "адрес {bad:?} должен отклоняться до подключения"
            );
        }

        let zero_port_target = SocketAddr::from(([203, 0, 113, 7], 0));
        assert!(matches!(
            dial_upstream(
                &socks_spec("127.0.0.1:1080", ""),
                zero_port_target,
                Duration::from_secs(1)
            ),
            Err(DialError::InvalidTargetPort)
        ));
        assert!(matches!(
            connect_device(zero_port_target, "", Duration::from_secs(1)),
            Err(DialError::InvalidTargetPort)
        ));
        assert!(matches!(
            connect_device(target, "", Duration::ZERO),
            Err(DialError::InvalidTimeout)
        ));
        assert!(matches!(
            connect_device(target, "bad/iface", Duration::from_secs(1)),
            Err(DialError::InvalidDevice)
        ));

        for bad_device in [
            "eth 0",
            "net/0",
            "bad\tdev",
            "bad\ndev",
            "a234567890123456",
            "eth0\0",
        ] {
            assert!(
                matches!(
                    dial_upstream(
                        &socks_spec("127.0.0.1:1080", bad_device),
                        target,
                        Duration::from_secs(1)
                    ),
                    Err(DialError::InvalidDevice)
                ),
                "интерфейс {bad_device:?} должен отклоняться до подключения"
            );
            let direct = UpstreamSpec {
                kind: UpstreamKind::Direct,
                ..socks_spec("127.0.0.1:1080", bad_device)
            };
            assert!(matches!(
                dial_upstream(&direct, target, Duration::from_secs(1)),
                Err(DialError::InvalidDevice)
            ));
        }

        assert_eq!(binding_device("").unwrap(), None);
        assert_eq!(binding_device("   ").unwrap(), None);
        assert_eq!(binding_device("direct").unwrap(), None);
        assert_eq!(binding_device(" direct ").unwrap(), None);
        assert_eq!(
            binding_device(" eth0 ").unwrap(),
            Some(b"eth0\0".to_vec())
        );
        assert_eq!(
            binding_device("abcdefghijklmno").unwrap(),
            Some(b"abcdefghijklmno\0".to_vec())
        );
        assert!(matches!(
            binding_device("abcdefghijklmnop"),
            Err(DialError::InvalidDevice)
        ));
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn device_binding_fails_closed_off_linux() {
        // B35: вне Linux привязка не поддерживается и не подменяется незабинженным подключением.
        assert!(matches!(
            connect_device(target_v4(), "nwg0", Duration::from_secs(1)),
            Err(DialError::DeviceBindUnsupported)
        ));
    }

    // B35: приветствие без учётных данных, IPv4-запрос, фрагментированные ответы и записи;
    // данные приложения после ответа не читаются.
    #[test]
    fn socks5_no_auth_fragments_and_preserves_trailing_bytes() {
        let clock = Rc::new(Cell::new(0));
        // Ответ выбора метода [0x05, 0x00], затем ответ CONNECT (10 байт).
        let server_reply: [u8; 12] = [
            0x05, 0x00, 0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0x04, 0x38,
        ];
        let consumed = server_reply.len();
        let mut incoming = Vec::from(server_reply);
        incoming.extend_from_slice(b"APP-DATA");
        let mut stream = FakeStream::new(&incoming, Rc::clone(&clock));
        stream.read_chunk = 1;
        stream.write_chunk = 1;

        run_handshake(&mut stream, None, target_v4(), TEST_TIMEOUT_NANOS).unwrap();

        assert_eq!(
            stream.outgoing,
            vec![
                0x05, 0x01, 0x00, 0x05, 0x01, 0x00, 0x01, 203, 0, 113, 7, 0x01, 0xBB
            ]
        );
        assert_eq!(consumed, 2 + 10);
        assert_eq!(stream.position, consumed);
        assert_eq!(stream.unread(), b"APP-DATA".as_slice());
    }

    // B35: RFC 1929 как в Go: предложение [0x00, 0x02], затем VER=1, ULEN, UNAME, PLEN, PASSWD;
    // IPv6-цель кодируется ATYP=4 и 16 байтами адреса.
    #[test]
    fn socks5_auth_rfc1929_with_fragmented_ipv6() {
        let clock = Rc::new(Cell::new(0));
        let target = SocketAddr::from((
            [0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
            8080,
        ));
        let server_reply: [u8; 22] = [
            0x05, 0x00, 0x00, 0x04, 0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x09,
            0x01, 0xBB,
        ];
        let mut incoming = vec![0x05, 0x02, 0x01, 0x00];
        incoming.extend_from_slice(&server_reply);
        let mut stream = FakeStream::new(&incoming, Rc::clone(&clock));
        stream.read_chunk = 1;
        stream.write_chunk = 1;

        let username = b"alice";
        let password = b"s3cr3t-synthetic";
        let auth = Socks5Auth { username, password };
        run_handshake(&mut stream, Some(&auth), target, TEST_TIMEOUT_NANOS).unwrap();

        let mut expected = vec![0x05, 0x02, 0x00, 0x02, 0x01];
        expected.push(u8::try_from(username.len()).unwrap());
        expected.extend_from_slice(username);
        expected.push(u8::try_from(password.len()).unwrap());
        expected.extend_from_slice(password);
        expected.extend_from_slice(&[0x05, 0x01, 0x00, 0x04]);
        expected.extend_from_slice(&[
            0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1,
        ]);
        expected.extend_from_slice(&[0x1F, 0x90]);
        assert_eq!(stream.outgoing, expected);
        assert!(stream.unread().is_empty());
    }

    // B35: как в Go x/net/proxy, при заданных учётных данных предлагаются методы 0x00 и 0x02;
    // выбор сервером 0x00 проходит без отправки логина и пароля.
    #[test]
    fn socks5_credentials_offered_but_server_may_choose_no_auth() {
        let clock = Rc::new(Cell::new(0));
        let incoming = [
            0x05, 0x00, 0x05, 0x00, 0x00, 0x01, 1, 2, 3, 4, 0, 80,
        ];
        let mut stream = FakeStream::new(&incoming, Rc::clone(&clock));
        let auth = Socks5Auth {
            username: b"bob",
            password: b"synth-pass",
        };
        run_handshake(
            &mut stream,
            Some(&auth),
            target_v4(),
            TEST_TIMEOUT_NANOS,
        )
        .unwrap();

        assert_eq!(
            stream.outgoing,
            vec![
                0x05, 0x02, 0x00, 0x02, 0x05, 0x01, 0x00, 0x01, 203, 0, 113, 7, 0x01, 0xBB
            ]
        );
        assert!(stream.unread().is_empty());
    }

    // B35: выбор метода аутентификации.
    #[test]
    fn socks5_auth_presence_matches_go() {
        let mut spec = socks_spec("127.0.0.1:1080", "");
        assert!(Socks5Auth::from_spec(&spec).is_none());

        spec.password = Some(SecretString::new(""));
        assert!(Socks5Auth::from_spec(&spec).is_none());

        spec.username = "u".to_owned();
        let auth = Socks5Auth::from_spec(&spec).unwrap();
        assert_eq!(auth.username, b"u".as_slice());
        assert_eq!(auth.password, b"".as_slice());

        spec.username.clear();
        spec.password = Some(SecretString::new("p"));
        let auth = Socks5Auth::from_spec(&spec).unwrap();
        assert_eq!(auth.username, b"".as_slice());
        assert_eq!(auth.password, b"p".as_slice());
    }

    // B35: отклонение недопустимых ответов выбора метода и RFC 1929 без утечки секретов в ошибки.
    #[test]
    fn socks5_rejects_invalid_method_and_auth_responses() {
        let target = target_v4();

        let (err, outgoing) = handshake_error(&[0x05, 0x02], None, target);
        assert!(matches!(err, DialError::Socks5AuthNotConfigured));
        assert_eq!(outgoing, vec![0x05, 0x01, 0x00]);

        let (err, outgoing) = handshake_error(&[0x05, 0xff], None, target);
        assert!(matches!(err, DialError::Socks5NoAcceptableAuth));
        assert_eq!(outgoing, vec![0x05, 0x01, 0x00]);

        let (err, _) = handshake_error(&[0x05, 0x01], None, target);
        assert!(matches!(err, DialError::Socks5Method(0x01)));

        let (err, _) = handshake_error(&[0x04, 0x00], None, target);
        assert!(matches!(err, DialError::Socks5Version(_)));

        let (err, _) = handshake_error(&[0x05], None, target);
        assert!(
            matches!(&err, DialError::Io(e) if e.kind() == ErrorKind::UnexpectedEof)
        );

        let long_user = vec![b'u'; 256];
        let long_pass = vec![b'p'; 256];
        let invalid: [(&[u8], &[u8]); 4] = [
            (b"".as_slice(), b"pw".as_slice()),
            (b"user".as_slice(), b"".as_slice()),
            (long_user.as_slice(), b"short-pw".as_slice()),
            (b"user".as_slice(), long_pass.as_slice()),
        ];
        for (username, password) in invalid {
            let auth = Socks5Auth { username, password };
            let (err, outgoing) = handshake_error(&[0x05, 0x02], Some(&auth), target);
            assert!(matches!(&err, DialError::Socks5InvalidCredentials));
            // При негодных учётных данных пароль не отправляется: только приветствие.
            assert_eq!(outgoing, vec![0x05, 0x02, 0x00, 0x02]);
            let rendered = format!("{err} {err:?}");
            assert!(!rendered.contains("pw"));
            assert!(!rendered.contains("short-pw"));
        }

        let secret_password = "synthetic-secret-pw";
        let auth = Socks5Auth {
            username: b"alice",
            password: secret_password.as_bytes(),
        };
        let (err, _) = handshake_error(&[0x05, 0x02, 0x02, 0x00], Some(&auth), target);
        assert!(matches!(err, DialError::Socks5AuthVersion(0x02)));

        let (err, _) = handshake_error(&[0x05, 0x02, 0x01, 0x01], Some(&auth), target);
        assert!(matches!(&err, DialError::Socks5AuthStatus(0x01)));
        let rendered = format!("{err} {err:?}");
        assert!(!rendered.contains(secret_password));
        assert!(!rendered.contains("alice"));

        let (err, _) = handshake_error(&[0x05, 0x02], Some(&auth), target);
        assert!(
            matches!(&err, DialError::Io(e) if e.kind() == ErrorKind::UnexpectedEof)
        );
    }

    // B35: граница RFC 1929 — 255 байт для логина и пароля включительно, частичные записи.
    #[test]
    fn socks5_accepts_maximum_rfc1929_credential_lengths() {
        let clock = Rc::new(Cell::new(0));
        let username = vec![b'u'; 255];
        let password = vec![b'p'; 255];
        let incoming = [
            0x05, 0x02, 0x01, 0x00, 0x05, 0x00, 0x00, 0x01, 1, 2, 3, 4, 0, 80,
        ];
        let mut stream = FakeStream::new(&incoming, Rc::clone(&clock));
        stream.write_chunk = 17;
        stream.read_chunk = 3;
        let auth = Socks5Auth {
            username: &username,
            password: &password,
        };
        run_handshake(
            &mut stream,
            Some(&auth),
            target_v4(),
            TEST_TIMEOUT_NANOS,
        )
        .unwrap();

        assert_eq!(stream.outgoing.len(), 4 + 3 + 255 + 255 + 10);
        assert_eq!(stream.outgoing[..4], [0x05, 0x02, 0x00, 0x02][..]);
        assert_eq!(stream.outgoing[4], 0x01);
        assert_eq!(stream.outgoing[5], 0xFF);
        assert!(stream.outgoing[6..261].iter().all(|&byte| byte == b'u'));
        assert_eq!(stream.outgoing[261], 0xFF);
        assert!(stream.outgoing[262..517].iter().all(|&byte| byte == b'p'));
        assert_eq!(
            stream.outgoing[517..],
            [0x05, 0x01, 0x00, 0x01, 203, 0, 113, 7, 0x01, 0xBB][..]
        );
        assert!(stream.unread().is_empty());
    }

    // B35: ограниченный разбор ответа на подключение: версия, REP, RSV, ATYP и точная длина.
    #[test]
    fn socks5_rejects_bad_connect_replies() {
        let clock = Rc::new(Cell::new(0));
        let run = |reply: &[u8]| -> Result<(), DialError> {
            let mut incoming = vec![0x05, 0x00];
            incoming.extend_from_slice(reply);
            let mut stream = FakeStream::new(&incoming, Rc::clone(&clock));
            run_handshake(&mut stream, None, target_v4(), TEST_TIMEOUT_NANOS)
        };

        assert!(matches!(
            run(&[0x04, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0]),
            Err(DialError::Socks5Version(_))
        ));
        // REP проверяется сразу после заголовка, не дожидаясь адреса.
        assert!(matches!(
            run(&[0x05, 0x05, 0x00, 0x01]),
            Err(DialError::Socks5Reply(0x05))
        ));
        assert!(matches!(
            run(&[0x05, 0x00, 0x01, 0x01, 0, 0, 0, 0, 0, 0]),
            Err(DialError::Socks5Reserved)
        ));
        assert!(matches!(
            run(&[0x05, 0x00, 0x00, 0x02, 0, 0, 0, 0, 0, 0]),
            Err(DialError::Socks5AddressType(0x02))
        ));
        for truncated in [
            &[0x05, 0x00, 0x00, 0x01, 127, 0][..],
            &[0x05, 0x00, 0x00, 0x04, 0, 0, 0, 0][..],
            &[0x05, 0x00, 0x00, 0x03, 4, b'a', b'b'][..],
            &[0x05, 0x00, 0x00, 0x03][..],
        ] {
            let error = run(truncated).unwrap_err();
            assert!(
                matches!(&error, DialError::Io(e) if e.kind() == ErrorKind::UnexpectedEof),
                "усечённый ответ {truncated:?} должен давать UnexpectedEof"
            );
        }
        assert!(run(&[]).is_err());
        // Ответ с доменной привязкой (в том числе пустой) допустим и пропускается.
        assert!(run(&[0x05, 0x00, 0x00, 0x03, 0, 0, 0]).is_ok());
        assert!(
            run(&[0x05, 0x00, 0x00, 0x03, 3, b'a', b'b', b'c', 0x04, 0x38]).is_ok()
        );
        assert!(run(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0x04, 0x38]).is_ok());
    }

    // B35: максимальный доменный ответ (255 байт) читается ровно до конца и не захватывает
    // последующие данные приложения.
    #[test]
    fn socks5_domain_reply_is_bounded_and_does_not_overread() {
        let clock = Rc::new(Cell::new(0));
        let mut incoming = vec![0x05, 0x00, 0x05, 0x00, 0x00, 0x03, 0xFF];
        incoming.extend_from_slice(&[b'd'; 255]);
        incoming.extend_from_slice(&[0x1F, 0x90]);
        let reply_end = incoming.len();
        incoming.extend_from_slice(b"NEXT");
        let mut stream = FakeStream::new(&incoming, Rc::clone(&clock));
        stream.read_chunk = 7;

        run_handshake(&mut stream, None, target_v4(), TEST_TIMEOUT_NANOS).unwrap();

        assert_eq!(reply_end, 2 + 4 + 1 + 255 + 2);
        assert_eq!(stream.position, reply_end);
        assert_eq!(stream.unread(), b"NEXT".as_slice());
        assert_eq!(stream.outgoing.len(), 3 + 10);
    }

    // B35: IPv4-mapped IPv6 приводится к ATYP=IPv4 как в Go (net.IP.To4).
    #[test]
    fn socks5_ipv4_mapped_target_uses_ipv4_atyp() {
        let clock = Rc::new(Cell::new(0));
        let incoming = [0x05, 0x00, 0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0];
        let mut stream = FakeStream::new(&incoming, Rc::clone(&clock));
        let target: SocketAddr = "[::ffff:192.0.2.5]:80".parse().unwrap();

        run_handshake(&mut stream, None, target, TEST_TIMEOUT_NANOS).unwrap();

        assert_eq!(
            stream.outgoing,
            vec![
                0x05, 0x01, 0x00, 0x05, 0x01, 0x00, 0x01, 192, 0, 2, 5, 0x00, 0x50
            ]
        );
    }

    // B35: единый срок включает все этапы, включая пофрагментное чтение; срок не продлевается
    // заново для каждого байта. Виртуальные часы детерминированы, реального ожидания нет.
    #[test]
    fn socks5_total_deadline_covers_fragmented_negotiation() {
        let incoming = [
            0x05, 0x00, // выбор метода: 2 байта
            0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0x04, 0x38, // ответ: 10 байт
        ];
        let clock = Rc::new(Cell::new(0));
        let mut stream = FakeStream::new(&incoming, Rc::clone(&clock));
        stream.read_chunk = 1;
        stream.read_cost_nanos = 1;

        // 12 чтений по 1 нс; срок 5 нс истекает на четвёртом байте ответа.
        let error = run_handshake(&mut stream, None, target_v4(), 5).unwrap_err();
        assert!(matches!(error, DialError::Timeout));
        assert_eq!(stream.position, 5);
        assert_eq!(stream.outgoing.len(), 3 + 10);

        // Срок проверяется до первой записи: при нулевом остатке не отправляется ничего.
        let clock = Rc::new(Cell::new(0));
        let mut stream = FakeStream::new(&[0x05, 0x00], Rc::clone(&clock));
        let error = run_handshake(&mut stream, None, target_v4(), 0).unwrap_err();
        assert!(matches!(error, DialError::Timeout));
        assert_eq!(stream.position, 0);
        assert!(stream.outgoing.is_empty());

        // Запись RFC 1929 тоже расходует общий срок.
        let incoming = [
            0x05, 0x02, 0x01, 0x00, 0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0x04, 0x38,
        ];
        let clock = Rc::new(Cell::new(0));
        let mut stream = FakeStream::new(&incoming, Rc::clone(&clock));
        stream.write_cost_nanos = 2;
        stream.read_cost_nanos = 1;
        let auth = Socks5Auth {
            username: b"u",
            password: b"p",
        };
        // Приветствие (2 нс) + два байта метода (2 нс) + auth-запрос (2 нс) = 6 нс > 5 нс.
        let error = run_handshake(&mut stream, Some(&auth), target_v4(), 5).unwrap_err();
        assert!(matches!(error, DialError::Timeout));
        assert_eq!(stream.position, 2);
        assert_eq!(stream.outgoing.len(), 4 + 5);
    }

    // B35: WouldBlock/TimedOut от таймаутов сокета превращаются в общий Timeout,
    // Interrupted повторяется, нулевая запись даёт WriteZero.
    #[test]
    fn socks5_maps_io_timeouts_and_retries_interrupted_calls() {
        let incoming = [
            0x05, 0x00, 0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0x04, 0x38,
        ];

        let clock = Rc::new(Cell::new(0));
        let mut stream = FakeStream::new(&incoming, Rc::clone(&clock));
        stream.interrupt_reads = 2;
        stream.interrupt_writes = 1;
        stream.read_chunk = 3;
        stream.write_chunk = 2;
        run_handshake(&mut stream, None, target_v4(), TEST_TIMEOUT_NANOS).unwrap();
        assert_eq!(stream.position, incoming.len());
        assert_eq!(stream.outgoing.len(), 3 + 10);

        let clock = Rc::new(Cell::new(0));
        let mut stream = FakeStream::new(&incoming, Rc::clone(&clock));
        stream.read_error = Some(ErrorKind::WouldBlock);
        let error = run_handshake(&mut stream, None, target_v4(), TEST_TIMEOUT_NANOS).unwrap_err();
        assert!(matches!(error, DialError::Timeout));

        let clock = Rc::new(Cell::new(0));
        let mut stream = FakeStream::new(&incoming, Rc::clone(&clock));
        stream.write_error = Some(ErrorKind::TimedOut);
        let error = run_handshake(&mut stream, None, target_v4(), TEST_TIMEOUT_NANOS).unwrap_err();
        assert!(matches!(error, DialError::Timeout));
        assert_eq!(stream.position, 0);
        assert!(stream.outgoing.is_empty());

        let clock = Rc::new(Cell::new(0));
        let mut stream = FakeStream::new(&incoming, Rc::clone(&clock));
        stream.write_chunk = 0;
        let error = run_handshake(&mut stream, None, target_v4(), TEST_TIMEOUT_NANOS).unwrap_err();
        assert!(
            matches!(&error, DialError::Io(e) if e.kind() == ErrorKind::WriteZero)
        );
    }
}
