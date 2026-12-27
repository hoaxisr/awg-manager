//! Остановка и наблюдение запущенного `fircd`: сигналы, ожидание выхода, перехват.

use std::error::Error;
use std::fmt;
use std::io;
use std::process::{Child, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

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

#[derive(Debug)]
pub(super) struct TrackedInner {
    pub(super) pid: u32,
    pub(super) child: Mutex<Option<Child>>,
    pub(super) reaped: AtomicBool,
}

/// Потокобезопасный дескриптор остановки отслеживаемого `fircd`.
///
/// `SIGTERM` и `SIGKILL` отправляются под тем же мьютексом, под которым
/// [`ExitWatcher::wait`] перехватывает `Child`: перехват не может случиться
/// во время `kill(2)`, поэтому переиспользование PID исключено.
#[derive(Clone, Debug)]
pub struct ProcessControl {
    pub(super) inner: Arc<TrackedInner>,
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

    pub(super) fn send_with(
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
    pub(super) inner: Option<Arc<TrackedInner>>,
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

pub(super) fn spawn_reaper(mut child: Child) -> io::Result<thread::JoinHandle<()>> {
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
