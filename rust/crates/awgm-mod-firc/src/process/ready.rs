//! Готовность `fircd` по readiness-FD: труба, отмена, ожидание и отказы.

use std::error::Error;
use std::fmt;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::net::unix::pipe::Receiver;

use super::{ExitInfo, FircdProcess};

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

    /// Дождаться отмены из рантайма. В трубу никто не пишет: читаемой её делает только
    /// закрытый write-конец. Не встала на ожидание — считается отменой.
    pub(crate) async fn cancelled(&self) {
        // Копия дескриптора: рантайму нужен свой. `O_NONBLOCK` чтению не мешает — никто не читает.
        if let Ok(end) = self.inner.read.try_clone().and_then(Receiver::from_owned_fd) {
            let _ = end.readable().await;
        }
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

pub(super) fn ready_error_from(outcome: ReadyOutcome, exit: Option<ExitInfo>) -> ReadyError {
    match outcome {
        ReadyOutcome::Protocol => ReadyError::Protocol { exit },
        ReadyOutcome::Closed => ReadyError::Closed { exit },
        ReadyOutcome::Timeout => ReadyError::Timeout { exit },
        ReadyOutcome::Cancelled => ReadyError::Cancelled { exit },
        ReadyOutcome::Io(source) => ReadyError::Io { source, exit },
        ReadyOutcome::Ready => unreachable!("успешная готовность не является ошибкой"),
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

pub(super) fn create_ready_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    // На Linux std::io::pipe() сразу ставит O_CLOEXEC.
    let (read, write) = io::pipe()?;
    let write = ensure_fd_at_least_3(write.into())?;
    Ok((read.into(), write))
}

pub(super) enum ReadyOutcome {
    Ready,
    Protocol,
    Closed,
    Timeout,
    Cancelled,
    Io(io::Error),
}

fn poll_timeout_ms(remaining: Duration) -> libc::c_int {
    let millis = remaining.as_nanos().div_ceil(1_000_000);
    libc::c_int::try_from(millis).unwrap_or(libc::c_int::MAX)
}

#[derive(Debug)]
pub(crate) enum PollEvent {
    Done,
    Timeout,
    Cancelled,
}

pub(crate) fn poll_done_or_cancel(
    done_fd: RawFd,
    deadline: Instant,
    cancel: Option<&ReadyCancel>,
) -> io::Result<PollEvent> {
    loop {
        if cancel.is_some_and(ReadyCancel::is_cancelled) {
            return Ok(PollEvent::Cancelled);
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(PollEvent::Timeout);
        }
        let timeout_ms = poll_timeout_ms(deadline.saturating_duration_since(now));
        let mut pollfds = [
            libc::pollfd {
                fd: done_fd,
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
        // SAFETY: валидный массив pollfds длины nfds, указатель не сохраняется.
        let rc = unsafe { libc::poll(pollfds.as_mut_ptr(), nfds, timeout_ms) };
        if rc < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if rc == 0 {
            if Instant::now() >= deadline {
                return Ok(PollEvent::Timeout);
            }
            continue;
        }
        if pollfds[0].revents & libc::POLLNVAL != 0
            || (cancel.is_some() && pollfds[1].revents & libc::POLLNVAL != 0)
        {
            return Err(io::Error::from_raw_os_error(libc::EBADF));
        }
        if pollfds[0].revents != 0 {
            return Ok(PollEvent::Done);
        }
        if cancel.is_some_and(|c| pollfds[1].revents != 0 || c.is_cancelled()) {
            return Ok(PollEvent::Cancelled);
        }
    }
}

#[derive(Default)]
pub(super) struct ReadyMessage {
    saw_ready: bool,
}

impl ReadyMessage {
    pub(super) fn observe(&mut self, bytes: &[u8]) -> Option<ReadyOutcome> {
        if !self.saw_ready && bytes == b"1" {
            self.saw_ready = true;
            None
        } else {
            Some(ReadyOutcome::Protocol)
        }
    }

    pub(super) fn finish(&self) -> ReadyOutcome {
        if self.saw_ready {
            ReadyOutcome::Ready
        } else {
            ReadyOutcome::Closed
        }
    }
}

pub(super) fn await_ready_inner(
    fd: RawFd,
    deadline: Instant,
    cancel: Option<&ReadyCancel>,
) -> ReadyOutcome {
    let mut message = ReadyMessage::default();
    loop {
        match poll_done_or_cancel(fd, deadline, cancel) {
            Err(error) => return ReadyOutcome::Io(error),
            Ok(PollEvent::Timeout) => return ReadyOutcome::Timeout,
            Ok(PollEvent::Cancelled) => return ReadyOutcome::Cancelled,
            // Отмена сильнее пришедших байтов.
            Ok(PollEvent::Done) if cancel.is_some_and(ReadyCancel::is_cancelled) => return ReadyOutcome::Cancelled,
            Ok(PollEvent::Done) => {}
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
