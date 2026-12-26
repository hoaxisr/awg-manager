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
use crate::autoswap::{AutoEnd, AutoRun};
use crate::data::ModuleData;
use crate::error::FreeVpnError;
use crate::get_warp::{
    AutoTask, GetWarpCoordinator, GetWarpRequest, GetWarpStatus, GetWarpTaskArgs, execute_get_warp_task,
    validate_get_warp_request,
};
use crate::log;
use crate::runtime::SnapshotDir;
use crate::scanner::{
    ADAPTIVE_CANDIDATES_PER_SEC, ADAPTIVE_MIN_CANDIDATES, ADAPTIVE_MIN_TRIAL_MS,
    ERR_SCANNER_UNAVAILABLE, EngineAwg, EngineEvent, FindJunkCoordinator, FindJunkRequest,
    FindJunkStatus, JunkAttempt, LimitedStderr, MAX_ENGINE_LINE_BYTES, ResolvedScanRoute,
    ScanAccountPlan, ScanBuildContext, ScanCoordinator, ScanParams, ScanRequest, ScanStage,
    ScanStatus, adaptive_budget_ms, adaptive_candidate, adaptive_profiles_for, bound_scan_error,
    build_sample_endpoints, build_scan_params_for_route, find_junk_deadline_ms,
    generate_find_junk_candidate, is_usable_junk_attempt, merge_preserved_awg3,
    normalize_find_junk_request, parse_engine_event_line, plan_scan_account_for_route,
    resolve_scan_route, scanner_binary_path, validate_scan_common_inputs,
};
use crate::warp::{
    AwgParams, Filters, MAX_SCAN_SIGNATURE_RAW_BYTES, NESTED_SIGNATURE_MAX, Protocol, TunnelRef,
    WarpAccount, bare_ip_host, fit_signature_runtime, key_owners_in_list, normalize_filters,
    pick_non_colliding_ipv4, resolve_awg_for_conf, signature_hex_runtime, validate_awg_params,
};
use crate::warp_http;

/// Штатное ожидание мягкой остановки `awgm-warpscout` после `SIGTERM` перед `SIGKILL` (B23).
pub const DEFAULT_KILL_GRACE: Duration = Duration::from_secs(3);

/// Запас поверх `deadline_ms` сканера для страховки зависшего процесса (B23).
pub(crate) const HARD_DEADLINE_GRACE: Duration = Duration::from_secs(5);

/// Минимальный интервал публикации обновлений `progress` в потоки ядра.
pub(crate) const STREAM_PROGRESS_THROTTLE: Duration = Duration::from_millis(700);

/// Подготовленный шаг адаптивного перебора маскировки (B28–B30).
pub(crate) struct AdaptiveTrialSpec {
    pub index: usize,
    pub total: usize,
    pub candidate: AwgParams,
    pub params: ScanParams,
    pub hard_deadline: Instant,
}

/// Единый пошаговый планировщик адаптивного перебора для ручного скана и «Получить WARP».
pub(crate) struct AdaptivePlanner {
    base_awg: AwgParams,
    profiles: std::vec::IntoIter<&'static str>,
    total: usize,
    index: usize,
    budget_deadline: Instant,
}

impl AdaptivePlanner {
    pub fn new(base_awg: &AwgParams, budget_ms: u32) -> Self {
        let profiles = if budget_ms > 0 {
            adaptive_profiles_for(base_awg)
        } else {
            Vec::new()
        };
        let total = profiles.len();
        Self {
            base_awg: base_awg.clone(),
            profiles: profiles.into_iter(),
            total,
            index: 0,
            budget_deadline: Instant::now() + Duration::from_millis(u64::from(budget_ms)),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    pub fn budget_expired(&self) -> bool {
        Instant::now() >= self.budget_deadline
    }

    pub fn next_trial(
        &mut self,
        base_params: &ScanParams,
    ) -> Result<Option<AdaptiveTrialSpec>, FreeVpnError> {
        let Some(profile) = self.profiles.next() else {
            return Ok(None);
        };
        let rem_ms = self
            .budget_deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u32;
        if rem_ms < 100 {
            return Ok(None);
        }
        let candidate = adaptive_candidate(profile, &self.base_awg)?;
        let sig = signature_hex_runtime(&candidate, MAX_SCAN_SIGNATURE_RAW_BYTES)?;
        let left_slots = (self.total - self.index) as u32;
        let share = rem_ms / left_slots;
        let trial_deadline = share.max(rem_ms.min(ADAPTIVE_MIN_TRIAL_MS));
        let mut trial_cands = ADAPTIVE_MIN_CANDIDATES
            .max(trial_deadline.saturating_mul(ADAPTIVE_CANDIDATES_PER_SEC) / 1000);
        if base_params.max_candidates > 0 {
            trial_cands = trial_cands.min(base_params.max_candidates);
        }
        let mut params = base_params.clone();
        params.awg = EngineAwg {
            jc: candidate.jc,
            jmin: candidate.jmin,
            jmax: candidate.jmax,
            i: sig,
        };
        params.deadline_ms = trial_deadline;
        params.max_candidates = trial_cands;
        let hard_deadline = (Instant::now()
            + Duration::from_millis(u64::from(trial_deadline))
            + HARD_DEADLINE_GRACE)
            .min(self.budget_deadline + HARD_DEADLINE_GRACE);
        let index = self.index;
        self.index += 1;
        Ok(Some(AdaptiveTrialSpec {
            index,
            total: self.total,
            candidate,
            params,
            hard_deadline,
        }))
    }
}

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
    run_id: u64,
    cancelled: bool,
    cancel_tx: watch::Sender<bool>,
    done_rx: watch::Receiver<bool>,
    protected_keys: Vec<String>,
}

struct StartingGuard {
    inner: Arc<StdMutex<ScannerInner>>,
    st: St,
    seq: u64,
    kind: StartingKind,
    run_id: u64,
    done_tx: watch::Sender<bool>,
}

impl Drop for StartingGuard {
    fn drop(&mut self) {
        enum DroppedStatus {
            Scan(Box<ScanStatus>),
            FindJunk(Box<FindJunkStatus>),
        }
        let dropped_snap = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if g.starting.as_ref().is_some_and(|s| s.seq == self.seq) {
                g.starting = None;
                let now = unix_now();
                match self.kind {
                    StartingKind::Scan => {
                        g.scan.finish(self.run_id, None, None, true, now);
                        Some(DroppedStatus::Scan(Box::new(g.scan.status().clone())))
                    }
                    StartingKind::FindJunk => {
                        g.find_junk.finish(self.run_id, None, None, true, now);
                        Some(DroppedStatus::FindJunk(Box::new(
                            g.find_junk.status().clone(),
                        )))
                    }
                }
            } else {
                None
            }
        };
        let _ = self.done_tx.send(true);
        if let Some(snap) = dropped_snap
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let st = self.st.clone();
            handle.spawn(async move {
                match snap {
                    DroppedStatus::Scan(snap) => {
                        st.publish("scan_finished").await;
                        if st.should_publish_streams() {
                            st.publish_scan_stream(&snap).await;
                        }
                    }
                    DroppedStatus::FindJunk(snap) => {
                        st.publish("find_junk_finished").await;
                        if st.should_publish_streams() {
                            st.publish_find_junk_stream(&snap).await;
                        }
                    }
                }
            });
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
        g.notify_account_idle_if_free();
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
        g.notify_account_idle_if_free();
    }
}

/// Метка «поиск нужен пользователю»: пока она жива, автоподмена не начинается.
pub(crate) struct UserTurn {
    inner: Arc<StdMutex<ScannerInner>>,
}

impl Drop for UserTurn {
    fn drop(&mut self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.user_turns = g.user_turns.saturating_sub(1);
    }
}

struct ActiveTask {
    kind: ActiveKind,
    handle: JoinHandle<()>,
}

enum ManualPrepKind<'a> {
    Scan { ifname: &'a str },
    FindJunk { norm: &'a FindJunkRequest },
}

struct PreparedManualRun {
    binary: PathBuf,
    run_id: u64,
    start_seq: u64,
    fresh_data: ModuleData,
    snapshot: SnapshotDir,
    resolved_route: ResolvedScanRoute,
    scan_account: WarpAccount,
    _starting_guard: StartingGuard,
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
    user_turns: usize,
    in_flight_primary_reg: Option<InFlightRegRx>,
    in_flight_scan_reg: Option<InFlightRegRx>,
    bg_tasks: BTreeMap<u64, JoinHandle<()>>,
    next_bg_id: u64,
    starting: Option<StartingRun>,
    next_start_seq: u64,
    closing: bool,
    account_idle: Arc<tokio::sync::Notify>,
}

impl ScannerInner {
    fn is_any_busy(&self) -> bool {
        self.scan.is_running()
            || self.find_junk.is_running()
            || self.get_warp.is_running()
            || self.active_kind.is_some()
            || self.starting.is_some()
            || self.in_flight_creates > 0
    }

    fn is_operation_busy_for_account(&self) -> bool {
        self.get_warp.is_running()
            || matches!(self.active_kind, Some(ActiveKind::GetWarp(_)))
            || self.in_flight_primary_reg.is_some()
            || self.in_flight_scan_reg.is_some()
            || self.in_flight_creates > 0
    }

    fn notify_account_idle_if_free(&self) {
        if !self.is_operation_busy_for_account() {
            self.account_idle.notify_waiters();
        }
    }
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
        self.lock_inner().get_warp.manual().clone()
    }

    /// Проверяет, запрещены ли сейчас мутации аккаунтов из-за активного «Получить WARP»,
    /// фоновой регистрации или незавершённого `POST /tunnels`.
    pub fn is_operation_busy_for_account(&self) -> bool {
        self.lock_inner().is_operation_busy_for_account()
    }

    /// Ждёт освобождения операции «Получить WARP», фоновой регистрации и незавершённых `POST/PUT` WARP.
    pub async fn wait_account_idle(&self) {
        let notify = self.lock_inner().account_idle.clone();
        loop {
            let notified = notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.is_operation_busy_for_account() {
                return;
            }
            notified.await;
        }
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

    /// Координирует in-flight регистрацию слота: под замком проверяет уже идущую регистрацию,
    /// затем повторно проверяет запись на диске (чтобы почти одновременный второй запуск не
    /// плодил дубли после освобождения слота), и лишь затем запускает одну фоновую задачу.
    pub(crate) fn start_or_join_registration<C, F, Fut>(
        &self,
        kind: InFlightRegKind,
        existing_on_disk: C,
        make_fut: F,
    ) -> InFlightRegRx
    where
        C: FnOnce() -> Option<WarpAccount>,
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
        if let Some(acct) = existing_on_disk() {
            let (_tx, rx) = watch::channel(Some(Ok(acct)));
            return rx;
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

    pub fn is_reg_in_flight(&self) -> bool {
        let g = self.lock_inner();
        g.in_flight_primary_reg.is_some() || g.in_flight_scan_reg.is_some()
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
        let out = f(&mut g.get_warp);
        g.notify_account_idle_if_free();
        out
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
        g.notify_account_idle_if_free();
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

    /// Запускает единую фоновую операцию «Получить WARP» без сетевых ожиданий в HTTP-обработчике.
    pub async fn start_get_warp(
        &self,
        st: St,
        req: GetWarpRequest,
        salt: u64,
        now_unix: i64,
    ) -> Result<GetWarpStatus, FreeVpnError> {
        self.launch_get_warp(st, req, salt, now_unix, None).await
    }

    /// Начинает автоподмену сервера туннеля `id` тем же путём, что и «Найти другой сервер»; итог
    /// придёт в канал. Занятый пользователем поиск — `ScannerBusy`.
    pub(crate) async fn start_auto_swap(
        &self,
        st: St,
        id: &str,
        run: AutoRun,
        now_unix: i64,
    ) -> Result<oneshot::Receiver<AutoEnd>, FreeVpnError> {
        let (done, end) = oneshot::channel();
        let req = GetWarpRequest {
            target_id: id.to_owned(),
            max_candidates: run.search.candidates(),
            ..GetWarpRequest::default()
        };
        let auto = AutoTask { run, before: None, written: None, mask: String::new(), done };
        self.launch_get_warp(st, req, api::salt_now(), now_unix, Some(auto)).await?;
        Ok(end)
    }

    /// Отменяет автоподмену, если идёт она, и ждёт конца поиска. Уже отправленную ядру запись не
    /// ждёт: до ответа занятость держит она.
    pub(crate) async fn stop_auto(&self) {
        let run_id = {
            let g = self.lock_inner();
            let s = g.get_warp.status();
            (s.running && s.auto).then_some(s.run_id)
        };
        if let Some(run_id) = run_id {
            self.stop_get_warp_for_run(Some(run_id)).await;
        }
    }

    /// Уступает поиск пользователю: автоподмена отменена и не начнётся, пока жива метка.
    pub(crate) async fn yield_auto(&self) -> UserTurn {
        self.lock_inner().user_turns += 1;
        let turn = UserTurn { inner: self.inner.clone() };
        self.stop_auto().await;
        turn
    }

    async fn launch_get_warp(
        &self,
        st: St,
        req: GetWarpRequest,
        salt: u64,
        now_unix: i64,
        auto: Option<AutoTask>,
    ) -> Result<GetWarpStatus, FreeVpnError> {
        let explicit_api_route = validate_get_warp_request(&req)?;
        let Some(binary) = self.binary_path() else {
            return Err(FreeVpnError::ScannerUnavailable(
                ERR_SCANNER_UNAVAILABLE.to_owned(),
            ));
        };

        // Короткий `op_lock` для взаимоисключения с `account/*` и `/apply` (без удержания поверх сети).
        let (initial_status, started_tx) = {
            let _op_lock = st.op_lock.lock().await;
            let mut task_slot = self.task.lock().await;
            let (run_id, initial_status, cancel_rx) = {
                let mut g = self.lock_inner();
                if g.closing {
                    return Err(FreeVpnError::ScannerUnavailable(
                        "модуль останавливается".to_owned(),
                    ));
                }
                let other_busy = g.is_any_busy() || (auto.is_some() && g.user_turns > 0);
                let run_id = g.get_warp.start(true, other_busy, &req.target_id, now_unix)?;
                g.get_warp.mark_auto(run_id, auto.is_some());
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
                auto,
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

    async fn stop_active_kind(&self, target: ActiveKind) {
        let handle = {
            let mut slot = self.task.lock().await;
            if slot.as_ref().map(|t| t.kind) == Some(target) {
                slot.take().map(|t| t.handle)
            } else {
                None
            }
        };
        if let Some(h) = handle {
            let _ = h.await;
        }
        let now = unix_now();
        let mut g = self.lock_inner();
        match target {
            ActiveKind::Scan(run_id) => {
                g.scan.stop_for_run(run_id, now);
            }
            ActiveKind::FindJunk(run_id) => {
                g.find_junk.stop_for_run(run_id, now);
                if g.active_kind == Some(target) {
                    g.active_find_junk_key = None;
                }
            }
            ActiveKind::GetWarp(run_id) => {
                g.get_warp.stop_for_run(run_id, now);
                if g.active_kind == Some(target) {
                    g.active_get_warp_key = None;
                }
            }
        }
        if g.active_kind == Some(target) {
            g.active_kind = None;
            g.active_cancel = None;
        }
        g.notify_account_idle_if_free();
    }

    /// Идемпотентно отменяет активную операцию «Получить WARP» без влияния на ручной `scan`/`find-junk`.
    pub async fn stop_get_warp(&self) -> GetWarpStatus {
        self.stop_get_warp_for_run(None).await
    }

    /// Идемпотентно отменяет операцию «Получить WARP» (при заданном `expected_run_id` — только совпадающий
    /// прогон, без него — только операцию пользователя).
    pub async fn stop_get_warp_for_run(&self, expected_run_id: Option<u64>) -> GetWarpStatus {
        let target = {
            let g = self.lock_inner();
            if let Some(ActiveKind::GetWarp(run_id)) = g.active_kind
                && expected_run_id.map_or(!g.get_warp.status().auto, |wanted| wanted == run_id)
            {
                if let Some(tx) = &g.active_cancel {
                    let _ = tx.send(true);
                }
                Some(ActiveKind::GetWarp(run_id))
            } else {
                None
            }
        };
        if let Some(kind) = target {
            self.stop_active_kind(kind).await;
        }
        self.get_warp_status()
    }

    async fn publish_manual_event(&self, st: &St, kind: StartingKind, suffix: &str) {
        match kind {
            StartingKind::Scan => {
                let snap = self.scan_status();
                st.publish(&format!("scan_{suffix}")).await;
                if st.should_publish_streams() {
                    st.publish_scan_stream(&snap).await;
                }
            }
            StartingKind::FindJunk => {
                let snap = self.find_junk_status();
                st.publish(&format!("find_junk_{suffix}")).await;
                if st.should_publish_streams() {
                    st.publish_find_junk_stream(&snap).await;
                }
            }
        }
    }

    async fn finish_manual_preparing(
        &self,
        st: &St,
        kind: StartingKind,
        start_seq: u64,
        run_id: u64,
        err: Option<&FreeVpnError>,
    ) {
        {
            let mut g = self.lock_inner();
            if g.starting.as_ref().is_some_and(|s| s.seq == start_seq) {
                g.starting = None;
            }
            let now = unix_now();
            let (code, msg, aborted) = match err {
                Some(e) => (Some(e.code()), Some(e.to_string()), false),
                None => (None, None, true),
            };
            match kind {
                StartingKind::Scan => {
                    g.scan.finish(run_id, code, msg, aborted, now);
                }
                StartingKind::FindJunk => {
                    g.find_junk.finish(run_id, code, msg, aborted, now);
                }
            }
        }
        self.publish_manual_event(st, kind, "finished").await;
    }

    /// Общая стадия подготовки для `start_scan` и `start_find_junk`:
    /// фиксирует `running: true, stage: preparing` до сетевых вызовов (видно в `/state`),
    /// защищает ключи без удержания `op_lock` поверх сети и подбирает/регистрирует `scanAccount`.
    async fn prepare_manual_run(
        &self,
        st: &St,
        prep: ManualPrepKind<'_>,
        now_unix: i64,
        op_label: &str,
    ) -> Result<Option<PreparedManualRun>, FreeVpnError> {
        let Some(binary) = self.binary_path() else {
            return Err(FreeVpnError::ScannerUnavailable(
                ERR_SCANNER_UNAVAILABLE.to_owned(),
            ));
        };
        let (kind, req_ifname, custom_i1_required) = match prep {
            ManualPrepKind::Scan { ifname } => (StartingKind::Scan, ifname, false),
            ManualPrepKind::FindJunk { norm } => (
                StartingKind::FindJunk,
                norm.ifname.as_str(),
                norm.i1_profile == "custom",
            ),
        };

        // Короткий `op_lock` только на чтение состояния, проверку занятости и перевод в `preparing`.
        let (data, initial_primary_pub, start_seq, run_id, mut start_cancel_rx, done_tx) = {
            let _op_lock = st.op_lock.lock().await;
            let data = st.data();
            let Some(primary) = &data.account else {
                return Err(FreeVpnError::NoAccount(
                    "учётная запись WARP не зарегистрирована".to_owned(),
                ));
            };
            if custom_i1_required && data.config.awg.i1.trim().is_empty() {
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
            if g.is_any_busy() {
                return Err(FreeVpnError::ScannerBusy(
                    "сканирование или подбор маскировки уже выполняется".to_owned(),
                ));
            }
            let run_id = match prep {
                ManualPrepKind::Scan { .. } => g.scan.begin_preparing(now_unix),
                ManualPrepKind::FindJunk { norm } => g.find_junk.begin_preparing(norm, now_unix),
            };
            g.next_start_seq = g.next_start_seq.wrapping_add(1);
            let seq = g.next_start_seq;
            let (cancel_tx, cancel_rx) = watch::channel(false);
            let (done_tx, done_rx) = watch::channel(false);
            g.starting = Some(StartingRun {
                kind,
                seq,
                run_id,
                cancelled: false,
                cancel_tx,
                done_rx,
                protected_keys,
            });
            (data, primary_pub, seq, run_id, cancel_rx, done_tx)
        };
        let starting_guard = StartingGuard {
            inner: self.inner.clone(),
            st: st.clone(),
            seq: start_seq,
            kind,
            run_id,
            done_tx,
        };

        // Публикуем старт сразу, чтобы `/state` видел стадию подготовки (`preparing`).
        self.publish_manual_event(st, kind, "started").await;

        let prep_res: Result<
            Option<(ModuleData, SnapshotDir, ResolvedScanRoute, WarpAccount)>,
            FreeVpnError,
        > = async {
            if *start_cancel_rx.borrow() {
                if self.lock_inner().closing {
                    return Err(FreeVpnError::ScannerUnavailable(
                        "модуль останавливается".to_owned(),
                    ));
                }
                return Ok(None);
            }
            let snapshot = tokio::select! {
                biased;
                _ = start_cancel_rx.changed() => {
                    if self.lock_inner().closing {
                        return Err(FreeVpnError::ScannerUnavailable(
                            "модуль останавливается".to_owned(),
                        ));
                    }
                    return Ok(None);
                }
                res = st.snapshot_with_routes(&data) => res?,
            };
            let resolved_route = resolve_scan_route(
                req_ifname,
                &data.config.scan_interface,
                snapshot.tunnels(),
                snapshot.default_wan(),
            )?;
            if custom_i1_required && !resolved_route.outer_tunnel.as_ref().is_some_and(|t| t.is_warp)
            {
                let _ = signature_hex_runtime(&data.config.awg, MAX_SCAN_SIGNATURE_RAW_BYTES)?;
            }
            {
                let g = self.lock_inner();
                if g.closing {
                    return Err(FreeVpnError::ScannerUnavailable(
                        "модуль останавливается".to_owned(),
                    ));
                }
                if g.starting
                    .as_ref()
                    .is_none_or(|s| s.seq != start_seq || s.cancelled)
                {
                    return Ok(None);
                }
            }
            let Some(scan_account) = resolve_or_register_scan_account_cancellable(
                self,
                st,
                &data,
                &snapshot,
                resolved_route.outer_tunnel.as_ref(),
                None,
                Some(&mut start_cancel_rx),
                now_unix,
                op_label,
            )
            .await?
            else {
                if self.lock_inner().closing {
                    return Err(FreeVpnError::ScannerUnavailable(
                        "модуль останавливается".to_owned(),
                    ));
                }
                return Ok(None);
            };
            self.add_starting_protected_key(start_seq, &scan_account.public_key);

            // Короткий `op_lock` при переходе к активному прогону: сверяем актуальность аккаунта и настроек.
            let fresh_data = {
                let _op_lock = st.op_lock.lock().await;
                st.data()
            };
            if fresh_data.account.as_ref().map(|a| a.public_key.as_str())
                != Some(initial_primary_pub.as_str())
            {
                return Err(FreeVpnError::Conflict(
                    "учётная запись WARP изменилась во время подготовки — повторите запуск"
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
                    "ключ сканера WARP изменился во время подготовки — повторите запуск".to_owned(),
                ));
            }
            if req_ifname.trim().is_empty()
                && fresh_data.config.scan_interface != data.config.scan_interface
            {
                return Err(FreeVpnError::Conflict(
                    "интерфейс сканирования изменился во время подготовки — повторите запуск"
                        .to_owned(),
                ));
            }
            if custom_i1_required {
                if fresh_data.config.awg.i1.trim().is_empty() {
                    return Err(FreeVpnError::InvalidInput(
                        "для режима custom сначала задайте сигнатуру I1 в настройках маскировки"
                            .to_owned(),
                    ));
                }
                if !resolved_route.outer_tunnel.as_ref().is_some_and(|t| t.is_warp) {
                    let _ =
                        signature_hex_runtime(&fresh_data.config.awg, MAX_SCAN_SIGNATURE_RAW_BYTES)?;
                }
            }
            Ok(Some((fresh_data, snapshot, resolved_route, scan_account)))
        }
        .await;

        match prep_res {
            Ok(Some((fresh_data, snapshot, resolved_route, scan_account))) => {
                Ok(Some(PreparedManualRun {
                    binary,
                    run_id,
                    start_seq,
                    fresh_data,
                    snapshot,
                    resolved_route,
                    scan_account,
                    _starting_guard: starting_guard,
                }))
            }
            Ok(None) => {
                self.finish_manual_preparing(st, kind, start_seq, run_id, None)
                    .await;
                Ok(None)
            }
            Err(e) => {
                self.finish_manual_preparing(st, kind, start_seq, run_id, Some(&e))
                    .await;
                Err(e)
            }
        }
    }

    /// Атомарно переводит подготовленный ручной прогон в активный и публикует смену стадии.
    async fn activate_manual_task<S, Act, Spawn>(
        &self,
        st: &St,
        kind: StartingKind,
        start_seq: u64,
        run_id: u64,
        activate: Act,
        spawn_task: Spawn,
    ) -> Result<Option<S>, FreeVpnError>
    where
        Act: FnOnce(&mut ScannerInner) -> (S, ActiveKind),
        Spawn: FnOnce(watch::Receiver<bool>, oneshot::Receiver<()>) -> JoinHandle<()>,
    {
        enum Ready<S> {
            Closing(FreeVpnError),
            Cancelled,
            Activated(S, ActiveKind, watch::Receiver<bool>),
        }
        // Короткий `op_lock` для взаимоисключения с `account/*` и `/apply` (без удержания поверх сети).
        let (initial_status, started_tx) = {
            let _op_lock = st.op_lock.lock().await;
            let mut task_slot = self.task.lock().await;
            let ready = {
                let mut g = self.lock_inner();
                if g.closing {
                    Ready::Closing(FreeVpnError::ScannerUnavailable(
                        "модуль останавливается".to_owned(),
                    ))
                } else if g
                    .starting
                    .as_ref()
                    .is_none_or(|s| s.seq != start_seq || s.cancelled)
                {
                    Ready::Cancelled
                } else {
                    let (snap, active_kind) = activate(&mut g);
                    let (cancel_tx, cancel_rx) = watch::channel(false);
                    g.active_kind = Some(active_kind);
                    g.active_cancel = Some(cancel_tx);
                    g.starting = None;
                    Ready::Activated(snap, active_kind, cancel_rx)
                }
            };
            match ready {
                Ready::Closing(err) => {
                    drop(task_slot);
                    drop(_op_lock);
                    self.finish_manual_preparing(st, kind, start_seq, run_id, Some(&err))
                        .await;
                    return Err(err);
                }
                Ready::Cancelled => {
                    drop(task_slot);
                    drop(_op_lock);
                    self.finish_manual_preparing(st, kind, start_seq, run_id, None)
                        .await;
                    return Ok(None);
                }
                Ready::Activated(snap, active_kind, cancel_rx) => {
                    let (started_tx, started_rx) = oneshot::channel::<()>();
                    let handle = spawn_task(cancel_rx, started_rx);
                    *task_slot = Some(ActiveTask {
                        kind: active_kind,
                        handle,
                    });
                    (snap, started_tx)
                }
            }
        };
        self.publish_manual_event(st, kind, "stage").await;
        let _ = started_tx.send(());
        Ok(Some(initial_status))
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
        let Some(prep) = self
            .prepare_manual_run(
                &st,
                ManualPrepKind::Scan {
                    ifname: &req.ifname,
                },
                now_unix,
                "скан WARP",
            )
            .await?
        else {
            return Ok(self.scan_status());
        };

        let filters = normalize_filters(req.filters.clone());
        let outer_warp = prep.resolved_route.outer_tunnel;
        let nested = outer_warp.as_ref().is_some_and(|t| t.is_warp);
        let budget_ms = if req.override_awg.is_none() {
            adaptive_budget_ms(&filters, nested)
        } else {
            0
        };
        let build_res = (|| {
            let mut awg = resolve_awg_for_conf(
                &prep.fresh_data.config.awg,
                req.override_awg.as_ref(),
                filters.protocol,
            )?;
            if nested {
                // Длинную сигнатуру движок получит укороченной — такой её и показываем.
                awg = fit_signature_runtime(awg, NESTED_SIGNATURE_MAX)?;
            }
            let build_ctx = ScanBuildContext {
                ifname: &prep.resolved_route.ifname,
                outer_warp: outer_warp.as_ref(),
                exclude_endpoints: &[],
                used_ipv4: prep.snapshot.used_ipv4(),
                salt,
                // По отброшенным видно, работает ли маскировка и почему нет находок.
                emit_rejects: true,
            };
            let params =
                build_scan_params_for_route(&req, &prep.scan_account, &awg, &build_ctx)?;
            Ok::<_, FreeVpnError>((awg, params))
        })();
        let (awg, params) = match build_res {
            Ok(v) => v,
            Err(e) => {
                self.finish_manual_preparing(
                    &st,
                    StartingKind::Scan,
                    prep.start_seq,
                    prep.run_id,
                    Some(&e),
                )
                .await;
                return Err(e);
            }
        };

        let run_id = prep.run_id;
        let scan_pub_key = prep.scan_account.public_key.clone();
        let binary = prep.binary;
        let step0_awg = (filters.protocol == Protocol::Awg).then_some(awg);
        let runtime_clone = self.clone();
        let st_clone = st.clone();

        match self
            .activate_manual_task(
                &st,
                StartingKind::Scan,
                prep.start_seq,
                run_id,
                |g| {
                    g.scan.activate_prepared(run_id, scan_pub_key);
                    (g.scan.status().clone(), ActiveKind::Scan(run_id))
                },
                |cancel_rx, started_rx| {
                    tokio::spawn(async move {
                        runtime_clone
                            .execute_scan_task(
                                st_clone,
                                binary,
                                run_id,
                                params,
                                step0_awg,
                                budget_ms,
                                cancel_rx,
                                started_rx,
                            )
                            .await;
                    })
                },
            )
            .await?
        {
            Some(status) => Ok(status),
            None => Ok(self.scan_status()),
        }
    }

    // Фоновая задача сканера принимает зафиксированные параметры запуска по значению без лишней обёртки.
    #[allow(clippy::too_many_arguments)]
    async fn execute_scan_task(
        &self,
        st: St,
        binary: PathBuf,
        run_id: u64,
        params: ScanParams,
        step0_awg: Option<AwgParams>,
        budget_ms: u32,
        mut cancel_rx: watch::Receiver<bool>,
        started_rx: oneshot::Receiver<()>,
    ) {
        let _ = started_rx.await;
        let started = Instant::now();
        let mut last_pub = Instant::now()
            .checked_sub(STREAM_PROGRESS_THROTTLE)
            .unwrap_or_else(Instant::now);

        let mut run_error: Option<(String, String)> = None;
        let mut was_cancelled = false;
        let mut last_done: Option<EngineEvent> = None;

        let step0_deadline = Instant::now()
            + Duration::from_millis(u64::from(params.deadline_ms))
            + HARD_DEADLINE_GRACE;

        let step0_res = self
            .run_single_scan_step(
                &st,
                &binary,
                run_id,
                &params,
                step0_awg.clone(),
                budget_ms > 0,
                &mut cancel_rx,
                step0_deadline,
                &mut last_pub,
                &mut last_done,
            )
            .await;

        match step0_res {
            Ok(ProcessOutcome::Cancelled) => {
                was_cancelled = true;
            }
            Err(e) => {
                run_error = Some((e.code().to_owned(), e.to_string()));
            }
            Ok(ProcessOutcome::Completed) => {
                let convincing = self.lock_inner().scan.masks().current().is_convincing();
                if let Some(base_awg) = step0_awg
                    && !convincing
                    && !*cancel_rx.borrow()
                {
                    let mut planner = AdaptivePlanner::new(&base_awg, budget_ms);
                    if !planner.is_empty() {
                        let stage_snap = {
                            let mut g = self.lock_inner();
                            g.scan.set_stage(run_id, ScanStage::Masking);
                            g.scan.status().clone()
                        };
                        st.publish("scan_stage").await;
                        if st.should_publish_streams() {
                            st.publish_scan_stream(&stage_snap).await;
                        }
                    }
                    loop {
                        if *cancel_rx.borrow() {
                            was_cancelled = true;
                            break;
                        }
                        let trial = match planner.next_trial(&params) {
                            Ok(Some(t)) => t,
                            Ok(None) => break,
                            Err(e) => {
                                run_error = Some((e.code().to_owned(), e.to_string()));
                                break;
                            }
                        };
                        let step_res = self
                            .run_single_scan_step(
                                &st,
                                &binary,
                                run_id,
                                &trial.params,
                                Some(trial.candidate),
                                true,
                                &mut cancel_rx,
                                trial.hard_deadline,
                                &mut last_pub,
                                &mut last_done,
                            )
                            .await;
                        match step_res {
                            Ok(ProcessOutcome::Cancelled) => {
                                was_cancelled = true;
                                break;
                            }
                            Ok(ProcessOutcome::Completed) => {
                                if self.lock_inner().scan.masks().current().is_convincing() {
                                    break;
                                }
                            }
                            Err(e) => {
                                if planner.budget_expired() && !*cancel_rx.borrow() {
                                    break;
                                }
                                // Подбор не удался, но серверы уже есть — они и остаются итогом.
                                if self.lock_inner().scan.keep_hits_on_trial_error(run_id) {
                                    log::warn(format_args!("подбор маскировки прерван: {e}"));
                                    break;
                                }
                                run_error = Some((e.code().to_owned(), e.to_string()));
                                break;
                            }
                        }
                    }
                }
            }
        }

        let final_status = {
            let mut g = self.lock_inner();
            if let Some(done_ev) = last_done {
                let elapsed_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
                g.scan.set_totals(run_id, done_ev.scanned, elapsed_ms);
            }
            let (err_code, err_msg) = match &run_error {
                Some((code, msg)) => (Some(code.as_str()), Some(msg.clone())),
                None => (None, None),
            };
            g.scan
                .finish(run_id, err_code, err_msg, was_cancelled, unix_now());
            if g.active_kind == Some(ActiveKind::Scan(run_id)) {
                g.active_kind = None;
                g.active_cancel = None;
            }
            g.scan.status().clone()
        };

        if let Some((_, ref err)) = run_error {
            log::warn(format_args!("скан WARP завершился ошибкой: {err}"));
        }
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
        awg: Option<AwgParams>,
        defer_done: bool,
        cancel_rx: &mut watch::Receiver<bool>,
        hard_deadline: Instant,
        last_pub: &mut Instant,
        last_done: &mut Option<EngineEvent>,
    ) -> Result<ProcessOutcome, FreeVpnError> {
        self.lock_inner().scan.begin_mask(run_id, awg);
        let (pub_tx, mut pub_rx) = tokio::sync::mpsc::unbounded_channel::<ScanStatus>();
        let st_pub = st.clone();
        let pub_task = tokio::spawn(async move {
            while let Some(snap) = pub_rx.recv().await {
                if st_pub.should_publish_streams() {
                    st_pub.publish_scan_stream(&snap).await;
                }
            }
        });

        let res = run_warpscout_process(
            binary,
            params,
            cancel_rx,
            hard_deadline,
            self.kill_grace,
            |mut ev| {
                if ev.kind == "done" && defer_done {
                    // Итог всего скана подведёт `execute_scan_task`, прогону нужно число проверенных.
                    *last_done = Some(ev.clone());
                    ev.aborted = false;
                    ev.elapsed_ms = 0;
                }
                let is_immediate = matches!(ev.kind.as_str(), "start" | "hit" | "done" | "error");
                let mut g = self.lock_inner();
                if !g.scan.on_event(run_id, &ev, params) {
                    return;
                }
                let now = Instant::now();
                if is_immediate || now.duration_since(*last_pub) >= STREAM_PROGRESS_THROTTLE {
                    *last_pub = now;
                    let _ = pub_tx.send(g.scan.status().clone());
                }
            },
        )
        .await;

        drop(pub_tx);
        let _ = pub_task.await;
        res
    }

    fn cancel_manual_target(
        &self,
        kind: StartingKind,
        expected_run_id: Option<u64>,
    ) -> (Option<ActiveKind>, Option<watch::Receiver<bool>>) {
        let mut g = self.lock_inner();
        let mut prep_done = None;
        if let Some(ref mut s) = g.starting
            && s.kind == kind
            && expected_run_id.is_none_or(|wanted| wanted == s.run_id)
        {
            s.cancelled = true;
            let _ = s.cancel_tx.send(true);
            prep_done = Some(s.done_rx.clone());
        }
        let matched = match (kind, g.active_kind) {
            (StartingKind::Scan, Some(ActiveKind::Scan(id)))
                if expected_run_id.is_none_or(|wanted| wanted == id) =>
            {
                Some(ActiveKind::Scan(id))
            }
            (StartingKind::FindJunk, Some(ActiveKind::FindJunk(id)))
                if expected_run_id.is_none_or(|wanted| wanted == id) =>
            {
                Some(ActiveKind::FindJunk(id))
            }
            _ => None,
        };
        if matched.is_some()
            && let Some(tx) = &g.active_cancel
        {
            let _ = tx.send(true);
        }
        (matched, prep_done)
    }

    /// Останавливает активный ручной скан (идемпотентно), гарантированно завершая процесс
    /// и сохраняя уже найденные узлы (B23, B25), без вмешательства в новый прогон.
    pub async fn stop_scan(&self) -> ScanStatus {
        self.stop_scan_for_run(None).await
    }

    /// Останавливает ручной скан (при заданном `expected_run_id` — только совпадающий прогон, B25).
    pub async fn stop_scan_for_run(&self, expected_run_id: Option<u64>) -> ScanStatus {
        let (active, prep_done) = self.cancel_manual_target(StartingKind::Scan, expected_run_id);
        if let Some(mut rx) = prep_done {
            let _ = rx.wait_for(|&done| done).await;
        }
        if let Some(kind) = active {
            self.stop_active_kind(kind).await;
        }
        self.scan_status()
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
        let Some(prep) = self
            .prepare_manual_run(
                &st,
                ManualPrepKind::FindJunk { norm: &norm },
                now_unix,
                "подбор маскировки",
            )
            .await?
        else {
            return Ok(self.find_junk_status());
        };

        let run_id = prep.run_id;
        let binary = prep.binary;
        let scan_account = prep.scan_account;
        let scan_pub_key = scan_account.public_key.clone();
        let base_awg = prep.fresh_data.config.awg.clone();
        let scan_iface = prep.resolved_route.ifname;
        let scan_iface_for_coord = scan_iface.clone();
        let outer_warp = prep.resolved_route.outer_tunnel;
        let used_ipv4 = prep.snapshot.used_ipv4().to_vec();
        let runtime_clone = self.clone();
        let st_clone = st.clone();

        match self
            .activate_manual_task(
                &st,
                StartingKind::FindJunk,
                prep.start_seq,
                run_id,
                |g| {
                    g.find_junk.activate_prepared(run_id, scan_iface_for_coord);
                    g.active_find_junk_key = Some(scan_pub_key);
                    (g.find_junk.status().clone(), ActiveKind::FindJunk(run_id))
                },
                |cancel_rx, started_rx| {
                    tokio::spawn(async move {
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
                    })
                },
            )
            .await?
        {
            Some(status) => Ok(status),
            None => Ok(self.find_junk_status()),
        }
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
        let _ = started_rx.await;
        let outer_is_warp = outer_warp.as_ref().is_some_and(|t| t.is_warp);
        let mut sample = build_sample_endpoints(norm.per_subnet, outer_is_warp, salt);
        if let Some(outer) = outer_warp.as_ref()
            && outer.is_warp
            && let Some((host, _)) = outer.endpoint.trim().split_once(':')
            && let Some(outer_ip) = bare_ip_host(host)
        {
            sample.retain(|ep| ep.split_once(':').is_none_or(|(ip, _)| ip != outer_ip));
        }

        let mut run_error: Option<(String, String)> = None;
        let mut was_cancelled = false;

        let mut tried = BTreeSet::new();
        for attempt_num in 1..=norm.max_attempts {
            if *cancel_rx.borrow() {
                was_cancelled = true;
                break;
            }
            let mut attempt_salt =
                salt.wrapping_add(u64::from(attempt_num).wrapping_mul(0x9e37_79b9));
            // Испробованное не повторяется: сочетаний 16 605, попыток — не больше 30.
            let candidate = loop {
                match generate_find_junk_candidate(&norm.i1_profile, &base_awg, attempt_salt) {
                    Ok((awg, _)) if !tried.insert((awg.jc, awg.jmin, awg.jmax)) => {
                        attempt_salt = attempt_salt.wrapping_add(1);
                    }
                    other => break other,
                }
            };
            let (awg, used_profile) = match candidate {
                Ok(v) => v,
                Err(e) => {
                    run_error = Some((e.code().to_owned(), e.to_string()));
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
                emit_rejects: false,
            };
            let mut params =
                match build_scan_params_for_route(&attempt_req, &scan_account, &awg, &build_ctx) {
                    Ok(p) => p,
                    Err(e) => {
                        run_error = Some((e.code().to_owned(), e.to_string()));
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
                    run_error = Some((e.code().to_owned(), e.to_string()));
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
                        run_error = Some((
                            e.code().to_owned(),
                            format!("не удалось сохранить подобранную маскировку: {e}"),
                        ));
                    }
                }
            }
        }

        let final_status = {
            let mut g = self.lock_inner();
            let (err_code, err_msg) = match &run_error {
                Some((code, msg)) => (Some(code.as_str()), Some(msg.clone())),
                None => (None, None),
            };
            g.find_junk
                .finish(run_id, err_code, err_msg, was_cancelled, unix_now());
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

        if let Some((_, ref err)) = run_error {
            log::warn(format_args!("подбор маскировки завершился ошибкой: {err}"));
        }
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
        let (active, prep_done) =
            self.cancel_manual_target(StartingKind::FindJunk, expected_run_id);
        if let Some(mut rx) = prep_done {
            let _ = rx.wait_for(|&done| done).await;
        }
        if let Some(kind) = active {
            self.stop_active_kind(kind).await;
        }
        self.find_junk_status()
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

/// Снимает незакоммиченную регистрацию `pendingRegister` (оставляя её на диске на время `DELETE`),
/// затем под `op_lock` атомарно очищает `pendingRegister` и при неудаче `DELETE` переносит токен
/// в `pendingRetire`, пробуждая `retire_worker`.
pub(crate) async fn retire_pending_register_and_clear(
    st: &St,
    acct: &WarpAccount,
    route: Option<(String, Vec<String>)>,
    label: &str,
) {
    let retired = if acct.can_retire_remotely() {
        let context = format!("{label} не снята удалённо");
        warp_http::retire_account_confirmed(&st.fetch, acct, route.clone(), &context).await
    } else {
        true
    };
    let id_match = acct.id.clone();
    let to_queue = acct.clone();
    let queued = {
        let _op_lock = st.op_lock.lock().await;
        st.update(move |d| {
            if d.pending_register
                .as_ref()
                .is_some_and(|p| p.id == id_match)
            {
                d.pending_register = None;
            }
            if !retired {
                return Ok(d.push_pending_retire(to_queue));
            }
            Ok(false)
        })
        .await
    };
    match queued {
        Ok(true) => st.wake_retire(route),
        Ok(false) => {}
        Err(e) => log::warn(format_args!(
            "{label} не удалось обновить pendingRegister/pendingRetire: {e}"
        )),
    }
}

/// Ожидает завершения координируемой фоновой регистрации, немедленно выходя при отмене.
pub(crate) async fn await_in_flight_reg(
    mut rx: InFlightRegRx,
    mut cancel_rx: Option<&mut watch::Receiver<bool>>,
) -> Result<Option<WarpAccount>, FreeVpnError> {
    let closed_err = || {
        FreeVpnError::Upstream("фоновая задача регистрации завершилась без результата".to_owned())
    };
    loop {
        if let Some(res) = rx.borrow().clone() {
            return res.map(Some);
        }
        match cancel_rx.as_mut() {
            Some(cancel) => {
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
                            return res.map(Some);
                        }
                        if waited.is_err() {
                            return Err(closed_err());
                        }
                    }
                }
            }
            None => {
                if rx.changed().await.is_err() {
                    return Err(closed_err());
                }
            }
        }
    }
}

/// Вычищает известные секреты аккаунтов из произвольного текста ошибки/предупреждения.
fn redact_data_secrets(raw: &str, data: &ModuleData) -> String {
    let mut secrets: Vec<&str> = Vec::new();
    for acct in [data.account.as_ref(), data.scan_account.as_ref()]
        .into_iter()
        .flatten()
    {
        secrets.extend([
            acct.private_key.as_str(),
            acct.token.as_str(),
            acct.license.as_str(),
        ]);
    }
    if let Some(p) = &data.proton {
        secrets.extend([
            p.secrets.private_key.as_str(),
            p.secrets.uid.as_str(),
            p.secrets.access_token.as_str(),
            p.secrets.refresh_token.as_str(),
        ]);
    }
    redact_secrets_list(raw, &secrets)
}

enum ScanSlotSave {
    Stored,
    Existing(Box<WarpAccount>),
    NoPrimary,
}

/// Выбирает готовый свободный аккаунт или регистрирует отдельную запись `scan_account`
/// вне `op_lock` через координируемую отслеживаемую фоновую задачу: при отмене и немедленном
/// повторном запуске вторая операция присоединяется к идущей регистрации либо под замком видит
/// уже записанный на диск `scan_account` без дублей и утечек.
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
            let st_check = st.clone();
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
            let rx = runtime.start_or_join_registration(
                InFlightRegKind::Scan,
                move || {
                    st_check.data().scan_account.filter(|a| {
                        !a.private_key.trim().is_empty() && !a.public_key.trim().is_empty()
                    })
                },
                move || async move {
                    if !st_bg.fetch.is_available() {
                        return Err(FreeVpnError::Upstream(
                            "сетевой загрузчик недоступен для регистрации отдельной записи сканера"
                                .to_owned(),
                        ));
                    }
                    let secret = warp_http::random_secret_bytes()?;
                    let reg_res = warp_http::register_persisted_slot(
                        &st_bg.fetch,
                        &st_bg.store,
                        "",
                        secret,
                        now_unix,
                        api_route.clone(),
                    )
                    .await;
                    if !st_bg.data().pending_retire.is_empty() {
                        st_bg.wake_retire(api_route.clone());
                    }
                    let mut fresh = reg_res?;
                    if !avoid_bg.is_empty() && fresh.public_key.trim() == avoid_bg {
                        retire_pending_register_and_clear(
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
                    fresh.address_v4 =
                        pick_non_colliding_ipv4("172.16.0.3", &used_ipv4, &[&primary_ip]);
                    let to_store = fresh.clone();
                    let save_res = {
                        let _op_lock = st_bg.op_lock.lock().await;
                        st_bg
                            .update(move |d| {
                                if d.account.is_none() {
                                    return Ok(ScanSlotSave::NoPrimary);
                                }
                                if let Some(existing) = &d.scan_account {
                                    return Ok(ScanSlotSave::Existing(Box::new(existing.clone())));
                                }
                                d.pending_register = None;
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
                            retire_pending_register_and_clear(
                                &st_bg,
                                &fresh,
                                api_route,
                                "дублирующая запись сканера WARP",
                            )
                            .await;
                            Ok(*existing)
                        }
                        Ok(ScanSlotSave::NoPrimary) => {
                            retire_pending_register_and_clear(
                                &st_bg,
                                &fresh,
                                api_route,
                                "несохранённая запись сканера WARP",
                            )
                            .await;
                            Err(FreeVpnError::NoAccount(
                                "учётная запись WARP удалена во время подготовки скана".to_owned(),
                            ))
                        }
                        Err(err) => {
                            retire_pending_register_and_clear(
                                &st_bg,
                                &fresh,
                                api_route,
                                "несохранённая запись сканера WARP",
                            )
                            .await;
                            Err(err)
                        }
                    }
                },
            );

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
                    let fresh_owners = key_owners_in_list(
                        snapshot.tunnels(),
                        &st.data().tunnel_accounts,
                        &fresh.public_key,
                    );
                    if !fresh_owners.is_empty() {
                        let names: Vec<String> = fresh_owners.into_iter().map(|t| t.name).collect();
                        return Err(FreeVpnError::KeyInUse {
                            message: format!(
                                "ключ дополнительной учётной записи сканера уже используется туннелями: {}",
                                names.join(", ")
                            ),
                            tunnels: names,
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
    let _ = validate_scan_common_inputs(&req.endpoints, req.timeout_ms, &req.ifname)?;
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
