//! Внешние команды (`ip`, `awg`, `insmod`, `mount`, `nginx`, `iperf3`): единственное место ядра, кроме ndmc
//! (`ndms/token.rs`), процессов модулей (`module/sup.rs`), `awgm-fetch`
//! (`module/install.rs`), самого ядра под надзором (`run/`) и своего обновления (`update/`), которое запускает процессы
//! (страж `rci_b5_ndmc_only_from_token`).
//!
//! Через stdin идут ключи (`awg setconf <dev> /proc/self/fd/0`, B8), поэтому сам stdin в ошибку
//! не кладём, а из stderr вырезаем его слова: `awg setconf` эхом печатает неразобранную
//! строку и ключ (amneziawg-tools config.c). Ошибка несёт строку команды и stderr.

use std::future::Future;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::ChildStdout;
use tokio::process::Command;

pub const IP: &str = "/opt/sbin/ip";
/// В Keenetic может отсутствовать /dev/stdin. Дочерняя команда открывает свой fd 0 через procfs.
pub(crate) const STDIN_PATH: &str = "/proc/self/fd/0";
pub const AWG: &str = "/opt/sbin/awg";
pub const WG: &str = "/opt/bin/wg";
pub const INSMOD: &str = "insmod";
pub const RMMOD: &str = "rmmod";
pub const MOUNT: &str = "mount";
pub const UMOUNT: &str = "umount";
/// Прошивки: в `PATH` раньше мог бы оказаться nginx из Entware.
pub const NGINX: &str = "/usr/sbin/nginx";

/// Срок одной команды (global-constraints): одиночное ожидание, не повтор.
pub const EXEC_TIMEOUT: Duration = Duration::from_secs(10);
/// stderr в ошибке — для строки журнала: длиннее не печатаем.
const STDERR_MAX: usize = 512;
/// Потолок stdout и stderr: выводы ip/awg — единицы КиБ; больше — не наш случай.
const OUTPUT_MAX: u64 = 1024 * 1024;
/// Слова stdin короче — не секрет (`=`, `Peer`), а вырезание задело бы обычный текст.
const SECRET_MIN: usize = 8;
const REDACTED: &str = "<скрыто>";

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
    /// Вывод больше `OUTPUT_MAX`: процесс убит, обрезанный вывод не отдаём.
    #[error("{line}: вывод больше 1 МиБ")]
    TooLong { line: String },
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
    let out = piped(Path::new(cmd.program), cmd, tokio::time::sleep(timeout), read_all).await?;
    Ok(Output { stdout: String::from_utf8_lossy(&out).into_owned() })
}

/// Команда, чей вывод нужен по ходу работы: каждая строка stdout — в `line`. Запускается файл `bin`, а не
/// `cmd.program`: он лежит под `--sys-root`. `cut` кончился раньше команды — она убита, итог — `Timeout`.
pub async fn stream(bin: &Path, cmd: &Cmd, cut: impl Future<Output = ()>, line: impl FnMut(&str)) -> Result<(), ExecError> {
    piped(bin, cmd, cut, |r| each_line(r, line)).await
}

async fn piped<T, R>(bin: &Path, cmd: &Cmd, cut: impl Future<Output = ()>, read: impl FnOnce(Option<ChildStdout>) -> R) -> Result<T, ExecError>
where
    R: Future<Output = Result<T, Fail>>,
{
    let io = |source| ExecError::Spawn { program: cmd.program, source };
    let mut child = Command::new(bin)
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
    // Ошибка записи stdin не прерывает ожидание: при ненулевом коде важнее `Failed`.
    let feed = async { Ok::<_, Fail>(feed.await) };
    let wait = async { child.wait().await.map_err(Fail::Io) };
    // try_join: переполнение прерывает ожидание сразу — ребёнок, которого перестали
    // читать, встал бы на полной трубе до срока.
    let all = async { tokio::try_join!(feed, read(stdout), read_all(stderr), wait) };
    let r = tokio::select! {
        biased;
        r = all => Some(r),
        () = cut => None,
    };
    let (fed, out, err, status) = match r {
        Some(Ok(v)) => v,
        failed => {
            // SIGKILL и ожидание: ни процесса, ни зомби. Ошибка — процесс уже вышел сам.
            let _ = child.kill().await;
            return Err(match failed {
                None => ExecError::Timeout { line: cmd.line() },
                Some(Err(Fail::TooLong)) => ExecError::TooLong { line: cmd.line() },
                Some(Err(Fail::Io(e))) => io(e),
                Some(Ok(_)) => unreachable!("разобрано выше"),
            });
        }
    };
    if !status.success() {
        let stderr = redact(&String::from_utf8_lossy(&err), cmd.stdin.as_deref());
        let code = status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
        return Err(ExecError::Failed { line: cmd.line(), code, stderr: clip(stderr.trim()) });
    }
    // Код 0, но ввод не дошёл целиком (закрыл stdin раньше): применён неполный ввод — отказ.
    fed.map_err(io)?;
    Ok(out)
}

enum Fail {
    Io(io::Error),
    TooLong,
}

async fn read_all(r: Option<impl AsyncRead + Unpin>) -> Result<Vec<u8>, Fail> {
    let mut buf = Vec::new();
    if let Some(r) = r {
        r.take(OUTPUT_MAX + 1).read_to_end(&mut buf).await.map_err(Fail::Io)?;
    }
    if buf.len() as u64 > OUTPUT_MAX {
        return Err(Fail::TooLong);
    }
    Ok(buf)
}

async fn each_line(r: Option<ChildStdout>, mut line: impl FnMut(&str)) -> Result<(), Fail> {
    let Some(r) = r else { return Ok(()) };
    let (mut r, mut buf) = (BufReader::new(r.take(OUTPUT_MAX + 1)), Vec::new());
    while r.read_until(b'\n', &mut buf).await.map_err(Fail::Io)? > 0 {
        line(String::from_utf8_lossy(&buf).trim_end());
        buf.clear();
    }
    if r.get_ref().limit() == 0 { Err(Fail::TooLong) } else { Ok(()) }
}

/// Слова stdin (по пробелам и `=`, не короче `SECRET_MIN`) в тексте заменены на `REDACTED`.
/// Длинные — первыми: слово, входящее в другое, не оставит хвост длинного.
fn redact(text: &str, stdin: Option<&[u8]>) -> String {
    let Some(stdin) = stdin else { return text.to_owned() };
    let stdin = String::from_utf8_lossy(stdin);
    let mut words: Vec<&str> =
        stdin.split(|c: char| c.is_whitespace() || c == '=').filter(|w| w.len() >= SECRET_MIN).collect();
    words.sort_by_key(|w| std::cmp::Reverse(w.len()));
    let mut out = text.to_owned();
    for w in words {
        out = out.replace(w, REDACTED);
    }
    out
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
        /// Отказ с этим stderr (`Cannot find device`, `No such process`).
        FailWith(&'static str),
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

        /// Снимает правила с этой подстрокой: дальше команда проходит.
        pub(crate) fn unrule(&self, args_contain: &str) {
            self.rules.lock().unwrap().retain(|(s, _)| s != args_contain);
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
                Some(Reply::FailWith(stderr)) => {
                    return Err(ExecError::Failed { line: cmd.line(), code: 1, stderr: (*stderr).into() });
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
            Ok(Output { stdout: stdout.to_owned() })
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
        assert_eq!(ok.stdout, "out\n");

        let e = RUN.run(&Cmd { program: "/nonexistent/awgm-x", args: vec![], stdin: None }).await.unwrap_err();
        assert!(matches!(e, ExecError::Spawn { program: "/nonexistent/awgm-x", .. }), "{e:?}");

        // Длинный stderr режется для строки журнала.
        let e = RUN.run(&sh("head -c 5000 /dev/zero | tr '\\0' x >&2; exit 1", None)).await.unwrap_err();
        assert!(matches!(&e, ExecError::Failed { stderr, .. } if stderr.len() == STDERR_MAX), "{e:?}");
    }

    // I1: `awg setconf` эхом печатает в stderr строку и ключ, которые не разобрал
    // (amneziawg-tools config.c: «Key is not the correct length or format: `%s'»,
    // «Line unrecognized: `%s'»).
    #[tokio::test]
    async fn tunnels_exec_stdin_secrets_redacted_from_stderr() {
        let cmd = sh("cat >&2; exit 1", Some(b"[Interface]\nPrivateKey = SECRETSECRETKEY=\n"));
        let e = RUN.run(&cmd).await.unwrap_err();
        let text = e.to_string();
        assert!(!text.contains("SECRETSECRETKEY"), "{text}");
        // Имена полей не короче SECRET_MIN режутся тоже — правило одно для всех слов stdin.
        assert!(text.contains("<скрыто> = <скрыто>"), "{text}");
        // Без пробелов вокруг `=`: эхо одного значения ключа тоже вырезается.
        let e = RUN.run(&sh("sed 's/^PrivateKey=//' >&2; exit 1", Some(b"PrivateKey=SECRETKEYVALUE2="))).await.unwrap_err();
        assert!(!e.to_string().contains("SECRETKEYVALUE2"), "{e}");
        // Слово stdin внутри более длинного: длинное вырезается первым, хвоста не остаётся.
        let e = RUN.run(&sh("echo SECRETABCDEFGH >&2; exit 1", Some(b"SECRETAB SECRETABCDEFGH"))).await.unwrap_err();
        assert!(matches!(&e, ExecError::Failed { stderr, .. } if stderr == "<скрыто>"), "{e:?}");
        // Обрезка до STDERR_MAX попадает внутрь «<скрыто>» (кириллица — 2 байта): по границе
        // символа, без паники.
        let e = RUN.run(&sh("printf '%510s' '' | tr ' ' x >&2; cat >&2; exit 1", Some(b"SECRETSECRETKEY"))).await.unwrap_err();
        let ExecError::Failed { stderr, .. } = &e else { panic!("{e:?}") };
        assert_eq!(*stderr, format!("{}<", "x".repeat(510)));
    }

    // M2: вывод больше потолка — отказ, а не молча обрезанный вывод; ребёнок убит.
    #[tokio::test]
    async fn tunnels_exec_output_over_cap_is_error() {
        // Последний — не умирает от закрытой трубы: ждать его выхода нельзя, только убить.
        let deaf = "trap '' PIPE; while :; do echo xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx; done";
        for script in ["head -c 2000000 /dev/zero", "head -c 2000000 /dev/zero >&2", "yes", deaf] {
            let e = RUN.run(&sh(script, None)).await.unwrap_err();
            assert!(matches!(&e, ExecError::TooLong { line } if line.contains(script)), "{script}: {e:?}");
        }
        let out = RUN.run(&sh(&format!("head -c {OUTPUT_MAX} /dev/zero"), None)).await.unwrap();
        assert_eq!(out.stdout.len(), OUTPUT_MAX as usize, "ровно потолок — не отказ");
    }

    #[tokio::test]
    async fn tunnels_exec_timeout_kills_child() {
        let d = TmpDir::new("exec");
        let pidfile = d.join("pid");
        // Срок с запасом на старт `sh` под нагрузкой: pid должен успеть попасть в файл.
        let run = SysRunner { timeout: Duration::from_secs(2) };
        // `exec`: pid оболочки становится pid `sleep`.
        let cmd = sh(&format!("echo $$ > {}; exec sleep 60", pidfile.display()), None);
        let e = run.run(&cmd).await.unwrap_err();
        assert!(matches!(&e, ExecError::Timeout { line } if line.contains("sleep 60")), "{e:?}");
        let pid = std::fs::read_to_string(&pidfile).expect("sh не успел записать pid за срок");
        // Убит и подобран: ни процесса, ни зомби.
        assert!(!Path::new(&format!("/proc/{}", pid.trim())).exists(), "pid {pid} жив");
    }

    // Мутации: строка отдана с `\n`; хвост без него потерян; предел вывода не проверен; код выхода не проверен.
    #[tokio::test]
    async fn exec_stream_gives_lines_and_refuses_flood() {
        let run = async |script: &str| {
            let (cmd, mut got) = (sh(script, None), Vec::new());
            let r = stream(Path::new("sh"), &cmd, tokio::time::sleep(EXEC_TIMEOUT), |l| got.push(l.to_owned())).await;
            (r, got)
        };
        let (r, got) = run("printf 'a\n\\377\nend'").await;
        r.unwrap();
        assert_eq!(got, ["a", "\u{fffd}", "end"]);
        let (r, got) = run("echo a; echo boom >&2; exit 3").await;
        assert!(matches!(&r, Err(ExecError::Failed { code: 3, stderr, .. }) if stderr == "boom"), "{r:?}");
        assert_eq!(got, ["a"]);
        let (r, _) = run("yes").await;
        assert!(matches!(r, Err(ExecError::TooLong { .. })), "{r:?}");
    }

    #[tokio::test]
    async fn tunnels_exec_stdin_reaches_child() {
        let cmd = Cmd { program: "cat", args: vec![STDIN_PATH.into()], stdin: Some(b"key = abc\n".to_vec()) };
        let out = RUN.run(&cmd).await.unwrap();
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
