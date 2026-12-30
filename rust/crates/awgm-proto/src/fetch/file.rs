//! `awgm-fetch file` (MODULES.md §8): скачать в файл. `out` появляется только целым и сверенным.

use std::io;
use std::path::Path;
use std::process::ExitStatus;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use super::spawn::{Cut, Launch};
use super::{FileRequest, Progress, exit};

const MAX_STDERR_BYTES: usize = 4096;

/// Отказ по коду выхода.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fail {
    Usage,
    Download,
    Hash,
    NoSpace,
    Tls,
    /// Код 1, незнакомый код или сигнал.
    Other,
}

impl Fail {
    pub fn from_status(status: ExitStatus) -> Self {
        match status.code().and_then(|c| u8::try_from(c).ok()) {
            Some(exit::USAGE) => Self::Usage,
            Some(exit::DOWNLOAD) => Self::Download,
            Some(exit::HASH) => Self::Hash,
            Some(exit::NO_SPACE) => Self::NoSpace,
            Some(exit::TLS) => Self::Tls,
            _ => Self::Other,
        }
    }

    pub fn reason(self) -> &'static str {
        match self {
            Self::Usage => "запрос отклонён",
            Self::Download => "загрузка не удалась",
            Self::Hash => "сумма не сошлась",
            Self::NoSpace => "нет места",
            Self::Tls => "сертификат узла не принят",
            Self::Other => "сбой загрузчика",
        }
    }
}

#[derive(Debug)]
pub enum FileErrorKind {
    /// Не запустился или не дождались.
    Io(io::Error),
    Stopped,
    Timeout,
    Failed { fail: Fail, status: ExitStatus },
}

#[derive(Debug)]
pub struct FileError {
    pub kind: FileErrorKind,
    /// Начало stderr загрузчика, как есть: в нём имя узла.
    pub stderr: Vec<u8>,
}

/// Один запуск: `bound` — срок (своего у `file` нет), `stop` — остановка; по ним процесс и его
/// группа снимаются SIGKILL, недокачанное с `sha256` остаётся для докачки. Звать из задачи
/// рантайма или из потока, который ждёт до конца: сигнал смерти родителя привязан к потоку.
pub async fn file(
    program: &Path,
    request: &FileRequest,
    bound: Duration,
    stop: impl Future<Output = ()>,
) -> Result<(), FileError> {
    file_watched(program, request, bound, stop, |_| {}).await
}

/// [`file`], у которого виден ход: каждая разобранная строка stdout уходит в `watch`.
pub async fn file_watched(
    program: &Path,
    request: &FileRequest,
    bound: Duration,
    stop: impl Future<Output = ()>,
    mut watch: impl FnMut(Progress),
) -> Result<(), FileError> {
    let mut stderr = Vec::new();
    let run = async {
        let mut input = serde_json::to_vec(request).map_err(|e| FileErrorKind::Io(e.into()))?;
        input.push(b'\n');
        let mut cmd = Command::new(program);
        cmd.arg("file");
        let launch = Launch { cmd, input, bound, own_group: true, stderr_max: MAX_STDERR_BYTES };
        let done = launch
            .run(stop, &mut stderr, |out| async move {
                let mut lines = BufReader::new(out).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Ok(step) = line.parse() {
                        watch(step);
                    }
                }
                // Нечитаемое — мимо, но до конца: полная труба остановила бы процесс.
                let _ = tokio::io::copy(&mut lines.into_inner(), &mut tokio::io::sink()).await;
            })
            .await
            .map_err(|cut| match cut {
                Cut::Spawn(e) => FileErrorKind::Io(e),
                Cut::Stopped => FileErrorKind::Stopped,
                Cut::Timeout => FileErrorKind::Timeout,
            })?;
        let status = done.status.map_err(FileErrorKind::Io)?;
        if status.success() {
            return Ok(());
        }
        Err(FileErrorKind::Failed { fail: Fail::from_status(status), status })
    };
    let result = run.await;
    result.map_err(|kind| FileError { kind, stderr })
}

#[cfg(test)]
mod tests;
