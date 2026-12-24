//! Исполнитель и рантайм сканера `awgm-warpscout` и `find-junk`.
//!
//! - Запуск фиксированного бинаря `AWGM_MODULE_DIR/bin/awgm-warpscout` без аргументов и с `env_clear()`;
//! - Остаётся в группе процессов модуля (`MODULES.md` §4 — без `process_group(0)` и без учёта осиротевших);
//! - Конфигурация и `private_key` передаются строго в `stdin` JSON с затиранием буфера;
//! - Потоковое чтение JSONL `stdout` с потолком 1 MiB/строка и `stderr` до 2 KiB;
//! - Мягкая остановка `SIGTERM` процессу -> ожидание `kill_grace` -> `SIGKILL` + `kill_on_drop(true)`;
//! - Инвалидация `freevpn.state` при старте, завершении/остановке/ошибке и применении;
//! - Выбор маршрута по `link.kernel` и `defaultRoute`;
//! - Регистрация отдельного слота `scan_account` при занятом ключе туннеля.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex as AsyncMutex, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};
use zeroize::Zeroize;

use crate::api::{self, St};
use crate::data::ModuleData;
use crate::error::FreeVpnError;
use crate::get_warp::{
    GetWarpCoordinator, GetWarpRequest, GetWarpStatus, GetWarpTaskArgs, execute_get_warp_task,
    validate_get_warp_request,
};
use crate::log;
use crate::runtime::SnapshotDir;
use crate::scanner::{
    EngineAwg, EngineEvent, FindJunkCoordinator, FindJunkRequest, FindJunkStatus, JunkAttempt,
    LimitedStderr, MAX_ENGINE_LINE_BYTES, ScanAccountPlan, ScanBuildContext, ScanCoordinator,
    ScanParams, ScanRequest, ScanStatus, adaptive_budget_ms, adaptive_candidates_for,
    bound_scan_error, build_sample_endpoints, build_scan_params_for_route, find_junk_deadline_ms,
    generate_find_junk_candidate, is_usable_junk_attempt, merge_preserved_awg3,
    normalize_find_junk_request, parse_engine_event_line, plan_scan_account_for_route,
    resolve_scan_route, scanner_binary_path,
};
use crate::warp::{
    AwgParams, Filters, MAX_SCAN_SIGNATURE_RAW_BYTES, Protocol, TunnelRef, WarpAccount,
    bare_ip_host, key_owners_in_list, normalize_filters, pick_non_colliding_ipv4,
    signature_hex_runtime, valid_ipv4_endpoint, validate_awg_params, validate_scan_iface_name,
};
use crate::warp_http;

/// Штатное ожидание мягкой остановки `awgm-warpscout` после `SIGTERM` перед `SIGKILL` (B23).
pub const DEFAULT_KILL_GRACE: Duration = Duration::from_secs(3);

/// Запас поверх `deadline_ms` сканера для страховки зависшего процесса (B23).
pub(crate) const HARD_DEADLINE_GRACE: Duration = Duration::from_secs(5);

/// Минимальный интервал публикации обновлений `progress` в шину ядра.
pub(crate) const STREAM_PROGRESS_THROTTLE: Duration = Duration::from_millis(700);

pub(crate) const ADAPTIVE_MIN_TRIAL_MS: u32 = 2500;
pub(crate) const ADAPTIVE_CANDIDATES_PER_SEC: u32 = 20;
pub(crate) const ADAPTIVE_MIN_CANDIDATES: u32 = 50;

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

/// Удаляет возможное попадание секретов из диагностики процесса.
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
                "не удалось запустить awgm-warpscout: {}",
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
    GetWarp(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartingKind {
    Scan,
    FindJunk,
}

struct StartingRun {
    kind: StartingKind,
    seq: u64,
    cancelled: bool,
    cancel_tx: watch::Sender<bool>,
    protected_keys: Vec<String>,
}

struct StartingGuard {
    inner: Arc<StdMutex<ScannerInner>>,
    seq: u64,
}

impl Drop for StartingGuard {
    fn drop(&mut self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.starting.as_ref().is_some_and(|s| s.seq == self.seq) {
            g.starting = None;
        }
    }
}

/// Убирает завершённую фоновую задачу из реестра `ScannerRuntime`.
struct BgTaskGuard {
    inner: Arc<StdMutex<ScannerInner>>,
    id: u64,
}

impl Drop for BgTaskGuard {
    fn drop(&mut self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.bg_tasks.remove(&self.id);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InFlightRegKind {
    Primary,
    Scan,
}

pub(crate) type InFlightRegRx = watch::Receiver<Option<Result<WarpAccount, FreeVpnError>>>;

struct InFlightRegGuard {
    inner: Arc<StdMutex<ScannerInner>>,
    kind: InFlightRegKind,
}

impl Drop for InFlightRegGuard {
    fn drop(&mut self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match self.kind {
            InFlightRegKind::Primary => g.in_flight_primary_reg = None,
            InFlightRegKind::Scan => g.in_flight_scan_reg = None,
        }
    }
}

/// RAII-метка активного `POST /tunnels` в памяти: защищает `converge` от ложного снятия
/// `pendingCreate` без удержания `op_lock` поверх запроса к ядру.
pub(crate) struct InFlightCreateGuard {
    inner: Arc<StdMutex<ScannerInner>>,
}

impl Drop for InFlightCreateGuard {
    fn drop(&mut self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.in_flight_creates = g.in_flight_creates.saturating_sub(1);
    }
}

struct ActiveTask {
    kind: ActiveKind,
    handle: JoinHandle<()>,
}

enum StartOutcome<T> {
    Aborted(T),
    Ready(u64, T, watch::Receiver<bool>),
}

#[derive(Default)]
struct ScannerInner {
    scan: ScanCoordinator,
    find_junk: FindJunkCoordinator,
    get_warp: GetWarpCoordinator,
    active_kind: Option<ActiveKind>,
    active_cancel: Option<watch::Sender<bool>>,
    active_find_junk_key: Option<String>,
    active_get_warp_key: Option<String>,
    in_flight_creates: usize,
    in_flight_primary_reg: Option<InFlightRegRx>,
    in_flight_scan_reg: Option<InFlightRegRx>,
    bg_tasks: BTreeMap<u64, JoinHandle<()>>,
    next_bg_id: u64,
    starting: Option<StartingRun>,
    next_start_seq: u64,
    closing: bool,
}

/// Рантайм сканера `awgm-warpscout` и `find-junk` без фонового демона опроса.
#[derive(Clone)]
pub struct ScannerRuntime {
    module_dir: PathBuf,
    kill_grace: Duration,
    inner: Arc<StdMutex<ScannerInner>>,
    task: Arc<AsyncMutex<Option<ActiveTask>>>,
}

impl ScannerRuntime {
    pub fn new(module_dir: PathBuf) -> Self {
        Self::with_kill_grace(module_dir, DEFAULT_KILL_GRACE)
    }

    pub fn with_kill_grace(module_dir: PathBuf, kill_grace: Duration) -> Self {
        Self {
            module_dir,
            kill_grace,
            inner: Arc::new(StdMutex::new(ScannerInner::default())),
            task: Arc::new(AsyncMutex::new(None)),
        }
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, ScannerInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Проверяет наличие исполняемого `AWGM_MODULE_DIR/bin/awgm-warpscout`.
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

    pub fn get_warp_status(&self) -> GetWarpStatus {
        self.lock_inner().get_warp.status().clone()
    }

    pub fn is_get_warp_running(&self) -> bool {
        let g = self.lock_inner();
        g.get_warp.is_running() || matches!(g.active_kind, Some(ActiveKind::GetWarp(_)))
    }

    /// Проверяет, запрещены ли сейчас мутации аккаунтов из-за активного «Получить WARP»,
    /// фоновой регистрации или незавершённого `POST /tunnels`.
    pub fn is_operation_busy_for_account(&self) -> bool {
        let g = self.lock_inner();
        g.get_warp.is_running()
            || matches!(g.active_kind, Some(ActiveKind::GetWarp(_)))
            || g.in_flight_primary_reg.is_some()
            || g.in_flight_scan_reg.is_some()
            || g.in_flight_creates > 0
    }

    /// Проверяет, защищён ли ключ активным или подготавливаемым сканером/`find-junk`/«Получить WARP».
    pub fn is_key_protected(&self, pub_key: &str) -> bool {
        let key = pub_key.trim();
        if key.is_empty() {
            return false;
        }
        let g = self.lock_inner();
        g.scan.active_scan_key() == Some(key)
            || g.active_find_junk_key.as_deref() == Some(key)
            || g.active_get_warp_key.as_deref() == Some(key)
            || g.starting
                .as_ref()
                .is_some_and(|s| s.protected_keys.iter().any(|k| k == key))
    }

    /// Запускает отслеживаемую фоновую задачу, завершения которой дожидается `shutdown()`.
    pub(crate) fn spawn_bg_task<F>(&self, fut: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let mut g = self.lock_inner();
        g.next_bg_id = g.next_bg_id.wrapping_add(1);
        let id = g.next_bg_id;
        let guard = BgTaskGuard {
            inner: self.inner.clone(),
            id,
        };
        let handle = tokio::spawn(async move {
            let _guard = guard;
            fut.await;
        });
        g.bg_tasks.insert(id, handle);
    }

    /// Координирует in-flight регистрацию слота: присоединяется к уже запущенной либо
    /// запускает одну отслеживаемую задачу до устойчивой записи или очистки.
    pub(crate) fn start_or_join_registration<F, Fut>(
        &self,
        kind: InFlightRegKind,
        make_fut: F,
    ) -> InFlightRegRx
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<WarpAccount, FreeVpnError>> + Send + 'static,
    {
        let mut g = self.lock_inner();
        let slot = match kind {
            InFlightRegKind::Primary => &mut g.in_flight_primary_reg,
            InFlightRegKind::Scan => &mut g.in_flight_scan_reg,
        };
        if let Some(existing) = slot.as_ref() {
            return existing.clone();
        }
        let (tx, rx) = watch::channel::<Option<Result<WarpAccount, FreeVpnError>>>(None);
        *slot = Some(rx.clone());
        let reg_guard = InFlightRegGuard {
            inner: self.inner.clone(),
            kind,
        };
        g.next_bg_id = g.next_bg_id.wrapping_add(1);
        let id = g.next_bg_id;
        let bg_guard = BgTaskGuard {
            inner: self.inner.clone(),
            id,
        };
        let fut = make_fut();
        let handle = tokio::spawn(async move {
            let _bg_guard = bg_guard;
            let res = fut.await;
            drop(reg_guard);
            let _ = tx.send(Some(res));
        });
        g.bg_tasks.insert(id, handle);
        rx
    }

    fn add_starting_protected_key(&self, seq: u64, key: &str) {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut g = self.lock_inner();
        if let Some(ref mut s) = g.starting
            && s.seq == seq
            && !s.protected_keys.iter().any(|k| k == trimmed)
        {
            s.protected_keys.push(trimmed.to_owned());
        }
    }

    pub fn is_create_in_flight(&self) -> bool {
        self.lock_inner().in_flight_creates > 0
    }

    pub fn is_primary_reg_in_flight(&self) -> bool {
        self.lock_inner().in_flight_primary_reg.is_some()
    }

    pub(crate) fn mark_create_in_flight(&self) -> InFlightCreateGuard {
        let mut g = self.lock_inner();
        g.in_flight_creates = g.in_flight_creates.saturating_add(1);
        InFlightCreateGuard {
            inner: self.inner.clone(),
        }
    }

    pub(crate) fn kill_grace(&self) -> Duration {
        self.kill_grace
    }

    pub(crate) fn update_get_warp<F, T>(&self, f: F) -> T
    where
        F: FnOnce(&mut GetWarpCoordinator) -> T,
    {
        let mut g = self.lock_inner();
        f(&mut g.get_warp)
    }

    pub(crate) fn set_get_warp_active_key(&self, run_id: u64, key: Option<String>) {
        let mut g = self.lock_inner();
        if g.active_kind == Some(ActiveKind::GetWarp(run_id)) {
            g.active_get_warp_key = key;
        }
    }

    pub(crate) fn release_get_warp_slot(&self, run_id: u64) {
        let mut g = self.lock_inner();
        if g.active_kind == Some(ActiveKind::GetWarp(run_id)) {
            g.active_kind = None;
            g.active_cancel = None;
            g.active_get_warp_key = None;
        }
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

    /// Активный публичный ключ WARP, занятый текущим сканом, `find-junk` или «Получить WARP» (B17).
    pub fn active_scan_key(&self) -> Option<String> {
        let g = self.lock_inner();
        g.scan
            .active_scan_key()
            .map(str::to_owned)
            .or_else(|| g.active_find_junk_key.clone())
            .or_else(|| g.active_get_warp_key.clone())
    }

    /// Запускает единую фоновую операцию «Получить WARP» без сетевых ожиданий в HTTP-обработчике.
    pub async fn start_get_warp(
        &self,
        st: St,
        req: GetWarpRequest,
        salt: u64,
        now_unix: i64,
    ) -> Result<GetWarpStatus, FreeVpnError> {
        let explicit_api_route = validate_get_warp_request(&req)?;
        let Some(binary) = self.binary_path() else {
            return Err(FreeVpnError::ScannerUnavailable(
                "модуль сканера awgm-warpscout не найден".to_owned(),
            ));
        };

        let (initial_status, started_tx) = {
            let mut task_slot = self.task.lock().await;
            let (run_id, initial_status, cancel_rx) = {
                let mut g = self.lock_inner();
                if g.closing {
                    return Err(FreeVpnError::ScannerUnavailable(
                        "модуль останавливается".to_owned(),
                    ));
                }
                let other_busy = g.scan.is_running()
                    || g.find_junk.is_running()
                    || g.get_warp.is_running()
                    || g.active_kind.is_some()
                    || g.starting.is_some()
                    || g.in_flight_creates > 0;
                let run_id = g.get_warp.start(true, other_busy, now_unix)?;
                let (cancel_tx, cancel_rx) = watch::channel(false);
                g.active_kind = Some(ActiveKind::GetWarp(run_id));
                g.active_cancel = Some(cancel_tx);
                g.active_get_warp_key = None;
                let snap = g.get_warp.status().clone();
                (run_id, snap, cancel_rx)
            };

            let (started_tx, started_rx) = oneshot::channel::<()>();
            let task_args = GetWarpTaskArgs {
                runtime: self.clone(),
                st: st.clone(),
                binary,
                run_id,
                req,
                explicit_api_route,
                salt,
                cancel_rx,
            };
            let handle = tokio::spawn(async move {
                execute_get_warp_task(task_args, started_rx).await;
            });
            *task_slot = Some(ActiveTask {
                kind: ActiveKind::GetWarp(run_id),
                handle,
            });
            (initial_status, started_tx)
        };

        st.publish("get_warp_started").await;
        if st.should_publish_streams() {
            st.publish_get_warp_stream(&initial_status).await;
        }
        let _ = started_tx.send(());
        Ok(initial_status)
    }

    /// Идемпотентно отменяет активную операцию «Получить WARP» без влияния на ручной `scan`/`find-junk`.
    pub async fn stop_get_warp(&self) -> GetWarpStatus {
        self.stop_get_warp_for_run(None).await
    }

    /// Идемпотентно отменяет операцию «Получить WARP» (при заданном `expected_run_id` — только совпадающий прогон).
    pub async fn stop_get_warp_for_run(&self, expected_run_id: Option<u64>) -> GetWarpStatus {
        let target_run_id = {
            let g = self.lock_inner();
            if let Some(ActiveKind::GetWarp(run_id)) = g.active_kind
                && expected_run_id.is_none_or(|wanted| wanted == run_id)
            {
                if let Some(tx) = &g.active_cancel {
                    let _ = tx.send(true);
                }
                Some(run_id)
            } else {
                None
            }
        };
        if let Some(run_id) = target_run_id {
            let handle = {
                let mut slot = self.task.lock().await;
                if slot.as_ref().map(|t| t.kind) == Some(ActiveKind::GetWarp(run_id)) {
                    slot.take().map(|t| t.handle)
                } else {
                    None
                }
            };
            if let Some(h) = handle {
                let _ = h.await;
            }
            let mut g = self.lock_inner();
            if g.active_kind == Some(ActiveKind::GetWarp(run_id)) {
                g.get_warp.stop_for_run(run_id, unix_now());
                g.active_kind = None;
                g.active_cancel = None;
                g.active_get_warp_key = None;
            } else {
                g.get_warp.stop_for_run(run_id, unix_now());
            }
        }
        self.lock_inner().get_warp.status().clone()
    }

    /// Запускает ручной скан WARP через `AWGM_MODULE_DIR/bin/awgm-warpscout` (B20–B25, B28–B30).
    pub async fn start_scan(
        &self,
        st: St,
        req: ScanRequest,
        salt: u64,
        now_unix: i64,
    ) -> Result<ScanStatus, FreeVpnError> {
        validate_scan_request_inputs(&req)?;

        let (initial_status, started_tx_opt) = {
            let Some(binary) = self.binary_path() else {
                return Err(FreeVpnError::ScannerUnavailable(
                    "модуль сканера awgm-warpscout не найден".to_owned(),
                ));
            };
            // Короткий `op_lock` только на чтение состояния и фиксацию защищаемых ключей (не поверх сети).
            let (data, initial_primary_pub, start_seq, mut start_cancel_rx) = {
                let _op_lock = st.op_lock.lock().await;
                let data = st.data();
                let Some(primary) = &data.account else {
                    return Err(FreeVpnError::NoAccount(
                        "учётная запись WARP не зарегистрирована".to_owned(),
                    ));
                };
                let primary_pub = primary.public_key.clone();
                let mut protected_keys = vec![primary_pub.clone()];
                if let Some(scan_acct) = &data.scan_account
                    && !scan_acct.public_key.is_empty()
                    && scan_acct.public_key != primary_pub
                {
                    protected_keys.push(scan_acct.public_key.clone());
                }
                let mut g = self.lock_inner();
                if g.closing {
                    return Err(FreeVpnError::ScannerUnavailable(
                        "модуль останавливается".to_owned(),
                    ));
                }
                if g.scan.is_running()
                    || g.find_junk.is_running()
                    || g.get_warp.is_running()
                    || g.active_kind.is_some()
                    || g.starting.is_some()
                    || g.in_flight_creates > 0
                {
                    return Err(FreeVpnError::ScannerBusy(
                        "сканирование или подбор маскировки уже выполняется".to_owned(),
                    ));
                }
                g.next_start_seq = g.next_start_seq.wrapping_add(1);
                let seq = g.next_start_seq;
                let (cancel_tx, cancel_rx) = watch::channel(false);
                g.starting = Some(StartingRun {
                    kind: StartingKind::Scan,
                    seq,
                    cancelled: false,
                    cancel_tx,
                    protected_keys,
                });
                (data, primary_pub, seq, cancel_rx)
            };
            let _starting_guard = StartingGuard {
                inner: self.inner.clone(),
                seq: start_seq,
            };

            let snapshot = st.snapshot_with_routes(&data).await?;
            let resolved_route = resolve_scan_route(
                &req.ifname,
                &data.config.scan_interface,
                snapshot.tunnels(),
                snapshot.default_wan(),
            )?;
            let aborted_early = {
                let mut g = self.lock_inner();
                if g.closing {
                    return Err(FreeVpnError::ScannerUnavailable(
                        "модуль останавливается".to_owned(),
                    ));
                }
                if g.starting
                    .as_ref()
                    .is_none_or(|s| s.seq != start_seq || s.cancelled)
                {
                    if g.starting.as_ref().is_some_and(|s| s.seq == start_seq) {
                        g.starting = None;
                    }
                    Some(g.scan.abort_before_spawn(now_unix))
                } else {
                    None
                }
            };
            if let Some(aborted) = aborted_early {
                (aborted, None)
            } else {
                let outer_warp = resolved_route.outer_tunnel;
                let scan_account_opt = resolve_or_register_scan_account_cancellable(
                    self,
                    &st,
                    &data,
                    &snapshot,
                    outer_warp.as_ref(),
                    None,
                    Some(&mut start_cancel_rx),
                    now_unix,
                    "скан WARP",
                )
                .await?;
                let Some(scan_account) = scan_account_opt else {
                    let aborted = {
                        let mut g = self.lock_inner();
                        if g.closing {
                            return Err(FreeVpnError::ScannerUnavailable(
                                "модуль останавливается".to_owned(),
                            ));
                        }
                        if g.starting.as_ref().is_some_and(|s| s.seq == start_seq) {
                            g.starting = None;
                        }
                        g.scan.abort_before_spawn(now_unix)
                    };
                    st.publish("scan_finished").await;
                    if st.should_publish_streams() {
                        st.publish_scan_stream(&aborted).await;
                    }
                    return Ok(aborted);
                };
                self.add_starting_protected_key(start_seq, &scan_account.public_key);

                // Короткий `op_lock` при переходе к активному прогону: сверяем актуальность аккаунта и настроек.
                let _op_lock = st.op_lock.lock().await;
                let fresh_data = st.data();
                if fresh_data
                    .account
                    .as_ref()
                    .map(|a| a.public_key.as_str())
                    != Some(initial_primary_pub.as_str())
                {
                    return Err(FreeVpnError::Conflict(
                        "учётная запись WARP изменилась во время подготовки скана — повторите запуск"
                            .to_owned(),
                    ));
                }
                let scan_key_valid = fresh_data
                    .account
                    .as_ref()
                    .is_some_and(|a| a.public_key == scan_account.public_key)
                    || fresh_data
                        .scan_account
                        .as_ref()
                        .is_some_and(|a| a.public_key == scan_account.public_key);
                if !scan_key_valid {
                    return Err(FreeVpnError::Conflict(
                        "ключ сканера WARP изменился во время подготовки — повторите запуск"
                            .to_owned(),
                    ));
                }
                if req.ifname.trim().is_empty()
                    && fresh_data.config.scan_interface != data.config.scan_interface
                {
                    return Err(FreeVpnError::Conflict(
                        "интерфейс сканирования изменился во время подготовки — повторите запуск"
                            .to_owned(),
                    ));
                }

                let base_awg = fresh_data.config.awg.clone();
                let build_ctx = ScanBuildContext {
                    ifname: &resolved_route.ifname,
                    outer_warp: outer_warp.as_ref(),
                    exclude_endpoints: &[],
                    used_ipv4: snapshot.used_ipv4(),
                    salt,
                };
                let params =
                    build_scan_params_for_route(&req, &scan_account, &base_awg, &build_ctx)?;

                let mut task_slot = self.task.lock().await;
                let start_outcome = {
                    let mut g = self.lock_inner();
                    if g.closing {
                        return Err(FreeVpnError::ScannerUnavailable(
                            "модуль останавливается".to_owned(),
                        ));
                    }
                    if g.starting
                        .as_ref()
                        .is_none_or(|s| s.seq != start_seq || s.cancelled)
                    {
                        if g.starting.as_ref().is_some_and(|s| s.seq == start_seq) {
                            g.starting = None;
                        }
                        StartOutcome::Aborted(g.scan.abort_before_spawn(now_unix))
                    } else {
                        let other_busy = g.find_junk.is_running()
                            || g.get_warp.is_running()
                            || g.active_kind.is_some()
                            || g.in_flight_creates > 0;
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
                        g.starting = None;
                        let snap = g.scan.status().clone();
                        StartOutcome::Ready(run_id, snap, cancel_rx)
                    }
                };

                match start_outcome {
                    StartOutcome::Aborted(aborted) => {
                        drop(task_slot);
                        (aborted, None)
                    }
                    StartOutcome::Ready(run_id, initial_status, cancel_rx) => {
                        let runtime_clone = self.clone();
                        let st_clone = st.clone();
                        let filters = normalize_filters(req.filters);
                        let nested = outer_warp.as_ref().is_some_and(|t| t.is_warp);
                        let allow_adaptive = req.override_awg.is_none();
                        let (started_tx, started_rx) = oneshot::channel::<()>();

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
                                    cancel_rx,
                                    started_rx,
                                )
                                .await;
                        });

                        *task_slot = Some(ActiveTask {
                            kind: ActiveKind::Scan(run_id),
                            handle,
                        });
                        drop(task_slot);
                        (initial_status, Some(started_tx))
                    }
                }
            }
        };

        // Инвалидируем `freevpn.state` при старте (или отмене до спавна) скана.
        if let Some(started_tx) = started_tx_opt {
            st.publish("scan_started").await;
            if st.should_publish_streams() {
                st.publish_scan_stream(&initial_status).await;
            }
            let _ = started_tx.send(());
        } else {
            st.publish("scan_finished").await;
            if st.should_publish_streams() {
                st.publish_scan_stream(&initial_status).await;
            }
        }
        Ok(initial_status)
    }

    // Фоновая задача сканера принимает зафиксированные параметры запуска по значению без лишней обёртки.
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
        mut cancel_rx: watch::Receiver<bool>,
        started_rx: oneshot::Receiver<()>,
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
                run_error = Some(e.to_string());
            }
            Ok(ProcessOutcome::Completed) => {
                if step0_hits == 0 && budget_ms > 0 && !*cancel_rx.borrow() {
                    let budget_deadline =
                        Instant::now() + Duration::from_millis(u64::from(budget_ms));
                    let candidates = adaptive_candidates_for(&base_awg);
                    let total_alt = candidates.len();
                    for (idx, cand) in candidates.into_iter().enumerate() {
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
                        let sig = match signature_hex_runtime(&cand, MAX_SCAN_SIGNATURE_RAW_BYTES) {
                            Ok(s) => s,
                            Err(e) => {
                                run_error = Some(e.to_string());
                                break;
                            }
                        };

                        let left_slots = (total_alt - idx) as u32;
                        let share = rem_ms / left_slots;
                        let trial_deadline = share.max(rem_ms.min(ADAPTIVE_MIN_TRIAL_MS));
                        let mut trial_cands = ADAPTIVE_MIN_CANDIDATES.max(
                            trial_deadline.saturating_mul(ADAPTIVE_CANDIDATES_PER_SEC) / 1000,
                        );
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
        let _ = started_rx.await;
        // Инвалидируем `freevpn.state` при завершении/остановке/ошибке скана.
        st.publish("scan_finished").await;
        if st.should_publish_streams() {
            st.publish_scan_stream(&final_status).await;
        }
    }

    // Один шаг запуска `awgm-warpscout` принимает ссылки на состояние адаптивного цикла без клонирования.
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
                    st_pub.publish_scan_stream(&snap).await;
                    st_pub.publish("scan_progress").await;
                }
            }
        });

        let res = run_warpscout_process(
            binary,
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
    /// и сохраняя уже найденные узлы (B23, B25), без вмешательства в новый прогон.
    pub async fn stop_scan(&self) -> ScanStatus {
        self.stop_scan_for_run(None).await
    }

    /// Останавливает ручной скан (при заданном `expected_run_id` — только совпадающий прогон, B25).
    pub async fn stop_scan_for_run(&self, expected_run_id: Option<u64>) -> ScanStatus {
        let target_run_id = {
            let mut g = self.lock_inner();
            if expected_run_id.is_none()
                && let Some(ref mut s) = g.starting
                && s.kind == StartingKind::Scan
            {
                s.cancelled = true;
                let _ = s.cancel_tx.send(true);
            }
            if let Some(ActiveKind::Scan(run_id)) = g.active_kind
                && expected_run_id.is_none_or(|wanted| wanted == run_id)
            {
                if let Some(tx) = &g.active_cancel {
                    let _ = tx.send(true);
                }
                Some(run_id)
            } else {
                None
            }
        };
        if let Some(run_id) = target_run_id {
            let handle = {
                let mut slot = self.task.lock().await;
                if slot.as_ref().map(|t| t.kind) == Some(ActiveKind::Scan(run_id)) {
                    slot.take().map(|t| t.handle)
                } else {
                    None
                }
            };
            if let Some(h) = handle {
                let _ = h.await;
            }
            let mut g = self.lock_inner();
            if g.active_kind == Some(ActiveKind::Scan(run_id)) {
                g.scan.stop_for_run(run_id, unix_now());
                g.active_kind = None;
                g.active_cancel = None;
            } else {
                g.scan.stop_for_run(run_id, unix_now());
            }
        }
        self.lock_inner().scan.status().clone()
    }

    /// Запускает серию `find-junk` через `AWGM_MODULE_DIR/bin/awgm-warpscout` (B31–B36).
    pub async fn start_find_junk(
        &self,
        st: St,
        req: FindJunkRequest,
        salt: u64,
        now_unix: i64,
    ) -> Result<FindJunkStatus, FreeVpnError> {
        let norm = normalize_find_junk_request(req)?;

        let (initial_status, started_tx_opt) = {
            let Some(binary) = self.binary_path() else {
                return Err(FreeVpnError::ScannerUnavailable(
                    "модуль сканера awgm-warpscout не найден".to_owned(),
                ));
            };
            // Короткий `op_lock` только на чтение состояния и фиксацию защищаемых ключей (не поверх сети).
            let (data, initial_primary_pub, start_seq, mut start_cancel_rx) = {
                let _op_lock = st.op_lock.lock().await;
                let data = st.data();
                let Some(primary) = &data.account else {
                    return Err(FreeVpnError::NoAccount(
                        "учётная запись WARP не зарегистрирована".to_owned(),
                    ));
                };
                if norm.i1_profile == "custom" && data.config.awg.i1.trim().is_empty() {
                    return Err(FreeVpnError::InvalidInput(
                        "для режима custom сначала задайте сигнатуру I1 в настройках маскировки"
                            .to_owned(),
                    ));
                }
                let primary_pub = primary.public_key.clone();
                let mut protected_keys = vec![primary_pub.clone()];
                if let Some(scan_acct) = &data.scan_account
                    && !scan_acct.public_key.is_empty()
                    && scan_acct.public_key != primary_pub
                {
                    protected_keys.push(scan_acct.public_key.clone());
                }
                let mut g = self.lock_inner();
                if g.closing {
                    return Err(FreeVpnError::ScannerUnavailable(
                        "модуль останавливается".to_owned(),
                    ));
                }
                if g.scan.is_running()
                    || g.find_junk.is_running()
                    || g.get_warp.is_running()
                    || g.active_kind.is_some()
                    || g.starting.is_some()
                    || g.in_flight_creates > 0
                {
                    return Err(FreeVpnError::ScannerBusy("сканер уже занят".to_owned()));
                }
                g.next_start_seq = g.next_start_seq.wrapping_add(1);
                let seq = g.next_start_seq;
                let (cancel_tx, cancel_rx) = watch::channel(false);
                g.starting = Some(StartingRun {
                    kind: StartingKind::FindJunk,
                    seq,
                    cancelled: false,
                    cancel_tx,
                    protected_keys,
                });
                (data, primary_pub, seq, cancel_rx)
            };
            let _starting_guard = StartingGuard {
                inner: self.inner.clone(),
                seq: start_seq,
            };

            let snapshot = st.snapshot_with_routes(&data).await?;
            let resolved_route = resolve_scan_route(
                &norm.ifname,
                &data.config.scan_interface,
                snapshot.tunnels(),
                snapshot.default_wan(),
            )?;
            let scan_iface = resolved_route.ifname;
            let outer_warp = resolved_route.outer_tunnel;
            if norm.i1_profile == "custom" && !outer_warp.as_ref().is_some_and(|t| t.is_warp) {
                let _ = signature_hex_runtime(&data.config.awg, MAX_SCAN_SIGNATURE_RAW_BYTES)?;
            }
            let aborted_early = {
                let mut g = self.lock_inner();
                if g.closing {
                    return Err(FreeVpnError::ScannerUnavailable(
                        "модуль останавливается".to_owned(),
                    ));
                }
                if g.starting
                    .as_ref()
                    .is_none_or(|s| s.seq != start_seq || s.cancelled)
                {
                    if g.starting.as_ref().is_some_and(|s| s.seq == start_seq) {
                        g.starting = None;
                    }
                    Some(
                        g.find_junk
                            .abort_before_spawn(&norm, scan_iface.clone(), now_unix),
                    )
                } else {
                    None
                }
            };
            if let Some(aborted) = aborted_early {
                (aborted, None)
            } else {
                let scan_account_opt = resolve_or_register_scan_account_cancellable(
                    self,
                    &st,
                    &data,
                    &snapshot,
                    outer_warp.as_ref(),
                    None,
                    Some(&mut start_cancel_rx),
                    now_unix,
                    "подбор маскировки",
                )
                .await?;
                let Some(scan_account) = scan_account_opt else {
                    let aborted = {
                        let mut g = self.lock_inner();
                        if g.closing {
                            return Err(FreeVpnError::ScannerUnavailable(
                                "модуль останавливается".to_owned(),
                            ));
                        }
                        if g.starting.as_ref().is_some_and(|s| s.seq == start_seq) {
                            g.starting = None;
                        }
                        g.find_junk
                            .abort_before_spawn(&norm, scan_iface.clone(), now_unix)
                    };
                    st.publish("find_junk_finished").await;
                    if st.should_publish_streams() {
                        st.publish_find_junk_stream(&aborted).await;
                    }
                    return Ok(aborted);
                };
                self.add_starting_protected_key(start_seq, &scan_account.public_key);

                // Короткий `op_lock` при переходе к активному подбору: сверяем актуальность аккаунта и настроек.
                let _op_lock = st.op_lock.lock().await;
                let fresh_data = st.data();
                if fresh_data
                    .account
                    .as_ref()
                    .map(|a| a.public_key.as_str())
                    != Some(initial_primary_pub.as_str())
                {
                    return Err(FreeVpnError::Conflict(
                        "учётная запись WARP изменилась во время подготовки подбора — повторите запуск"
                            .to_owned(),
                    ));
                }
                let scan_key_valid = fresh_data
                    .account
                    .as_ref()
                    .is_some_and(|a| a.public_key == scan_account.public_key)
                    || fresh_data
                        .scan_account
                        .as_ref()
                        .is_some_and(|a| a.public_key == scan_account.public_key);
                if !scan_key_valid {
                    return Err(FreeVpnError::Conflict(
                        "ключ сканера WARP изменился во время подготовки — повторите запуск"
                            .to_owned(),
                    ));
                }
                if norm.ifname.trim().is_empty()
                    && fresh_data.config.scan_interface != data.config.scan_interface
                {
                    return Err(FreeVpnError::Conflict(
                        "интерфейс сканирования изменился во время подготовки — повторите запуск"
                            .to_owned(),
                    ));
                }

                let base_awg = fresh_data.config.awg.clone();
                if norm.i1_profile == "custom" {
                    if base_awg.i1.trim().is_empty() {
                        return Err(FreeVpnError::InvalidInput(
                            "для режима custom сначала задайте сигнатуру I1 в настройках маскировки"
                                .to_owned(),
                        ));
                    }
                    if !outer_warp.as_ref().is_some_and(|t| t.is_warp) {
                        let _ = signature_hex_runtime(&base_awg, MAX_SCAN_SIGNATURE_RAW_BYTES)?;
                    }
                }
                let used_ipv4 = snapshot.used_ipv4().to_vec();

                let mut task_slot = self.task.lock().await;
                let start_outcome = {
                    let mut g = self.lock_inner();
                    if g.closing {
                        return Err(FreeVpnError::ScannerUnavailable(
                            "модуль останавливается".to_owned(),
                        ));
                    }
                    if g.starting
                        .as_ref()
                        .is_none_or(|s| s.seq != start_seq || s.cancelled)
                    {
                        if g.starting.as_ref().is_some_and(|s| s.seq == start_seq) {
                            g.starting = None;
                        }
                        StartOutcome::Aborted(
                            g.find_junk
                                .abort_before_spawn(&norm, scan_iface.clone(), now_unix),
                        )
                    } else {
                        let other_busy = g.scan.is_running()
                            || g.get_warp.is_running()
                            || g.active_kind.is_some()
                            || g.in_flight_creates > 0;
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
                        g.starting = None;
                        let snap = g.find_junk.status().clone();
                        StartOutcome::Ready(run_id, snap, cancel_rx)
                    }
                };

                match start_outcome {
                    StartOutcome::Aborted(aborted) => {
                        drop(task_slot);
                        (aborted, None)
                    }
                    StartOutcome::Ready(run_id, initial_status, cancel_rx) => {
                        let runtime_clone = self.clone();
                        let st_clone = st.clone();
                        let (started_tx, started_rx) = oneshot::channel::<()>();
                        let handle = tokio::spawn(async move {
                            runtime_clone
                                .execute_find_junk_task(
                                    st_clone,
                                    binary,
                                    run_id,
                                    norm,
                                    scan_account,
                                    base_awg,
                                    scan_iface,
                                    outer_warp,
                                    used_ipv4,
                                    salt,
                                    cancel_rx,
                                    started_rx,
                                )
                                .await;
                        });

                        *task_slot = Some(ActiveTask {
                            kind: ActiveKind::FindJunk(run_id),
                            handle,
                        });
                        drop(task_slot);
                        (initial_status, Some(started_tx))
                    }
                }
            }
        };

        // Инвалидируем `freevpn.state` при старте (или отмене до спавна) подбора.
        if let Some(started_tx) = started_tx_opt {
            st.publish("find_junk_started").await;
            if st.should_publish_streams() {
                st.publish_find_junk_stream(&initial_status).await;
            }
            let _ = started_tx.send(());
        } else {
            st.publish("find_junk_finished").await;
            if st.should_publish_streams() {
                st.publish_find_junk_stream(&initial_status).await;
            }
        }
        Ok(initial_status)
    }

    // Фоновая задача подбора маскировки принимает неизменяемый снимок параметров запуска по значению.
    #[allow(clippy::too_many_arguments)]
    async fn execute_find_junk_task(
        &self,
        st: St,
        binary: PathBuf,
        run_id: u64,
        norm: FindJunkRequest,
        scan_account: WarpAccount,
        base_awg: AwgParams,
        pinned_iface: String,
        outer_warp: Option<TunnelRef>,
        used_ipv4: Vec<String>,
        salt: u64,
        mut cancel_rx: watch::Receiver<bool>,
        started_rx: oneshot::Receiver<()>,
    ) {
        let outer_is_warp = outer_warp.as_ref().is_some_and(|t| t.is_warp);
        let mut sample = build_sample_endpoints(norm.per_subnet, outer_is_warp, salt);
        if let Some(outer) = outer_warp.as_ref()
            && outer.is_warp
            && let Some((host, _)) = outer.endpoint.trim().split_once(':')
            && let Some(outer_ip) = bare_ip_host(host)
        {
            sample.retain(|ep| ep.split_once(':').is_none_or(|(ip, _)| ip != outer_ip));
        }

        let mut run_error: Option<String> = None;
        let mut was_cancelled = false;

        for attempt_num in 1..=norm.max_attempts {
            if *cancel_rx.borrow() {
                was_cancelled = true;
                break;
            }
            let attempt_salt = salt.wrapping_add(u64::from(attempt_num).wrapping_mul(0x9e37_79b9));
            let (awg, used_profile) =
                match generate_find_junk_candidate(&norm.i1_profile, &base_awg, attempt_salt) {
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
                st.publish_find_junk_stream(&progress_snap).await;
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

            let build_ctx = ScanBuildContext {
                ifname: &pinned_iface,
                outer_warp: outer_warp.as_ref(),
                exclude_endpoints: &[],
                used_ipv4: &used_ipv4,
                salt: attempt_salt,
            };
            let mut params =
                match build_scan_params_for_route(&attempt_req, &scan_account, &awg, &build_ctx) {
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

            let outcome = run_warpscout_process(
                &binary,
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
                        if !ep.is_empty()
                            && hit_endpoints.insert(ep.to_owned())
                            && ev.ping_ms > 0
                        {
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
                st.publish_find_junk_stream(&snap).await;
                st.publish("find_junk_progress").await;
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
                        let valid = validate_awg_params(merged)?;
                        d.set_awg(valid);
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
                g.active_find_junk_key = None;
            }
            g.find_junk.status().clone()
        };

        if let Some(ref err) = run_error {
            log::warn(format_args!("подбор маскировки завершился ошибкой: {err}"));
        }
        let _ = started_rx.await;
        // Инвалидируем `freevpn.state` при завершении/остановке/ошибке/применении.
        if applied_attempt.is_some() {
            st.publish("find_junk_applied").await;
        }
        st.publish("find_junk_finished").await;
        if st.should_publish_streams() {
            st.publish_find_junk_stream(&final_status).await;
        }
    }

    /// Останавливает активный `find-junk` (идемпотентно), сохраняя лучшую завершённую попытку
    /// и `run_id` для ручного `POST /find-junk/apply` (B34), без вмешательства в новый прогон.
    pub async fn stop_find_junk(&self) -> FindJunkStatus {
        self.stop_find_junk_for_run(None).await
    }

    /// Останавливает `find-junk` (при заданном `expected_run_id` — только совпадающий прогон, B34).
    pub async fn stop_find_junk_for_run(&self, expected_run_id: Option<u64>) -> FindJunkStatus {
        let target_run_id = {
            let mut g = self.lock_inner();
            if expected_run_id.is_none()
                && let Some(ref mut s) = g.starting
                && s.kind == StartingKind::FindJunk
            {
                s.cancelled = true;
                let _ = s.cancel_tx.send(true);
            }
            if let Some(ActiveKind::FindJunk(run_id)) = g.active_kind
                && expected_run_id.is_none_or(|wanted| wanted == run_id)
            {
                if let Some(tx) = &g.active_cancel {
                    let _ = tx.send(true);
                }
                Some(run_id)
            } else {
                None
            }
        };
        if let Some(run_id) = target_run_id {
            let handle = {
                let mut slot = self.task.lock().await;
                if slot.as_ref().map(|t| t.kind) == Some(ActiveKind::FindJunk(run_id)) {
                    slot.take().map(|t| t.handle)
                } else {
                    None
                }
            };
            if let Some(h) = handle {
                let _ = h.await;
            }
            let mut g = self.lock_inner();
            if g.active_kind == Some(ActiveKind::FindJunk(run_id)) {
                g.find_junk.stop_for_run(run_id, unix_now());
                g.active_kind = None;
                g.active_cancel = None;
                g.active_find_junk_key = None;
            } else {
                g.find_junk.stop_for_run(run_id, unix_now());
            }
        }
        self.lock_inner().find_junk.status().clone()
    }

    /// Помечает рантайм останавливающимся и немедленно шлёт отмену всем подготавливаемым
    /// и активным операциям до закрытия HTTP-сервера.
    pub fn begin_shutdown(&self) {
        let mut g = self.lock_inner();
        g.closing = true;
        if let Some(ref mut s) = g.starting {
            s.cancelled = true;
            let _ = s.cancel_tx.send(true);
        }
        if let Some(tx) = &g.active_cancel {
            let _ = tx.send(true);
        }
    }

    /// Штатная остановка всех запущенных сканов и фоновых задач регистрации/очистки при завершении модуля.
    pub async fn shutdown(&self) {
        self.begin_shutdown();
        let handle = {
            let mut slot = self.task.lock().await;
            slot.take().map(|t| t.handle)
        };
        if let Some(h) = handle {
            let _ = h.await;
        }
        loop {
            let handles: Vec<JoinHandle<()>> = {
                let mut g = self.lock_inner();
                std::mem::take(&mut g.bg_tasks).into_values().collect()
            };
            if handles.is_empty() {
                break;
            }
            for h in handles {
                let _ = h.await;
            }
        }
    }
}

/// Пытается подтверждённо снять неиспользованную регистрацию Cloudflare (`2xx`/`404`).
/// Если удалённое снятие не удалось, сохраняет запись в долговечный `pendingRetire` на диске
/// и будит фоновое снятие, чтобы живой токен не был потерян.
pub(crate) async fn retire_or_queue_pending(
    st: &St,
    acct: &WarpAccount,
    route: Option<(String, Vec<String>)>,
    label: &str,
) {
    if !acct.can_retire_remotely() {
        return;
    }
    let context = format!("{label} не снята удалённо");
    if warp_http::retire_account_confirmed(&st.fetch, acct, route.clone(), &context).await {
        return;
    }
    let to_queue = acct.clone();
    match st
        .update(move |d| Ok(d.push_pending_retire(to_queue)))
        .await
    {
        Ok(true) => st.wake_retire(route),
        Ok(false) => {}
        Err(e) => log::warn(format_args!(
            "{label} не удалось сохранить в pendingRetire: {e}"
        )),
    }
}

/// Ожидает завершения координируемой фоновой регистрации, немедленно выходя при отмене.
pub(crate) async fn await_in_flight_reg(
    mut rx: InFlightRegRx,
    mut cancel_rx: Option<&mut watch::Receiver<bool>>,
) -> Result<Option<WarpAccount>, FreeVpnError> {
    if let Some(res) = rx.borrow().clone() {
        return match res {
            Ok(acct) => Ok(Some(acct)),
            Err(e) => Err(e),
        };
    }
    match cancel_rx.as_mut() {
        Some(cancel) => loop {
            if *cancel.borrow() {
                return Ok(None);
            }
            tokio::select! {
                biased;
                changed = cancel.changed() => {
                    if changed.is_err() || *cancel.borrow() {
                        return Ok(None);
                    }
                }
                waited = rx.changed() => {
                    if let Some(res) = rx.borrow().clone() {
                        return match res {
                            Ok(acct) => Ok(Some(acct)),
                            Err(e) => Err(e),
                        };
                    }
                    if waited.is_err() {
                        return Err(FreeVpnError::Upstream(
                            "фоновая задача регистрации завершилась без результата".to_owned(),
                        ));
                    }
                }
            }
        },
        None => loop {
            if let Some(res) = rx.borrow().clone() {
                return match res {
                    Ok(acct) => Ok(Some(acct)),
                    Err(e) => Err(e),
                };
            }
            if rx.changed().await.is_err() {
                return Err(FreeVpnError::Upstream(
                    "фоновая задача регистрации завершилась без результата".to_owned(),
                ));
            }
        },
    }
}

/// Вычищает известные секреты аккаунтов из произвольного текста ошибки/предупреждения.
fn redact_data_secrets(raw: &str, data: &ModuleData) -> String {
    let mut secrets: Vec<&str> = Vec::new();
    for acct in [data.account.as_ref(), data.scan_account.as_ref()]
        .into_iter()
        .flatten()
    {
        for s in [&acct.private_key, &acct.token, &acct.license] {
            let t = s.trim();
            if !t.is_empty() && !secrets.contains(&t) {
                secrets.push(t);
            }
        }
    }
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut out = raw.to_owned();
    for s in secrets {
        out = out.replace(s, "<redacted>");
    }
    bound_scan_error(&out)
}

enum ScanSlotSave {
    Stored,
    Existing(Box<WarpAccount>),
}

/// Выбирает готовый свободный аккаунт или регистрирует отдельную запись `scan_account`
/// вне `op_lock` через координируемую отслеживаемую фоновую задачу: при отмене и немедленном
/// повторном запуске вторая операция присоединяется к идущей регистрации без дублей и утечек.
#[allow(clippy::too_many_arguments)]
// Общая точка разрешения слота сканера для scan, find-junk и «Получить WARP» без дублирования.
pub(crate) async fn resolve_or_register_scan_account_cancellable(
    runtime: &ScannerRuntime,
    st: &St,
    data: &ModuleData,
    snapshot: &SnapshotDir,
    outer_warp: Option<&TunnelRef>,
    explicit_api_route: Option<(String, Vec<String>)>,
    cancel_rx: Option<&mut watch::Receiver<bool>>,
    now_unix: i64,
    op_label: &str,
) -> Result<Option<WarpAccount>, FreeVpnError> {
    match plan_scan_account_for_route(data, snapshot.tunnels(), outer_warp)? {
        ScanAccountPlan::Ready(acct) => Ok(Some(acct)),
        ScanAccountPlan::NeedDedicated {
            avoid_pub_key,
            fallback_interrupt,
        } => {
            if cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
                return Ok(None);
            }
            let api_route = api::effective_warp_route(explicit_api_route, &data.config);
            let st_bg = st.clone();
            let used_ipv4 = snapshot.used_ipv4().to_vec();
            let primary_ip = data
                .account
                .as_ref()
                .map(|a| a.address_v4.clone())
                .unwrap_or_default();
            let avoid_bg = avoid_pub_key.clone();
            let outer_names_bg: Vec<String> = outer_warp
                .map(|o| vec![o.name.clone()])
                .unwrap_or_default();
            let rx = runtime.start_or_join_registration(InFlightRegKind::Scan, move || async move {
                if !st_bg.fetch.is_available() {
                    return Err(FreeVpnError::Upstream(
                        "сетевой загрузчик недоступен для регистрации отдельной записи сканера"
                            .to_owned(),
                    ));
                }
                let secret = warp_http::random_secret_bytes()?;
                let mut fresh = match warp_http::register_scan_account(
                    &st_bg.fetch,
                    &st_bg.store,
                    secret,
                    now_unix,
                    api_route.clone(),
                )
                .await
                {
                    Ok(acct) => {
                        if !st_bg.data().pending_retire.is_empty() {
                            st_bg.wake_retire(api_route.clone());
                        }
                        acct
                    }
                    Err(err) => {
                        if !st_bg.data().pending_retire.is_empty() {
                            st_bg.wake_retire(api_route.clone());
                        }
                        return Err(err);
                    }
                };
                if !avoid_bg.is_empty() && fresh.public_key.trim() == avoid_bg {
                    retire_or_queue_pending(
                        &st_bg,
                        &fresh,
                        api_route,
                        "запись сканера WARP (совпадение ключа)",
                    )
                    .await;
                    return Err(FreeVpnError::KeyInUse {
                        message: "ключ новой учётной записи совпал с ключом внешнего туннеля"
                            .to_owned(),
                        tunnels: outer_names_bg,
                    });
                }
                fresh.address_v4 = pick_non_colliding_ipv4("172.16.0.3", &used_ipv4, &[&primary_ip]);
                let to_store = fresh.clone();
                let save_res = {
                    let _op_lock = st_bg.op_lock.lock().await;
                    st_bg
                        .update(move |d| {
                            if d.account.is_none() {
                                return Err(FreeVpnError::NoAccount(
                                    "учётная запись WARP удалена во время подготовки скана"
                                        .to_owned(),
                                ));
                            }
                            if let Some(existing) = &d.scan_account {
                                return Ok(ScanSlotSave::Existing(Box::new(existing.clone())));
                            }
                            d.scan_account = Some(to_store);
                            Ok(ScanSlotSave::Stored)
                        })
                        .await
                };
                match save_res {
                    Ok(ScanSlotSave::Stored) => {
                        log::info("зарегистрирована отдельная учётная запись WARP для сканера");
                        Ok(fresh)
                    }
                    Ok(ScanSlotSave::Existing(existing)) => {
                        retire_or_queue_pending(
                            &st_bg,
                            &fresh,
                            api_route,
                            "дублирующая запись сканера WARP",
                        )
                        .await;
                        Ok(*existing)
                    }
                    Err(err) => {
                        retire_or_queue_pending(
                            &st_bg,
                            &fresh,
                            api_route,
                            "несохранённая запись сканера WARP",
                        )
                        .await;
                        Err(err)
                    }
                }
            });

            let reg_res = await_in_flight_reg(rx, cancel_rx).await;
            match reg_res {
                Ok(None) => Ok(None),
                Ok(Some(fresh)) => {
                    if !avoid_pub_key.is_empty() && fresh.public_key.trim() == avoid_pub_key {
                        let outer_names = outer_warp
                            .map(|o| vec![o.name.clone()])
                            .unwrap_or_default();
                        return Err(FreeVpnError::KeyInUse {
                            message:
                                "ключ отдельной учётной записи сканера совпал с ключом внешнего туннеля"
                                    .to_owned(),
                            tunnels: outer_names,
                        });
                    }
                    Ok(Some(fresh))
                }
                Err(FreeVpnError::NoAccount(msg)) => Err(FreeVpnError::NoAccount(msg)),
                Err(FreeVpnError::KeyInUse { message, tunnels }) => {
                    Err(FreeVpnError::KeyInUse { message, tunnels })
                }
                Err(reg_err) => {
                    let safe_err = redact_data_secrets(&reg_err.to_string(), data);
                    if let Some((fallback_acct, tun_name)) = fallback_interrupt {
                        log::warn(format_args!(
                            "отдельная учётная запись для сканера не получена ({safe_err}) — {op_label} идёт ключом туннеля {tun_name:?} и кратко прервёт его соединение"
                        ));
                        Ok(Some(fallback_acct))
                    } else {
                        let owner_names: Vec<String> = data
                            .account
                            .as_ref()
                            .map(|primary| {
                                key_owners_in_list(
                                    snapshot.tunnels(),
                                    &data.tunnel_accounts,
                                    &primary.public_key,
                                )
                                .into_iter()
                                .map(|t| t.name)
                                .collect()
                            })
                            .unwrap_or_default();
                        Err(FreeVpnError::KeyInUse {
                            message: format!(
                                "ключ аккаунта WARP занят, а отдельную запись для сканера завести не удалось: {safe_err}"
                            ),
                            tunnels: owner_names,
                        })
                    }
                }
            }
        }
    }
}

fn validate_scan_request_inputs(req: &ScanRequest) -> Result<(), FreeVpnError> {
    if req.endpoints.len() > crate::scanner::MAX_SCAN_CANDIDATES {
        return Err(FreeVpnError::InvalidInput(format!(
            "в списке endpoint больше {} адресов",
            crate::scanner::MAX_SCAN_CANDIDATES
        )));
    }
    for ep in &req.endpoints {
        valid_ipv4_endpoint(ep)?;
    }
    if req.timeout_ms != 0 && !(100..=30_000).contains(&req.timeout_ms) {
        return Err(FreeVpnError::InvalidInput(
            "таймаут сканирования вне допустимого диапазона (100..=30000 мс)".to_owned(),
        ));
    }
    let _ = validate_scan_iface_name(&req.ifname)?;
    if let Some(ovr) = &req.override_awg {
        let _ = validate_awg_params(ovr.clone())?;
    }
    Ok(())
}

pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
