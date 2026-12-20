//! Внешние команды (`ip`, `awg`, `insmod`): единственное место ядра, кроме ndmc
//! (`ndms/token.rs`), которое запускает процессы (страж `rci_b5_ndmc_only_from_token`).
//!
//! stdin в текст ошибки и в журнал не попадает никогда: через него идут ключи (`awg
//! setconf <dev> /dev/stdin`, B8). Ошибка несёт строку команды и stderr — их и печатают.

use std::future::Future;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::pin::Pin;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

pub const IP: &str = "/opt/sbin/ip";
#[cfg_attr(test, expect(dead_code, reason = "P3: первые вызовы — задачи 12–13"))]
pub const AWG: &str = "/opt/sbin/awg";
#[cfg_attr(test, expect(dead_code, reason = "P3: первые вызовы — задачи 12–13"))]
pub const WG: &str = "/opt/bin/wg";
pub const INSMOD: &str = "insmod";
pub const RMMOD: &str = "rmmod";

/// Срок одной команды (global-constraints): одиночное ожидание, не повтор.
pub const EXEC_TIMEOUT: Duration = Duration::from_secs(10);
/// stderr в ошибке — для строки журнала: длиннее не печатаем.
const STDERR_MAX: usize = 512;

pub struct Cmd {
    pub program: &'static str,
    pub args: Vec<String>,
    /// Секрет (ключи) — только сюда, не в `args`: аргументы видны в `ps` и в ошибке.
    pub stdin: Option<Vec<u8>>,
}

impl Cmd {
    /// Программа с аргументами — для ошибки и журнала; stdin не входит.
    pub fn line(&self) -> String {
        std::iter::once(self.program).chain(self.args.iter().map(String::as_str)).collect::<Vec<_>>().join(" ")
    }
}

#[derive(Debug)]
pub struct Output {
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ExecError {
    /// Сбой ввода-вывода с процессом: запуск, запись stdin, чтение вывода, ожидание.
    #[error("{program}: {source}")]
    Spawn { program: &'static str, source: io::Error },
    #[error("{line}: нет ответа за срок")]
    Timeout { line: String },
    #[error("{line}: код {code}: {stderr}")]
    Failed { line: String, code: i32, stderr: String },
}

pub trait Runner: Send + Sync {
    fn run<'a>(&'a self, cmd: &'a Cmd) -> Pin<Box<dyn Future<Output = Result<Output, ExecError>> + Send + 'a>>;
}

/// Прод: `tokio::process`, срок — `EXEC_TIMEOUT`.
pub struct SysRunner {
    pub timeout: Duration,
}

impl Runner for SysRunner {
    fn run<'a>(&'a self, cmd: &'a Cmd) -> Pin<Box<dyn Future<Output = Result<Output, ExecError>> + Send + 'a>> {
        Box::pin(exec(self.timeout, cmd))
    }
}

async fn exec(timeout: Duration, cmd: &Cmd) -> Result<Output, ExecError> {
    let io = |source| ExecError::Spawn { program: cmd.program, source };
    let mut child = Command::new(cmd.program)
        .args(&cmd.args)
        .stdin(if cmd.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Брошенный вызов (отмена задачи) не оставляет процесс жить.
        .kill_on_drop(true)
        .spawn()
        .map_err(io)?;
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    // Запись stdin и чтение вывода — вместе: иначе ребёнок встаёт на полном stdout, а мы —
    // на полном stdin. Закрытие записи после данных — EOF ребёнку.
    let feed = async {
        if let (Some(mut w), Some(data)) = (stdin, &cmd.stdin) {
            w.write_all(data).await?;
        }
        Ok::<_, io::Error>(())
    };
    let all = async { tokio::join!(feed, read_all(stdout), read_all(stderr), child.wait()) };
    let Ok((fed, out, err, status)) = tokio::time::timeout(timeout, all).await else {
        // SIGKILL и ожидание: ни процесса, ни зомби. Ошибка — процесс уже вышел сам.
        let _ = child.kill().await;
        return Err(ExecError::Timeout { line: cmd.line() });
    };
    let status = status.map_err(io)?;
    let (out, err) = (out.map_err(io)?, err.map_err(io)?);
    if !status.success() {
        let code = status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
        return Err(ExecError::Failed { line: cmd.line(), code, stderr: clip(String::from_utf8_lossy(&err).trim()) });
    }
    // Код 0, но ввод не дошёл целиком (закрыл stdin раньше): применён неполный ввод — отказ.
    fed.map_err(io)?;
    Ok(Output { stdout: String::from_utf8_lossy(&out).into_owned(), stderr: String::from_utf8_lossy(&err).into_owned() })
}

async fn read_all(r: Option<impl AsyncRead + Unpin>) -> io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    if let Some(mut r) = r {
        r.read_to_end(&mut buf).await?;
    }
    Ok(buf)
}

/// Не длиннее `STDERR_MAX` байт, по границе символа.
fn clip(s: &str) -> String {
    let mut end = s.len().min(STDERR_MAX);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

#[cfg(test)]
pub(crate) use recorder::{Recorder, Reply};

#[cfg(test)]
mod recorder {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    /// Ответ на команду. `Call` — побочное действие теста в момент команды (ответ `Ok("")`).
    pub(crate) enum Reply {
        Ok(&'static str),
        Fail,
        Call(Box<dyn FnMut() + Send>),
    }

    type Call = (&'static str, Vec<String>, Option<Vec<u8>>);

    /// Фейк `Runner`: пишет команды, отвечает по первому совпавшему правилу (подстрока
    /// аргументов, соединённых пробелом), по умолчанию — `Ok("")`.
    #[derive(Default)]
    pub(crate) struct Recorder {
        calls: Mutex<Vec<Call>>,
        // Отдельный замок: замыкание `Call` может читать `lines()`.
        rules: Mutex<Vec<(String, Reply)>>,
        sysfs: Option<PathBuf>,
    }

    impl Recorder {
        /// Принятые `ip` правят фейковый sysfs: `link add … type amneziawg` — каталог с
        /// `uevent` (`DEVTYPE=amneziawg`), `tuntap add` — с `tun_flags`, `link del` — сносит.
        pub(crate) fn with_sysfs(mut self, sysfs: &Path) -> Self {
            self.sysfs = Some(sysfs.to_owned());
            self
        }

        pub(crate) fn rule(&self, args_contain: &str, reply: Reply) {
            self.rules.lock().unwrap().push((args_contain.to_owned(), reply));
        }

        /// Команды по порядку: программа с аргументами, без stdin.
        pub(crate) fn lines(&self) -> Vec<String> {
            self.calls().into_iter().map(|(program, args, _)| Cmd { program, args, stdin: None }.line()).collect()
        }

        pub(crate) fn calls(&self) -> Vec<Call> {
            self.calls.lock().unwrap().clone()
        }

        fn answer(&self, cmd: &Cmd) -> Result<Output, ExecError> {
            self.calls.lock().unwrap().push((cmd.program, cmd.args.clone(), cmd.stdin.clone()));
            let joined = cmd.args.join(" ");
            let mut rules = self.rules.lock().unwrap();
            let stdout = match rules.iter_mut().find(|(s, _)| joined.contains(s.as_str())).map(|(_, r)| r) {
                Some(Reply::Fail) => {
                    return Err(ExecError::Failed { line: cmd.line(), code: 1, stderr: "recorder".into() });
                }
                Some(Reply::Ok(s)) => s,
                Some(Reply::Call(f)) => {
                    f();
                    ""
                }
                None => "",
            };
            drop(rules);
            if let Some(sysfs) = &self.sysfs {
                fake_sysfs(sysfs, cmd);
            }
            Ok(Output { stdout: stdout.to_owned(), stderr: String::new() })
        }
    }

    fn fake_sysfs(sysfs: &Path, cmd: &Cmd) {
        if cmd.program != IP {
            return;
        }
        let a: Vec<&str> = cmd.args.iter().map(String::as_str).collect();
        let dev = a.iter().position(|&x| x == "dev").and_then(|i| a.get(i + 1)).or(a.get(2));
        let Some(dir) = dev.map(|d| sysfs.join(d)) else { return };
        match (a.first(), a.get(1)) {
            (Some(&"link"), Some(&"add")) if a.windows(2).any(|w| w == ["type", "amneziawg"]) => {
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join("uevent"), "DEVTYPE=amneziawg\n").unwrap();
            }
            (Some(&"tuntap"), Some(&"add")) => {
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join("tun_flags"), "0x1001\n").unwrap();
            }
            (Some(&"link"), Some(&"del")) => {
                let _ = std::fs::remove_dir_all(&dir);
            }
            _ => {}
        }
    }

    impl Runner for Recorder {
        fn run<'a>(&'a self, cmd: &'a Cmd) -> Pin<Box<dyn Future<Output = Result<Output, ExecError>> + Send + 'a>> {
            let r = self.answer(cmd);
            Box::pin(async move { r })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TmpDir;
    use std::path::Path;

    fn sh(script: &str, stdin: Option<&[u8]>) -> Cmd {
        Cmd { program: "sh", args: vec!["-c".into(), script.into()], stdin: stdin.map(<[u8]>::to_vec) }
    }

    const RUN: SysRunner = SysRunner { timeout: EXEC_TIMEOUT };

    #[tokio::test]
    async fn tunnels_exec_failed_carries_line_code_stderr_not_stdin() {
        let cmd = sh("echo boom >&2; exit 3", Some(b"SECRET"));
        let e = RUN.run(&cmd).await.unwrap_err();
        assert!(matches!(&e, ExecError::Failed { code: 3, stderr, .. } if stderr == "boom"), "{e:?}");
        let text = e.to_string();
        assert!(text.contains("boom") && text.contains("exit 3"), "{text}");
        assert!(!text.contains("SECRET"), "{text}");

        let ok = RUN.run(&sh("echo out; echo warn >&2", None)).await.unwrap();
        assert_eq!((ok.stdout.as_str(), ok.stderr.as_str()), ("out\n", "warn\n"));

        let e = RUN.run(&Cmd { program: "/nonexistent/awgm-x", args: vec![], stdin: None }).await.unwrap_err();
        assert!(matches!(e, ExecError::Spawn { program: "/nonexistent/awgm-x", .. }), "{e:?}");

        // Длинный stderr режется для строки журнала.
        let e = RUN.run(&sh("head -c 5000 /dev/zero | tr '\\0' x >&2; exit 1", None)).await.unwrap_err();
        assert!(matches!(&e, ExecError::Failed { stderr, .. } if stderr.len() == STDERR_MAX), "{e:?}");
    }

    #[tokio::test]
    async fn tunnels_exec_timeout_kills_child() {
        let d = TmpDir::new("exec");
        let pidfile = d.join("pid");
        let run = SysRunner { timeout: Duration::from_millis(100) };
        // `exec`: pid оболочки становится pid `sleep`.
        let cmd = sh(&format!("echo $$ > {}; exec sleep 60", pidfile.display()), None);
        let e = run.run(&cmd).await.unwrap_err();
        assert!(matches!(&e, ExecError::Timeout { line } if line.contains("sleep 60")), "{e:?}");
        let pid = std::fs::read_to_string(&pidfile).unwrap();
        // Убит и подобран: ни процесса, ни зомби.
        assert!(!Path::new(&format!("/proc/{}", pid.trim())).exists(), "pid {pid} жив");
    }

    #[tokio::test]
    async fn tunnels_exec_stdin_reaches_child() {
        let out = RUN.run(&Cmd { program: "cat", args: vec![], stdin: Some(b"key = abc\n".to_vec()) }).await.unwrap();
        assert_eq!(out.stdout, "key = abc\n");
        // Больше буфера трубы в обе стороны: запись stdin и чтение stdout идут вместе, иначе
        // `cat` встал бы на полном stdout, а мы — на полном stdin.
        let out = RUN.run(&Cmd { program: "cat", args: vec![], stdin: Some(vec![b'a'; 200_000]) }).await.unwrap();
        assert_eq!(out.stdout.len(), 200_000);
    }

    #[tokio::test]
    async fn tunnels_exec_recorder_rules_and_sysfs() {
        let d = TmpDir::new("rec");
        let rec = Recorder::default().with_sysfs(&d);
        rec.rule("show", Reply::Ok("out"));
        rec.rule("broken", Reply::Fail);
        let ip = |a: &str| Cmd { program: IP, args: a.split(' ').map(str::to_owned).collect(), stdin: None };
        assert_eq!(rec.run(&ip("link show")).await.unwrap().stdout, "out");
        assert!(matches!(rec.run(&ip("link broken")).await, Err(ExecError::Failed { .. })));
        rec.run(&ip("link add dev opkgtun3 type amneziawg")).await.unwrap();
        assert_eq!(std::fs::read_to_string(d.join("opkgtun3/uevent")).unwrap(), "DEVTYPE=amneziawg\n");
        rec.run(&ip("link del dev opkgtun3")).await.unwrap();
        assert!(!d.join("opkgtun3").exists());
        rec.run(&ip("tuntap add dev opkgtun4 mode tun")).await.unwrap();
        assert!(d.join("opkgtun4/tun_flags").exists());
        assert_eq!(rec.lines()[0], "/opt/sbin/ip link show");
        assert_eq!(rec.lines().len(), 5);
    }
}
