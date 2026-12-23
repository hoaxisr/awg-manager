//! Исполнитель и рантайм реального сканера `awgm-warpscout`:
//! - детекция фиксированного бинаря `AWGM_MODULE_DIR/bin/awgm-warpscout`;
//! - запуск процесса без аргументов и без секретов в `argv`/`env`, передача `ScanParams`
//!   строго через `stdin` JSON с затиранием буфера;
//! - потоковое чтение JSONL `stdout` с жёстким лимитом 1 MiB на строку и `stderr` до 2 KiB;
//! - отмена и дедлайн через `SIGTERM` -> ожидание до 3 с -> `SIGKILL` всей группы процессов;
//! - оркестрация `scan` (включая адаптивный подбор маски) и `find-junk` без фонового демона.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex as AsyncMutex, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};
use zeroize::Zeroize;

use crate::api::St;
use crate::error::FreeVpnError;
use crate::log;
use crate::runtime;
use crate::scanner::{
    ADAPTIVE_CANDIDATES, EngineAwg, EngineEvent, FindJunkCoordinator, FindJunkRequest,
    FindJunkStatus, JunkAttempt, LimitedStderr, MAX_ENGINE_LINE_BYTES, MAX_SCAN_IFNAME_LEN,
    NESTED_SIGNATURE_MAX, ScanCoordinator, ScanParams, ScanRequest, ScanStatus, adaptive_budget_ms,
    bound_scan_error, build_sample_endpoints, build_scan_params_for_route, find_junk_deadline_ms,
    generate_find_junk_candidate, is_usable_junk_attempt, merge_preserved_awg3,
    normalize_find_junk_request, parse_engine_event_line, preserve_awg3_flags,
    resolve_find_junk_domains, resolve_scan_iface, scanner_binary_path,
    select_scan_account_for_route,
};
use crate::warp::{
    AwgParams, Filters, Protocol, TunnelRef, WarpAccount, fit_signature, normalize_filters,
    preset_domains, signature_hex, valid_endpoint, validate_override_awg,
};

/// Штатное ожидание мягкой остановки `awgm-warpscout` после `SIGTERM` перед `SIGKILL` (B23).
pub const DEFAULT_KILL_GRACE: Duration = Duration::from_secs(3);

/// Запас поверх `deadline_ms` сканера для жёсткой страховки зависшего процесса (B23).
const HARD_DEADLINE_GRACE: Duration = Duration::from_secs(5);

/// Минимальный интервал публикации потоковых обновлений `progress` в шину ядра.
const STREAM_PROGRESS_THROTTLE: Duration = Duration::from_millis(500);

const ADAPTIVE_MIN_TRIAL_MS: u32 = 2500;
const ADAPTIVE_CANDIDATES_PER_SEC: u32 = 20;
const ADAPTIVE_MIN_CANDIDATES: u32 = 50;

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
    #[cfg(target_os = "linux")]
    fn geteuid() -> u32;
    #[cfg(target_os = "linux")]
    fn getppid() -> i32;
}

#[cfg(unix)]
const SIGTERM: i32 = 15;
#[cfg(unix)]
const SIGKILL: i32 = 9;

/// Имя файла учёта владения запущенного процесса `awgm-warpscout` внутри `AWGM_RUN_DIR` (tmpfs).
pub const WARPSCOUT_PID_FILE: &str = "warpscout.pid";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PidOwnership {
    pid: u32,
    starttime: u64,
    exe: String,
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProcStat {
    state: char,
    pgrp: i32,
    starttime: u64,
}

#[cfg(target_os = "linux")]
fn parse_proc_stat_str(raw: &str) -> Option<ProcStat> {
    let close = raw.rfind(')')?;
    let rest = raw.get(close + 1..)?.trim();
    let mut fields = rest.split_ascii_whitespace();
    let state = fields.next()?.chars().next()?;
    let _ppid: i32 = fields.next()?.parse().ok()?;
    let pgrp: i32 = fields.next()?.parse().ok()?;
    // После ')' индекс 0=state(3), 1=ppid(4), 2=pgrp(5), ..., 19=starttime(22).
    let starttime: u64 = fields.nth(16)?.parse().ok()?;
    Some(ProcStat {
        state,
        pgrp,
        starttime,
    })
}

#[cfg(target_os = "linux")]
fn read_proc_stat(pid: u32) -> Option<ProcStat> {
    let raw = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_proc_stat_str(&raw)
}

#[cfg(target_os = "linux")]
fn read_proc_uid(pid: u32) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(format!("/proc/{pid}"))
        .ok()
        .map(|m| m.uid())
}

#[cfg(target_os = "linux")]
fn current_euid() -> u32 {
    // SAFETY: geteuid(2) не принимает указателей и всегда возвращает корректный uid_t.
    unsafe { geteuid() }
}

#[cfg(target_os = "linux")]
fn current_ppid() -> i32 {
    // SAFETY: getppid(2) не принимает указателей и всегда возвращает корректный pid_t.
    unsafe { getppid() }
}

#[cfg(target_os = "linux")]
fn expected_scanner_exe(module_dir: &Path) -> Option<PathBuf> {
    if module_dir.as_os_str().is_empty() {
        return None;
    }
    let canon_mod = std::fs::canonicalize(module_dir).ok()?;
    let bin_dir = canon_mod.join("bin");
    if let Ok(meta) = bin_dir.symlink_metadata()
        && (meta.file_type().is_symlink() || !meta.is_dir())
    {
        return None;
    }
    let candidate = bin_dir.join("awgm-warpscout");
    if let Ok(meta) = candidate.symlink_metadata()
        && (meta.file_type().is_symlink() || !meta.is_file())
    {
        return None;
    }
    Some(candidate)
}

#[cfg(target_os = "linux")]
fn strip_deleted_suffix(raw: &str) -> &str {
    raw.strip_suffix(" (deleted)").unwrap_or(raw)
}

#[cfg(target_os = "linux")]
fn is_shell_interpreter(arg0: &str) -> bool {
    let base = Path::new(arg0)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    matches!(base, "sh" | "dash" | "bash" | "ash")
}

#[cfg(target_os = "linux")]
fn process_matches_exe(pid: u32, expected_exe: &Path) -> bool {
    if let Ok(link) = std::fs::read_link(format!("/proc/{pid}/exe")) {
        let link_str = link.to_string_lossy();
        let cleaned = Path::new(strip_deleted_suffix(&link_str));
        if cleaned == expected_exe {
            return true;
        }
    }
    // Для скриптов с shebang (`#!/bin/sh`, например тестовый заглушечный awgm-warpscout)
    // `/proc/<pid>/exe` указывает на интерпретатор, а путь к файлу модуля лежит в cmdline.
    if let Ok(raw) = std::fs::read(format!("/proc/{pid}/cmdline")) {
        let mut parts = raw
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s));
        if let Some(arg0) = parts.next()
            && is_shell_interpreter(&arg0)
            && let Some(script_arg) = parts.find(|a| !a.starts_with('-'))
        {
            let cleaned = Path::new(strip_deleted_suffix(&script_arg));
            if cleaned == expected_exe {
                return true;
            }
            if let Ok(canon) = std::fs::canonicalize(cleaned)
                && canon == expected_exe
            {
                return true;
            }
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn is_same_live_process(pid: u32, expected_starttime: u64, expected_euid: u32) -> bool {
    let Some(uid) = read_proc_uid(pid) else {
        return false;
    };
    if uid != expected_euid {
        return false;
    }
    let Some(stat) = read_proc_stat(pid) else {
        return false;
    };
    stat.state != 'Z' && stat.starttime == expected_starttime
}

#[cfg(target_os = "linux")]
fn record_spawned_pid(run_dir: &Path, binary: &Path, pid: u32) -> Option<PidOwnership> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    if run_dir.as_os_str().is_empty() {
        return None;
    }
    let stat = read_proc_stat(pid)?;
    let exe = std::fs::canonicalize(binary).ok()?;
    if let Ok(meta) = run_dir.symlink_metadata() {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return None;
        }
    } else if std::fs::create_dir_all(run_dir).is_err() {
        return None;
    }
    let pid_path = run_dir.join(WARPSCOUT_PID_FILE);
    if let Ok(meta) = pid_path.symlink_metadata()
        && (meta.file_type().is_symlink() || !meta.is_file())
    {
        return None;
    }
    let record = PidOwnership {
        pid,
        starttime: stat.starttime,
        exe: exe.to_string_lossy().into_owned(),
    };
    let bytes = serde_json::to_vec(&record).ok()?;
    let tmp_path = run_dir.join(format!("{WARPSCOUT_PID_FILE}.tmp.{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp_path);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp_path)
        .ok()?;
    if f.write_all(&bytes).is_err() || f.sync_all().is_err() {
        let _ = std::fs::remove_file(&tmp_path);
        return None;
    }
    drop(f);
    if std::fs::rename(&tmp_path, &pid_path).is_err() {
        let _ = std::fs::remove_file(&tmp_path);
        return None;
    }
    Some(record)
}

#[cfg(target_os = "linux")]
fn clear_spawned_pid(run_dir: &Path, expected: &PidOwnership) {
    if run_dir.as_os_str().is_empty() {
        return;
    }
    let pid_path = run_dir.join(WARPSCOUT_PID_FILE);
    let Ok(meta) = pid_path.symlink_metadata() else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return;
    }
    if let Ok(raw) = std::fs::read(&pid_path)
        && let Ok(found) = serde_json::from_slice::<PidOwnership>(&raw)
        && found.pid == expected.pid
        && found.starttime == expected.starttime
    {
        let _ = std::fs::remove_file(&pid_path);
    }
}

#[cfg(target_os = "linux")]
async fn terminate_verified_orphan(
    pid: u32,
    pgrp: i32,
    expected_starttime: u64,
    expected_euid: u32,
    kill_grace: Duration,
) {
    let Ok(pid_i32) = i32::try_from(pid) else {
        return;
    };
    let target = if pgrp == pid_i32 { -pid_i32 } else { pid_i32 };
    // SAFETY: pid > 1, uid/starttime/exe/pgrp проверены до отправки сигнала;
    // отрицательный target используется строго при подтверждённом pgrp == pid.
    unsafe {
        let _ = kill(target, SIGTERM);
    }
    let deadline = Instant::now() + kill_grace;
    while Instant::now() < deadline {
        if !is_same_live_process(pid, expected_starttime, expected_euid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    if is_same_live_process(pid, expected_starttime, expected_euid) {
        // SAFETY: starttime и euid повторно подтверждены непосредственно перед SIGKILL,
        // что исключает поражение чужого процесса при повторном использовании PID.
        unsafe {
            let _ = kill(target, SIGKILL);
        }
    }
}

/// Завершает осиротевшие после аварийного падения процессы `awgm-warpscout` с проверкой владения
/// (B62, B65): проверяет UID, `pid != self/ppid`, `starttime` (защита от PID reuse), `pgrp == pid`
/// и точное совпадение пути `AWGM_MODULE_DIR/bin/awgm-warpscout` по `/proc/<pid>/exe` (или cmdline
/// интерпретатора для скриптов). Чужие процессы и симлинки не затрагиваются.
pub async fn cleanup_orphaned_scanners(
    module_dir: &Path,
    run_dir: &Path,
    kill_grace: Duration,
) -> usize {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (module_dir, run_dir, kill_grace);
        0
    }
    #[cfg(target_os = "linux")]
    {
        let self_pid = std::process::id();
        let self_ppid = current_ppid();
        let self_euid = current_euid();
        let expected_exe = expected_scanner_exe(module_dir);
        let mut cleaned_pids = BTreeSet::new();

        // 1. Явная запись владения в AWGM_RUN_DIR/warpscout.pid (защита от PID reuse через starttime).
        if !run_dir.as_os_str().is_empty() {
            let pid_path = run_dir.join(WARPSCOUT_PID_FILE);
            if let Ok(meta) = pid_path.symlink_metadata() {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    log::warn("файл warpscout.pid является симлинком или не обычным файлом — пропуск");
                } else {
                    if let Ok(raw) = std::fs::read(&pid_path)
                        && let Ok(rec) = serde_json::from_slice::<PidOwnership>(&raw)
                        && rec.pid > 1
                        && rec.pid != self_pid
                        && rec.pid as i32 != self_ppid
                        && let Some(ref exp) = expected_exe
                        && Path::new(&rec.exe) == exp
                        && read_proc_uid(rec.pid) == Some(self_euid)
                        && let Some(stat) = read_proc_stat(rec.pid)
                        && stat.state != 'Z'
                        && stat.starttime == rec.starttime
                        && process_matches_exe(rec.pid, exp)
                    {
                        terminate_verified_orphan(
                            rec.pid,
                            stat.pgrp,
                            stat.starttime,
                            self_euid,
                            kill_grace,
                        )
                        .await;
                        cleaned_pids.insert(rec.pid);
                    }
                    let _ = std::fs::remove_file(&pid_path);
                }
            }
        }

        // 2. Обход /proc/<pid>/exe для осиротевших процессов без pidfile (авария до записи / чистый tmpfs).
        if let Some(ref exp) = expected_exe
            && let Ok(entries) = std::fs::read_dir("/proc")
        {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(pid_str) = name.to_str() else {
                    continue;
                };
                let Ok(pid) = pid_str.parse::<u32>() else {
                    continue;
                };
                if pid <= 1
                    || pid == self_pid
                    || pid as i32 == self_ppid
                    || cleaned_pids.contains(&pid)
                {
                    continue;
                }
                if read_proc_uid(pid) != Some(self_euid) {
                    continue;
                }
                let Some(stat) = read_proc_stat(pid) else {
                    continue;
                };
                if stat.state == 'Z' || stat.pgrp != pid as i32 {
                    continue;
                }
                if !process_matches_exe(pid, exp) {
                    continue;
                }
                terminate_verified_orphan(pid, stat.pgrp, stat.starttime, self_euid, kill_grace)
                    .await;
                cleaned_pids.insert(pid);
            }
        }

        cleaned_pids.len()
    }
}

#[cfg(unix)]
fn signal_process_group(pid: u32, sig: i32) {
    let Ok(pid) = i32::try_from(pid) else {
        return;
    };
    // SAFETY: kill(2) не работает с памятью процесса; отрицательный pid адресует
    // исключительно группу процессов, созданную для дочернего awgm-warpscout через `process_group(0)`.
    unsafe {
        let _ = kill(-pid, sig);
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

/// Читает одну строку из `stdout` с жёстким потолком `max_bytes`, исключая неограниченное
/// накопление в памяти при потоке без перевода строки (B22).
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

/// Убирает случайное попадание секретов `private_key`/`preshared_key` из диагностики процесса.
fn redact_secrets(raw: &str, private_key: &str, preshared_key: &str) -> String {
    let mut out = raw.to_owned();
    if !private_key.is_empty() {
        out = out.replace(private_key, "<redacted>");
    }
    if !preshared_key.is_empty() {
        out = out.replace(preshared_key, "<redacted>");
    }
    bound_scan_error(&out)
}

/// Мягко останавливает процесс (`SIGTERM` группе процессов -> ожидание `kill_grace` -> `SIGKILL`)
/// и гарантированно дожидается его завершения (без зомби, B23).
async fn terminate_and_reap(child: &mut Child, kill_grace: Duration) {
    let pid = child.id();
    #[cfg(unix)]
    if let Some(pid) = pid {
        signal_process_group(pid, SIGTERM);
    }
    #[cfg(not(unix))]
    let _ = pid;

    if !matches!(timeout(kill_grace, child.wait()).await, Ok(Ok(_))) {
        #[cfg(unix)]
        if let Some(pid) = pid {
            signal_process_group(pid, SIGKILL);
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}

/// Запускает один реальный процесс `awgm-warpscout`:
/// - `argv` пустой, `env_clear()`, конфигурация и `private_key` передаются строго в `stdin` JSON;
/// - `stdout` разбирается построчно как JSONL (потолок 1 MiB/строка), `stderr` ограничен 2 KiB;
/// - отмена через `cancel_rx` или истечение `hard_deadline` останавливает процесс по B23.
pub async fn run_warpscout_process<F>(
    binary: &Path,
    params: &ScanParams,
    cancel_rx: &mut watch::Receiver<bool>,
    hard_deadline: Instant,
    kill_grace: Duration,
    on_event: F,
) -> Result<ProcessOutcome, FreeVpnError>
where
    F: FnMut(EngineEvent),
{
    run_warpscout_process_tracked(binary, None, params, cancel_rx, hard_deadline, kill_grace, on_event)
        .await
}

async fn run_warpscout_process_tracked<F>(
    binary: &Path,
    run_dir: Option<&Path>,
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
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            payload.zeroize();
            priv_guard.zeroize();
            psk_guard.zeroize();
            return Err(FreeVpnError::Upstream(format!(
                "не удалось запустить awgm-warpscout: {}",
                e.kind()
            )));
        }
    };

    #[cfg(target_os = "linux")]
    let pid_ownership = run_dir
        .zip(child.id())
        .and_then(|(dir, pid)| record_spawned_pid(dir, binary, pid));
    #[cfg(not(target_os = "linux"))]
    let _ = run_dir;

    let (Some(mut stdin), Some(stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        payload.zeroize();
        priv_guard.zeroize();
        psk_guard.zeroize();
        terminate_and_reap(&mut child, kill_grace).await;
        #[cfg(target_os = "linux")]
        if let (Some(dir), Some(rec)) = (run_dir, &pid_ownership) {
            clear_spawned_pid(dir, rec);
        }
        return Err(FreeVpnError::Upstream(
            "каналы ввода-вывода awgm-warpscout недоступны".to_owned(),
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
                            Ok(Some(ev)) => {
                                if ev.kind == "error" && !ev.message.trim().is_empty() {
                                    fatal_error = Some(redact_secrets(
                                        &ev.message,
                                        &priv_guard,
                                        &psk_guard,
                                    ));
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
    #[cfg(target_os = "linux")]
    if let (Some(dir), Some(rec)) = (run_dir, &pid_ownership) {
        clear_spawned_pid(dir, rec);
    }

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
            let stderr_msg = redact_secrets(&stderr_collected.as_str_lossy(), &priv_guard, &psk_guard);
            let detail = match status.code() {
                Some(code) if !stderr_msg.is_empty() => {
                    format!("awgm-warpscout завершился с кодом {code}: {stderr_msg}")
                }
                Some(code) => format!("awgm-warpscout завершился с кодом {code}"),
                None if !stderr_msg.is_empty() => {
                    format!("awgm-warpscout прерван сигналом: {stderr_msg}")
                }
                None => "awgm-warpscout прерван сигналом".to_owned(),
            };
            Err(FreeVpnError::Upstream(detail))
        }
    } else {
        Err(FreeVpnError::Upstream(
            "не удалось дождаться завершения awgm-warpscout".to_owned(),
        ))
    };

    priv_guard.zeroize();
    psk_guard.zeroize();
    result
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveKind {
    Scan(u64),
    FindJunk(u64),
}

struct ActiveTask {
    kind: ActiveKind,
    handle: JoinHandle<()>,
}

#[derive(Default)]
struct ScannerInner {
    scan: ScanCoordinator,
    find_junk: FindJunkCoordinator,
    active_kind: Option<ActiveKind>,
    active_cancel: Option<watch::Sender<bool>>,
    active_find_junk_key: Option<String>,
    closing: bool,
}

/// Живой рантайм сканера `awgm-warpscout` и `find-junk` без фонового демона опроса.
#[derive(Clone)]
pub struct ScannerRuntime {
    module_dir: PathBuf,
    run_dir: PathBuf,
    kill_grace: Duration,
    inner: Arc<StdMutex<ScannerInner>>,
    task: Arc<AsyncMutex<Option<ActiveTask>>>,
}

impl ScannerRuntime {
    pub fn new(module_dir: PathBuf) -> Self {
        Self::with_dirs(module_dir, PathBuf::new(), DEFAULT_KILL_GRACE)
    }

    pub fn with_kill_grace(module_dir: PathBuf, kill_grace: Duration) -> Self {
        Self::with_dirs(module_dir, PathBuf::new(), kill_grace)
    }

    pub fn with_dirs(module_dir: PathBuf, run_dir: PathBuf, kill_grace: Duration) -> Self {
        Self {
            module_dir,
            run_dir,
            kill_grace,
            inner: Arc::new(StdMutex::new(ScannerInner::default())),
            task: Arc::new(AsyncMutex::new(None)),
        }
    }

    /// B62/B65: завершает осиротевшие после аварии процессы `awgm-warpscout` с проверкой владения.
    pub async fn cleanup_orphans(&self) -> usize {
        cleanup_orphaned_scanners(&self.module_dir, &self.run_dir, self.kill_grace).await
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, ScannerInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Проверяет наличие исполняемого `AWGM_MODULE_DIR/bin/awgm-warpscout` по запросу.
    pub fn binary_path(&self) -> Option<PathBuf> {
        scanner_binary_path(&self.module_dir)
    }

    pub fn is_available(&self) -> bool {
        self.binary_path().is_some()
    }

    pub fn scan_status(&self) -> ScanStatus {
        self.lock_inner().scan.status().clone()
    }

    pub fn find_junk_status(&self) -> FindJunkStatus {
        self.lock_inner().find_junk.status().clone()
    }

    pub fn find_junk_coordinator_snapshot(&self) -> FindJunkCoordinator {
        self.lock_inner().find_junk.clone()
    }

    pub fn mark_find_junk_applied(&self, run_id: u64, attempt: u32) -> Option<FindJunkStatus> {
        let mut g = self.lock_inner();
        if g.find_junk.mark_applied_for_run(run_id, attempt) {
            Some(g.find_junk.status().clone())
        } else {
            None
        }
    }

    /// Активный публичный ключ WARP, занятый текущим сканом или `find-junk` (B17).
    pub fn active_scan_key(&self) -> Option<String> {
        let g = self.lock_inner();
        g.scan
            .active_scan_key()
            .map(str::to_owned)
            .or_else(|| g.active_find_junk_key.clone())
    }

    /// Запускает ручной скан WARP через реальный `AWGM_MODULE_DIR/bin/awgm-warpscout` (B20–B25, B28–B30).
    pub async fn start_scan(
        &self,
        st: St,
        req: ScanRequest,
        salt: u64,
        now_unix: i64,
    ) -> Result<ScanStatus, FreeVpnError> {
        // 1. Валидация входного запроса (400) до обращения к ядру и бинарю.
        validate_scan_request_inputs(&req, salt)?;

        let _op_lock = st.op_lock.lock().await;
        let data = st.data();
        if data.account.is_none() {
            return Err(FreeVpnError::NoAccount(
                "учётная запись WARP не зарегистрирована".to_owned(),
            ));
        }
        let Some(binary) = self.binary_path() else {
            return Err(FreeVpnError::ScannerUnavailable(
                "модуль сканера awgm-warpscout не найден".to_owned(),
            ));
        };

        let snapshot = runtime::snapshot(&st.core, &data).await?;
        let scan_iface = resolve_scan_iface(&req.ifname, &data.config.scan_interface, "");
        if scan_iface.len() > MAX_SCAN_IFNAME_LEN {
            return Err(FreeVpnError::InvalidInput(format!(
                "имя интерфейса сканирования длиннее {MAX_SCAN_IFNAME_LEN} символов"
            )));
        }
        let outer_warp = find_outer_tunnel(snapshot.tunnels(), &scan_iface);
        let choice = select_scan_account_for_route(
            data.account.as_ref(),
            &data.tunnel_accounts,
            &snapshot,
            outer_warp.as_ref(),
        )?;
        let scan_account = choice.account.clone();
        if let Some(ref tun_name) = choice.interrupting_tunnel {
            log::warn(format_args!(
                "скан WARP использует ключ туннеля {tun_name:?} и кратко прервёт его соединение"
            ));
        }

        let base_awg = data.config.awg.clone();
        let params = build_scan_params_for_route(
            &req,
            &scan_account,
            &base_awg,
            &data.config.scan_interface,
            "",
            &[],
            outer_warp.as_ref(),
            salt,
        )?;

        let mut task_slot = self.task.lock().await;
        let (run_id, initial_status, cancel_rx) = {
            let mut g = self.lock_inner();
            if g.closing {
                return Err(FreeVpnError::ScannerUnavailable(
                    "модуль останавливается".to_owned(),
                ));
            }
            let other_busy = g.find_junk.is_running() || g.active_kind.is_some();
            let run_id = g.scan.start(
                true,
                other_busy,
                params.max_hits,
                scan_account.public_key.clone(),
                now_unix,
            )?;
            let (cancel_tx, cancel_rx) = watch::channel(false);
            g.active_kind = Some(ActiveKind::Scan(run_id));
            g.active_cancel = Some(cancel_tx);
            let snap = g.scan.status().clone();
            (run_id, snap, cancel_rx)
        };

        let runtime_clone = self.clone();
        let st_clone = st.clone();
        let filters = normalize_filters(req.filters.clone());
        let nested = outer_warp.as_ref().is_some_and(|t| t.is_warp);
        let allow_adaptive = req.override_awg.is_none();

        let handle = tokio::spawn(async move {
            runtime_clone
                .execute_scan_task(
                    st_clone,
                    binary,
                    run_id,
                    params,
                    base_awg,
                    filters,
                    nested,
                    allow_adaptive,
                    salt,
                    cancel_rx,
                )
                .await;
        });

        *task_slot = Some(ActiveTask {
            kind: ActiveKind::Scan(run_id),
            handle,
        });
        drop(task_slot);

        if st.should_publish_streams() {
            runtime::publish_scan_stream(&st.core, &initial_status).await;
        }

        Ok(initial_status)
    }

    // Фоновая задача сканера принимает все зафиксированные параметры запуска по значению без дополнительного контейнера.
    #[allow(clippy::too_many_arguments)]
    async fn execute_scan_task(
        &self,
        st: St,
        binary: PathBuf,
        run_id: u64,
        params: ScanParams,
        base_awg: AwgParams,
        filters: Filters,
        nested: bool,
        allow_adaptive: bool,
        salt: u64,
        mut cancel_rx: watch::Receiver<bool>,
    ) {
        let started = Instant::now();
        let budget_ms = if allow_adaptive {
            adaptive_budget_ms(&filters, nested)
        } else {
            0
        };
        let mut last_pub = Instant::now()
            .checked_sub(STREAM_PROGRESS_THROTTLE)
            .unwrap_or_else(Instant::now);

        let mut run_error: Option<String> = None;
        let mut was_cancelled = false;
        let mut last_done: Option<EngineEvent> = None;

        // Шаг 0: прогон с текущей маской (или единственной маской при adaptive=false).
        let step0_deadline = Instant::now()
            + Duration::from_millis(u64::from(params.deadline_ms))
            + HARD_DEADLINE_GRACE;
        let mut step0_hits = 0usize;

        let step0_res = self
            .run_single_scan_step(
                &st,
                &binary,
                run_id,
                &params,
                None,
                budget_ms > 0,
                &mut cancel_rx,
                step0_deadline,
                &mut last_pub,
                &mut last_done,
                &mut step0_hits,
            )
            .await;

        match step0_res {
            Ok(ProcessOutcome::Cancelled) => {
                was_cancelled = true;
            }
            Err(e) => {
                // Ошибка сканера на текущей маске прекращает поиск без перебора альтернатив (B30).
                run_error = Some(e.to_string());
            }
            Ok(ProcessOutcome::Completed) => {
                // Если текущая маска не дала попаданий и включён adaptive — перебираем альтернативы (B29).
                if step0_hits == 0 && budget_ms > 0 && !*cancel_rx.borrow() {
                    let budget_deadline = Instant::now() + Duration::from_millis(u64::from(budget_ms));
                    let total_alt = ADAPTIVE_CANDIDATES.len();
                    for (idx, &(profile, host_preset)) in ADAPTIVE_CANDIDATES.iter().enumerate() {
                        if *cancel_rx.borrow() {
                            was_cancelled = true;
                            break;
                        }
                        let rem_ms = budget_deadline
                            .saturating_duration_since(Instant::now())
                            .as_millis() as u32;
                        if rem_ms < 100 {
                            break;
                        }
                        let domain = if !host_preset.is_empty()
                            && let Some(pool) = preset_domains(host_preset)
                        {
                            pool[((salt as usize).wrapping_add(idx)) % pool.len()]
                        } else {
                            ""
                        };
                        let cand_res = generate_find_junk_candidate(
                            profile,
                            domain,
                            host_preset,
                            "",
                            salt.wrapping_add(idx as u64 + 1),
                        );
                        let mut cand = match cand_res {
                            Ok((awg, _, _)) => awg,
                            Err(e) => {
                                run_error = Some(e.to_string());
                                break;
                            }
                        };
                        cand = preserve_awg3_flags(cand, &base_awg);
                        let sig = match signature_hex(&cand, 0, |buf| buf.fill(0x5a)) {
                            Ok(s) => s,
                            Err(e) => {
                                run_error = Some(e.to_string());
                                break;
                            }
                        };

                        let left_slots = (total_alt - idx) as u32;
                        let share = rem_ms / left_slots;
                        let trial_deadline = share.max(rem_ms.min(ADAPTIVE_MIN_TRIAL_MS));
                        let mut trial_cands = ADAPTIVE_MIN_CANDIDATES
                            .max((trial_deadline.saturating_mul(ADAPTIVE_CANDIDATES_PER_SEC)) / 1000);
                        if params.max_candidates > 0 {
                            trial_cands = trial_cands.min(params.max_candidates);
                        }

                        let mut trial_params = params.clone();
                        trial_params.awg = EngineAwg {
                            jc: cand.jc,
                            jmin: cand.jmin,
                            jmax: cand.jmax,
                            i: sig,
                        };
                        trial_params.deadline_ms = trial_deadline;
                        trial_params.max_candidates = trial_cands;

                        let trial_hard_deadline = (Instant::now()
                            + Duration::from_millis(u64::from(trial_deadline))
                            + HARD_DEADLINE_GRACE)
                            .min(budget_deadline + HARD_DEADLINE_GRACE);

                        let mut trial_hits = 0usize;
                        let step_res = self
                            .run_single_scan_step(
                                &st,
                                &binary,
                                run_id,
                                &trial_params,
                                Some(cand),
                                true,
                                &mut cancel_rx,
                                trial_hard_deadline,
                                &mut last_pub,
                                &mut last_done,
                                &mut trial_hits,
                            )
                            .await;
                        match step_res {
                            Ok(ProcessOutcome::Cancelled) => {
                                was_cancelled = true;
                                break;
                            }
                            Ok(ProcessOutcome::Completed) => {
                                if trial_hits > 0 {
                                    break;
                                }
                            }
                            Err(e) => {
                                if Instant::now() >= budget_deadline && !*cancel_rx.borrow() {
                                    // Исчерпание бюджета завершает адаптивный поиск без ошибки (B30).
                                    break;
                                }
                                run_error = Some(e.to_string());
                                break;
                            }
                        }
                    }
                }
            }
        }

        let final_status = {
            let mut g = self.lock_inner();
            if let Some(mut done_ev) = last_done {
                done_ev.aborted = was_cancelled;
                done_ev.elapsed_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
                g.scan.on_event(run_id, &done_ev, None);
            }
            g.scan
                .finish(run_id, run_error.clone(), was_cancelled, unix_now());
            if g.active_kind == Some(ActiveKind::Scan(run_id)) {
                g.active_kind = None;
                g.active_cancel = None;
            }
            g.scan.status().clone()
        };

        if let Some(ref err) = run_error {
            log::warn(format_args!("скан WARP завершился ошибкой: {err}"));
        }
        if st.should_publish_streams() {
            runtime::publish_scan_stream(&st.core, &final_status).await;
        }
    }

    // Один шаг запуска awgm-warpscout разделяет ссылки на состояние цикла адаптивного перебора без клонирования.
    #[allow(clippy::too_many_arguments)]
    async fn run_single_scan_step(
        &self,
        st: &St,
        binary: &Path,
        run_id: u64,
        params: &ScanParams,
        winning_awg: Option<AwgParams>,
        defer_done: bool,
        cancel_rx: &mut watch::Receiver<bool>,
        hard_deadline: Instant,
        last_pub: &mut Instant,
        last_done: &mut Option<EngineEvent>,
        hits_found: &mut usize,
    ) -> Result<ProcessOutcome, FreeVpnError> {
        let (pub_tx, mut pub_rx) = tokio::sync::mpsc::unbounded_channel::<ScanStatus>();
        let st_pub = st.clone();
        let pub_task = tokio::spawn(async move {
            while let Some(snap) = pub_rx.recv().await {
                if st_pub.should_publish_streams() {
                    runtime::publish_scan_stream(&st_pub.core, &snap).await;
                }
            }
        });

        let run_dir = (!self.run_dir.as_os_str().is_empty()).then_some(self.run_dir.as_path());
        let res = run_warpscout_process_tracked(
            binary,
            run_dir,
            params,
            cancel_rx,
            hard_deadline,
            self.kill_grace,
            |ev| {
                if ev.kind == "done" && defer_done {
                    *last_done = Some(ev);
                    return;
                }
                if ev.kind == "hit" && !ev.endpoint.trim().is_empty() {
                    *hits_found += 1;
                }
                let is_immediate = matches!(ev.kind.as_str(), "start" | "hit" | "done" | "error");
                let snap = {
                    let mut g = self.lock_inner();
                    let accepted = g.scan.on_event(run_id, &ev, winning_awg.clone());
                    if accepted {
                        Some(g.scan.status().clone())
                    } else {
                        None
                    }
                };
                if let Some(snap) = snap {
                    let now = Instant::now();
                    if is_immediate || now.duration_since(*last_pub) >= STREAM_PROGRESS_THROTTLE {
                        *last_pub = now;
                        let _ = pub_tx.send(snap);
                    }
                }
            },
        )
        .await;

        drop(pub_tx);
        let _ = pub_task.await;
        res
    }

    /// Останавливает активный ручной скан (идемпотентно), гарантированно завершая процесс
    /// и сохраняя уже найденные узлы (B23, B25).
    pub async fn stop_scan(&self) -> ScanStatus {
        let should_wait = {
            let g = self.lock_inner();
            if matches!(g.active_kind, Some(ActiveKind::Scan(_))) {
                if let Some(tx) = &g.active_cancel {
                    let _ = tx.send(true);
                }
                true
            } else {
                false
            }
        };
        if should_wait {
            let handle = {
                let mut slot = self.task.lock().await;
                if matches!(slot.as_ref().map(|t| t.kind), Some(ActiveKind::Scan(_))) {
                    slot.take().map(|t| t.handle)
                } else {
                    None
                }
            };
            if let Some(h) = handle {
                let _ = h.await;
            }
        }
        let mut g = self.lock_inner();
        g.scan.stop(unix_now());
        g.scan.status().clone()
    }

    /// Запускает серию `find-junk` через реальный `AWGM_MODULE_DIR/bin/awgm-warpscout` (B31–B36).
    pub async fn start_find_junk(
        &self,
        st: St,
        req: FindJunkRequest,
        salt: u64,
        now_unix: i64,
    ) -> Result<FindJunkStatus, FreeVpnError> {
        let norm = normalize_find_junk_request(req)?;
        let _op_lock = st.op_lock.lock().await;
        let data = st.data();
        let (host_preset, custom_domains) = resolve_find_junk_domains(&norm, &data.config.awg)?;

        if data.account.is_none() {
            return Err(FreeVpnError::NoAccount(
                "учётная запись WARP не зарегистрирована".to_owned(),
            ));
        }
        let Some(binary) = self.binary_path() else {
            return Err(FreeVpnError::ScannerUnavailable(
                "модуль сканера awgm-warpscout не найден".to_owned(),
            ));
        };

        let scan_iface = resolve_scan_iface(&norm.ifname, &data.config.scan_interface, "");
        if scan_iface.len() > MAX_SCAN_IFNAME_LEN {
            return Err(FreeVpnError::InvalidInput(format!(
                "имя интерфейса сканирования длиннее {MAX_SCAN_IFNAME_LEN} символов"
            )));
        }

        let snapshot = runtime::snapshot(&st.core, &data).await?;
        let outer_warp = find_outer_tunnel(snapshot.tunnels(), &scan_iface);
        let choice = select_scan_account_for_route(
            data.account.as_ref(),
            &data.tunnel_accounts,
            &snapshot,
            outer_warp.as_ref(),
        )?;
        let scan_account = choice.account.clone();
        if let Some(ref tun_name) = choice.interrupting_tunnel {
            log::warn(format_args!(
                "подбор маскировки find-junk использует ключ туннеля {tun_name:?} и кратко прервёт его соединение"
            ));
        }

        let mut task_slot = self.task.lock().await;
        let (run_id, initial_status, cancel_rx) = {
            let mut g = self.lock_inner();
            if g.closing {
                return Err(FreeVpnError::ScannerUnavailable(
                    "модуль останавливается".to_owned(),
                ));
            }
            let other_busy = g.scan.is_running() || g.active_kind.is_some();
            let (run_id, _) = g.find_junk.start(
                norm.clone(),
                true,
                other_busy,
                true,
                scan_iface.clone(),
                now_unix,
            )?;
            let (cancel_tx, cancel_rx) = watch::channel(false);
            g.active_kind = Some(ActiveKind::FindJunk(run_id));
            g.active_cancel = Some(cancel_tx);
            g.active_find_junk_key = Some(scan_account.public_key.clone());
            let snap = g.find_junk.status().clone();
            (run_id, snap, cancel_rx)
        };

        let runtime_clone = self.clone();
        let st_clone = st.clone();
        let handle = tokio::spawn(async move {
            runtime_clone
                .execute_find_junk_task(
                    st_clone,
                    binary,
                    run_id,
                    norm,
                    scan_account,
                    scan_iface,
                    outer_warp,
                    host_preset,
                    custom_domains,
                    salt,
                    cancel_rx,
                )
                .await;
        });

        *task_slot = Some(ActiveTask {
            kind: ActiveKind::FindJunk(run_id),
            handle,
        });
        drop(task_slot);

        if st.should_publish_streams() {
            runtime::publish_find_junk_stream(&st.core, &initial_status).await;
        }

        Ok(initial_status)
    }

    // Фоновая задача find-junk принимает неизменяемый снимок параметров запуска по значению.
    #[allow(clippy::too_many_arguments)]
    async fn execute_find_junk_task(
        &self,
        st: St,
        binary: PathBuf,
        run_id: u64,
        norm: FindJunkRequest,
        scan_account: WarpAccount,
        pinned_iface: String,
        outer_warp: Option<TunnelRef>,
        host_preset: String,
        custom_domains: Vec<String>,
        salt: u64,
        mut cancel_rx: watch::Receiver<bool>,
    ) {
        let outer_is_warp = outer_warp.as_ref().is_some_and(|t| t.is_warp);
        let sample = build_sample_endpoints(norm.per_subnet, outer_is_warp, salt);
        let preset_pool = if custom_domains.is_empty()
            && matches!(host_preset.as_str(), "ru_whitelist" | "cdn")
        {
            preset_domains(&host_preset).unwrap_or(&[])
        } else {
            &[]
        };

        let mut run_error: Option<String> = None;
        let mut was_cancelled = false;

        for attempt_num in 1..=norm.max_attempts {
            if *cancel_rx.borrow() {
                was_cancelled = true;
                break;
            }
            let domain = FindJunkCoordinator::domain_for_attempt(
                &custom_domains,
                preset_pool,
                (attempt_num - 1) as usize,
            )
            .unwrap_or_default();

            let attempt_salt = salt.wrapping_add(u64::from(attempt_num).wrapping_mul(0x9e37_79b9));
            let (awg, used_profile, used_domain) = match generate_find_junk_candidate(
                &norm.i1_profile,
                &domain,
                &host_preset,
                &norm.domains,
                attempt_salt,
            ) {
                Ok(v) => v,
                Err(e) => {
                    run_error = Some(e.to_string());
                    break;
                }
            };

            let progress_snap = {
                let mut g = self.lock_inner();
                g.find_junk.set_current_attempt(run_id, attempt_num);
                g.find_junk.status().clone()
            };
            if st.should_publish_streams() {
                runtime::publish_find_junk_stream(&st.core, &progress_snap).await;
            }

            let attempt_req = ScanRequest {
                filters: Filters {
                    protocol: Protocol::Awg,
                    ..Filters::default()
                },
                max_hits: sample.len() as u32,
                max_candidates: sample.len() as u32,
                timeout_ms: 1500,
                endpoints: sample.clone(),
                ifname: pinned_iface.clone(),
                override_awg: None,
            };

            let mut params = match build_scan_params_for_route(
                &attempt_req,
                &scan_account,
                &awg,
                &pinned_iface,
                "",
                &[],
                outer_warp.as_ref(),
                attempt_salt,
            ) {
                Ok(p) => p,
                Err(e) => {
                    run_error = Some(e.to_string());
                    break;
                }
            };
            params.ifname = pinned_iface.clone();
            params.deadline_ms = find_junk_deadline_ms(sample.len(), outer_is_warp);
            if !outer_is_warp {
                params.concurrency = 24;
                params.pps = 120;
                params.durability_pings = 3;
                params.durability_interval_ms = 120;
            } else {
                // Для внешнего WARP подгоняем сигнатуру под 1200 байт (как в build_scan_params_for_route).
                let fitted = fit_signature(awg.clone(), NESTED_SIGNATURE_MAX, 0, |b| b.fill(0x5a));
                if let Ok(f_awg) = fitted
                    && let Ok(sig) = signature_hex(&f_awg, 0, |b| b.fill(0x5a))
                {
                    params.awg.i = sig;
                }
            }

            let attempt_started = Instant::now();
            let expected_total = sample.len() as u32;
            let mut total = expected_total;
            let mut hit_endpoints = BTreeSet::new();
            let mut ping_sum: u64 = 0;
            let mut ping_count: u64 = 0;
            let mut saw_done = false;
            let mut done_scanned = 0u32;
            let mut done_aborted = false;

            let hard_deadline = Instant::now()
                + Duration::from_millis(u64::from(params.deadline_ms))
                + HARD_DEADLINE_GRACE;

            let run_dir = (!self.run_dir.as_os_str().is_empty()).then_some(self.run_dir.as_path());
            let outcome = run_warpscout_process_tracked(
                &binary,
                run_dir,
                &params,
                &mut cancel_rx,
                hard_deadline,
                self.kill_grace,
                |ev| match ev.kind.as_str() {
                    "start" => {
                        if ev.total > expected_total {
                            total = ev.total;
                        }
                    }
                    "hit" => {
                        let ep = ev.endpoint.trim();
                        if !ep.is_empty() && hit_endpoints.insert(ep.to_owned()) && ev.ping_ms > 0 {
                            ping_sum = ping_sum.saturating_add(u64::from(ev.ping_ms));
                            ping_count += 1;
                        }
                    }
                    "done" => {
                        saw_done = true;
                        done_scanned = ev.scanned;
                        done_aborted = ev.aborted;
                    }
                    _ => {}
                },
            )
            .await;

            match outcome {
                Ok(ProcessOutcome::Cancelled) => {
                    was_cancelled = true;
                    break;
                }
                Err(e) => {
                    run_error = Some(e.to_string());
                    break;
                }
                Ok(ProcessOutcome::Completed) => {}
            }

            if *cancel_rx.borrow() {
                was_cancelled = true;
                break;
            }

            if total == 0 {
                total = expected_total;
            }
            let working = (hit_endpoints.len() as u32).min(total);
            let complete = saw_done && !done_aborted && total > 0 && done_scanned >= total;
            let avg_ping_ms = ping_sum.checked_div(ping_count).unwrap_or(0) as u32;
            let duration_ms = attempt_started
                .elapsed()
                .as_millis()
                .min(u32::MAX as u128) as u32;

            let attempt = JunkAttempt {
                attempt: attempt_num,
                awg,
                profile: used_profile,
                domain: used_domain,
                working,
                scanned: done_scanned,
                total,
                pct: 0,
                avg_ping_ms,
                duration_ms,
                incomplete: !complete,
                good_enough: false,
            };

            let (stop_early, snap) = {
                let mut g = self.lock_inner();
                let stop_early = g.find_junk.record_attempt(run_id, attempt);
                (stop_early, g.find_junk.status().clone())
            };
            if st.should_publish_streams() {
                runtime::publish_find_junk_stream(&st.core, &snap).await;
            }
            if stop_early {
                break;
            }
        }

        // Автоприменение лучшей завершённой попытки при `autoApply=true` и отсутствии ошибки (B33, B35).
        let mut applied_attempt = None;
        if run_error.is_none() && !was_cancelled && norm.auto_apply {
            let best_opt = {
                let g = self.lock_inner();
                g.find_junk
                    .status()
                    .best
                    .clone()
                    .filter(is_usable_junk_attempt)
            };
            if let Some(best) = best_opt {
                let _op_lock = st.op_lock.lock().await;
                let best_awg = best.awg.clone();
                match st
                    .update(move |d| {
                        let merged = merge_preserved_awg3(best_awg, &d.config.awg);
                        d.set_awg(merged);
                        Ok(())
                    })
                    .await
                {
                    Ok(()) => {
                        applied_attempt = Some(best.attempt);
                    }
                    Err(e) => {
                        run_error = Some(format!(
                            "не удалось сохранить подобранную маскировку: {e}"
                        ));
                    }
                }
            }
        }

        let final_status = {
            let mut g = self.lock_inner();
            g.find_junk
                .finish(run_id, run_error.clone(), was_cancelled, unix_now());
            if let Some(att_no) = applied_attempt {
                g.find_junk.mark_applied_for_run(run_id, att_no);
            }
            if g.active_kind == Some(ActiveKind::FindJunk(run_id)) {
                g.active_kind = None;
                g.active_cancel = None;
            }
            g.active_find_junk_key = None;
            g.find_junk.status().clone()
        };

        if applied_attempt.is_some() {
            st.publish("find_junk_applied").await;
        }
        if let Some(ref err) = run_error {
            log::warn(format_args!("подбор маскировки завершился ошибкой: {err}"));
        }
        if st.should_publish_streams() {
            runtime::publish_find_junk_stream(&st.core, &final_status).await;
        }
    }

    /// Останавливает активный `find-junk` (идемпотентно), сохраняя лучшую завершённую попытку
    /// и `run_id` для последующего ручного `POST /find-junk/apply` (B34).
    pub async fn stop_find_junk(&self) -> FindJunkStatus {
        let should_wait = {
            let g = self.lock_inner();
            if matches!(g.active_kind, Some(ActiveKind::FindJunk(_))) {
                if let Some(tx) = &g.active_cancel {
                    let _ = tx.send(true);
                }
                true
            } else {
                false
            }
        };
        if should_wait {
            let handle = {
                let mut slot = self.task.lock().await;
                if matches!(slot.as_ref().map(|t| t.kind), Some(ActiveKind::FindJunk(_))) {
                    slot.take().map(|t| t.handle)
                } else {
                    None
                }
            };
            if let Some(h) = handle {
                let _ = h.await;
            }
        }
        let mut g = self.lock_inner();
        g.find_junk.stop(unix_now());
        g.active_find_junk_key = None;
        g.find_junk.status().clone()
    }

    /// Штатная остановка всех запущенных сканов при завершении модуля (`SIGTERM`/`SIGINT`).
    pub async fn shutdown(&self) {
        {
            let mut g = self.lock_inner();
            g.closing = true;
            if let Some(tx) = &g.active_cancel {
                let _ = tx.send(true);
            }
        }
        let handle = {
            let mut slot = self.task.lock().await;
            slot.take().map(|t| t.handle)
        };
        if let Some(h) = handle {
            let _ = h.await;
        }
    }
}

fn validate_scan_request_inputs(req: &ScanRequest, salt: u64) -> Result<(), FreeVpnError> {
    if req.endpoints.len() > crate::scanner::MAX_SCAN_CANDIDATES {
        return Err(FreeVpnError::InvalidInput(format!(
            "в списке endpoint больше {} адресов",
            crate::scanner::MAX_SCAN_CANDIDATES
        )));
    }
    for ep in &req.endpoints {
        valid_endpoint(ep)?;
    }
    if req.timeout_ms != 0 && (req.timeout_ms < 100 || req.timeout_ms > 30_000) {
        return Err(FreeVpnError::InvalidInput(
            "таймаут сканирования вне допустимого диапазона (100..=30000 мс)".to_owned(),
        ));
    }
    if crate::warp::sanitize_iface_name(&req.ifname).len() > MAX_SCAN_IFNAME_LEN {
        return Err(FreeVpnError::InvalidInput(format!(
            "имя интерфейса сканирования длиннее {MAX_SCAN_IFNAME_LEN} символов"
        )));
    }
    if let Some(ovr) = &req.override_awg {
        let _ = validate_override_awg(ovr.clone(), salt)?;
    }
    Ok(())
}

fn find_outer_tunnel(tunnels: &[TunnelRef], scan_iface: &str) -> Option<TunnelRef> {
    let iface = scan_iface.trim();
    if iface.is_empty() {
        return None;
    }
    tunnels
        .iter()
        .find(|t| t.iface.eq_ignore_ascii_case(iface))
        .cloned()
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
