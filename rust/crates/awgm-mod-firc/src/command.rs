//! Запуск внешних команд со сроком: `opkg`, `awgm-fetch` (B31),
//! `fircd --release` (B25) и `S99firc` (B32, B36).

use std::fs::File;
use std::io::{self, ErrorKind, Read, Seek, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::process::{ExitInfo, ReadyCancel, poll_timeout_ms, wait_unreaped};

/// Предел текста вывода команды в ошибке, байт (как `clip(out, 2048)` в Go).
pub(crate) const OUTPUT_MAX: usize = 2048;

/// Сроки команды.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub(crate) bound: Duration,
    /// Сколько ждать после SIGINT, прежде чем снять SIGKILL; `None` — SIGKILL сразу.
    pub(crate) grace: Option<Duration>,
}

/// Режим сессии запускаемой команды.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Session {
    /// Наследовать группу процесса модуля (`fircd --release`, `S99firc stop`).
    Inherit,
    /// Отдельный сеанс `setsid()` со сбросом `SIGINT` на `SIG_DFL` (`opkg`, `awgm-fetch`, `S99firc start`).
    Detached,
}

/// Политика при выходе срока, отмене или ошибке `poll`.
#[derive(Debug, Clone, Copy)]
pub(crate) enum OnAbort {
    /// Снять процесс (или всю сессию при [`Session::Detached`]); при `signal: Some((sig, grace))`
    /// сначала посылается `sig` и ждётся `grace`, затем при необходимости добивается `SIGKILL`.
    Kill {
        signal: Option<(libc::c_int, Duration)>,
    },
    /// Не посылать никаких сигналов ни при ненулевом коде, ни по сроку, ни при отмене.
    /// Перехват дочернего процесса выполняет фоновый поток `firc-reap`.
    LeaveRunning,
}

/// Итог [`run_with`].
#[derive(Debug)]
pub(crate) enum RunOutcome {
    Exited(Output),
    Timeout(Output),
    Cancelled(Output),
    StillRunning,
    CancelledDetached,
    /// Отмена уже стояла до запуска: команда не запускалась.
    CancelledBeforeSpawn,
}

/// Законченная команда. Вывод хранится целиком: разбор `opkg info` не зависит от усечения.
#[derive(Debug)]
pub(crate) struct Output {
    /// Команда снята, а не кончилась сама: почему.
    pub(crate) cut: Option<String>,
    pub(crate) status: ExitStatus,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

impl Output {
    pub(crate) fn exit(&self) -> ExitInfo {
        ExitInfo::from_status(self.status)
    }

    /// Хвост вывода для текста ошибки, stderr важнее stdout; пустой, если вывода не было.
    pub(crate) fn tail(&self) -> String {
        let err = tail(&self.stderr);
        if err.is_empty() { tail(&self.stdout) } else { err }
    }

    /// Причина ненулевого конца: хвост вывода, а без него — код или сигнал.
    pub(crate) fn reason(&self) -> String {
        match self.tail() {
            t if t.is_empty() => self.exit().to_string(),
            t => t,
        }
    }
}

#[derive(Debug)]
enum PollEvent {
    Done,
    Timeout,
    Cancelled,
}

/// Запустить и дождаться конца (`opkg`, `awgm-fetch`). `request` — stdin; без него — `/dev/null`.
/// По сроку команда снимается вместе с потомками, см. [`Output::cut`].
///
/// Команда идёт в своём сеансе: снять можно всю её группу, а SIGKILL группе модуля (MODULES.md §4)
/// до неё не доходит — `opkg` заканчивает работу и без модуля. `awgm-fetch` модуль не переживает:
/// сигнал о смерти запустившего он просит у системы сам (MODULES.md §8), и привязан сигнал к
/// потоку — он здесь ждёт до конца.
///
/// Ввод и вывод — файлы без имени в `dir`, а не трубы: запись в трубу умершего модуля убила бы
/// `opkg`, а служба, запущенная `postinst`, держала бы трубу открытой и после конца `opkg`.
pub(crate) fn run(command: Command, request: Option<&[u8]>, limits: Limits, dir: &Path) -> Result<Output, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let on_abort = OnAbort::Kill {
        signal: limits.grace.map(|grace| (libc::SIGINT, grace)),
    };
    let outcome = run_with(
        command,
        request,
        limits.bound,
        Session::Detached,
        on_abort,
        None,
        dir,
    )
    .map_err(|e| format!("{program}: {e}"))?;
    match outcome {
        RunOutcome::Exited(out) => Ok(out),
        RunOutcome::Timeout(mut out) => {
            out.cut = Some(format!("не закончилась за {} с, снята", limits.bound.as_secs()));
            Ok(out)
        }
        RunOutcome::Cancelled(mut out) => {
            out.cut = Some("снята по отмене".to_owned());
            Ok(out)
        }
        RunOutcome::StillRunning | RunOutcome::CancelledDetached | RunOutcome::CancelledBeforeSpawn => {
            unreachable!("OnAbort::Kill не возвращает detached-исходы")
        }
    }
}

/// Общий запуск внешней команды с `O_TMPFILE`-захватом вывода, трубой завершения и
/// опциональной отменой. Все файловые дескрипторы создаются до `spawn()`.
pub(crate) fn run_with(
    mut command: Command,
    request: Option<&[u8]>,
    timeout: Duration,
    session: Session,
    on_abort: OnAbort,
    cancel: Option<&ReadyCancel>,
    dir: &Path,
) -> io::Result<RunOutcome> {
    if cancel.is_some_and(ReadyCancel::is_cancelled) && matches!(on_abort, OnAbort::Kill { .. }) {
        // Предварительная отмена запрещает запуск команд с Kill-политикой; для
        // `LeaveRunning` (S99firc start) отмена лишь прекращает ожидание, а
        // пользовательская служба всё равно должна запуститься.
        return Ok(RunOutcome::CancelledBeforeSpawn);
    }
    let unnamed = || File::options().read(true).write(true).custom_flags(libc::O_TMPFILE).open(dir);
    let (mut stdout, mut stderr) = (unnamed()?, unnamed()?);
    let stdin = match request {
        None => Stdio::null(),
        Some(body) => {
            let mut file = unnamed()?;
            file.write_all(body).and_then(|()| file.rewind())?;
            file.into()
        }
    };
    // На Linux std::io::pipe() сразу ставит O_CLOEXEC.
    let (done_read, done_write) = io::pipe()?;
    command
        .stdin(stdin)
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?);
    if session == Session::Detached {
        // SAFETY: между `fork` и `exec` — только системные вызовы без указателей.
        unsafe {
            command.pre_exec(|| {
                // Игнорирование SIGINT наследуется через `exec`: у модуля, запущенного из фона
                // оболочки, оно стоит, и сценарии `opkg` SIGINT не заметили бы.
                if libc::setsid() < 0 || libc::signal(libc::SIGINT, libc::SIG_DFL) == libc::SIG_ERR {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    match on_abort {
        OnAbort::LeaveRunning => {
            // Поток — до запуска: не создался — и служба не запущена без присмотра.
            let (child_tx, status_rx) = reaper(done_write)?;
            child_tx
                .send(command.spawn()?)
                .map_err(|_| io::Error::other("firc-reap не принял процесс"))?;
            let deadline = Instant::now() + timeout;
            match poll_done_or_cancel(done_read.as_raw_fd(), deadline, cancel)? {
                PollEvent::Done => {
                    let status = status_rx
                        .recv()
                        .map_err(|_| io::Error::other("firc-reap завершился без статуса"))??;
                    Ok(RunOutcome::Exited(Output {
                        cut: None,
                        status,
                        stdout: text(&mut stdout)?,
                        stderr: text(&mut stderr)?,
                    }))
                }
                PollEvent::Timeout => Ok(RunOutcome::StillRunning),
                PollEvent::Cancelled => Ok(RunOutcome::CancelledDetached),
            }
        }
        OnAbort::Kill { signal } => {
            let mut child = command.spawn()?;
            let pid = child.id();
            let deadline = Instant::now() + timeout;
            let group = session == Session::Detached;
            let poll_res = thread::scope(|scope| {
                let spawn_res = thread::Builder::new().spawn_scoped(scope, move || {
                    // Конец процесса со сроком: pidfd на ядрах Keenetic (4.9) нет, поэтому ждёт отдельный поток.
                    let _ = wait_unreaped(pid);
                    drop(done_write);
                });
                if let Err(error) = spawn_res {
                    // Поток ожидания не создался: снимаем процесс сразу и возвращаем ошибку.
                    signal_target(pid, libc::SIGKILL, group);
                    return Err(error);
                }
                let res = poll_done_or_cancel(done_read.as_raw_fd(), deadline, cancel);
                if !matches!(res, Ok(PollEvent::Done)) {
                    abort_target(pid, done_read.as_raw_fd(), group, signal);
                }
                res
            });
            let status = child.wait();
            let event = poll_res?;
            let output = Output {
                cut: None,
                status: status?,
                stdout: text(&mut stdout)?,
                stderr: text(&mut stderr)?,
            };
            Ok(match event {
                PollEvent::Done => RunOutcome::Exited(output),
                PollEvent::Timeout => RunOutcome::Timeout(output),
                PollEvent::Cancelled => RunOutcome::Cancelled(output),
            })
        }
    }
}

type Reaper = (mpsc::SyncSender<Child>, mpsc::Receiver<io::Result<ExitStatus>>);

/// Поток, который дождётся присланного процесса, отдаст статус и закроет `done_write`.
fn reaper(done_write: io::PipeWriter) -> io::Result<Reaper> {
    let (child_tx, child_rx) = mpsc::sync_channel::<Child>(1);
    let (status_tx, status_rx) = mpsc::sync_channel(1);
    thread::Builder::new().name("firc-reap".to_owned()).spawn(move || {
        if let Ok(mut child) = child_rx.recv() {
            // Статус отправляется до закрытия трубы, чтобы recv после POLLHUP не проиграл гонку.
            let _ = status_tx.send(child.wait());
        }
        drop(done_write);
    })?;
    Ok((child_tx, status_rx))
}

fn abort_target(
    pid: u32,
    done_fd: RawFd,
    group: bool,
    signal: Option<(libc::c_int, Duration)>,
) {
    if let Some((sig, grace)) = signal {
        signal_target(pid, sig, group);
        let exited = matches!(
            poll_done_or_cancel(done_fd, Instant::now() + grace, None),
            Ok(PollEvent::Done)
        );
        // Для отдельной сессии добиваем группу всегда: потомки могли не послушаться сигнала.
        if group || !exited {
            signal_target(pid, libc::SIGKILL, group);
        }
    } else {
        signal_target(pid, libc::SIGKILL, group);
    }
}

fn signal_target(pid: u32, sig: libc::c_int, group: bool) {
    let target = if group {
        -(pid as libc::pid_t)
    } else {
        pid as libc::pid_t
    };
    // SAFETY: системный вызов без указателей. Процесс ещё не подобран, PID и группа — его.
    unsafe {
        libc::kill(target, sig);
    }
}

fn poll_done_or_cancel(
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
            if error.kind() == ErrorKind::Interrupted {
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

/// `что: подробность`, а без подробности — только `что`.
pub(crate) fn with_detail(what: &str, detail: &str) -> String {
    if detail.is_empty() { what.to_owned() } else { format!("{what}: {detail}") }
}

fn text(file: &mut File) -> io::Result<String> {
    let mut bytes = Vec::new();
    file.rewind()?;
    file.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Последние [`OUTPUT_MAX`] байт без пробелов по краям и без цветов терминала (`S99firc` красит
/// вывод всегда); ссылки заменены на `[url]` (B17).
pub(crate) fn tail(text: &str) -> String {
    let clean = redact_urls(&strip_colors(text));
    let clean = clean.trim();
    let mut start = clean.len().saturating_sub(OUTPUT_MAX);
    while !clean.is_char_boundary(start) {
        start += 1;
    }
    clean[start..].trim_start().to_owned()
}

/// Убрать `ESC [ … <буква>`.
fn strip_colors(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            chars.by_ref().find(char::is_ascii_alphabetic);
        } else {
            out.push(c);
        }
    }
    out
}

fn redact_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = find_url(rest) {
        out.push_str(&rest[..start]);
        out.push_str("[url]");
        let tail = &rest[start..];
        let end = tail
            .char_indices()
            .find(|(i, c)| {
                *i > 0
                    && (matches!(c, ')' | ']' | '}' | '"' | '\'')
                        || c.is_whitespace()
                        || c.is_control())
            })
            .map_or(tail.len(), |(i, _)| i);
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn find_url(text: &str) -> Option<usize> {
    [text.find("http://"), text.find("https://")]
        .into_iter()
        .flatten()
        .min()
}

#[cfg(test)]
mod tests {
    use super::*;

    // B32/B36: `S99firc stop` при отказе пишет только в stdout и в цвете.
    #[test]
    fn b36_tail_drops_terminal_colors() {
        let out = "\x1b[1;37m Shutting down firc... \x1b[m            \x1b[1;31m failed. \x1b[m\n";
        assert_eq!(tail(out), "Shutting down firc...              failed.");
    }

    // B36: присланный процесс подобран к моменту, когда пришёл статус.
    #[test]
    fn b36_reaper_leaves_no_zombie() {
        let (_done_read, done_write) = io::pipe().expect("труба");
        let (child_tx, status_rx) = reaper(done_write).expect("поток");
        let child = Command::new("/bin/sh").args(["-c", "exit 7"]).spawn().expect("запуск");
        let pid = child.id() as libc::pid_t;
        child_tx.send(child).expect("передача");
        assert_eq!(status_rx.recv().expect("статус").expect("wait").code(), Some(7));
        // SAFETY: kill с сигналом 0 только проверяет процесс; зомби ответил бы 0.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    }

    #[test]
    fn poll_done_or_cancel_reports_pollnval_as_ebadf() {
        let err = poll_done_or_cancel(999_999, Instant::now() + Duration::from_secs(60), None)
            .expect_err("невалидный fd должен вернуть ошибку, а не timeout/cancel");
        assert_eq!(err.raw_os_error(), Some(libc::EBADF));
    }

    // B40: предварительная отмена не запускает Kill-команды, но LeaveRunning
    // всё равно запускает службу и только не ждёт её.
    #[tokio::test]
    async fn b40_pre_cancel_kills_nothing_and_leave_running_starts() {
        let dir = awgm_devkit::TmpDir::new("cmd-cancel");
        let cancel = ReadyCancel::new().expect("cancel");
        cancel.cancel();
        let marker = dir.join("ran");
        let (handshake, reader) = dir.pipe("done");
        let make = || {
            let mut c = Command::new("/bin/sh");
            c.arg("-c").arg(format!(
                "printf x > '{}'; printf 'ok\\n' > '{}'",
                marker.display(),
                handshake.display()
            ));
            c
        };
        let killed = run_with(
            make(),
            None,
            Duration::from_secs(60),
            Session::Inherit,
            OnAbort::Kill {
                signal: Some((libc::SIGTERM, Duration::from_secs(1))),
            },
            Some(&cancel),
            &dir,
        )
        .expect("отменённый запуск");
        assert!(matches!(killed, RunOutcome::CancelledBeforeSpawn), "{killed:?}");
        assert!(!marker.exists());

        let started = run_with(
            make(),
            None,
            Duration::from_secs(60),
            Session::Detached,
            OnAbort::LeaveRunning,
            Some(&cancel),
            &dir,
        )
        .expect("S99firc start после отмены");
        assert!(matches!(started, RunOutcome::CancelledDetached), "{started:?}");
        assert_eq!(awgm_devkit::pipe_line(reader).await, "ok");
        assert!(marker.exists(), "LeaveRunning обязан запустить команду даже после отмены");
    }
}
