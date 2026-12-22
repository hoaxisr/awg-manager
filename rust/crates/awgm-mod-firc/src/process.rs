use std::error::Error;
use std::fmt;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::package::{PackageInfo, is_supported};

/// Минимальная версия FIRC с изменениями PR firc #89 и readiness-FD #90.
///
/// В 0.9.2 этих изменений ещё нет. Следующий релиз 0.9.3 должен выйти с обоими;
/// до его выпуска сборочные версии `0.9.3~git…` отклоняются, потому что не
/// доказывают их наличие. Поэтому production-запуск закрыт до выхода 0.9.3 или
/// отдельного маркера возможностей upstream.
pub const MINIMUM_EXTERNAL_LIFECYCLE_VERSION: &str = "0.9.3";

/// Проверенный запуск существующего `fircd`.
///
/// Поля закрыты: значение можно получить только через [`LaunchSpec::authorize`],
/// который проверяет установленный пакет и минимальную версию.
#[derive(Debug, Clone)]
pub struct LaunchSpec {
    executable: PathBuf,
    config: PathBuf,
}

/// Отказ допустить бинарь к production-запуску.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchRefused {
    NotReady(PackageInfo),
    VersionBelowMinimum { version: String, minimum: String },
}

impl fmt::Display for LaunchRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotReady(info) => write!(f, "пакет firc не готов к запуску: {info:?}"),
            Self::VersionBelowMinimum { version, minimum } => write!(
                f,
                "версия firc {version} ниже минимальной для внешнего управления {minimum}"
            ),
        }
    }
}

impl Error for LaunchRefused {}

impl LaunchSpec {
    /// Разрешает запуск executable с конфигурацией для установленного пакета.
    ///
    /// Проверяется версия из метаданных установленного пакета; сам бинарь не
    /// опрашивается, путь к нему вызывающий берёт из доверенной установки.
    /// Группа процессов не меняется: дочерний процесс наследует группу модуля.
    pub fn authorize(
        executable: impl Into<PathBuf>,
        config: impl Into<PathBuf>,
        package: &PackageInfo,
    ) -> Result<Self, LaunchRefused> {
        let PackageInfo::Ready { version } = package else {
            return Err(LaunchRefused::NotReady(package.clone()));
        };
        if !is_supported(version, MINIMUM_EXTERNAL_LIFECYCLE_VERSION) {
            return Err(LaunchRefused::VersionBelowMinimum {
                version: version.clone(),
                minimum: MINIMUM_EXTERNAL_LIFECYCLE_VERSION.to_owned(),
            });
        }
        Ok(Self {
            executable: executable.into(),
            config: config.into(),
        })
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn config(&self) -> &Path {
        &self.config
    }
}

/// Ошибка запуска дочернего процесса.
#[derive(Debug)]
pub struct SpawnError {
    executable: PathBuf,
    source: io::Error,
}

impl SpawnError {
    pub fn executable(&self) -> &Path {
        &self.executable
    }
}

impl fmt::Display for SpawnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.executable.display(), self.source)
    }
}

impl Error for SpawnError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}

/// Ошибка отправки SIGTERM.
#[derive(Debug)]
pub enum TerminateError {
    NotRunning,
    Io(io::Error),
}

impl fmt::Display for TerminateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRunning => write!(f, "fircd уже не запущен"),
            Self::Io(error) => write!(f, "SIGTERM fircd: {error}"),
        }
    }
}

impl Error for TerminateError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::NotRunning => None,
        }
    }
}

/// Ошибка ожидания завершения.
#[derive(Debug)]
pub struct WaitError {
    source: io::Error,
}

impl fmt::Display for WaitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ожидание fircd: {}", self.source)
    }
}

impl Error for WaitError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}

/// Ошибка шага [`FircdProcess::shutdown`].
#[derive(Debug)]
pub enum ShutdownError {
    Terminate(TerminateError),
    Wait(WaitError),
}

impl fmt::Display for ShutdownError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Terminate(error) => error.fmt(f),
            Self::Wait(error) => error.fmt(f),
        }
    }
}

impl Error for ShutdownError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Terminate(error) => Some(error),
            Self::Wait(error) => Some(error),
        }
    }
}

/// Итог завершения дочернего процесса без владения `Child`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitInfo {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

impl ExitInfo {
    fn from_status(status: ExitStatus) -> Self {
        use std::os::unix::process::ExitStatusExt;
        Self {
            code: status.code(),
            signal: status.signal(),
        }
    }
}

impl fmt::Display for ExitInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.code, self.signal) {
            (Some(code), _) => write!(f, "код {code}"),
            (None, Some(signal)) => write!(f, "сигнал {signal}"),
            (None, None) => write!(f, "статус неизвестен"),
        }
    }
}

/// Ошибка ожидания готовности `fircd` по readiness-FD.
///
/// Все варианты, кроме `ExitedBeforeReady`, закрывают readiness-FD и
/// предпринимают неблокирующую остановку процесса: SIGTERM best-effort,
/// неблокирующие проверки `try_wait` и при необходимости фоновый reaper.
/// Бесконечно ждать teardown здесь нельзя: после бюджета супервизор ядра
/// убивает группу.
#[derive(Debug)]
pub enum ReadyError {
    ExitedBeforeReady(ExitInfo),
    Closed {
        exit: Option<ExitInfo>,
    },
    Protocol {
        exit: Option<ExitInfo>,
    },
    Timeout {
        exit: Option<ExitInfo>,
    },
    Io {
        source: io::Error,
        exit: Option<ExitInfo>,
    },
}

impl fmt::Display for ReadyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExitedBeforeReady(exit) => {
                write!(f, "fircd завершился до готовности ({exit})")
            }
            Self::Closed { exit } => {
                write!(f, "fircd закрыл readiness-FD без байта готовности")?;
                if let Some(exit) = exit {
                    write!(f, ": {exit}")?;
                }
                Ok(())
            }
            Self::Protocol { exit } => {
                write!(
                    f,
                    "fircd нарушил протокол готовности: ожидался один байт '1'"
                )?;
                if let Some(exit) = exit {
                    write!(f, ": {exit}")?;
                }
                Ok(())
            }
            Self::Timeout { exit } => {
                write!(f, "fircd не сообщил готовность до истечения срока")?;
                if let Some(exit) = exit {
                    write!(f, ": {exit}")?;
                }
                Ok(())
            }
            Self::Io { source, exit } => {
                write!(f, "readiness-FD fircd: {source}")?;
                if let Some(exit) = exit {
                    write!(f, ": {exit}")?;
                }
                Ok(())
            }
        }
    }
}

impl Error for ReadyError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Владелец запущенного foreground-процесса `fircd`.
///
/// Контракт владения:
/// - `spawn` передаёт исключительное владение `Child` и read-end readiness-FD,
///   но не ждёт готовности демона;
/// - `wait_ready` потребляет владение и возвращает его только при готовности;
///   повторный `wait_ready` после готовности безопасен и сразу возвращает
///   владение. При любом неуспехе readiness-FD закрывается, процессу
///   best-effort посылается SIGTERM, а если он не завершился сразу, его
///   перехватывает временный фоновый reaper. `wait_ready` не ждёт teardown и
///   не блокируется на процессе, игнорирующем SIGTERM;
/// - после успешного `wait_ready` владелец обязан завершить владение через
///   `wait` или `shutdown`: они потребляют значение, дожидаются процесса и
///   перехватывают его; `terminate` только посылает SIGTERM;
/// - `Drop` — аварийный путь, если владение не завершили явно. Он никогда не
///   ждёт: неблокирующе проверяет уже завершившийся процесс, живому посылает
///   SIGTERM best-effort и передаёт перехват временному потоку. Статус выхода
///   в этом пути теряется; если поток создать не удалось, перехват не
///   гарантируется. Группа процессов не меняется.
#[must_use = "fircd должен быть перехвачен через wait, shutdown или wait_ready"]
#[derive(Debug)]
pub struct FircdProcess {
    child: Option<Child>,
    pid: u32,
    ready: Option<OwnedFd>,
}

impl FircdProcess {
    /// Запускает проверенный `fircd` в foreground.
    ///
    /// stdin закрыт, stdout/stderr направлены в `/dev/null`: вывод не
    /// буферизуется, не логируется и не используется как признак жизни или
    /// готовности, поэтому память не зависит от его объёма, а pipe не может
    /// переполниться. Readiness-FD создаётся отдельным pipe: write-end
    /// передаётся как `--ready-fd <fd>` на свободном дескрипторе >= 3, в
    /// родителе остаётся только read-end. Родительский write-end закрывается
    /// сразу после spawn, а в дочернем процессе CLOEXEC снимается только с
    /// readiness-FD; унаследованные не-CLOEXEC дескрипторы (lock-FD ядра) не
    /// затрагиваются. Новая сессия и группа процессов не создаются. Успешный
    /// возврат означает только запуск процесса, не готовность демона.
    pub fn spawn(spec: LaunchSpec) -> Result<Self, SpawnError> {
        let executable = spec.executable.clone();
        let (read_fd, write_fd) = create_ready_pipe().map_err(|source| SpawnError {
            executable: executable.clone(),
            source,
        })?;
        let ready_fd = write_fd.as_raw_fd();
        // Родитель видит в таблице дескрипторов и унаследованный lock-FD
        // ядра (без CLOEXEC), поэтому выбирается только свободный или
        // закрывающийся при exec дескриптор.
        let target_fd = choose_disposable_fd(3..=4096).map_err(|source| SpawnError {
            executable: executable.clone(),
            source,
        })?;
        let mut command = Command::new(&spec.executable);
        command
            .arg("--config")
            .arg(&spec.config)
            .arg("--output-floor")
            .arg("error")
            .arg("--ready-fd")
            .arg(target_fd.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: замыкание выполняется в ребёнке между fork и exec; оно
        // вызывает только async-signal-safe dup2/fcntl/close, не аллоцирует и
        // не трогает группу процессов. `target_fd` выбран в родителе как
        // свободный или CLOEXEC, поэтому dup2 не перекрывает унаследованный
        // lock-FD ядра; CLOEXEC снимается только с readiness-FD.
        unsafe {
            command.pre_exec(move || {
                if ready_fd != target_fd {
                    if libc::dup2(ready_fd, target_fd) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::close(ready_fd) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                let flags = libc::fcntl(target_fd, libc::F_GETFD);
                if flags < 0 {
                    return Err(io::Error::last_os_error());
                }
                if flags & libc::FD_CLOEXEC != 0
                    && libc::fcntl(target_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let spawned = command.spawn();
        drop(write_fd);
        let child = spawned.map_err(|source| SpawnError { executable, source })?;
        let pid = child.id();
        Ok(Self {
            child: Some(child),
            pid,
            ready: Some(read_fd),
        })
    }

    /// PID дочернего процесса.
    pub fn id(&self) -> u32 {
        self.pid
    }

    /// Событийно дожидается готовности `fircd` до переданного срока.
    ///
    /// Потребляет владение: при успехе возвращает его обратно, а read-end
    /// readiness-FD уже закрыт. Повторный вызов после готовности безопасен и
    /// сразу возвращает владение. Сообщение читается до EOF в пределах
    /// исходного срока: ровно один байт `'1'` до EOF — готовность, иной байт
    /// или лишние байты после `'1'` — ошибка протокола, EOF без байта —
    /// закрытие без готовности. При ошибке различает ранний выход, закрытие FD
    /// без байта, нарушение протокола, таймаут и ошибку ввода-вывода; процесс
    /// при этом останавливается неблокирующе (SIGTERM, неблокирующие
    /// `try_wait`, при необходимости фоновый reaper) и перехватывается без
    /// бесконечного ожидания. Основное ожидание — событие `poll(2)` с
    /// оставшимся временем; таймерных повторов и опроса сокета/логов нет.
    pub fn wait_ready(mut self, deadline: Instant) -> Result<Self, ReadyError> {
        let Some(ready) = self.ready.take() else {
            return Ok(self);
        };
        let outcome = await_ready(ready.as_raw_fd(), deadline);
        drop(ready);
        match outcome {
            ReadyOutcome::Ready => Ok(self),
            outcome => Err(self.fail_ready(outcome)),
        }
    }

    /// Отправляет SIGTERM только `fircd`.
    ///
    /// Сигнал не заменяет ожидание: после него нужен [`Self::wait`] или
    /// [`Self::shutdown`]. `tunvless` завершает teardown самого `fircd`.
    pub fn terminate(&mut self) -> Result<(), TerminateError> {
        if self.child.is_none() {
            return Err(TerminateError::NotRunning);
        }
        // SAFETY: pid получен от собственного Child и ещё не был перехвачен;
        // kill не разыменовывает память и безопасен для чужого pid.
        let rc = unsafe { libc::kill(self.pid as libc::pid_t, libc::SIGTERM) };
        if rc == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            Err(TerminateError::NotRunning)
        } else {
            Err(TerminateError::Io(error))
        }
    }

    /// Блокирующе ждёт завершения и перехватывает процесс.
    ///
    /// Потребляет владение: повторный `wait` невозможен. `Drop` после
    /// успешного `wait` ничего не сигналит и не ждёт.
    pub fn wait(mut self) -> Result<ExitStatus, WaitError> {
        self.ready = None;
        let mut child = self
            .child
            .take()
            .expect("FircdProcess владеет Child до wait или shutdown");
        child.wait().map_err(|source| WaitError { source })
    }

    /// Отправляет SIGTERM и блокирующе ждёт завершения.
    pub fn shutdown(mut self) -> Result<ExitStatus, ShutdownError> {
        self.terminate().map_err(ShutdownError::Terminate)?;
        self.wait().map_err(ShutdownError::Wait)
    }

    fn fail_ready(mut self, outcome: ReadyOutcome) -> ReadyError {
        let Some(mut child) = self.child.take() else {
            return match outcome {
                ReadyOutcome::Protocol => ReadyError::Protocol { exit: None },
                ReadyOutcome::Closed => ReadyError::Closed { exit: None },
                ReadyOutcome::Timeout => ReadyError::Timeout { exit: None },
                ReadyOutcome::Io(source) => ReadyError::Io { source, exit: None },
                ReadyOutcome::Ready => unreachable!("успешная готовность не является ошибкой"),
            };
        };
        if matches!(outcome, ReadyOutcome::Closed) {
            return match child.try_wait() {
                Ok(Some(status)) => ReadyError::ExitedBeforeReady(ExitInfo::from_status(status)),
                Ok(None) => ReadyError::Closed {
                    exit: terminate_and_reap_nonblocking(child),
                },
                Err(_) => {
                    let _ = spawn_reaper(child);
                    ReadyError::Closed { exit: None }
                }
            };
        }
        let exit = match child.try_wait() {
            Ok(Some(status)) => Some(ExitInfo::from_status(status)),
            Ok(None) => terminate_and_reap_nonblocking(child),
            Err(_) => {
                let _ = spawn_reaper(child);
                None
            }
        };
        match outcome {
            ReadyOutcome::Protocol => ReadyError::Protocol { exit },
            ReadyOutcome::Timeout => ReadyError::Timeout { exit },
            ReadyOutcome::Io(source) => ReadyError::Io { source, exit },
            ReadyOutcome::Closed => unreachable!("EOF обработан выше"),
            ReadyOutcome::Ready => unreachable!("успешная готовность не является ошибкой"),
        }
    }
}

impl Drop for FircdProcess {
    fn drop(&mut self) {
        self.ready = None;
        let Some(mut child) = self.child.take() else {
            return;
        };
        // Неблокирующая проверка: уже завершившийся процесс перехватывается
        // здесь же, а при ошибке состояние неизвестно и сигналить нельзя.
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => {}
            Err(_) => return,
        }
        // SAFETY: pid принадлежит нашему Child и ещё не перехвачен.
        let _ = unsafe { libc::kill(self.pid as libc::pid_t, libc::SIGTERM) };
        // Ожидание в Drop запрещено: поток перехватит процесс, не блокируя
        // вызывающего. Он появляется только на аварийном пути; штатные
        // wait/shutdown потоков не создают. Если поток не создался, Drop
        // возвращается без ожидания и перехват остаётся невыполненным.
        let _ = spawn_reaper(child);
    }
}

fn spawn_reaper(mut child: Child) -> io::Result<thread::JoinHandle<()>> {
    thread::Builder::new()
        .name("fircd-reap".to_owned())
        .spawn(move || {
            let _ = child.wait();
        })
}

fn set_cloexec(fd: RawFd) -> io::Result<()> {
    // SAFETY: fcntl с F_GETFD/F_SETFD не разыменовывает память.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if flags & libc::FD_CLOEXEC == 0 {
        // SAFETY: тот же дескриптор, F_SETFD только меняет флаги дескриптора.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn ensure_fd_at_least_3(fd: OwnedFd) -> io::Result<OwnedFd> {
    let raw = fd.as_raw_fd();
    if raw >= 3 {
        return Ok(fd);
    }
    // SAFETY: F_DUPFD_CLOEXEC создаёт новый дескриптор >= 3, не разыменовывая память.
    let moved = unsafe { libc::fcntl(raw, libc::F_DUPFD_CLOEXEC, 3) };
    if moved < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: moved — свежий дескриптор, которым теперь владеет OwnedFd.
    Ok(unsafe { OwnedFd::from_raw_fd(moved) })
}

/// Свободный или закрывающийся при `exec` дескриптор: его можно безопасно
/// занять readiness-FD в дочернем процессе, не задев унаследованный
/// не-CLOEXEC дескриптор (lock-FD ядра).
fn is_disposable_fd(fd: RawFd) -> io::Result<bool> {
    // SAFETY: fcntl с F_GETFD не разыменовывает память.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::EBADF) => Ok(true),
            _ => Err(error),
        };
    }
    Ok(flags & libc::FD_CLOEXEC != 0)
}

fn choose_disposable_fd(range: std::ops::RangeInclusive<RawFd>) -> io::Result<RawFd> {
    choose_disposable_fd_with(range, is_disposable_fd)
}

fn choose_disposable_fd_with(
    range: std::ops::RangeInclusive<RawFd>,
    mut probe: impl FnMut(RawFd) -> io::Result<bool>,
) -> io::Result<RawFd> {
    for fd in range {
        if probe(fd)? {
            return Ok(fd);
        }
    }
    Err(io::Error::from_raw_os_error(libc::EMFILE))
}

fn create_ready_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let (read, write) = io::pipe()?;
    let read: OwnedFd = read.into();
    let write: OwnedFd = write.into();
    set_cloexec(read.as_raw_fd())?;
    set_cloexec(write.as_raw_fd())?;
    let write = ensure_fd_at_least_3(write)?;
    Ok((read, write))
}

enum ReadyOutcome {
    Ready,
    Protocol,
    Closed,
    Timeout,
    Io(io::Error),
}

fn poll_timeout_ms(remaining: Duration) -> libc::c_int {
    let millis = remaining.as_nanos().div_ceil(1_000_000);
    libc::c_int::try_from(millis).unwrap_or(libc::c_int::MAX)
}

#[derive(Default)]
struct ReadyMessage {
    saw_ready: bool,
}

impl ReadyMessage {
    fn observe(&mut self, bytes: &[u8]) -> Option<ReadyOutcome> {
        if !self.saw_ready && bytes == b"1" {
            self.saw_ready = true;
            None
        } else {
            Some(ReadyOutcome::Protocol)
        }
    }

    fn finish(&self) -> ReadyOutcome {
        if self.saw_ready {
            ReadyOutcome::Ready
        } else {
            ReadyOutcome::Closed
        }
    }
}

fn await_ready(fd: RawFd, deadline: Instant) -> ReadyOutcome {
    let mut message = ReadyMessage::default();
    loop {
        let now = Instant::now();
        if now >= deadline {
            return ReadyOutcome::Timeout;
        }
        let timeout_ms = poll_timeout_ms(deadline.saturating_duration_since(now));
        let mut pollfd = libc::pollfd {
            fd,
            events: libc::POLLIN | libc::POLLHUP,
            revents: 0,
        };
        // SAFETY: poll получает указатель на один валидный pollfd и не сохраняет его.
        let ready = unsafe { libc::poll(&mut pollfd, 1, timeout_ms) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return ReadyOutcome::Io(error);
        }
        if ready == 0 {
            if Instant::now() >= deadline {
                return ReadyOutcome::Timeout;
            }
            // poll мог вернуться по усечённому до c_int::MAX таймауту.
            continue;
        }
        if pollfd.revents & libc::POLLNVAL != 0 {
            return ReadyOutcome::Io(io::Error::from_raw_os_error(libc::EBADF));
        }
        let mut buffer = [0u8; 2];
        let read = loop {
            // SAFETY: buffer — валидная записываемая память длины 2.
            let read = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
            if read < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return ReadyOutcome::Io(error);
            }
            break read as usize;
        };
        if read == 0 {
            return message.finish();
        }
        if let Some(outcome) = message.observe(&buffer[..read]) {
            return outcome;
        }
    }
}

fn terminate_and_reap_nonblocking(mut child: Child) -> Option<ExitInfo> {
    let pid = child.id();
    // SAFETY: pid принадлежит нашему ещё не перехваченному Child; kill не
    // разыменовывает память. Сигнал идёт только fircd, не группе.
    let _ = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    match child.try_wait() {
        Ok(Some(status)) => Some(ExitInfo::from_status(status)),
        Ok(None) | Err(_) => {
            let _ = spawn_reaper(child);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::ExitStatusExt;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    static SPAWN_LOCK: Mutex<()> = Mutex::new(());

    const READY_VERSION: &str = "0.9.3";
    const READY_FD_ARG: &str = "ready_fd=
prev=
for arg in \"$@\"; do
  if [ \"$prev\" = \"--ready-fd\" ]; then ready_fd=$arg; fi
  prev=$arg
done
[ -n \"$ready_fd\" ]
";

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let nonce = NEXT.fetch_add(1, AtomicOrdering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("время не должно идти назад")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "awgm-mod-firc-process-{}-{nanos}-{nonce}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("временный каталог создаётся");
            Self { path }
        }

        fn script(&self, name: &str, body: &str) -> PathBuf {
            let _guard = SPAWN_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let path = self.path.join(name);
            fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).expect("скрипт записывается");
            let mut permissions = fs::metadata(&path).expect("метаданные").permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&path, permissions).expect("права скрипта");
            path
        }

        fn fifo(&self, name: &str) -> PathBuf {
            use std::os::unix::ffi::OsStrExt;
            let path = self.path.join(name);
            let raw = std::ffi::CString::new(path.as_os_str().as_bytes()).expect("в пути нет NUL");
            // SAFETY: mkfifo не разыменовывает память и получает валидный C-путь.
            assert_eq!(0, unsafe { libc::mkfifo(raw.as_ptr(), 0o600) });
            path
        }

        fn ready_script(&self, name: &str, body: &str) -> PathBuf {
            self.script(name, &format!("{READY_FD_ARG}{body}"))
        }
    }

    struct KillGuard {
        pid: libc::pid_t,
    }

    impl KillGuard {
        fn new(pid: u32) -> Self {
            Self {
                pid: pid as libc::pid_t,
            }
        }
    }

    impl Drop for KillGuard {
        fn drop(&mut self) {
            // SAFETY: pid принадлежит запущенному тестом процессу; SIGKILL
            // гарантирует, что фоновый reaper не останется ждать вечно.
            let _ = unsafe { libc::kill(self.pid, libc::SIGKILL) };
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn spec(dir: &TempDir, script: &Path) -> LaunchSpec {
        LaunchSpec::authorize(
            script,
            dir.path.join("firc.conf"),
            &PackageInfo::Ready {
                version: READY_VERSION.to_owned(),
            },
        )
        .expect("версия разрешена")
    }

    fn spawn_process(dir: &TempDir, script: &Path) -> Result<FircdProcess, SpawnError> {
        let _guard = SPAWN_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        FircdProcess::spawn(spec(dir, script))
    }

    fn read_byte(path: &Path) {
        let mut byte = [0u8; 1];
        File::open(path)
            .expect("FIFO открывается")
            .read_exact(&mut byte)
            .expect("байт синхронизации читается");
    }

    fn assert_reaped(pid: u32) {
        // SAFETY: kill с сигналом 0 проверяет существование процесса и не
        // разыменовывает память; pid принадлежал запущенному нами процессу.
        assert_eq!(-1, unsafe { libc::kill(pid as libc::pid_t, 0) });
        assert_eq!(Some(libc::ESRCH), io::Error::last_os_error().raw_os_error());
    }

    fn wait_until_exited_unreaped(pid: u32) {
        loop {
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            // SAFETY: waitid с WNOWAIT ждёт завершения нашего ребёнка, не
            // перехватывая его статус; info — валидная память под siginfo_t.
            let ready = unsafe {
                libc::waitid(
                    libc::P_PID,
                    pid as libc::id_t,
                    &mut info,
                    libc::WEXITED | libc::WNOWAIT,
                )
            };
            if ready == 0 {
                return;
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                panic!("waitid: {error}");
            }
        }
    }

    // B35: production-запуск разрешён только для версии с PR #89 и readiness-FD #90.
    #[test]
    fn b35_authorize_requires_version_with_external_lifecycle() {
        let dir = TempDir::new();
        for (version, allowed) in [
            ("0.9.2-1", false),
            ("0.9.3~git20261221120000.abcdef1-1", false),
            ("0.9.3-1", true),
            ("0.9.4~git20270101000000.abcdef1-1", true),
            ("0.10.0", true),
        ] {
            let result = LaunchSpec::authorize(
                "/opt/bin/fircd",
                "/opt/etc/firc/firc.conf",
                &PackageInfo::Ready {
                    version: version.to_owned(),
                },
            );
            assert_eq!(result.is_ok(), allowed, "{version}");
            if !allowed {
                assert!(matches!(
                    result.expect_err("должен быть отказ"),
                    LaunchRefused::VersionBelowMinimum { .. }
                ));
            }
        }
        for info in [
            PackageInfo::Absent,
            PackageInfo::Unsupported(crate::UnsupportedReason::BinaryWithoutPackage {
                path: PathBuf::from("/opt/bin/fircd"),
            }),
        ] {
            assert!(matches!(
                LaunchSpec::authorize("/opt/bin/fircd", dir.path.join("firc.conf"), &info),
                Err(LaunchRefused::NotReady(_))
            ));
        }
    }

    // B35: нормальный exit status сохраняется, процесс перехватывается.
    #[test]
    fn b35_wait_returns_exit_code_and_reaps() {
        let dir = TempDir::new();
        let script = dir.script("exit42.sh", "exit 42");
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        let status = process.wait().expect("ожидание");
        assert_eq!(status.code(), Some(42));
        assert_reaped(pid);
    }

    // B35: большой поток stdout/stderr не блокирует процесс и не копится в памяти.
    #[test]
    fn b35_output_is_discarded_without_blocking() {
        let dir = TempDir::new();
        let script = dir.script(
            "noisy.sh",
            "dd if=/dev/zero bs=1024 count=256 2>/dev/null\n\
             dd if=/dev/zero bs=1024 count=256 of=/dev/stderr 2>/dev/null\n\
             exit 42",
        );
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        let status = process.wait().expect("ожидание");
        assert_eq!(status.code(), Some(42));
        assert_reaped(pid);
    }

    // B35: аварийный сигнал виден в exit status, процесс перехватывается.
    #[test]
    fn b35_wait_reports_signal_exit() {
        let dir = TempDir::new();
        let script = dir.script("signal.sh", "kill -KILL $$");
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        let status = process.wait().expect("ожидание");
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        assert_eq!(status.code(), None);
        assert_reaped(pid);
    }

    // B35: SIGTERM завершает процесс, shutdown ждёт и перехватывает.
    #[test]
    fn b35_shutdown_sends_sigterm_and_reaps() {
        let dir = TempDir::new();
        let ready = dir.fifo("ready");
        let script = dir.script(
            "sleep.sh",
            &format!("printf x > '{}'\nexec /bin/sleep 30", ready.display()),
        );
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        read_byte(&ready);
        let status = process.shutdown().expect("остановка");
        assert_eq!(status.signal(), Some(libc::SIGTERM));
        assert_reaped(pid);
    }

    // B35: terminate отделён от wait; обработчик SIGTERM может вернуть свой код.
    #[test]
    fn b35_terminate_is_separate_from_wait() {
        let dir = TempDir::new();
        let ready = dir.fifo("ready");
        let script = dir.script(
            "trap.sh",
            &format!(
                "trap 'exit 7' TERM\nprintf x > '{}'\nwhile :; do :; done",
                ready.display()
            ),
        );
        let mut process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        read_byte(&ready);
        process.terminate().expect("SIGTERM");
        let status = process.wait().expect("ожидание");
        assert_eq!(status.code(), Some(7));
        assert_reaped(pid);
    }

    // B35: ошибка запуска отделена от exit status.
    #[test]
    fn b35_spawn_error_reports_executable() {
        let dir = TempDir::new();
        let missing = dir.path.join("missing-fircd");
        let process = spawn_process(&dir, &missing);
        let error = process.expect_err("запуск должен упасть");
        assert_eq!(error.executable(), missing);

        let not_executable = dir.path.join("not-executable");
        fs::write(&not_executable, "#!/bin/sh\nexit 0\n").expect("файл записывается");
        let mut permissions = fs::metadata(&not_executable)
            .expect("метаданные")
            .permissions();
        permissions.set_mode(0o644);
        fs::set_permissions(&not_executable, permissions).expect("права файла");
        let process = spawn_process(&dir, &not_executable);
        let error = process.expect_err("запуск без execute должен упасть");
        assert_eq!(error.executable(), not_executable);
    }

    // B35: потомки остаются в группе процессов модуля, новая сессия не создаётся.
    #[test]
    fn b35_child_and_descendant_inherit_module_process_group() {
        let dir = TempDir::new();
        let pids = dir.path.join("pids");
        let ready = dir.fifo("ready");
        let script = dir.script(
            "group.sh",
            &format!(
                "echo \"$$\" > '{}'\n/bin/sh -c 'echo $$ >> \"{}\"; printf x > \"{}\"; exec /bin/sleep 30' &\nwait $!",
                pids.display(),
                pids.display(),
                ready.display()
            ),
        );
        let process = spawn_process(&dir, &script).expect("запуск");
        read_byte(&ready);
        let text = fs::read_to_string(&pids).expect("pid-файл");
        let ids: Vec<libc::pid_t> = text
            .split_whitespace()
            .map(|value| value.parse().expect("pid"))
            .collect();
        assert_eq!(ids.len(), 2);
        // SAFETY: getpgid — системный вызов без указателей; 0 означает текущий процесс.
        let own_group = unsafe { libc::getpgid(0) };
        // SAFETY: pid получены от запущенных процессов и не разыменовывают память.
        assert_eq!(unsafe { libc::getpgid(ids[0]) }, own_group);
        // SAFETY: то же для потомка.
        assert_eq!(unsafe { libc::getpgid(ids[1]) }, own_group);

        assert_eq!(
            process.shutdown().expect("остановка").signal(),
            Some(libc::SIGTERM)
        );
        // SIGTERM ушёл только fircd: потомок остаётся жив в той же группе,
        // групповое завершение принадлежит супервизору ядра.
        // SAFETY: kill с сигналом 0 проверяет существование потомка.
        assert_eq!(0, unsafe { libc::kill(ids[1], 0) });
        // Потомок не входит в teardown фейка; тест обязан убрать его сам.
        // SAFETY: SIGKILL по pid потомка, полученному из /proc-независимого файла.
        let _ = unsafe { libc::kill(ids[1], libc::SIGKILL) };
    }

    // B35: фоновый сборщик аварийного Drop ждёт и перехватывает процесс.
    #[test]
    fn b35_drop_reaper_waits_and_reaps() {
        let dir = TempDir::new();
        let ready = dir.fifo("ready");
        let script = dir.script(
            "reap.sh",
            &format!("printf x > '{}'\nexec /bin/sleep 30", ready.display()),
        );
        let mut process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        read_byte(&ready);
        let child = process
            .child
            .take()
            .expect("Child ещё принадлежит процессу");
        drop(process);
        // SAFETY: pid принадлежит нашему ещё не перехваченному Child.
        assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) });
        let reaper = spawn_reaper(child).expect("поток сборщика создаётся");
        reaper.join().expect("сборщик завершается без паники");
        assert_reaped(pid);
    }

    // B35: Drop не блокируется на ребёнке и best-effort посылает SIGTERM.
    #[test]
    fn b35_drop_does_not_wait_and_signals_running_child() {
        let dir = TempDir::new();
        let ready = dir.fifo("ready");
        let terminated = dir.fifo("terminated");
        let script = dir.script(
            "drop.sh",
            &format!(
                "trap 'printf x > \"{}\"; exit 0' TERM\nprintf x > '{}'\nwhile :; do :; done",
                terminated.display(),
                ready.display()
            ),
        );
        let process = spawn_process(&dir, &script).expect("запуск");
        read_byte(&ready);
        // Ребёнок заблокирован на записи в terminated до чтения ниже; значит,
        // Drop обязан вернуться, не дожидаясь его завершения.
        drop(process);
        read_byte(&terminated);
    }

    // B35: один байт '1' и закрытие FD дают готовность; read-end закрывается.
    #[test]
    fn b35_wait_ready_accepts_single_byte_then_shutdown_reaps() {
        let dir = TempDir::new();
        let script = dir.ready_script(
            "ready.sh",
            "eval \"printf '1' >&$ready_fd\"\neval \"exec $ready_fd>&-\"\nexec /bin/sleep 30",
        );
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        let deadline = Instant::now() + Duration::from_secs(30);
        let process = process.wait_ready(deadline).expect("готовая служба");
        assert!(process.ready.is_none(), "read-end должен быть закрыт");
        let status = process.shutdown().expect("остановка");
        assert_eq!(status.signal(), Some(libc::SIGTERM));
        assert_reaped(pid);
    }

    // B35: после '1' wait_ready ждёт EOF до исходного deadline.
    #[test]
    fn b35_wait_ready_requires_eof_after_ready_byte_until_deadline() {
        let dir = TempDir::new();
        let armed = dir.fifo("armed");
        let script = dir.ready_script(
            "ready-open.sh",
            &format!(
                "trap '' TERM\neval \"printf '1' >&$ready_fd\"\nprintf x > '{}'\nexec /bin/sleep 30",
                armed.display()
            ),
        );
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        let _guard = KillGuard::new(pid);
        read_byte(&armed);
        let error = process
            .wait_ready(Instant::now() + Duration::from_millis(200))
            .expect_err("EOF не получен");
        assert!(
            matches!(error, ReadyError::Timeout { exit: None }),
            "ожидался Timeout без статуса: {error}"
        );
        // SAFETY: kill с сигналом 0 проверяет существование процесса.
        assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, 0) });
    }

    // B35: протокол читается до EOF; лишний байт отдельным чтением после '1' — ошибка.
    #[test]
    fn b35_ready_message_requires_single_one_then_eof() {
        let mut message = ReadyMessage::default();
        assert!(message.observe(b"1").is_none());
        assert!(matches!(
            message.observe(b"2"),
            Some(ReadyOutcome::Protocol)
        ));
        assert!(matches!(
            ReadyMessage::default().finish(),
            ReadyOutcome::Closed
        ));

        let mut message = ReadyMessage::default();
        assert!(message.observe(b"1").is_none());
        assert!(matches!(message.finish(), ReadyOutcome::Ready));

        for bytes in [
            b"2".as_slice(),
            b"11".as_slice(),
            b"12".as_slice(),
            b"1\0".as_slice(),
        ] {
            assert!(
                matches!(
                    ReadyMessage::default().observe(bytes),
                    Some(ReadyOutcome::Protocol)
                ),
                "{bytes:?}"
            );
        }
    }

    // B35: повторный wait_ready после готовности не паникует.
    #[test]
    fn b35_wait_ready_repeat_after_ready_is_safe() {
        let dir = TempDir::new();
        let script = dir.ready_script(
            "ready-repeat.sh",
            "eval \"printf '1' >&$ready_fd\"\neval \"exec $ready_fd>&-\"\nexec /bin/sleep 30",
        );
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        let deadline = Instant::now() + Duration::from_secs(30);
        let process = process.wait_ready(deadline).expect("готовая служба");
        let process = process
            .wait_ready(deadline)
            .expect("повторный wait_ready после готовности безопасен");
        assert!(process.ready.is_none());
        assert_eq!(
            process.shutdown().expect("остановка").signal(),
            Some(libc::SIGTERM)
        );
        assert_reaped(pid);
    }

    // B35: неверный байт и лишние байты — ошибка протокола без блокирующего wait.
    #[test]
    fn b35_wait_ready_rejects_wrong_and_extra_bytes_without_blocking() {
        for (name, bytes) in [("wrong.sh", "2"), ("extra.sh", "11")] {
            let dir = TempDir::new();
            let script = dir.ready_script(
                name,
                &format!(
                    "trap '' TERM\neval \"printf '{bytes}' >&$ready_fd\"\neval \"exec $ready_fd>&-\"\nexec /bin/sleep 30"
                ),
            );
            let process = spawn_process(&dir, &script).expect("запуск");
            let pid = process.id();
            let _guard = KillGuard::new(pid);
            let error = process
                .wait_ready(Instant::now() + Duration::from_secs(30))
                .expect_err("протокол нарушен");
            assert!(
                matches!(error, ReadyError::Protocol { .. }),
                "{name}: {error}"
            );
            // Ребёнок игнорирует SIGTERM и ещё жив: wait_ready не заблокировался
            // в его teardown; добивание группы остаётся супервизору.
            // SAFETY: kill с сигналом 0 проверяет существование процесса.
            assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, 0) });
        }
    }

    // B35: EOF без байта при живом процессе — Closed, остановка неблокирующая.
    #[test]
    fn b35_wait_ready_closed_fd_reports_closed_without_blocking() {
        let dir = TempDir::new();
        let armed = dir.fifo("armed");
        let script = dir.ready_script(
            "close.sh",
            &format!(
                "trap '' TERM\nprintf x > '{}'\neval \"exec $ready_fd>&-\"\nexec /bin/sleep 30",
                armed.display()
            ),
        );
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        let _guard = KillGuard::new(pid);
        read_byte(&armed);
        let error = process
            .wait_ready(Instant::now() + Duration::from_secs(30))
            .expect_err("готовность не сообщена");
        assert!(
            matches!(error, ReadyError::Closed { exit: None }),
            "ожидался Closed без статуса: {error}"
        );
        // SAFETY: kill с сигналом 0 проверяет существование процесса.
        assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, 0) });
    }

    // B35: истёкший deadline — Timeout без poll и без блокирующего teardown.
    #[test]
    fn b35_wait_ready_timeout_is_nonblocking() {
        let dir = TempDir::new();
        let armed = dir.fifo("armed");
        let script = dir.ready_script(
            "timeout.sh",
            &format!(
                "trap '' TERM\nprintf x > '{}'\nexec /bin/sleep 30",
                armed.display()
            ),
        );
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        let _guard = KillGuard::new(pid);
        read_byte(&armed);
        let past = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .unwrap_or_else(Instant::now);
        let error = process.wait_ready(past).expect_err("срок истёк");
        assert!(
            matches!(error, ReadyError::Timeout { exit: None }),
            "ожидался Timeout без статуса: {error}"
        );
        // SAFETY: kill с сигналом 0 проверяет существование процесса.
        assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, 0) });
    }

    // B35: выбор fd для readiness-FD пропускает унаследованный не-CLOEXEC
    // дескриптор (lock-FD ядра) и не перекрывает его.
    #[test]
    fn b35_choose_disposable_fd_skips_inherited_lock_fd() {
        let mut seen = Vec::new();
        let fd = choose_disposable_fd_with(3..=6, |fd| {
            seen.push(fd);
            Ok(fd != 3 && fd != 4)
        })
        .unwrap();
        assert_eq!(fd, 5);
        assert_eq!(seen, [3, 4, 5]);
        assert!(choose_disposable_fd_with(3..=4, |_| Ok(false)).is_err());
    }

    // B35: в отдельном процессе с унаследованным lock-FD на fd 3 (без CLOEXEC)
    // spawn передаёт readiness-FD на другой дескриптор и не затирает lock-FD.
    #[test]
    fn b35_spawn_preserves_inherited_lock_fd() {
        let dir = TempDir::new();
        let lock = dir.path.join("lock");
        fs::write(&lock, "LOCK\n").expect("lock-файл");
        let script = dir.ready_script(
            "lock-fd.sh",
            "IFS= read -r lock_byte <&3 || exit 17\n\
             [ \"$lock_byte\" = LOCK ] || exit 17\n\
             eval \"printf '1' >&$ready_fd\"\n\
             eval \"exec $ready_fd>&-\"\n\
             exec /bin/sleep 30",
        );
        let exe = std::env::current_exe().expect("путь тест-бинарника");
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg("exec 3< \"$1\" || exit 91; shift; exec \"$@\"")
            .arg("sh")
            .arg(&lock)
            .arg(&exe)
            .arg("--exact")
            .arg("process::tests::b35_spawn_preserves_inherited_lock_fd_helper")
            .arg("--nocapture")
            .env("AWGM_TEST_LOCK_SCRIPT", &script)
            .env("AWGM_TEST_LOCK_CONFIG", dir.path.join("firc.conf"))
            .stdin(Stdio::null())
            .output()
            .expect("запуск процесса-помощника");
        assert!(
            out.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn b35_spawn_preserves_inherited_lock_fd_helper() {
        let Ok(script) = std::env::var("AWGM_TEST_LOCK_SCRIPT") else {
            return;
        };
        let config = std::env::var("AWGM_TEST_LOCK_CONFIG").expect("путь конфига");
        let spec = LaunchSpec::authorize(
            script,
            config,
            &PackageInfo::Ready {
                version: READY_VERSION.to_owned(),
            },
        )
        .expect("спек");
        let process = FircdProcess::spawn(spec).expect("запуск с унаследованным lock-FD");
        let process = process
            .wait_ready(Instant::now() + Duration::from_secs(30))
            .expect("готовая служба");
        assert_eq!(
            process.shutdown().expect("остановка").signal(),
            Some(libc::SIGTERM)
        );
    }

    // B35: ранний выход до готовности различает код и сигнал и перехватывается.
    #[test]
    fn b35_wait_ready_reports_early_exit_code_and_signal() {
        for (name, body, want_code, want_signal) in [
            ("early-code.sh", "exit 7", Some(7), None),
            (
                "early-signal.sh",
                "kill -KILL $$",
                None,
                Some(libc::SIGKILL),
            ),
        ] {
            let dir = TempDir::new();
            let script = dir.script(name, body);
            let process = spawn_process(&dir, &script).expect("запуск");
            let pid = process.id();
            // Делаем гонку EOF/выхода наблюдаемой: ребёнок уже завершился, но
            // ещё не перехвачен, как при раннем выходе до вызова wait_ready.
            wait_until_exited_unreaped(pid);
            let error = process
                .wait_ready(Instant::now() + Duration::from_secs(30))
                .expect_err("процесс завершился до готовности");
            match error {
                ReadyError::ExitedBeforeReady(info) => {
                    assert_eq!(info.code, want_code, "{name}");
                    assert_eq!(info.signal, want_signal, "{name}");
                }
                other => panic!("{name}: ожидался ExitedBeforeReady, получено {other}"),
            }
            assert_reaped(pid);
        }
    }
}
