//! Запуск `awgm-fetch`: запрос в stdin → код выхода, stdout и stderr (MODULES.md §8). Общий для
//! `request`, `file` и `module` ядра. Без опроса по таймеру.

use std::io;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStdout, Command};

pub struct Launch {
    /// Программа, аргументы и свой `pre_exec`; трубы задаёт запуск.
    pub cmd: Command,
    pub input: Vec<u8>,
    pub bound: Duration,
    /// Своя группа процессов: по остановке и сроку снимается вся. Без неё процесс остаётся в
    /// группе запустившего и гибнет вместе с ней.
    pub own_group: bool,
    /// Сколько первых байт stderr сохранить.
    pub stderr_max: usize,
}

/// Процесс кончился сам.
pub struct Exited<T> {
    pub status: io::Result<ExitStatus>,
    /// Не дочитал запрос — обычно скажет об этом кодом выхода.
    pub stdin: io::Result<()>,
    pub stdout: T,
}

pub enum Cut {
    Spawn(io::Error),
    Stopped,
    Timeout,
}

impl Launch {
    /// Трубы читаются вместе: помощник пишет в обе. Снятый по `stop` или сроку процесс убит и
    /// подобран к возврату. `stderr` заполняется и тогда.
    pub async fn run<F: Future>(
        mut self,
        stop: impl Future<Output = ()>,
        stderr: &mut Vec<u8>,
        stdout: impl FnOnce(ChildStdout) -> F,
    ) -> Result<Exited<F::Output>, Cut> {
        self.cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        if self.own_group {
            self.cmd.process_group(0);
        }
        let mut child = self.cmd.spawn().map_err(Cut::Spawn)?;
        let pid = child.id();
        let (Some(mut stdin), Some(out), Some(mut err)) = (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            unreachable!("трубы заданы выше");
        };
        let (input, max) = (self.input, self.stderr_max as u64);
        let work = async {
            // `stdin` уезжает внутрь и закрывается: запрос читается до конца.
            let feed = async move {
                stdin.write_all(&input).await?;
                stdin.flush().await
            };
            let why = async {
                let _ = (&mut err).take(max).read_to_end(stderr).await;
                // Остальное — мимо, но до конца: полная труба остановила бы процесс.
                let _ = tokio::io::copy(&mut err, &mut tokio::io::sink()).await;
            };
            let (stdin, stdout, ()) = tokio::join!(feed, stdout(out), why);
            Exited { status: child.wait().await, stdin, stdout }
        };
        let cut = tokio::select! {
            biased;
            () = stop => Cut::Stopped,
            done = tokio::time::timeout(self.bound, work) => match done {
                Ok(done) => return Ok(done),
                Err(_) => Cut::Timeout,
            },
        };
        match pid {
            // SAFETY: системный вызов без указателей. Процесс ещё не подобран, группа — его.
            Some(pid) if self.own_group => unsafe {
                libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
            },
            _ => {
                let _ = child.start_kill();
            }
        }
        let _ = child.wait().await;
        Err(cut)
    }
}
