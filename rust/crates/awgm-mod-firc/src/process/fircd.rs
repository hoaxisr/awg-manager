//! Владелец запущенного foreground-процесса `fircd`.

use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use awgm_proto::spawn::SpawnError;

use super::control::{TrackedInner, spawn_reaper};
use super::ready::{ReadyOutcome, await_ready_inner, create_ready_pipe, ready_error_from};
use super::{ExitInfo, ExitWatcher, LaunchSpec, ProcessControl, ReadyCancel, ReadyError, TrackedReadyError};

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
    pub(super) child: Option<Child>,
    pid: u32,
    pub(super) ready: Option<OwnedFd>,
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
