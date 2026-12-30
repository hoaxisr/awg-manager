//! Процесс исполнителя, который модуль держит у себя (MODULES.md §4): запуск в группе модуля, вывод по
//! строкам без секрета, конец — ровно один раз, SIGTERM → срок → SIGKILL. Без опроса. О готовности
//! исполнители говорят по-разному (§3): строку видит `line`, `--ready-fd` заводит сам модуль.
//! Разовый помощник с ответом — не сюда: для него [`crate::fetch::spawn`].

use std::error::Error;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::log;
use crate::spawn::SpawnError;

mod lines;

pub use lines::for_each_line;

/// Срок от SIGTERM до SIGKILL: меньше 5 с, которые ядро даёт модулю и его группе (MODULES.md §4).
const STOP_GRACE: Duration = Duration::from_secs(3);

/// Строка вывода. На печать — только без секрета; как напечатано на деле, видит одна проверка: секрет,
/// совпавший с куском строки, не должен её портить.
pub struct Line<'a> {
    raw: &'a str,
    secret: &'a str,
}

impl Line<'_> {
    pub fn is(&self, check: impl FnOnce(&str) -> bool) -> bool {
        check(self.raw)
    }
}

impl fmt::Display for Line<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&redacted(self.raw, self.secret))
    }
}

/// Строка с `***` вместо секрета; пустой секрет — секрета нет. У обрезанной строки (`lines`) вырезается и
/// начало секрета, на котором её обрезали.
pub fn redacted(line: &str, secret: &str) -> String {
    if secret.is_empty() {
        return line.to_owned();
    }
    let clean = line.replace(secret, "***");
    if line.len() < lines::MAX_LINE {
        return clean;
    }
    // Символ на границе мог быть разрезан.
    let clean = clean.trim_end_matches(char::REPLACEMENT_CHARACTER);
    let begun = secret.char_indices().map(|(at, _)| &secret[..at]).rev().find(|begun| clean.ends_with(begun));
    match begun {
        Some(begun) if !begun.is_empty() => format!("{}***", &clean[..clean.len() - begun.len()]),
        _ => clean.to_owned(),
    }
}

/// Файл с секретом для исполнителя: 0600, что бы ни лежало на его месте. Без fsync: он на tmpfs и
/// пишется перед каждым запуском.
pub fn write_config(path: &Path, text: &str) -> io::Result<()> {
    // Права действуют только при создании.
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?.write_all(text.as_bytes())
}

/// Сигнал не доставлен или конца процесса не дождались.
#[derive(Debug)]
pub struct ProcessError {
    what: String,
    source: io::Error,
}

impl fmt::Display for ProcessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.what, self.source)
    }
}

impl Error for ProcessError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}

/// Владелец работающего процесса. `wait` и `shutdown` блокируют поток и забирают значение: после них
/// процесс подобран. `Drop` — аварийный путь: SIGTERM, подбирает отдельный поток.
#[must_use = "процесс подбирают wait или shutdown"]
#[derive(Debug)]
pub struct Process {
    name: String,
    child: Option<Child>,
    pid: u32,
    log: Option<JoinHandle<()>>,
}

impl Process {
    /// Запускает `command` (программа и аргументы; stdin, stdout и stderr задаёт запуск) и готовности не
    /// ждёт. Каждая строка обоих выводов уходит в `line`, закрытие вывода — конец процесса, о котором
    /// просили или нет, — в `ended`, после последней строки. Оба зовутся из потока, который читает вывод,
    /// и трогать процесс не должны. Секрет исполнитель получает файлом, не аргументом.
    pub fn spawn(
        name: impl Into<String>,
        mut command: Command,
        secret: String,
        mut line: impl FnMut(&Line<'_>) + Send + 'static,
        ended: impl FnOnce() + Send + 'static,
    ) -> Result<Self, SpawnError> {
        let name = name.into();
        let executable = PathBuf::from(command.get_program());
        let failed = |source| SpawnError { executable: executable.clone(), source };
        let (output, stdout) = io::pipe().map_err(failed)?;
        let stderr = stdout.try_clone().map_err(failed)?;
        let child = command.stdin(Stdio::null()).stdout(stdout).stderr(stderr).spawn().map_err(failed)?;
        // Свои копии пишущего конца закрыты: читатель увидит конец, когда свои закроет процесс.
        drop(command);
        // Без читателя о конце никто не узнает: при отказе `process` отброшен, и процесс остановлен.
        let mut process = Self { name, pid: child.id(), child: Some(child), log: None };
        let reader = thread::Builder::new().name("child-log".to_owned()).spawn(move || {
            let _ = for_each_line(output, |raw| line(&Line { raw, secret: &secret }));
            ended();
        });
        process.log = Some(reader.map_err(failed)?);
        Ok(process)
    }

    pub fn id(&self) -> u32 {
        self.pid
    }

    pub fn signal(&mut self, signal: libc::c_int) -> Result<(), ProcessError> {
        // SAFETY: pid — нашего ещё не подобранного `Child`, достаться другому он не мог; памяти `kill` не трогает.
        match unsafe { libc::kill(self.pid as libc::pid_t, signal) } {
            0 => Ok(()),
            _ => Err(ProcessError { what: format!("signal to {}", self.name), source: io::Error::last_os_error() }),
        }
    }

    /// Ждёт, пока процесс выйдет сам, подбирает его и дочитывает вывод.
    pub fn wait(mut self) -> Result<ExitStatus, ProcessError> {
        let mut child = self.child.take().expect("Child у владельца до wait или shutdown");
        let status = child.wait().map_err(|source| ProcessError { what: format!("waiting for {}", self.name), source })?;
        if let Some(log) = self.log.take() {
            let _ = log.join();
        }
        Ok(status)
    }

    /// SIGTERM, а не вышедшему за [`STOP_GRACE`] — SIGKILL.
    pub fn shutdown(mut self) -> Result<ExitStatus, ProcessError> {
        self.signal(libc::SIGTERM)?;
        let pid = self.pid;
        let (exited, exit) = mpsc::channel();
        let waiter = thread::Builder::new().name("child-stop".to_owned()).spawn(move || {
            await_exit(pid);
            let _ = exited.send(());
        });
        if waiter.is_err() || exit.recv_timeout(STOP_GRACE) == Err(RecvTimeoutError::Timeout) {
            log::warn(format_args!("{} did not leave on SIGTERM and is killed", self.name));
            self.signal(libc::SIGKILL)?;
            // pid отдаётся только после того, как на него перестали смотреть.
            let _ = exit.recv();
            // Вывод мог остаться открытым у того, что процесс запустил сам.
            self.log = None;
        }
        self.wait()
    }
}

/// Ждёт конца `pid`, но не подбирает его: до сигнала, который ещё может понадобиться, pid остаётся его.
fn await_exit(pid: u32) {
    loop {
        // SAFETY: `waitid` заполняет данную ему структуру; нулевая — годная.
        let rc = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT)
        };
        if rc == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return;
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else { return };
        // Вышедший подобран здесь; при ошибке состояние неизвестно, и сигнал слать нельзя.
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        // SAFETY: pid — нашего `Child`, он не подобран.
        let _ = unsafe { libc::kill(self.pid as libc::pid_t, libc::SIGTERM) };
        // Ждать здесь нельзя. Потока не дали — неподобранным процесс останется до выхода модуля.
        let _ = thread::Builder::new().name("child-reap".to_owned()).spawn(move || {
            let _ = child.wait();
        });
    }
}

#[cfg(test)]
mod tests;
