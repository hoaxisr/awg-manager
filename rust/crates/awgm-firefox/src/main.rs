//! Внешний исполнитель `bin/awgm-firefox` по контракту `rust/MODULES.md` §3 (`--ready-fd`).
//!
//! Один запуск на процесс:
//! - аргументы: `--ready-fd <N>` (`N >= 3`) либо информационный `--version`/`-V`;
//! - конфигурация: одна строка JSON (≤ 256 КиБ, `\n`) в `stdin`, буфер сразу затирается;
//! - готовность: сначала `{"ready":true,"info":{...}}\n` + flush в `stdout`, затем ровно
//!   один байт `'1'` в `--ready-fd` и немедленное закрытие дескриптора;
//! - ошибка: `{"error":"<static_code>"}\n` в `stdout`, закрытие `--ready-fd` без `'1'`, код 1;
//! - остановка: `SIGTERM`, `SIGINT` или EOF `stdin` — штатный выход `0` за ≤ 2 с.

use std::io::{self, BufRead, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::ExitCode;
use std::time::Duration;

use tokio::sync::oneshot;

use awgm_firefox::tls;
use awgm_firefox::worker;

enum CliAction {
    Version,
    Run(ReadyFd),
}

struct ReadyFd(OwnedFd);

impl ReadyFd {
    fn from_raw_checked(fd: i32) -> Result<Self, &'static str> {
        if fd < 3 {
            return Err("invalid_ready_fd");
        }
        // SAFETY: fcntl(F_GETFD) не разыменовывает указатели и проверяет валидность fd.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags < 0 {
            return Err("invalid_ready_fd");
        }
        // SAFETY: fd >= 3 валиден и передан родителем исключительно для сигнала готовности.
        Ok(Self(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    fn signal_ready(self) -> Result<(), &'static str> {
        let raw = self.0.as_raw_fd();
        let byte = b'1';
        loop {
            // SAFETY: указатель указывает на валидный байт в стеке, raw — открытый OwnedFd.
            let rc = unsafe { libc::write(raw, (&raw const byte).cast(), 1) };
            if rc == 1 {
                break;
            }
            if rc < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err("ready_failed");
        }
        // Явное закрытие fd сразу после записи байта `'1'` (MODULES.md §3).
        drop(self.0);
        Ok(())
    }
}

fn parse_cli<I, S>(args: I) -> Result<CliAction, &'static str>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let items: Vec<String> = args.into_iter().map(|s| s.as_ref().to_owned()).collect();
    match items.as_slice() {
        [flag] if flag == "--version" || flag == "-V" => Ok(CliAction::Version),
        [flag, val] if flag == "--ready-fd" => {
            let fd = val.parse::<i32>().map_err(|_| "invalid_ready_fd")?;
            Ok(CliAction::Run(ReadyFd::from_raw_checked(fd)?))
        }
        [arg] if arg.starts_with("--ready-fd=") => {
            let val = arg.trim_start_matches("--ready-fd=");
            let fd = val.parse::<i32>().map_err(|_| "invalid_ready_fd")?;
            Ok(CliAction::Run(ReadyFd::from_raw_checked(fd)?))
        }
        _ => Err("invalid_args"),
    }
}

enum ServeError {
    /// Ошибка до записи `{"ready":true,...}` в `stdout`: можно безопасно напечатать
    /// единственную строку `{"error":"<code>"}` в `stdout`.
    PreReady(&'static str),
    /// Ошибка после записи `{"ready":true,...}` в `stdout`: вторую строку в `stdout`
    /// печатать запрещено (нарушит однострочный контракт); код уходит только в `stderr`.
    PostReady(&'static str),
}

fn sanitize_static_code(reason: &'static str) -> &'static str {
    if !reason.is_empty()
        && reason.len() <= 64
        && reason
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        reason
    } else {
        "executor_error"
    }
}

fn emit_error(reason: &'static str) {
    let safe = sanitize_static_code(reason);
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{}", serde_json::json!({"error": safe}));
    let _ = out.flush();
}

fn emit_post_ready_stderr(reason: &'static str) {
    let safe = sanitize_static_code(reason);
    let mut err = io::stderr().lock();
    let _ = writeln!(err, "post_ready_error: {safe}");
    let _ = err.flush();
}

fn main() -> ExitCode {
    let action = match parse_cli(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(reason) => {
            emit_error(reason);
            return ExitCode::from(1);
        }
    };
    let ready_fd = match action {
        CliAction::Version => {
            let mut out = io::stdout().lock();
            let _ = writeln!(
                out,
                "awgm-firefox {} ({})",
                env!("CARGO_PKG_VERSION"),
                tls::crypto_backend_name()
            );
            let _ = out.flush();
            return ExitCode::SUCCESS;
        }
        CliAction::Run(fd) => fd,
    };

    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        drop(ready_fd);
        return ExitCode::from(70);
    };

    let mut ready_fd = Some(ready_fd);
    match rt.block_on(serve(&mut ready_fd)) {
        Ok(()) => {
            drop(ready_fd);
            ExitCode::SUCCESS
        }
        Err(ServeError::PreReady(reason)) => {
            emit_error(reason);
            drop(ready_fd);
            ExitCode::from(1)
        }
        Err(ServeError::PostReady(reason)) => {
            drop(ready_fd);
            emit_post_ready_stderr(reason);
            ExitCode::from(1)
        }
    }
}

async fn serve(ready_fd: &mut Option<ReadyFd>) -> Result<(), ServeError> {
    let mut line = Vec::new();
    let mut reader = io::BufReader::new(io::stdin());
    reader
        .by_ref()
        .take(262_145)
        .read_until(b'\n', &mut line)
        .map_err(|_| ServeError::PreReady("stdin"))?;
    if line.len() > 262_144 || line.last() != Some(&b'\n') {
        line.fill(0);
        return Err(ServeError::PreReady("invalid_size"));
    }
    let parsed = serde_json::from_slice(&line);
    line.fill(0);
    let config = parsed.map_err(|_| ServeError::PreReady("invalid_json"))?;

    let (ready_tx, mut ready) = oneshot::channel();
    let (stop_tx, stop) = oneshot::channel();
    let (eof_tx, eof) = oneshot::channel();
    std::thread::Builder::new()
        .name("control".into())
        .spawn(move || {
            let mut b = [0u8; 1];
            let _ = reader.read(&mut b);
            let _ = eof_tx.send(());
        })
        .map_err(|_| ServeError::PreReady("control"))?;

    let task = worker::run(config, ready_tx, stop);
    tokio::pin!(task);
    let mut announced = false;
    let cancel = async {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
        let mut intr = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
            .expect("SIGINT handler");
        tokio::select! {
            _ = term.recv() => {}
            _ = intr.recv() => {}
            _ = eof => {}
        }
    };
    tokio::pin!(cancel);

    loop {
        tokio::select! {
            biased;
            _ = &mut cancel => break,
            result = &mut task => {
                let code = match result {
                    Ok(()) => "unexpected_exit",
                    Err(code) => code,
                };
                return Err(if announced {
                    ServeError::PostReady(code)
                } else {
                    ServeError::PreReady(code)
                });
            }
            info = &mut ready, if !announced => {
                let info = info.map_err(|_| ServeError::PreReady("ready_failed"))?;
                if !info.is_object() {
                    return Err(ServeError::PreReady("ready_failed"));
                }
                let json_line = serde_json::to_string(&serde_json::json!({"ready": true, "info": info}))
                    .map_err(|_| ServeError::PreReady("ready_failed"))?;
                if json_line.len() > 8190 {
                    return Err(ServeError::PreReady("ready_failed"));
                }
                {
                    let mut out = io::stdout().lock();
                    writeln!(out, "{json_line}")
                        .and_then(|_| out.flush())
                        .map_err(|_| ServeError::PreReady("ready_failed"))?;
                }
                announced = true;
                if let Some(fd) = ready_fd.take() {
                    fd.signal_ready().map_err(ServeError::PostReady)?;
                }
            }
        }
    }

    let _ = ready_fd.take();
    let _ = stop_tx.send(());
    let stop_res = tokio::time::timeout(Duration::from_secs(2), &mut task)
        .await
        .map_err(|_| {
            if announced {
                ServeError::PostReady("stop_timeout")
            } else {
                ServeError::PreReady("stop_timeout")
            }
        })?;
    stop_res.map_err(|code| {
        if announced {
            ServeError::PostReady(code)
        } else {
            ServeError::PreReady(code)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn cli_rejects_bad_flags_and_stdio_fds() {
        assert!(matches!(parse_cli(["--version"]), Ok(CliAction::Version)));
        assert!(matches!(parse_cli(["-V"]), Ok(CliAction::Version)));
        assert!(matches!(parse_cli([] as [&str; 0]), Err("invalid_args")));
        assert!(matches!(parse_cli(["--unknown"]), Err("invalid_args")));
        assert!(matches!(
            parse_cli(["--ready-fd", "0"]),
            Err("invalid_ready_fd")
        ));
        assert!(matches!(
            parse_cli(["--ready-fd", "1"]),
            Err("invalid_ready_fd")
        ));
        assert!(matches!(
            parse_cli(["--ready-fd", "2"]),
            Err("invalid_ready_fd")
        ));
        assert!(matches!(
            parse_cli(["--ready-fd=abc"]),
            Err("invalid_ready_fd")
        ));
        assert!(matches!(
            parse_cli(["--ready-fd", "3", "--no-activation"]),
            Err("invalid_args")
        ));
        assert!(matches!(
            parse_cli(["--no-activation=1"]),
            Err("invalid_args")
        ));
        assert!(matches!(
            parse_cli(["--access-token", "secret-marker-never-in-argv"]),
            Err("invalid_args")
        ));
    }

    #[test]
    fn ready_fd_writes_exact_byte_one_and_closes_eof() {
        let (mut read_end, write_end) = io::pipe().expect("os pipe");
        let raw = write_end.as_raw_fd();
        // Передаём владение в ReadyFd::from_raw_checked.
        let owned = ReadyFd::from_raw_checked(raw).expect("valid pipe write fd");
        std::mem::forget(write_end);
        owned.signal_ready().expect("signal ready");

        let mut buf = Vec::new();
        read_end.read_to_end(&mut buf).expect("read to EOF");
        assert_eq!(buf, b"1");
    }

    #[test]
    fn ready_fd_drop_without_signal_closes_with_zero_bytes() {
        let (mut read_end, write_end) = io::pipe().expect("os pipe");
        let raw = write_end.as_raw_fd();
        let owned = ReadyFd::from_raw_checked(raw).expect("valid pipe write fd");
        std::mem::forget(write_end);
        drop(owned);

        let mut buf = Vec::new();
        read_end.read_to_end(&mut buf).expect("read to EOF");
        assert!(buf.is_empty());
    }
}
