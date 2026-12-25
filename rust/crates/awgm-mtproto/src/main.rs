//! Точка входа внешнего исполнителя `awgm-mtproto`.
//!
//! Формы запуска:
//! - `awgm-mtproto --config <0600-json> --ready-fd <fd> [--stats-sock <path>]`
//! - `awgm-mtproto --check --config <0600-json>`
//! - `awgm-mtproto --version`
//!
//! Ошибки печатаются в `stderr` одной машинной строкой `error=<code>` без секретов;
//! при любом отказе до готовности `--ready-fd` закрывается без записи байта `'1'`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use awgm_mtproto::VERSION;
use awgm_mtproto::config::load_config_file;
use awgm_mtproto::ready::ReadyFd;
use awgm_mtproto::runtime::MtprotoRuntime;
use awgm_mtproto::stats::StatsServer;
use tokio::signal::unix::{SignalKind, signal};

/// Дедлайн штатной остановки слушателей и активных клиентских соединений (`B40`).
const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(2);

enum Command {
    Version,
    Check {
        config_path: PathBuf,
    },
    Serve {
        config_path: PathBuf,
        ready_fd: i32,
        stats_sock: Option<PathBuf>,
    },
}

struct CliFailure {
    exit_code: u8,
    code: &'static str,
}

impl CliFailure {
    const fn config(code: &'static str) -> Self {
        Self { exit_code: 2, code }
    }

    const fn runtime(code: &'static str) -> Self {
        Self { exit_code: 1, code }
    }
}

fn main() -> ExitCode {
    match parse_args(std::env::args_os().skip(1)) {
        Ok(Command::Version) => {
            println!("awgm-mtproto {VERSION}");
            ExitCode::SUCCESS
        }
        Ok(Command::Check { config_path }) => match check_config(&config_path) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                emit_error(err.code);
                ExitCode::from(err.exit_code)
            }
        },
        Ok(Command::Serve {
            config_path,
            ready_fd,
            stats_sock,
        }) => {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            let Ok(rt) = rt else {
                emit_error("start_failed");
                return ExitCode::from(1);
            };
            match rt.block_on(serve(config_path, ready_fd, stats_sock)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    emit_error(err.code);
                    ExitCode::from(err.exit_code)
                }
            }
        }
        Err(err) => {
            emit_error(err.code);
            ExitCode::from(err.exit_code)
        }
    }
}

fn parse_args(mut args: impl Iterator<Item = OsString>) -> Result<Command, CliFailure> {
    let mut version = false;
    let mut check = false;
    let mut config_path: Option<PathBuf> = None;
    let mut ready_fd: Option<i32> = None;
    let mut stats_sock: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        let Some(flag) = arg.to_str() else {
            return Err(CliFailure::config("invalid_config"));
        };
        match flag {
            "--version" | "-V" => version = true,
            "--check" => check = true,
            "--config" => {
                if config_path.is_some() {
                    return Err(CliFailure::config("invalid_config"));
                }
                let val = args
                    .next()
                    .ok_or_else(|| CliFailure::config("invalid_config"))?;
                if val.is_empty() {
                    return Err(CliFailure::config("invalid_config"));
                }
                config_path = Some(PathBuf::from(val));
            }
            "--ready-fd" => {
                if ready_fd.is_some() {
                    return Err(CliFailure::config("invalid_config"));
                }
                let val = args
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .ok_or_else(|| CliFailure::config("invalid_config"))?;
                let parsed = val
                    .parse::<i32>()
                    .map_err(|_| CliFailure::config("invalid_config"))?;
                ready_fd = Some(parsed);
            }
            "--stats-sock" => {
                if stats_sock.is_some() {
                    return Err(CliFailure::config("invalid_config"));
                }
                let val = args
                    .next()
                    .ok_or_else(|| CliFailure::config("invalid_config"))?;
                if val.is_empty() {
                    return Err(CliFailure::config("invalid_config"));
                }
                stats_sock = Some(PathBuf::from(val));
            }
            _ => return Err(CliFailure::config("invalid_config")),
        }
    }

    if version {
        if check || config_path.is_some() || ready_fd.is_some() || stats_sock.is_some() {
            return Err(CliFailure::config("invalid_config"));
        }
        return Ok(Command::Version);
    }

    let config_path = config_path.ok_or_else(|| CliFailure::config("invalid_config"))?;

    if check {
        if ready_fd.is_some() || stats_sock.is_some() {
            return Err(CliFailure::config("invalid_config"));
        }
        return Ok(Command::Check { config_path });
    }

    let ready_fd = ready_fd.ok_or_else(|| CliFailure::config("invalid_config"))?;
    Ok(Command::Serve {
        config_path,
        ready_fd,
        stats_sock,
    })
}

fn check_config(config_path: &Path) -> Result<(), CliFailure> {
    let spec = load_config_file(config_path).map_err(CliFailure::config)?;
    spec.into_validated().map_err(CliFailure::config)?;
    Ok(())
}

async fn serve(
    config_path: PathBuf,
    ready_fd_raw: i32,
    stats_sock_override: Option<PathBuf>,
) -> Result<(), CliFailure> {
    // Принимаем владение ready-fd первым: любой ранний возврат закроет канал без байта `'1'`.
    let mut ready_fd = ReadyFd::from_raw(ready_fd_raw).map_err(CliFailure::config)?;

    let spec = load_config_file(&config_path).map_err(CliFailure::config)?;
    let validated = spec.into_validated().map_err(CliFailure::config)?;

    let mut sigterm =
        signal(SignalKind::terminate()).map_err(|_| CliFailure::runtime("start_failed"))?;
    let mut sigint =
        signal(SignalKind::interrupt()).map_err(|_| CliFailure::runtime("start_failed"))?;

    let runtime = MtprotoRuntime::start(&validated)
        .await
        .map_err(CliFailure::runtime)?;

    let run_dir = std::env::var_os("AWGM_RUN_DIR").map(PathBuf::from);
    let stats_path = StatsServer::resolve_path(stats_sock_override.as_deref(), run_dir.as_deref());
    let stats = match stats_path {
        Some(path) => match StatsServer::start(path, Arc::clone(runtime.guard())) {
            Ok(server) => Some(server),
            Err(code) => {
                let _ = tokio::time::timeout(SHUTDOWN_DEADLINE, runtime.shutdown()).await;
                return Err(CliFailure::runtime(code));
            }
        },
        None => None,
    };

    // Все слушатели и сокет статистики открыты — сообщаем модулю о готовности (`MODULES.md §3`).
    if let Err(code) = ready_fd.notify_ready() {
        if let Some(s) = stats {
            s.stop().await;
        }
        let _ = tokio::time::timeout(SHUTDOWN_DEADLINE, runtime.shutdown()).await;
        return Err(CliFailure::runtime(code));
    }

    let fatal_code: Option<&'static str> = tokio::select! {
        biased;
        _ = sigterm.recv() => None,
        _ = sigint.recv() => None,
        (role, _err) = runtime.wait_fatal() => Some(if role == "direct" {
            "direct_listener_failed"
        } else {
            "raw_listener_failed"
        }),
    };

    if let Some(s) = stats {
        s.stop().await;
    }

    let stop_res = tokio::time::timeout(SHUTDOWN_DEADLINE, runtime.shutdown()).await;
    if let Some(code) = fatal_code {
        return Err(CliFailure::runtime(code));
    }
    match stop_res {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(CliFailure::runtime("start_failed")),
        Err(_) => Err(CliFailure::runtime("stop_timeout")),
    }
}

fn emit_error(code: &'static str) {
    let safe = if !code.is_empty()
        && code.len() <= 64
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        code
    } else {
        "start_failed"
    };
    eprintln!("error={safe}");
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{Command, parse_args};

    fn args(list: &[&str]) -> impl Iterator<Item = OsString> {
        list.iter().map(OsString::from).collect::<Vec<_>>().into_iter()
    }

    #[test]
    fn parse_args_accepts_serve_check_version_and_rejects_bad_forms() {
        assert!(matches!(parse_args(args(&["--version"])), Ok(Command::Version)));
        assert!(matches!(parse_args(args(&["-V"])), Ok(Command::Version)));
        assert!(matches!(
            parse_args(args(&["--check", "--config", "/tmp/c.json"])),
            Ok(Command::Check { .. })
        ));
        assert!(matches!(
            parse_args(args(&["--config", "/tmp/c.json", "--ready-fd", "5"])),
            Ok(Command::Serve { ready_fd: 5, stats_sock: None, .. })
        ));
        assert!(parse_args(args(&["--config", "/tmp/c.json"])).is_err());
        assert!(parse_args(args(&["--ready-fd", "5"])).is_err());
        assert!(parse_args(args(&["--config", "/tmp/c.json", "--ready-fd", "abc"])).is_err());
        assert!(parse_args(args(&["--unknown"])).is_err());
        assert!(parse_args(args(&["--version", "--config", "/tmp/c.json"])).is_err());
    }
}
