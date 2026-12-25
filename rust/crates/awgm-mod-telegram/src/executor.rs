//! Супервизор внешнего исполнителя `bin/awgm-mtproto` по контракту `MODULES.md §1, §3, §4, §8`.
//!
//! - Конфигурация и секреты передаются исключительно через файл `0600` в `AWGM_RUN_DIR`
//!   (`--config <path>`), никогда через аргументы командной строки, окружение или stdin.
//! - Готовность подтверждается строго каналом `--ready-fd <fd>`: исполнитель пишет один байт `1`
//!   и закрывает дескриптор; закрытие без байта или иной байт — немедленный отказ без опроса.
//! - Статистика читается по запросу из `--stats-sock <path>`.
//! - Вывод stdout/stderr исполнителя пересылается в журнал модуля строками `I mtproto: …`
//!   с принудительной редакцией всех секретов.
//! - Фейкового продакшен-исполнителя нет: при отсутствии `bin/awgm-mtproto` возвращается
//!   `available = false` и отказ `engine_unavailable`.

use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::{AsRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{
    Arc, Mutex as StdMutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    net::unix::pipe::Receiver as PipeReceiver,
    process::{Child, Command},
    sync::{Mutex, watch},
    task::JoinHandle,
    time::timeout,
};

use crate::log;

/// Предельное время ожидания сигнала готовности `--ready-fd` от `awgm-mtproto`.
const READY_TIMEOUT: Duration = Duration::from_secs(15);

/// Грейс-период после `SIGTERM` до `SIGKILL` (ниже 5 с, которые даёт ядро модулю в `MODULES.md §4`).
const STOP_GRACE: Duration = Duration::from_millis(2800);

/// Максимальная длина одной пересылаемой строки лога исполнителя (согласовано с `MODULES.md §1`).
const MAX_LOG_LINE_BYTES: usize = 4096;

/// Ошибка запуска внешнего исполнителя `awgm-mtproto`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutorError {
    pub status: StatusCode,
    pub code: String,
}

impl ExecutorError {
    fn new(status: StatusCode, code: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
        }
    }
}

/// Супервизор единственного внешнего исполнителя `mtproto` (`bin/awgm-mtproto`).
#[derive(Clone)]
pub struct MtprotoExecutor(Arc<Inner>);

struct Inner {
    bin_dir: PathBuf,
    run_dir: PathBuf,
    closing: AtomicBool,
    cancel: watch::Sender<()>,
    live: Mutex<Option<Live>>,
    error: StdMutex<Option<String>>,
}

struct Live {
    child: Child,
    direct: Option<String>,
    raw: Option<String>,
    captured_error: Arc<StdMutex<Option<String>>>,
    log_task: Option<JoinHandle<()>>,
}

impl MtprotoExecutor {
    /// Создаёт супервизор для `<module_dir>/bin/awgm-mtproto` с рабочим каталогом `run_dir`.
    pub fn new(module_dir: &Path, run_dir: &Path) -> Self {
        Self(Arc::new(Inner {
            bin_dir: module_dir.join("bin"),
            run_dir: run_dir.to_path_buf(),
            closing: AtomicBool::new(false),
            cancel: watch::channel(()).0,
            live: Mutex::new(None),
            error: StdMutex::new(None),
        }))
    }

    /// Проверяет наличие обычного исполняемого файла `<module_dir>/bin/awgm-mtproto` без симлинков.
    fn binary_path(&self) -> Option<PathBuf> {
        if !self.0.bin_dir.symlink_metadata().ok()?.is_dir() {
            return None;
        }
        let path = self.0.bin_dir.join("awgm-mtproto");
        let meta = path.symlink_metadata().ok()?;
        (meta.is_file() && meta.permissions().mode() & 0o111 != 0).then_some(path)
    }

    /// Доступен ли внешний бинарь `bin/awgm-mtproto`.
    pub fn available(&self) -> bool {
        self.binary_path().is_some()
    }

    /// Запущен ли процесс исполнителя в данный момент (с проверкой `try_wait`).
    pub async fn is_running(&self) -> bool {
        let mut live = self.0.live.lock().await;
        self.refresh_locked(&mut live);
        live.is_some()
    }

    /// Запускает `bin/awgm-mtproto --config <config_path> --ready-fd <fd> --stats-sock <stats_sock_path>`
    /// и ждёт ровно один байт готовности `1` из `--ready-fd`.
    pub async fn start(
        &self,
        config_path: &Path,
        stats_sock_path: &Path,
        direct: Option<String>,
        raw: Option<String>,
        secrets_to_redact: Vec<String>,
    ) -> Result<(), ExecutorError> {
        let mut cancel = self.0.cancel.subscribe();
        let mut live = self.0.live.lock().await;
        if self.0.closing.load(Ordering::Acquire) || cancel.has_changed().unwrap_or(true) {
            let err = ExecutorError::new(StatusCode::CONFLICT, "cancelled");
            self.set_error(&err.code);
            return Err(err);
        }
        self.refresh_locked(&mut live);
        if live.is_some() {
            let err = ExecutorError::new(StatusCode::CONFLICT, "already_running");
            self.set_error(&err.code);
            return Err(err);
        }

        let Some(binary) = self.binary_path() else {
            let err = ExecutorError::new(StatusCode::SERVICE_UNAVAILABLE, "engine_unavailable");
            self.set_error(&err.code);
            return Err(err);
        };

        let (mut ready_rx, ready_writer) =
            open_nonblocking_pipe().map_err(|_| self.fail_unavailable())?;
        let (out_rx, out_writer) =
            open_nonblocking_pipe().map_err(|_| self.fail_unavailable())?;
        let err_writer = out_writer
            .try_clone()
            .map_err(|_| self.fail_unavailable())?;
        let ready_fd: RawFd = ready_writer.as_raw_fd();

        let mut cmd = Command::new(&binary);
        cmd.arg("--config")
            .arg(config_path)
            .arg("--ready-fd")
            .arg(ready_fd.to_string())
            .arg("--stats-sock")
            .arg(stats_sock_path)
            .kill_on_drop(true)
            .env_clear()
            .env("AWGM_RUN_DIR", &self.0.run_dir)
            .env("TMPDIR", &self.0.run_dir)
            .stdin(Stdio::null())
            .stdout(out_writer)
            .stderr(err_writer);

        // SAFETY: между fork и exec вызывается только async-signal-safe `libc::fcntl`,
        // снимая `FD_CLOEXEC` с унаследованного конца записи `--ready-fd` только в дочернем процессе.
        unsafe {
            cmd.pre_exec(move || {
                let flags = libc::fcntl(ready_fd, libc::F_GETFD);
                if flags < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::fcntl(ready_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(_) => return Err(self.fail_unavailable()),
        };
        // Закрываем родительские копии записывающих концов обеих труб сразу после spawn,
        // чтобы ранний выход дочернего процесса немедленно давал EOF без ожидания таймаута.
        drop(ready_writer);
        drop(cmd);

        let captured_error: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(None));
        let log_task = spawn_log_forwarder(out_rx, Arc::clone(&captured_error), secrets_to_redact);

        let wait_result = tokio::select! {
            biased;
            _ = cancel.changed() => Err(ExecutorError::new(StatusCode::CONFLICT, "cancelled")),
            res = timeout(READY_TIMEOUT, wait_ready_byte(&mut ready_rx, &mut child)) => match res {
                Ok(Ok(())) => Ok(()),
                Ok(Err(fallback_code)) => Err(ExecutorError::new(StatusCode::INTERNAL_SERVER_ERROR, fallback_code)),
                Err(_) => Err(ExecutorError::new(StatusCode::GATEWAY_TIMEOUT, "start_timeout")),
            }
        };

        match wait_result {
            Ok(()) => {
                self.clear_error();
                *live = Some(Live {
                    child,
                    direct,
                    raw,
                    captured_error,
                    log_task: Some(log_task),
                });
                Ok(())
            }
            Err(mut err) => {
                terminate_child(child).await;
                let _ = timeout(Duration::from_millis(200), log_task).await;
                if err.code == "start_failed"
                    && let Some(reported) = take_captured_error(&captured_error)
                {
                    err.code = reported;
                }
                self.set_error(&err.code);
                Err(err)
            }
        }
    }

    /// Штатно останавливает исполнителя (`SIGTERM`, затем `SIGKILL` после `STOP_GRACE`).
    pub async fn stop(&self) {
        self.0.cancel.send_replace(());
        let mut live = self.0.live.lock().await;
        if let Some(mut running) = live.take() {
            terminate_child(running.child).await;
            if let Some(task) = running.log_task.take() {
                let _ = timeout(Duration::from_millis(200), task).await;
            }
        }
        self.clear_error();
    }

    /// Останавливает исполнителя при завершении модуля и запрещает новые запуски.
    pub async fn shutdown(&self) {
        self.0.closing.store(true, Ordering::Release);
        self.stop().await;
    }

    /// Read-only снимок состояния исполнителя для `GET /api/m/telegram/engines` и `StateResponse`.
    pub async fn status(&self) -> Value {
        let available = self.available();
        let entry = if let Ok(mut live) = self.0.live.try_lock() {
            self.refresh_locked(&mut live);
            let error = self.error_snapshot();
            let info = live.as_ref().map(|running| {
                json!({
                    "direct": running.direct,
                    "raw": running.raw,
                })
            });
            json!({
                "available": available,
                "running": live.is_some(),
                "info": info,
                "saved": false,
                "enabled": false,
                "error": error,
            })
        } else {
            let error = self.error_snapshot();
            json!({
                "available": available,
                "busy": true,
                "saved": false,
                "enabled": false,
                "error": error,
            })
        };
        json!({ "mtproto": entry })
    }

    /// Read-only маршрут `GET /api/m/telegram/engines` (мутации исполнителя запрещены напрямую).
    pub fn routes<S: Clone + Send + Sync + 'static>(&self) -> Router<S> {
        Router::new()
            .route(
                "/api/m/telegram/engines",
                get(|State(exec): State<MtprotoExecutor>| async move { Json(exec.status().await) }),
            )
            .with_state(self.clone())
    }

    fn refresh_locked(&self, live: &mut Option<Live>) {
        let exited = live
            .as_mut()
            .is_some_and(|running| !matches!(running.child.try_wait(), Ok(None)));
        if exited && let Some(running) = live.take() {
            if let Some(reported) = take_captured_error(&running.captured_error) {
                self.set_error(&reported);
            }
            if let Some(task) = running.log_task {
                task.abort();
            }
        }
    }

    fn fail_unavailable(&self) -> ExecutorError {
        let err = ExecutorError::new(StatusCode::SERVICE_UNAVAILABLE, "engine_unavailable");
        self.set_error(&err.code);
        err
    }

    fn set_error(&self, code: &str) {
        *self
            .0
            .error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(code.to_owned());
    }

    fn clear_error(&self) {
        *self
            .0
            .error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    fn error_snapshot(&self) -> Option<String> {
        self.0
            .error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

fn open_nonblocking_pipe() -> std::io::Result<(PipeReceiver, std::io::PipeWriter)> {
    let (reader, writer) = std::io::pipe()?;
    let reader_fd: OwnedFd = reader.into();
    let raw = reader_fd.as_raw_fd();
    // SAFETY: `reader_fd` — валидный открытый дескриптор чтения канала;
    // перевод в `O_NONBLOCK` безопасен до передачи в `tokio::net::unix::pipe::Receiver`.
    unsafe {
        let flags = libc::fcntl(raw, libc::F_GETFL);
        if flags < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if libc::fcntl(raw, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    let rx = PipeReceiver::from_owned_fd(reader_fd)?;
    Ok((rx, writer))
}

async fn wait_ready_byte(rx: &mut PipeReceiver, child: &mut Child) -> Result<(), &'static str> {
    let mut buf = [0u8; 2];
    let n = rx.read(&mut buf).await.map_err(|_| "start_failed")?;
    if n != 1 || (buf[0] != b'1' && buf[0] != 1) {
        return Err("start_failed");
    }
    if !matches!(child.try_wait(), Ok(None)) {
        return Err("start_failed");
    }
    Ok(())
}

async fn terminate_child(mut child: Child) {
    if let Some(pid) = child.id() {
        // SAFETY: `pid` принадлежит ещё не собранному `Child`; сигнал `SIGTERM` не обращается к памяти.
        let _ = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    }
    if !matches!(timeout(STOP_GRACE, child.wait()).await, Ok(Ok(_))) {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}

fn spawn_log_forwarder(
    rx: PipeReceiver,
    captured_error: Arc<StdMutex<Option<String>>>,
    secrets_to_redact: Vec<String>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut reader = BufReader::new(rx);
        let mut buf = Vec::with_capacity(256);
        loop {
            buf.clear();
            let read = (&mut reader)
                .take((MAX_LOG_LINE_BYTES + 1) as u64)
                .read_until(b'\n', &mut buf)
                .await;
            match read {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    while matches!(buf.last(), Some(b'\n' | b'\r')) {
                        buf.pop();
                    }
                    if buf.is_empty() {
                        continue;
                    }
                    let raw = String::from_utf8_lossy(&buf);
                    let sanitized = redact_line(&raw, &secrets_to_redact);
                    if let Some(code) = parse_error_code_line(&sanitized) {
                        *captured_error
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Some(code.to_owned());
                    }
                    log::info(format_args!("mtproto: {sanitized}"));
                }
            }
        }
    })
}

fn take_captured_error(slot: &Arc<StdMutex<Option<String>>>) -> Option<String> {
    slot.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

fn parse_error_code_line(line: &str) -> Option<&str> {
    let code = line.trim().strip_prefix("error=")?;
    let code = code.split_whitespace().next()?;
    let valid = !code.is_empty()
        && code.len() <= 64
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_');
    valid.then_some(code)
}

fn redact_line(line: &str, secrets: &[String]) -> String {
    let mut out = line.to_owned();
    for secret in secrets {
        if secret.is_empty() {
            continue;
        }
        out = replace_ascii_case_insensitive(&out, secret, "[REDACTED]");
    }
    out
}

fn replace_ascii_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() || haystack.len() < needle.len() {
        return haystack.to_owned();
    }
    let hay = haystack.as_bytes();
    let ned = needle.as_bytes();
    let mut result = String::with_capacity(haystack.len());
    let mut i = 0;
    while i < hay.len() {
        if i + ned.len() <= hay.len()
            && hay[i..i + ned.len()].eq_ignore_ascii_case(ned)
        {
            result.push_str(replacement);
            i += ned.len();
        } else {
            let ch = haystack[i..].chars().next().expect("валидная граница UTF-8");
            result.push(ch);
            i += ch.len_utf8();
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_devkit::TmpDir;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn write_script(dir: &Path, body: &str) -> PathBuf {
        let bin_dir = dir.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let path = bin_dir.join("awgm-mtproto");
        fs::write(&path, format!("#!/usr/bin/python3\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn write_config(run_dir: &Path) -> PathBuf {
        fs::create_dir_all(run_dir).unwrap();
        let cfg = run_dir.join("mtproto-runtime.json");
        fs::write(&cfg, b"{}").unwrap();
        fs::set_permissions(&cfg, fs::Permissions::from_mode(0o600)).unwrap();
        cfg
    }

    // MODULES.md §3: отсутствие бинаря, симлинк или отсутствие +x дают available=false и 503.
    #[tokio::test]
    async fn absent_symlink_or_non_executable_is_unavailable() {
        let d = TmpDir::new("exec-avail");
        let run = d.join("run");
        let cfg = write_config(&run);
        let stats = run.join("mtproto-stats.sock");
        let exec = MtprotoExecutor::new(&d, &run);

        assert!(!exec.available());
        let err = exec
            .start(&cfg, &stats, None, Some("127.0.0.1:2398".into()), vec![])
            .await
            .unwrap_err();
        assert_eq!(err.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(err.code, "engine_unavailable");

        // Симлинк вместо обычного файла отвергается.
        let real = d.join("real-bin");
        fs::write(&real, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o755)).unwrap();
        fs::create_dir_all(d.join("bin")).unwrap();
        symlink(&real, d.join("bin/awgm-mtproto")).unwrap();
        assert!(!exec.available());
        fs::remove_file(d.join("bin/awgm-mtproto")).unwrap();

        // Обычный файл без бита +x отвергается.
        let bin = d.join("bin/awgm-mtproto");
        fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!exec.available());
    }

    // MODULES.md §3, §4, §8: передаются --config, --ready-fd, --stats-sock; байт '1' подтверждает
    // готовность; секреты редактируются в пересылаемых логах; SIGTERM завершает процесс чисто.
    #[tokio::test]
    async fn ready_fd_start_redacts_logs_and_stops_on_sigterm() {
        let d = TmpDir::new("exec-ok");
        let run = d.join("run");
        let cfg = write_config(&run);
        let stats = run.join("mtproto-stats.sock");
        let secret = "aabbccddeeff00112233445566778899";

        write_script(
            &d,
            &format!(
                r#"
import os, select, signal, sys
cfg = rfd = ssock = None
i = 1
while i < len(sys.argv):
    a = sys.argv[i]
    if a == "--config" and i + 1 < len(sys.argv):
        cfg = sys.argv[i + 1]; i += 2
    elif a == "--ready-fd" and i + 1 < len(sys.argv):
        rfd = int(sys.argv[i + 1]); i += 2
    elif a == "--stats-sock" and i + 1 < len(sys.argv):
        ssock = sys.argv[i + 1]; i += 2
    else:
        i += 1
if not cfg or not os.path.isfile(cfg) or rfd is None or not ssock:
    sys.stderr.write("error=invalid_config\n"); sys.stderr.flush(); sys.exit(2)
sys.stderr.write("leaked {secret} upper AABBCCDDEEFF00112233445566778899\n")
sys.stderr.flush()
r, w = os.pipe()
def on_term(_s, _f):
    try: os.write(w, b"x")
    except OSError: pass
signal.signal(signal.SIGTERM, on_term)
os.write(rfd, b"1")
os.close(rfd)
select.select([r], [], [], 60.0)
sys.exit(0)
"#
            ),
        );

        awgm_proto::log::take_lines();
        let exec = MtprotoExecutor::new(&d, &run);
        assert!(exec.available());
        exec.start(
            &cfg,
            &stats,
            Some("127.0.0.1:18443".into()),
            Some("127.0.0.1:12398".into()),
            vec![secret.to_owned()],
        )
        .await
        .expect("запуск по --ready-fd должен пройти");

        assert!(exec.is_running().await);
        let st = exec.status().await;
        assert_eq!(st["mtproto"]["available"], json!(true));
        assert_eq!(st["mtproto"]["running"], json!(true));
        assert_eq!(st["mtproto"]["info"]["direct"], json!("127.0.0.1:18443"));
        assert_eq!(st["mtproto"]["info"]["raw"], json!("127.0.0.1:12398"));
        assert!(st["mtproto"]["error"].is_null());

        exec.stop().await;
        assert!(!exec.is_running().await);
        let lines = awgm_proto::log::take_lines();
        assert!(
            lines.iter().any(|l| l.contains("I mtproto: leaked [REDACTED] upper [REDACTED]")),
            "{lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.to_ascii_lowercase().contains(secret)),
            "секрет не должен попасть в журнал: {lines:?}"
        );
    }

    // MODULES.md §3: закрытие --ready-fd без байта или неверный байт '0' — отказ, код ошибки из stderr сохраняется.
    #[tokio::test]
    async fn ready_fd_rejects_eof_and_wrong_byte_and_captures_error_code() {
        let d = TmpDir::new("exec-fail");
        let run = d.join("run");
        let cfg = write_config(&run);
        let stats = run.join("mtproto-stats.sock");
        let exec = MtprotoExecutor::new(&d, &run);

        write_script(
            &d,
            r#"
import sys
sys.stderr.write("error=bind_direct_failed\n")
sys.stderr.flush()
sys.exit(1)
"#,
        );
        let err = exec
            .start(&cfg, &stats, Some("127.0.0.1:18443".into()), None, vec![])
            .await
            .unwrap_err();
        assert_eq!(err.code, "bind_direct_failed");
        assert!(!exec.is_running().await);
        assert_eq!(exec.status().await["mtproto"]["error"], json!("bind_direct_failed"));

        write_script(
            &d,
            r#"
import os, sys
rfd = None
i = 1
while i < len(sys.argv):
    if sys.argv[i] == "--ready-fd" and i + 1 < len(sys.argv):
        rfd = int(sys.argv[i + 1]); i += 2
    else:
        i += 1
if rfd is not None:
    os.write(rfd, b"0")
    os.close(rfd)
sys.exit(1)
"#,
        );
        let err2 = exec
            .start(&cfg, &stats, Some("127.0.0.1:18443".into()), None, vec![])
            .await
            .unwrap_err();
        assert_eq!(err2.code, "start_failed");
        assert!(!exec.is_running().await);
    }
}
