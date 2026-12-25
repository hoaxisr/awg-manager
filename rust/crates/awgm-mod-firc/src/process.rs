use std::error::Error;
use std::fmt;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::package::{MINIMUM_VERSION, PackageInfo, is_supported};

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
                "версия firc {version} ниже минимальной {minimum}"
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
        if !is_supported(version, MINIMUM_VERSION) {
            return Err(LaunchRefused::VersionBelowMinimum {
                version: version.clone(),
                minimum: MINIMUM_VERSION.to_owned(),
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

/// Ошибка отправки сигнала процессу `fircd`.
#[derive(Debug)]
pub enum TerminateError {
    NotRunning,
    Io(io::Error),
}

impl fmt::Display for TerminateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRunning => write!(f, "fircd уже не запущен"),
            Self::Io(error) => write!(f, "сигнал fircd: {error}"),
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

/// Итог завершения дочернего процесса без владения `Child`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitInfo {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

impl ExitInfo {
    pub(crate) fn from_status(status: ExitStatus) -> Self {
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

/// Сигнал отмены ожидания готовности `fircd` и внешних команд (без polling).
///
/// Внутри — пара pipe-дескрипторов с `FD_CLOEXEC`: закрытие write-end
/// мгновенно будит `poll(2)` событием `POLLHUP`. Вызов [`Self::cancel`]
/// идемпотентен и не блокируется.
#[derive(Clone, Debug)]
pub struct ReadyCancel {
    inner: Arc<CancelInner>,
}

#[derive(Debug)]
struct CancelInner {
    read: OwnedFd,
    write: Mutex<Option<OwnedFd>>,
    cancelled: AtomicBool,
}

impl ReadyCancel {
    pub fn new() -> io::Result<Self> {
        // На Linux std::io::pipe() сразу ставит O_CLOEXEC.
        let (read, write) = io::pipe()?;
        Ok(Self {
            inner: Arc::new(CancelInner {
                read: read.into(),
                write: Mutex::new(Some(write.into())),
                cancelled: AtomicBool::new(false),
            }),
        })
    }

    pub fn cancel(&self) {
        self.inner.cancelled.store(true, AtomicOrdering::Release);
        let mut guard = self
            .inner
            .write
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        drop(guard.take());
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(AtomicOrdering::Acquire)
    }

    pub(crate) fn raw_fd(&self) -> RawFd {
        self.inner.read.as_raw_fd()
    }

    #[cfg(test)]
    pub(crate) fn close_write_without_flag(&self) {
        let mut guard = self
            .inner
            .write
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        drop(guard.take());
    }
}

/// Ошибка ожидания готовности `fircd` по readiness-FD.
///
/// В [`FircdProcess::wait_ready`] при любом неуспехе readiness-FD закрывается,
/// процессу best-effort посылается SIGTERM (только `fircd`), а ещё живой процесс
/// возвращается вызывающему в [`TrackedReadyError::process`].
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
    Cancelled {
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
            Self::Cancelled { exit } => {
                write!(f, "ожидание готовности fircd отменено")?;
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

/// Отказ [`FircdProcess::wait_ready`] с сохранением живого процесса.
///
/// Если процесс не завершился сразу после SIGTERM, он возвращается в
/// [`Self::process`], а не уходит в отвязанный фоновый сборщик: вызывающий
/// перехватывает его через [`FircdProcess::into_tracked`] и не запускает
/// второй экземпляр поверх умирающего первого.
#[derive(Debug)]
pub struct TrackedReadyError {
    pub error: ReadyError,
    pub process: Option<FircdProcess>,
}

impl fmt::Display for TrackedReadyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl Error for TrackedReadyError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.error)
    }
}

#[derive(Debug)]
struct TrackedInner {
    pid: u32,
    child: Mutex<Option<Child>>,
    reaped: AtomicBool,
}

/// Потокобезопасный дескриптор остановки отслеживаемого `fircd`.
///
/// `SIGTERM` и `SIGKILL` отправляются под тем же мьютексом, под которым
/// [`ExitWatcher::wait`] перехватывает `Child`: перехват не может случиться
/// во время `kill(2)`, поэтому переиспользование PID исключено.
#[derive(Clone, Debug)]
pub struct ProcessControl {
    inner: Arc<TrackedInner>,
}

impl ProcessControl {
    pub fn pid(&self) -> u32 {
        self.inner.pid
    }

    pub fn is_reaped(&self) -> bool {
        self.inner.reaped.load(AtomicOrdering::Acquire)
    }

    pub fn terminate(&self) -> Result<(), TerminateError> {
        self.send_signal(libc::SIGTERM)
    }

    pub fn kill(&self) -> Result<(), TerminateError> {
        self.send_signal(libc::SIGKILL)
    }

    fn send_signal(&self, sig: libc::c_int) -> Result<(), TerminateError> {
        // SAFETY: send_with держит мьютекс на время вызова, значит Child не
        // подобран и PID не мог быть выдан другому процессу.
        self.send_with(sig, |pid, signal| unsafe { libc::kill(pid, signal) })
    }

    fn send_with(
        &self,
        sig: libc::c_int,
        send: impl FnOnce(libc::pid_t, libc::c_int) -> libc::c_int,
    ) -> Result<(), TerminateError> {
        let guard = self
            .inner
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if guard.is_none() {
            return Err(TerminateError::NotRunning);
        }
        let rc = send(self.inner.pid as libc::pid_t, sig);
        drop(guard);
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
}

/// Наблюдатель выхода отслеживаемого `fircd` на `waitid(WNOWAIT)`.
///
/// `wait` не держит мьютекс на время ожидания, поэтому [`ProcessControl::terminate`]
/// не блокируется. После выхода процесса (но до перехвата) мьютекс берётся
/// только на `Child::wait`, так что гонки переиспользования PID нет.
#[must_use = "ExitWatcher должен вызвать wait(), чтобы перехватить процесс"]
#[derive(Debug)]
pub struct ExitWatcher {
    inner: Option<Arc<TrackedInner>>,
}

impl ExitWatcher {
    pub fn pid(&self) -> u32 {
        self.inner
            .as_ref()
            .expect("ExitWatcher владеет процессом до wait")
            .pid
    }

    pub fn wait(mut self) -> Result<ExitStatus, WaitError> {
        let inner = self
            .inner
            .take()
            .expect("ExitWatcher владеет процессом до wait");
        // Ждём завершения, не подбирая процесс и не удерживая мьютекс.
        let _ = wait_unreaped(inner.pid);
        let mut guard = inner.child.lock().unwrap_or_else(PoisonError::into_inner);
        let mut child = guard
            .take()
            .expect("TrackedInner владеет Child до ExitWatcher::wait");
        let status = child.wait();
        inner.reaped.store(true, AtomicOrdering::Release);
        status.map_err(|source| WaitError { source })
    }
}

impl Drop for ExitWatcher {
    fn drop(&mut self) {
        let Some(inner) = self.inner.take() else {
            return;
        };
        let mut guard = inner.child.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(mut child) = guard.take() else {
            return;
        };
        match child.try_wait() {
            Ok(Some(_)) => {
                inner.reaped.store(true, AtomicOrdering::Release);
                return;
            }
            Ok(None) => {
                // SAFETY: мьютекс удерживается, Child ещё не подобран.
                let _ = unsafe { libc::kill(inner.pid as libc::pid_t, libc::SIGTERM) };
            }
            Err(_) => {}
        }
        drop(guard);
        let _ = spawn_reaper_tracked(child, inner);
    }
}

/// Владелец запущенного foreground-процесса `fircd`.
///
/// Контракт владения:
/// - `spawn` передаёт исключительное владение `Child` и read-end readiness-FD,
///   но не ждёт готовности демона;
/// - `wait_ready(deadline, cancel)` потребляет владение и событийно ждёт
///   готовность через `poll(2)` с отменой по `ReadyCancel`. При успехе
///   возвращает владение с закрытым read-end; повторный вызов безопасен. При
///   неуспехе readiness-FD закрывается, процессу best-effort посылается SIGTERM
///   (только `fircd`), выполняется неблокирующий `try_wait`, а ещё живой процесс
///   возвращается в [`TrackedReadyError::process`];
/// - дальнейшее владение завершается через [`Self::into_tracked`]:
///   [`ProcessControl::terminate`], [`ProcessControl::kill`] и
///   [`ExitWatcher::wait`];
/// - `Drop` — аварийный путь, если владение не завершили явно. Он никогда не
///   ждёт: неблокирующе проверяет уже завершившийся процесс, живому посылает
///   SIGTERM best-effort и передаёт перехват временному потоку. Статус выхода
///   в этом пути теряется; если поток создать не удалось, перехват не
///   гарантируется. Группа процессов не меняется.
#[must_use = "fircd должен быть перехвачен через wait_ready или into_tracked"]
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
    /// передаётся как `--ready-fd`, в родителе остаётся только read-end.
    /// Родительский write-end закрывается сразу после spawn, а в дочернем
    /// процессе write-end переносится на fd 3 (>= 3) и CLOEXEC снимается
    /// только с него. Новая сессия и группа процессов не создаются. Успешный
    /// возврат означает только запуск процесса, не готовность демона.
    pub fn spawn(spec: LaunchSpec) -> Result<Self, SpawnError> {
        let executable = spec.executable.clone();
        let (read_fd, write_fd) = create_ready_pipe().map_err(|source| SpawnError {
            executable: executable.clone(),
            source,
        })?;
        let ready_fd = write_fd.as_raw_fd();
        let mut command = Command::new(&spec.executable);
        command
            .arg("--config")
            .arg(&spec.config)
            .arg("--output-floor")
            .arg("error")
            .arg("--ready-fd")
            .arg("3")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: замыкание выполняется в ребёнке между fork и exec; оно
        // вызывает только async-signal-safe dup2/fcntl/close, не аллоцирует и
        // не трогает группу процессов. Readiness-FD переносится на fd 3,
        // чтобы не зависеть от числа открытых fd в родителе; CLOEXEC на нём
        // снимается только в ребёнке.
        unsafe {
            command.pre_exec(move || {
                if ready_fd == 3 {
                    let flags = libc::fcntl(3, libc::F_GETFD);
                    if flags < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if flags & libc::FD_CLOEXEC != 0
                        && libc::fcntl(3, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0
                    {
                        return Err(io::Error::last_os_error());
                    }
                } else {
                    if libc::dup2(ready_fd, 3) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    let _ = libc::close(ready_fd);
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

    /// Отменяемое ожидание готовности `fircd` с отслеживаемым teardown.
    ///
    /// Потребляет владение: при успехе возвращает его обратно, а read-end
    /// readiness-FD уже закрыт. Повторный вызов после готовности безопасен и
    /// сразу возвращает владение. Сообщение читается до EOF в пределах
    /// исходного срока: ровно один байт `'1'` до EOF — готовность, иной байт
    /// или лишние байты после `'1'` — ошибка протокола, EOF без байта —
    /// закрытие без готовности. При любом неуспехе readiness-FD закрывается,
    /// процессу best-effort посылается SIGTERM (только `fircd`), выполняется
    /// неблокирующий `try_wait`. Если процесс ещё жив, он возвращается в
    /// [`TrackedReadyError::process`], а не уходит в анонимный фоновый reaper.
    pub fn wait_ready(
        mut self,
        deadline: Instant,
        cancel: &ReadyCancel,
    ) -> Result<Self, TrackedReadyError> {
        let Some(ready) = self.ready.take() else {
            return Ok(self);
        };
        let outcome = await_ready_inner(ready.as_raw_fd(), deadline, Some(cancel));
        drop(ready);
        match outcome {
            ReadyOutcome::Ready => Ok(self),
            outcome => Err(self.fail_ready(outcome)),
        }
    }

    /// Разделяет владение на потокобезопасный [`ProcessControl`] и
    /// [`ExitWatcher`], безопасный относительно переиспользования PID.
    pub fn into_tracked(mut self) -> (ProcessControl, ExitWatcher) {
        self.ready = None;
        let child = self
            .child
            .take()
            .expect("FircdProcess владеет Child до into_tracked");
        let inner = Arc::new(TrackedInner {
            pid: self.pid,
            child: Mutex::new(Some(child)),
            reaped: AtomicBool::new(false),
        });
        (
            ProcessControl {
                inner: Arc::clone(&inner),
            },
            ExitWatcher { inner: Some(inner) },
        )
    }

    fn fail_ready(mut self, outcome: ReadyOutcome) -> TrackedReadyError {
        let Some(child) = self.child.as_mut() else {
            return TrackedReadyError {
                error: ready_error_from(outcome, None),
                process: None,
            };
        };
        match child.try_wait() {
            Ok(Some(status)) => {
                self.child = None;
                let info = ExitInfo::from_status(status);
                let error = if matches!(outcome, ReadyOutcome::Closed) {
                    ReadyError::ExitedBeforeReady(info)
                } else {
                    ready_error_from(outcome, Some(info))
                };
                return TrackedReadyError {
                    error,
                    process: None,
                };
            }
            Ok(None) => {
                // SAFETY: pid принадлежит нашему ещё не перехваченному Child.
                // Сигнал идёт только fircd, не группе.
                let _ = unsafe { libc::kill(self.pid as libc::pid_t, libc::SIGTERM) };
                if let Ok(Some(status)) = child.try_wait() {
                    self.child = None;
                    return TrackedReadyError {
                        error: ready_error_from(outcome, Some(ExitInfo::from_status(status))),
                        process: None,
                    };
                }
            }
            Err(_) => {}
        }
        TrackedReadyError {
            error: ready_error_from(outcome, None),
            process: Some(self),
        }
    }
}

fn ready_error_from(outcome: ReadyOutcome, exit: Option<ExitInfo>) -> ReadyError {
    match outcome {
        ReadyOutcome::Protocol => ReadyError::Protocol { exit },
        ReadyOutcome::Closed => ReadyError::Closed { exit },
        ReadyOutcome::Timeout => ReadyError::Timeout { exit },
        ReadyOutcome::Cancelled => ReadyError::Cancelled { exit },
        ReadyOutcome::Io(source) => ReadyError::Io { source, exit },
        ReadyOutcome::Ready => unreachable!("успешная готовность не является ошибкой"),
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

fn spawn_reaper_tracked(
    mut child: Child,
    inner: Arc<TrackedInner>,
) -> io::Result<thread::JoinHandle<()>> {
    thread::Builder::new()
        .name("fircd-reap".to_owned())
        .spawn(move || {
            let _ = child.wait();
            inner.reaped.store(true, AtomicOrdering::Release);
        })
}

/// Ждёт завершения дочернего процесса без перехвата (`WNOWAIT`), чтобы PID не
/// мог быть переиспользован до сигналов или явного `Child::wait`.
pub(crate) fn wait_unreaped(pid: u32) -> io::Result<libc::siginfo_t> {
    loop {
        // SAFETY: нулевой `siginfo_t` годен, `info` живёт до конца вызова.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if rc == 0 {
            return Ok(info);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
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

fn create_ready_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    // На Linux std::io::pipe() сразу ставит O_CLOEXEC.
    let (read, write) = io::pipe()?;
    let write = ensure_fd_at_least_3(write.into())?;
    Ok((read.into(), write))
}

enum ReadyOutcome {
    Ready,
    Protocol,
    Closed,
    Timeout,
    Cancelled,
    Io(io::Error),
}

pub(crate) fn poll_timeout_ms(remaining: Duration) -> libc::c_int {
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

fn await_ready_inner(
    fd: RawFd,
    deadline: Instant,
    cancel: Option<&ReadyCancel>,
) -> ReadyOutcome {
    let mut message = ReadyMessage::default();
    loop {
        if cancel.is_some_and(ReadyCancel::is_cancelled) {
            return ReadyOutcome::Cancelled;
        }
        let now = Instant::now();
        if now >= deadline {
            return ReadyOutcome::Timeout;
        }
        let timeout_ms = poll_timeout_ms(deadline.saturating_duration_since(now));
        let mut pollfds = [
            libc::pollfd {
                fd,
                events: libc::POLLIN | libc::POLLHUP,
                revents: 0,
            },
            libc::pollfd {
                fd: cancel.map_or(-1, ReadyCancel::raw_fd),
                events: libc::POLLIN | libc::POLLHUP,
                revents: 0,
            },
        ];
        let nfds = if cancel.is_some() { 2 } else { 1 };
        // SAFETY: poll получает указатель на валидный массив pollfds длины nfds и не сохраняет его.
        let ready = unsafe { libc::poll(pollfds.as_mut_ptr(), nfds, timeout_ms) };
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
        if pollfds[0].revents & libc::POLLNVAL != 0
            || (cancel.is_some() && pollfds[1].revents & libc::POLLNVAL != 0)
        {
            return ReadyOutcome::Io(io::Error::from_raw_os_error(libc::EBADF));
        }
        if cancel.is_some_and(|c| pollfds[1].revents != 0 || c.is_cancelled()) {
            return ReadyOutcome::Cancelled;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::ExitStatusExt;
    use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    const READY_VERSION: &str = "0.10.0";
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
            static NEXT: AtomicU32 = AtomicU32::new(0);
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
            let path = self.path.join(name);
            let src = self.path.join(format!("{name}.src"));
            fs::write(&src, format!("#!/bin/sh\nset -eu\n{body}\n")).expect("скрипт записывается");
            // Исполняемый файл пишет `install`, не этот процесс: копия нашего дескриптора записи
            // в чужом `fork` параллельного теста дала бы ETXTBSY при запуске.
            let status = Command::new("install").arg("-m755").arg(&src).arg(&path).status();
            assert!(status.expect("install запускается").success());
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

    // B35: production-запуск разрешён только с релиза 0.10.0 (#89, #90, --release).
    #[test]
    fn b35_authorize_requires_version_with_external_lifecycle() {
        let dir = TempDir::new();
        for (version, allowed) in [
            ("0.9.2-1", false),
            ("0.9.3-1", false),
            ("0.10.0~git20261224120000.abcdef1-1", false),
            ("0.10.0-1", true),
            ("0.10.1~git20270101000000.abcdef1-1", true),
            ("0.11.0", true),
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
        let (_ctrl, watcher) = process.into_tracked();
        let status = watcher.wait().expect("ожидание");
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
        let (_ctrl, watcher) = process.into_tracked();
        let status = watcher.wait().expect("ожидание");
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
        let (_ctrl, watcher) = process.into_tracked();
        let status = watcher.wait().expect("ожидание");
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        assert_eq!(status.code(), None);
        assert_reaped(pid);
    }

    // B35: SIGTERM завершает процесс, ExitWatcher ждёт и перехватывает.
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
        let (ctrl, watcher) = process.into_tracked();
        ctrl.terminate().expect("SIGTERM");
        let status = watcher.wait().expect("остановка");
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
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        read_byte(&ready);
        let (ctrl, watcher) = process.into_tracked();
        ctrl.terminate().expect("SIGTERM");
        let status = watcher.wait().expect("ожидание");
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

        let (ctrl, watcher) = process.into_tracked();
        ctrl.terminate().expect("SIGTERM");
        assert_eq!(
            watcher.wait().expect("остановка").signal(),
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
        let cancel = ReadyCancel::new().expect("cancel");
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        let deadline = Instant::now() + Duration::from_secs(30);
        let process = process.wait_ready(deadline, &cancel).expect("готовая служба");
        assert!(process.ready.is_none(), "read-end должен быть закрыт");
        let (ctrl, watcher) = process.into_tracked();
        ctrl.terminate().expect("SIGTERM");
        let status = watcher.wait().expect("остановка");
        assert_eq!(status.signal(), Some(libc::SIGTERM));
        assert_reaped(pid);
    }

    // B35: после '1' wait_ready ждёт EOF до исходного deadline и возвращает живой процесс.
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
        let cancel = ReadyCancel::new().expect("cancel");
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        let _guard = KillGuard::new(pid);
        read_byte(&armed);
        let err = process
            .wait_ready(Instant::now() + Duration::from_millis(200), &cancel)
            .expect_err("EOF не получен");
        assert!(
            matches!(err.error, ReadyError::Timeout { exit: None }),
            "ожидался Timeout без статуса: {err}"
        );
        let leftover = err.process.expect("живой процесс не должен теряться");
        let (ctrl, watcher) = leftover.into_tracked();
        // SAFETY: kill с сигналом 0 проверяет существование процесса.
        assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, 0) });
        ctrl.kill().expect("SIGKILL");
        assert_eq!(watcher.wait().expect("перехват").signal(), Some(libc::SIGKILL));
        assert_reaped(pid);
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
        let cancel = ReadyCancel::new().expect("cancel");
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        let deadline = Instant::now() + Duration::from_secs(30);
        let process = process.wait_ready(deadline, &cancel).expect("готовая служба");
        let process = process
            .wait_ready(deadline, &cancel)
            .expect("повторный wait_ready после готовности безопасен");
        assert!(process.ready.is_none());
        let (ctrl, watcher) = process.into_tracked();
        ctrl.terminate().expect("SIGTERM");
        assert_eq!(
            watcher.wait().expect("остановка").signal(),
            Some(libc::SIGTERM)
        );
        assert_reaped(pid);
    }

    // B35: при неуспехе wait_ready наблюдаемо доставляет SIGTERM только fircd.
    #[test]
    fn b35_wait_ready_failure_delivers_sigterm() {
        let dir = TempDir::new();
        let got_term = dir.fifo("got_term");
        let script = dir.ready_script(
            "term-on-fail.sh",
            &format!(
                "trap 'printf T > \"{}\"; exit 0' TERM\neval \"printf '2' >&$ready_fd\"\neval \"exec $ready_fd>&-\"\nwhile :; do :; done",
                got_term.display()
            ),
        );
        let cancel = ReadyCancel::new().expect("cancel");
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        let _guard = KillGuard::new(pid);
        let err = process
            .wait_ready(Instant::now() + Duration::from_secs(30), &cancel)
            .expect_err("неверный байт готовности");
        assert!(
            matches!(err.error, ReadyError::Protocol { exit: None }),
            "{err}"
        );
        let leftover = err.process.expect("процесс заблокирован на FIFO до чтения T");
        read_byte(&got_term);
        let (_ctrl, watcher) = leftover.into_tracked();
        assert_eq!(watcher.wait().expect("перехват").code(), Some(0));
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
            let cancel = ReadyCancel::new().expect("cancel");
            let process = spawn_process(&dir, &script).expect("запуск");
            let pid = process.id();
            let _guard = KillGuard::new(pid);
            let err = process
                .wait_ready(Instant::now() + Duration::from_secs(30), &cancel)
                .expect_err("протокол нарушен");
            assert!(
                matches!(err.error, ReadyError::Protocol { .. }),
                "{name}: {err}"
            );
            let leftover = err.process.expect("живой процесс не должен теряться");
            let (ctrl, watcher) = leftover.into_tracked();
            // Ребёнок игнорирует SIGTERM и ещё жив: wait_ready не заблокировался.
            // SAFETY: kill с сигналом 0 проверяет существование процесса.
            assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, 0) });
            ctrl.kill().expect("SIGKILL");
            assert_eq!(watcher.wait().expect("перехват").signal(), Some(libc::SIGKILL));
            assert_reaped(pid);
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
        let cancel = ReadyCancel::new().expect("cancel");
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        let _guard = KillGuard::new(pid);
        read_byte(&armed);
        let err = process
            .wait_ready(Instant::now() + Duration::from_secs(30), &cancel)
            .expect_err("готовность не сообщена");
        assert!(
            matches!(err.error, ReadyError::Closed { exit: None }),
            "ожидался Closed без статуса: {err}"
        );
        let leftover = err.process.expect("живой процесс не должен теряться");
        let (ctrl, watcher) = leftover.into_tracked();
        // SAFETY: kill с сигналом 0 проверяет существование процесса.
        assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, 0) });
        ctrl.kill().expect("SIGKILL");
        assert_eq!(watcher.wait().expect("перехват").signal(), Some(libc::SIGKILL));
        assert_reaped(pid);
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
        let cancel = ReadyCancel::new().expect("cancel");
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        let _guard = KillGuard::new(pid);
        read_byte(&armed);
        let past = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .unwrap_or_else(Instant::now);
        let err = process.wait_ready(past, &cancel).expect_err("срок истёк");
        assert!(
            matches!(err.error, ReadyError::Timeout { exit: None }),
            "ожидался Timeout без статуса: {err}"
        );
        let leftover = err.process.expect("живой процесс не должен теряться");
        let (ctrl, watcher) = leftover.into_tracked();
        // SAFETY: kill с сигналом 0 проверяет существование процесса.
        assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, 0) });
        ctrl.kill().expect("SIGKILL");
        assert_eq!(watcher.wait().expect("перехват").signal(), Some(libc::SIGKILL));
        assert_reaped(pid);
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
            let cancel = ReadyCancel::new().expect("cancel");
            let process = spawn_process(&dir, &script).expect("запуск");
            let pid = process.id();
            // Делаем гонку EOF/выхода наблюдаемой: ребёнок уже завершился, но
            // ещё не перехвачен, как при раннем выходе до вызова wait_ready.
            wait_until_exited_unreaped(pid);
            let err = process
                .wait_ready(Instant::now() + Duration::from_secs(30), &cancel)
                .expect_err("процесс завершился до готовности");
            assert!(err.process.is_none());
            match err.error {
                ReadyError::ExitedBeforeReady(info) => {
                    assert_eq!(info.code, want_code, "{name}");
                    assert_eq!(info.signal, want_signal, "{name}");
                }
                other => panic!("{name}: ожидался ExitedBeforeReady, получено {other}"),
            }
            assert_reaped(pid);
        }
    }

    // B35: уже отменённый ReadyCancel сразу возвращает Cancelled без ожидания срока.
    #[test]
    fn b35_wait_ready_pre_cancelled_fails_immediately() {
        let dir = TempDir::new();
        let armed = dir.fifo("armed");
        let script = dir.ready_script(
            "precancel.sh",
            &format!(
                "trap '' TERM\nprintf x > '{}'\nexec /bin/sleep 30",
                armed.display()
            ),
        );
        let cancel = ReadyCancel::new().expect("cancel pipe");
        cancel.cancel();
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        let _guard = KillGuard::new(pid);
        read_byte(&armed);
        let err = process
            .wait_ready(Instant::now() + Duration::from_secs(30), &cancel)
            .expect_err("отмена должна сработать сразу");
        assert!(matches!(err.error, ReadyError::Cancelled { exit: None }), "{err}");
        let leftover = err.process.expect("живой процесс не должен теряться");
        assert_eq!(leftover.id(), pid);
        let (ctrl, watcher) = leftover.into_tracked();
        ctrl.kill().expect("SIGKILL");
        assert_eq!(watcher.wait().expect("перехват").signal(), Some(libc::SIGKILL));
        assert_reaped(pid);
    }

    // B35: закрытие write-end без флага будит poll(2) и сохраняет живой процесс.
    #[test]
    fn b35_wait_ready_cancel_wakes_poll_via_pipe_only() {
        let dir = TempDir::new();
        let armed = dir.fifo("armed");
        let script = dir.ready_script(
            "cancel.sh",
            &format!(
                "trap '' TERM\nprintf x > '{}'\nexec /bin/sleep 30",
                armed.display()
            ),
        );
        let cancel = ReadyCancel::new().expect("cancel pipe");
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        let _guard = KillGuard::new(pid);
        read_byte(&armed);
        let trigger = cancel.clone();
        let trigger_thread = thread::spawn(move || {
            trigger.close_write_without_flag();
        });
        let err = process
            .wait_ready(Instant::now() + Duration::from_secs(30), &cancel)
            .expect_err("ожидание должно быть отменено по трубе");
        trigger_thread.join().expect("поток отмены");
        assert!(!cancel.is_cancelled(), "флаг не выставлялся — разбудить должен poll");
        assert!(matches!(err.error, ReadyError::Cancelled { exit: None }), "{err}");
        let leftover = err.process.expect("процесс должен остаться под контролем");
        let (ctrl, watcher) = leftover.into_tracked();
        assert!(!ctrl.is_reaped());
        ctrl.kill().expect("SIGKILL");
        let status = watcher.wait().expect("перехват");
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        assert!(ctrl.is_reaped());
        assert!(matches!(ctrl.terminate(), Err(TerminateError::NotRunning)));
        assert!(matches!(ctrl.kill(), Err(TerminateError::NotRunning)));
        assert_reaped(pid);
    }

    // B35: send_with держит мьютекс child на всём вызове сигнала; kill() добивает trap '' TERM.
    #[test]
    fn b35_process_control_holds_child_mutex_during_signal_send() {
        let dir = TempDir::new();
        let armed = dir.fifo("armed");
        let script = dir.script(
            "ignore-term.sh",
            &format!(
                "trap '' TERM\nprintf x > '{}'\nexec /bin/sleep 30",
                armed.display()
            ),
        );
        let process = spawn_process(&dir, &script).expect("запуск");
        let pid = process.id();
        read_byte(&armed);
        let (ctrl, watcher) = process.into_tracked();

        for sig in [libc::SIGTERM, libc::SIGKILL] {
            let mut called = false;
            ctrl.send_with(sig, |got_pid, got_sig| {
                called = true;
                assert_eq!(got_pid, pid as libc::pid_t);
                assert_eq!(got_sig, sig);
                assert!(
                    matches!(ctrl.inner.child.try_lock(), Err(std::sync::TryLockError::WouldBlock)),
                    "мьютекс child обязан удерживаться во время kill(2)"
                );
                0
            })
            .expect("send_with");
            assert!(called);
        }

        ctrl.kill().expect("SIGKILL");
        let status = watcher.wait().expect("перехват");
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        assert!(ctrl.is_reaped());
        assert!(matches!(ctrl.kill(), Err(TerminateError::NotRunning)));
        assert!(matches!(ctrl.terminate(), Err(TerminateError::NotRunning)));
        assert_reaped(pid);
    }

    // B35: невалидный fd в await_ready_inner даёт Io(EBADF), а не Timeout/Cancelled.
    #[test]
    fn b35_await_ready_reports_pollnval_as_io_error() {
        match await_ready_inner(999_999, Instant::now() + Duration::from_secs(5), None) {
            ReadyOutcome::Io(err) => assert_eq!(err.raw_os_error(), Some(libc::EBADF)),
            _ => panic!("ожидалась ReadyOutcome::Io(EBADF)"),
        }
    }

    // B35: конкурентные terminate() и wait() через into_tracked не допускают гонки PID и зомби.
    #[test]
    fn b35_tracked_terminate_and_wait_are_race_free() {
        let dir = TempDir::new();
        let fast = dir.script("fast.sh", "exit 0");
        let trapped = dir.script("trapped.sh", "trap 'exit 9' TERM\nwhile :; do :; done");
        for i in 0..40 {
            let script = if i % 2 == 0 { &fast } else { &trapped };
            let process = spawn_process(&dir, script).expect("запуск");
            let pid = process.id();
            let (ctrl, watcher) = process.into_tracked();
            let ctrl_bg = ctrl.clone();
            let killer = thread::spawn(move || {
                match ctrl_bg.terminate() {
                    Ok(()) | Err(TerminateError::NotRunning) => {}
                    Err(e) => panic!("неожиданная ошибка terminate: {e}"),
                }
            });
            let status = watcher.wait().expect("перехват");
            killer.join().expect("поток terminate");
            assert!(ctrl.is_reaped());
            assert!(matches!(ctrl.terminate(), Err(TerminateError::NotRunning)));
            if i % 2 == 0 {
                assert!(
                    status.code() == Some(0) || status.signal() == Some(libc::SIGTERM),
                    "{status:?}"
                );
            } else {
                assert!(
                    status.code() == Some(9) || status.signal() == Some(libc::SIGTERM),
                    "{status:?}"
                );
            }
            assert_reaped(pid);
        }
    }

    // B35: циклы spawn/wait_ready/cancel/into_tracked не текут дескрипторами.
    #[test]
    fn b35_tracked_lifecycle_does_not_leak_fds() {
        let count_fds = || fs::read_dir("/proc/self/fd").expect("/proc/self/fd").count();
        let dir = TempDir::new();
        let ready = dir.ready_script(
            "ready-fd.sh",
            "eval \"printf '1' >&$ready_fd\"\neval \"exec $ready_fd>&-\"\nexec /bin/sleep 30",
        );
        let cancel_script = dir.ready_script("cancel-fd.sh", "exec /bin/sleep 30");
        // Разогреваем lazy-состояние std/runtime перед замером.
        let p = spawn_process(&dir, &ready)
            .expect("spawn")
            .wait_ready(Instant::now() + Duration::from_secs(10), &ReadyCancel::new().unwrap())
            .expect("ready");
        let (c, w) = p.into_tracked();
        c.terminate().expect("SIGTERM");
        w.wait().expect("wait");

        let before = count_fds();
        for _ in 0..32 {
            let cancel = ReadyCancel::new().expect("cancel");
            let p = spawn_process(&dir, &ready)
                .expect("spawn")
                .wait_ready(Instant::now() + Duration::from_secs(10), &cancel)
                .expect("ready");
            let (c, w) = p.into_tracked();
            c.terminate().expect("SIGTERM");
            w.wait().expect("wait");

            let cancel = ReadyCancel::new().expect("cancel");
            cancel.cancel();
            let err = spawn_process(&dir, &cancel_script)
                .expect("spawn")
                .wait_ready(Instant::now() + Duration::from_secs(10), &cancel)
                .expect_err("cancelled");
            if let Some(p) = err.process {
                let (c, w) = p.into_tracked();
                let _ = c.terminate();
                w.wait().expect("wait");
            }
        }
        let after = count_fds();
        // 64 цикла: утечка даже 1 fd на итерацию превысит запас на параллельные тесты.
        assert!(
            after < before + 24,
            "возможная утечка дескрипторов: было {before}, стало {after}"
        );
    }
}
