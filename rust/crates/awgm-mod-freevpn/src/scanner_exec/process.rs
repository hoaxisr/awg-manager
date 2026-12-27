//! Процесс `awgm-warpscout`: запуск, построчный вывод, снятие.

use super::*;

#[cfg(unix)]
// SAFETY: стандартная системная функция POSIX kill(2) из libc.
unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

#[cfg(unix)]
const SIGTERM: i32 = 15;

#[cfg(unix)]
fn signal_child_sigterm(pid: u32) {
    let Ok(pid_i32) = i32::try_from(pid) else {
        return;
    };
    if pid_i32 <= 1 {
        return;
    }
    // SAFETY: kill(2) не обращается к памяти процесса; положительный pid_i32 > 1 адресует
    // только запущенный нами дочерний процесс awgm-warpscout (в той же группе процессов модуля).
    unsafe {
        let _ = kill(pid_i32, SIGTERM);
    }
}

/// Исход одного запуска процесса `awgm-warpscout`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessOutcome {
    Completed,
    Cancelled,
}

enum LineRead {
    Eof,
    Line,
    TooLong,
}

/// Читает одну строку из `stdout` с жёстким потолком `max_bytes` (B22).
async fn read_bounded_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<LineRead> {
    buf.clear();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return if buf.is_empty() {
                Ok(LineRead::Eof)
            } else {
                Ok(LineRead::Line)
            };
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let chunk = &available[..pos];
            let line_len = if chunk.last() == Some(&b'\r') {
                chunk.len() - 1
            } else {
                chunk.len()
            };
            let too_long = buf.len().saturating_add(line_len) > max_bytes;
            if !too_long {
                buf.extend_from_slice(&chunk[..line_len]);
            }
            reader.consume(pos + 1);
            return if too_long {
                Ok(LineRead::TooLong)
            } else {
                Ok(LineRead::Line)
            };
        }
        let avail_len = available.len();
        if buf.len().saturating_add(avail_len) > max_bytes {
            reader.consume(avail_len);
            return Ok(LineRead::TooLong);
        }
        buf.extend_from_slice(available);
        reader.consume(avail_len);
    }
}

/// Вычищает список секретов из диагностики процесса (от длинных к коротким) и ограничивает длину.
pub(crate) fn redact_secrets_list(raw: &str, secrets: &[&str]) -> String {
    let mut ordered: Vec<&str> = secrets
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    ordered.sort_by_key(|s| std::cmp::Reverse(s.len()));
    ordered.dedup();
    let mut out = raw.to_owned();
    for s in ordered {
        out = out.replace(s, "<redacted>");
    }
    bound_scan_error(&out)
}

/// Удаляет возможное попадание секретов из диагностики процесса.
fn redact_secrets(raw: &str, private_key: &str, preshared_key: &str) -> String {
    redact_secrets_list(raw, &[private_key, preshared_key])
}

/// Мягко останавливает дочерний `awgm-warpscout` (`SIGTERM` -> ожидание `kill_grace` -> `SIGKILL`)
/// и гарантированно дожидается завершения без зомби (B23).
async fn terminate_and_reap(child: &mut Child, kill_grace: Duration) {
    let pid = child.id();
    #[cfg(unix)]
    if let Some(pid) = pid {
        signal_child_sigterm(pid);
    }
    #[cfg(not(unix))]
    let _ = pid;

    if !matches!(timeout(kill_grace, child.wait()).await, Ok(Ok(_))) {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}

/// Запускает один процесс `awgm-warpscout` в группе процессов модуля (без `process_group(0)`):
/// - пустой `argv`, `env_clear()`, конфигурация и `private_key` строго в `stdin` JSON;
/// - `stdout` читается построчно (потолок 1 MiB/строка), `stderr` ограничен 2 KiB;
/// - отмена через `cancel_rx` или истечение `hard_deadline` останавливает процесс по B23.
pub async fn run_warpscout_process<F>(
    binary: &Path,
    params: &ScanParams,
    cancel_rx: &mut watch::Receiver<bool>,
    hard_deadline: Instant,
    kill_grace: Duration,
    mut on_event: F,
) -> Result<ProcessOutcome, FreeVpnError>
where
    F: FnMut(EngineEvent),
{
    if *cancel_rx.borrow() {
        return Ok(ProcessOutcome::Cancelled);
    }

    let mut payload = serde_json::to_vec(params)
        .map_err(|e| FreeVpnError::InvalidInput(format!("сериализация параметров сканера: {e}")))?;
    let mut priv_guard = params.private_key.clone();
    let mut psk_guard = params.preshared_key.clone();

    let mut cmd = Command::new(binary);
    cmd.env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            payload.zeroize();
            priv_guard.zeroize();
            psk_guard.zeroize();
            return Err(FreeVpnError::Upstream(format!(
                "не удалось запустить сканер: {}",
                e.kind()
            )));
        }
    };

    let (Some(mut stdin), Some(stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        payload.zeroize();
        priv_guard.zeroize();
        psk_guard.zeroize();
        terminate_and_reap(&mut child, kill_grace).await;
        return Err(FreeVpnError::Upstream(
            "каналы ввода-вывода сканера недоступны".to_owned(),
        ));
    };

    let stdin_task = tokio::spawn(async move {
        let res = async {
            stdin.write_all(&payload).await?;
            stdin.flush().await
        }
        .await;
        drop(stdin);
        payload.zeroize();
        res
    });

    let stderr_task = tokio::spawn(async move {
        let mut limited = LimitedStderr::default();
        let mut chunk = [0u8; 2048];
        loop {
            match stderr.read(&mut chunk).await {
                Ok(0) => break,
                Ok(n) => limited.push(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        limited
    });

    let mut stdout_reader = BufReader::with_capacity(8192, stdout);
    let mut line_buf = Vec::with_capacity(1024);
    let mut fatal_error: Option<String> = None;
    let mut read_error: Option<FreeVpnError> = None;
    let mut cancelled = false;
    let mut timed_out = false;

    loop {
        if *cancel_rx.borrow() {
            cancelled = true;
            break;
        }
        let sleep = tokio::time::sleep_until(hard_deadline);
        tokio::pin!(sleep);
        tokio::select! {
            biased;
            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow() {
                    cancelled = true;
                    break;
                }
            }
            () = &mut sleep => {
                timed_out = true;
                break;
            }
            res = read_bounded_line(&mut stdout_reader, &mut line_buf, MAX_ENGINE_LINE_BYTES) => {
                match res {
                    Ok(LineRead::Eof) => break,
                    Ok(LineRead::TooLong) => {
                        read_error = Some(FreeVpnError::Upstream(format!(
                            "строка вывода сканера превышает предел {MAX_ENGINE_LINE_BYTES} байт"
                        )));
                        break;
                    }
                    Ok(LineRead::Line) => {
                        let line_str = String::from_utf8_lossy(&line_buf);
                        match parse_engine_event_line(&line_str) {
                            Ok(Some(mut ev)) => {
                                if !ev.message.is_empty() {
                                    ev.message =
                                        redact_secrets(&ev.message, &priv_guard, &psk_guard);
                                }
                                if !ev.reason.is_empty() {
                                    ev.reason = redact_secrets(&ev.reason, &priv_guard, &psk_guard);
                                }
                                if ev.kind == "error" && !ev.message.trim().is_empty() {
                                    fatal_error = Some(ev.message.clone());
                                }
                                on_event(ev);
                            }
                            Ok(None) => {}
                            Err(e) => {
                                read_error = Some(e);
                                break;
                            }
                        }
                    }
                    Err(e) => {
                        read_error = Some(FreeVpnError::Upstream(format!(
                            "ошибка чтения вывода сканера: {}",
                            e.kind()
                        )));
                        break;
                    }
                }
            }
        }
    }

    drop(stdout_reader);

    let exit_status = if cancelled || timed_out || read_error.is_some() {
        terminate_and_reap(&mut child, kill_grace).await;
        None
    } else {
        let wait_sleep = tokio::time::sleep_until(hard_deadline);
        tokio::pin!(wait_sleep);
        tokio::select! {
            biased;
            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow() {
                    cancelled = true;
                }
                terminate_and_reap(&mut child, kill_grace).await;
                None
            }
            () = &mut wait_sleep => {
                timed_out = true;
                terminate_and_reap(&mut child, kill_grace).await;
                None
            }
            res = child.wait() => res.ok(),
        }
    };

    let _ = stdin_task.await;
    let stderr_collected = stderr_task.await.unwrap_or_default();

    let result = if cancelled || *cancel_rx.borrow() {
        Ok(ProcessOutcome::Cancelled)
    } else if timed_out {
        Err(FreeVpnError::Upstream(
            "сканер не завершился за отведённое время и был остановлен".to_owned(),
        ))
    } else if let Some(err) = read_error {
        Err(err)
    } else if let Some(msg) = fatal_error {
        Err(FreeVpnError::Upstream(msg))
    } else if let Some(status) = exit_status {
        if status.success() {
            Ok(ProcessOutcome::Completed)
        } else {
            let stderr_msg =
                redact_secrets(&stderr_collected.as_str_lossy(), &priv_guard, &psk_guard);
            let detail = match status.code() {
                Some(code) if !stderr_msg.is_empty() => {
                    format!("сканер завершился с кодом {code}: {stderr_msg}")
                }
                Some(code) => format!("сканер завершился с кодом {code}"),
                None if !stderr_msg.is_empty() => {
                    format!("сканер прерван сигналом: {stderr_msg}")
                }
                None => "сканер прерван сигналом".to_owned(),
            };
            Err(FreeVpnError::Upstream(detail))
        }
    } else {
        Err(FreeVpnError::Upstream(
            "не удалось дождаться завершения сканера".to_owned(),
        ))
    };

    priv_guard.zeroize();
    psk_guard.zeroize();
    result
}
