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

use awgm_proto::log;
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
    AutoTask, GetWarpCoordinator, GetWarpRequest, GetWarpStatus, GetWarpTaskArgs, Undo, execute_get_warp_task,
    validate_get_warp_request,
};
use crate::runtime::SnapshotDir;
use crate::scan_route;
use crate::signature::GENERATED_PROFILES;
use crate::scanner::{
    ADAPTIVE_CANDIDATES_PER_SEC, ADAPTIVE_MIN_CANDIDATES, ADAPTIVE_MIN_TRIAL_MS,
    ERR_SCANNER_UNAVAILABLE, EngineAwg, EngineEvent, FindJunkCoordinator, FindJunkRequest,
    FindJunkStatus, JunkAttempt, LimitedStderr, MAX_ENGINE_LINE_BYTES, ResolvedScanRoute,
    ScanAccountPlan, ScanBuildContext, ScanCoordinator, ScanParams, ScanRequest, ScanStage,
    ScanStatus, adaptive_budget_ms, adaptive_candidate, adaptive_profiles_for, bound_scan_error,
    build_sample_endpoints, build_scan_params_for_route, find_junk_deadline_ms,
    generate_find_junk_candidate, is_usable_junk_attempt, merge_preserved_awg3,
    normalize_find_junk_request, parse_engine_event_line, plan_scan_account_for_route,
    scanner_binary_path, validate_scan_common_inputs,
};
use crate::warp::{
    AwgParams, Filters, MAX_SCAN_SIGNATURE_RAW_BYTES, NESTED_SIGNATURE_MAX, Protocol, TunnelRef,
    WarpAccount, bare_ip_host, fit_signature_runtime, key_owners_in_list, normalize_filters,
    pick_non_colliding_ipv4, resolve_awg_for_conf, signature_hex_runtime, validate_awg_params,
};
use crate::warp_http;

mod planner;
mod process;
mod guards;
mod get_warp_slot;
mod manual;
mod scan;
mod find_junk;
mod account;
use account::validate_scan_request_inputs;
use guards::{BgTaskGuard, InFlightRegGuard, StartingGuard, StartingRun};
pub(crate) use planner::AdaptivePlanner;
pub use process::{ProcessOutcome, run_warpscout_process};
pub(crate) use process::redact_secrets_list;
pub(crate) use guards::{InFlightCreateGuard, InFlightRegKind, InFlightRegRx, UserTurn};
pub(crate) use account::{await_in_flight_reg, resolve_or_register_scan_account_cancellable, retire_pending_register_and_clear};

/// Штатное ожидание мягкой остановки `awgm-warpscout` после `SIGTERM` перед `SIGKILL` (B23).
pub const DEFAULT_KILL_GRACE: Duration = Duration::from_secs(3);

/// Запас поверх `deadline_ms` сканера для страховки зависшего процесса (B23).
pub(crate) const HARD_DEADLINE_GRACE: Duration = Duration::from_secs(5);

/// Минимальный интервал публикации обновлений `progress` в потоки ядра.
pub(crate) const STREAM_PROGRESS_THROTTLE: Duration = Duration::from_millis(700);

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

pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
