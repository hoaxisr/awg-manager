//! Запуск внешней команды со сроком: `opkg` и `awgm-fetch` (B31).

use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use crate::process::ExitInfo;

/// Предел текста вывода команды в ошибке, байт (как `clip(out, 2048)` в Go).
pub(crate) const OUTPUT_MAX: usize = 2048;

/// Сроки команды.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub(crate) bound: Duration,
    /// Сколько ждать после SIGINT, прежде чем снять SIGKILL; `None` — SIGKILL сразу.
    pub(crate) grace: Option<Duration>,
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

/// Запустить и дождаться конца. `request` — stdin; без него — `/dev/null`. По сроку команда
/// снимается вместе с потомками, см. [`Output::cut`].
///
/// Команда идёт в своём сеансе: снять можно всю её группу, а SIGKILL группе модуля (MODULES.md §4)
/// до неё не доходит — `opkg` заканчивает работу и без модуля. `awgm-fetch` модуль не переживает:
/// сигнал о смерти запустившего он просит у системы сам (MODULES.md §8), и привязан сигнал к
/// потоку — он здесь ждёт до конца.
///
/// Ввод и вывод — файлы без имени в `dir`, а не трубы: запись в трубу умершего модуля убила бы
/// `opkg`, а служба, запущенная `postinst`, держала бы трубу открытой и после конца `opkg`.
pub(crate) fn run(mut command: Command, request: Option<&[u8]>, limits: Limits, dir: &Path) -> Result<Output, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let failed = |e: io::Error| format!("{program}: {e}");
    let unnamed = || File::options().read(true).write(true).custom_flags(libc::O_TMPFILE).open(dir);
    let (mut stdout, mut stderr) = (unnamed().map_err(failed)?, unnamed().map_err(failed)?);
    let stdin = match request {
        None => Stdio::null(),
        Some(body) => {
            let mut file = unnamed().map_err(failed)?;
            file.write_all(body).and_then(|()| file.rewind()).map_err(failed)?;
            file.into()
        }
    };
    command
        .stdin(stdin)
        .stdout(stdout.try_clone().map_err(failed)?)
        .stderr(stderr.try_clone().map_err(failed)?);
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
    let mut child = command.spawn().map_err(failed)?;
    let pid = child.id();
    // Конец процесса со сроком: pidfd на ядрах Keenetic (4.9) нет, поэтому ждёт отдельный поток.
    let (tx, ended) = mpsc::channel();
    let cut = thread::scope(|scope| {
        let wait = move || {
            wait_ended(pid);
            let _ = tx.send(());
        };
        // Поток не создан — `tx` закрыт, ждать нечем: процесс снимается сразу.
        let _ = thread::Builder::new().spawn_scoped(scope, wait);
        let cut = match ended.recv_timeout(limits.bound) {
            Ok(()) => return None,
            Err(RecvTimeoutError::Timeout) => format!("не закончилась за {} с, снята", limits.bound.as_secs()),
            Err(RecvTimeoutError::Disconnected) => "снята: нет потока для ожидания".to_owned(),
        };
        // SAFETY: системный вызов без указателей. Процесс ещё не подобран, номер группы — его.
        let signal = |signal| unsafe { libc::kill(-(pid as libc::pid_t), signal) };
        if let Some(grace) = limits.grace {
            signal(libc::SIGINT);
            let _ = ended.recv_timeout(grace);
        }
        // И после конца самой команды: потомок мог SIGINT не послушаться.
        signal(libc::SIGKILL);
        Some(cut)
    });
    let status = child.wait().map_err(failed)?;
    Ok(Output {
        cut,
        status,
        stdout: text(&mut stdout).map_err(failed)?,
        stderr: text(&mut stderr).map_err(failed)?,
    })
}

/// `что: подробность`, а без подробности — только `что`.
pub(crate) fn with_detail(what: &str, detail: &str) -> String {
    if detail.is_empty() { what.to_owned() } else { format!("{what}: {detail}") }
}

/// Дождаться конца процесса, не подбирая его: номер остаётся за ним.
fn wait_ended(pid: u32) {
    loop {
        // SAFETY: нулевой `siginfo_t` годен, `info` живёт до конца вызова.
        let rc = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT)
        };
        if rc == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return;
        }
    }
}

fn text(file: &mut File) -> io::Result<String> {
    let mut bytes = Vec::new();
    file.rewind()?;
    file.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Последние [`OUTPUT_MAX`] байт без пробелов по краям; ссылки заменены на `[url]` (B17).
pub(crate) fn tail(text: &str) -> String {
    let clean = redact_urls(text);
    let clean = clean.trim();
    let mut start = clean.len().saturating_sub(OUTPUT_MAX);
    while !clean.is_char_boundary(start) {
        start += 1;
    }
    clean[start..].trim_start().to_owned()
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
