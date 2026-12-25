//! Состояние и транспорт одной клиентской сессии веб-прокси `tproxy`.
//!
//! Реализует семантику Go `internal/tgwebproxy/tproxy/session/session.go`:
//! последовательности и повторные отправки, скользящие окна потоков, полосы
//! (`https-lanes` / `websocket-lanes`), повтор неподтверждённого нисходящего
//! пакета, ожидание с курсором, лимиты очередей и обратное давление, а также
//! реальные loopback TCP-соединения к бэкенду с ограничением параллелизма.

use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::config::{CarrierMode, TproxyLimits};
use crate::relay_frame;
use crate::relay_types::{Fault, Profile};

/// Стоимость одного элемента очереди сверх полезной нагрузки (как в Go).
const QUEUE_ITEM_COST: u64 = 256;
/// Резерв элементов управления сверх потоков сессии.
const CONTROL_RESERVE_EXTRA_ITEMS: u64 = 16;
/// Резерв элементов управления на каждый поток сессии.
const CONTROL_RESERVE_ITEMS_PER_STREAM: u64 = 3;
/// Размер заголовка кадра.
const HEADER_SIZE: usize = 8;
/// Начальное окно потока (и предел восстановления receive window).
const INITIAL_STREAM_WINDOW: u32 = 4 * 1024 * 1024;
/// Максимальный размер порции чтения/записи бэкенда.
const DATA_CHUNK: usize = 64 * 1024;
/// Максимальный 24-битный идентификатор потока/полосы.
const MAX_STREAM_ID: u32 = 0xFF_FFFF;
/// Максимум кадров в одной порции нисходящего пакета.
const MAX_BATCH_FRAMES: usize = 4096;
/// Стоимость элемента резерва управления с запасом на заголовок и WINDOW.
const CONTROL_ITEM_COST: u64 = QUEUE_ITEM_COST + HEADER_SIZE as u64 + 4;
/// Таймаут long-poll по умолчанию (`TproxyTimeouts::long_poll`).
const LONG_POLL_TIMEOUT: Duration = Duration::from_secs(25);
/// Таймаут подключения к бэкенду по умолчанию (`TproxyTimeouts::backend_dial`).
const BACKEND_DIAL_TIMEOUT: Duration = Duration::from_secs(5);
/// Предел ожидания освобождения квоты при `Err(Backpressure)` в WebSocket
/// (`server.go`, `readWebSocket`: `30 * time.Second`).
const WS_BACKPRESSURE_WAIT: Duration = Duration::from_secs(30);

// Признак потока обслуживания бэкенда: такому потоку нельзя ждать
// собственного завершения в `close()`.
std::thread_local! {
    static IN_BACKEND_THREAD: Cell<bool> = const { Cell::new(false) };
}

/// Бюджет менеджера, разделяемый с сессией без цикла владения.
pub trait Budget: Send + Sync {
    fn acquire_stream(&self, profile: &Profile) -> bool;
    fn dial_finished(&self, success: bool);
    fn stream_finished(&self, profile: &Profile);
    /// Резерв данных (uplink): глобальный лимит за вычетом control-резерва.
    fn change_pending(&self, bytes: i64, items: i64) -> bool;
    /// Резерв данных загрузок (downlink, `#1443`): не выше 3/4 глобального бюджета данных.
    fn change_pending_downlink(&self, bytes: i64, items: i64) -> bool {
        self.change_pending(bytes, items)
    }
    /// Доступный глобальный остаток бюджета для загрузок (downlink, 3/4 глобального
    /// бюджета данных): `(bytes, items)`. По умолчанию без дополнительного ограничения.
    fn downlink_pending_available(&self) -> (u64, u64) {
        (u64::MAX, u64::MAX)
    }
    /// Резерв управляющих кадров (`pendingControl` в Go): использует полный
    /// глобальный лимит, не вычитая control-резерв.
    fn change_pending_control(&self, bytes: i64, items: i64) -> bool {
        self.change_pending(bytes, items)
    }
    fn traffic(&self, up: u64, down: u64);
    fn finished(&self, id: [u8; 32]);
    /// Вызывается при отклонении любого OPEN (лимит сессии или `acquire_stream`).
    fn stream_rejected(&self) {}
    /// Поколение уведомлений об освобождении глобальной квоты (атомарное
    /// чтение без аллокаций; по умолчанию ожидание не поддерживается).
    fn quota_generation(&self) -> usize {
        0
    }
    /// Ждёт освобождения квоты, отмены или дедлайна. `true` — поколение
    /// изменилось; `false` — дедлайн истёк или уведомления не поддерживаются.
    fn wait_quota_change(&self, seen: usize, deadline: Instant) -> bool {
        let _ = (seen, deadline);
        false
    }
    /// Будит ожидающих при закрытии сессии/отмене полосы.
    fn wake_quota_waiters(&self) {}
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn budget_delta(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// Будильник с поколением: позволяет ждать изменения состояния без удержания
/// мьютекса сессии и без потери пробуждения из любого контекста.
struct Notifier {
    generation: Mutex<u64>,
    changed: Condvar,
}

impl Notifier {
    fn new() -> Self {
        Self {
            generation: Mutex::new(0),
            changed: Condvar::new(),
        }
    }

    fn generation(&self) -> u64 {
        *lock_unpoisoned(&self.generation)
    }

    fn notify(&self) {
        let mut generation = lock_unpoisoned(&self.generation);
        *generation = generation.wrapping_add(1);
        self.changed.notify_all();
    }

    /// `true`, если истёк срок ожидания и поколение не изменилось.
    fn wait_until_changed(&self, seen: u64, timeout: Option<Duration>) -> bool {
        let mut generation = lock_unpoisoned(&self.generation);
        let deadline = timeout.map(|duration| Instant::now() + duration);
        loop {
            if *generation != seen {
                return false;
            }
            match deadline {
                None => {
                    generation = self
                        .changed
                        .wait(generation)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                Some(deadline) => {
                    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                        return *generation == seen;
                    };
                    if remaining.is_zero() {
                        return *generation == seen;
                    }
                    let (next, result) = self
                        .changed
                        .wait_timeout(generation, remaining)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    generation = next;
                    if *generation != seen {
                        return false;
                    }
                    if result.timed_out() {
                        return true;
                    }
                }
            }
        }
    }
}

/// Один будильник квоты на менеджер: поколение меняется только при реальном
/// освобождении pending-квоты, закрытии сессии или отмене полосы. Ожидающие
/// блокируются на condvar без таймеров-опросов; дедлайн — один `wait_timeout`.
pub(crate) struct QuotaSignal {
    generation: AtomicUsize,
    waiters: AtomicUsize,
    lock: Mutex<()>,
    changed: Condvar,
}

impl QuotaSignal {
    pub(crate) fn new() -> Self {
        Self {
            generation: AtomicUsize::new(0),
            waiters: AtomicUsize::new(0),
            lock: Mutex::new(()),
            changed: Condvar::new(),
        }
    }

    pub(crate) fn generation(&self) -> usize {
        self.generation.load(Ordering::SeqCst)
    }

    pub(crate) fn notify(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        if self.waiters.load(Ordering::SeqCst) == 0 {
            return;
        }
        drop(lock_unpoisoned(&self.lock));
        self.changed.notify_all();
    }

    pub(crate) fn wait_change(&self, seen: usize, deadline: Instant) -> bool {
        self.waiters.fetch_add(1, Ordering::SeqCst);
        let result = {
            let mut guard = lock_unpoisoned(&self.lock);
            loop {
                let now = Instant::now();
                if now >= deadline {
                    break false;
                }
                if self.generation.load(Ordering::SeqCst) != seen {
                    break true;
                }
                let Some(remaining) = deadline.checked_duration_since(now) else {
                    break false;
                };
                if remaining.is_zero() {
                    break false;
                }
                let (next, timeout) = self
                    .changed
                    .wait_timeout(guard, remaining)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard = next;
                if timeout.timed_out() {
                    break self.generation.load(Ordering::SeqCst) != seen;
                }
            }
        };
        self.waiters.fetch_sub(1, Ordering::SeqCst);
        result
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingClass {
    Uplink,
    Downlink,
    Control,
}

struct StreamState {
    backend: Arc<BackendStream>,
    receive_window: u32,
    send_credit: u64,
    pending_write_bytes: u64,
    pending_write_cost: u64,
    pending_write_items: u64,
    writes: VecDeque<Vec<u8>>,
}

#[derive(Clone, Copy)]
struct StreamSnapshot {
    receive_window: u32,
    send_credit: u64,
}

#[derive(Default)]
struct QueuedFrame {
    encoded: Vec<u8>,
    type_code: u8,
    stream_id: u32,
    cost: u64,
}

struct DownBatch {
    body: Vec<u8>,
    cost: u64,
    items: u64,
}

struct CarrierLane {
    generation: u64,
    last_up_sequence: u64,
    last_up_digest: [u8; 32],
    up_active: bool,
    websocket_active: bool,
    pending_frames: Vec<QueuedFrame>,
    pending_windows: HashMap<u32, usize>,
    unacked: Vec<u8>,
    unacked_cost: u64,
    unacked_items: u64,
    unacked_base: u64,
    down_cursor: u64,
    superseded: Option<u64>,
}

impl CarrierLane {
    fn new(generation: u64) -> Self {
        Self {
            generation,
            last_up_sequence: 0,
            last_up_digest: [0u8; 32],
            up_active: false,
            websocket_active: false,
            pending_frames: Vec::new(),
            pending_windows: HashMap::new(),
            unacked: Vec::new(),
            unacked_cost: 0,
            unacked_items: 0,
            unacked_base: 0,
            down_cursor: 0,
            superseded: None,
        }
    }
}

struct Inner {
    streams: HashMap<u32, StreamState>,
    closed_streams: HashSet<u32>,
    closed_order: VecDeque<u32>,
    pending_frames: Vec<QueuedFrame>,
    pending_windows: HashMap<u32, usize>,
    pending_cost: u64,
    pending_items: u64,
    unacked: Vec<u8>,
    unacked_cost: u64,
    unacked_items: u64,
    unacked_base: u64,
    down_cursor: u64,
    last_up_sequence: u64,
    last_up_digest: [u8; 32],
    up_active: bool,
    superseded: Option<u64>,
    next_waiter_id: u64,
    next_lane_generation: u64,
    carrier_lanes: HashMap<u32, CarrierLane>,
    websocket_active: bool,
    closed: bool,
    last_activity: Instant,
    // Счётчик активных backend-потоков читают тесты, чтобы дождаться
    // освобождения ресурсов после закрытия сессии.
    #[allow(dead_code)]
    live_backends: u64,
}

impl Inner {
    fn new(now: Instant) -> Self {
        Self {
            streams: HashMap::new(),
            closed_streams: HashSet::new(),
            closed_order: VecDeque::new(),
            pending_frames: Vec::new(),
            pending_windows: HashMap::new(),
            pending_cost: 0,
            pending_items: 0,
            unacked: Vec::new(),
            unacked_cost: 0,
            unacked_items: 0,
            unacked_base: 0,
            down_cursor: 0,
            last_up_sequence: 0,
            last_up_digest: [0u8; 32],
            up_active: false,
            superseded: None,
            next_waiter_id: 1,
            next_lane_generation: 0,
            carrier_lanes: HashMap::new(),
            websocket_active: false,
            closed: false,
            last_activity: now,
            live_backends: 0,
        }
    }

    fn new_lane(&mut self) -> CarrierLane {
        self.next_lane_generation = self.next_lane_generation.wrapping_add(1);
        CarrierLane::new(self.next_lane_generation)
    }

    fn next_waiter(&mut self) -> u64 {
        let waiter = self.next_waiter_id;
        self.next_waiter_id = self.next_waiter_id.wrapping_add(1);
        waiter
    }
}

struct ApplyOutcome {
    opened: Vec<Arc<BackendStream>>,
    closed: Vec<Arc<BackendStream>>,
    unused_cost: u64,
    unused_items: u64,
    applied: bool,
}

/// Одна клиентская сессия веб-прокси.
pub struct Session {
    id: [u8; 32],
    profile: Profile,
    limits: TproxyLimits,
    long_poll: Duration,
    backend_dial: Duration,
    carrier: CarrierMode,
    budget: Arc<dyn Budget>,
    notifier: Arc<Notifier>,
    inner: Mutex<Inner>,
}

impl Session {
    /// Создаёт сессию с указанным профилем, лимитами и бюджетом менеджера.
    pub fn new(
        id: [u8; 32],
        profile: Profile,
        limits: TproxyLimits,
        budget: Arc<dyn Budget>,
    ) -> Arc<Self> {
        Self::with_timeouts(
            id,
            profile,
            limits,
            budget,
            LONG_POLL_TIMEOUT,
            BACKEND_DIAL_TIMEOUT,
        )
    }

    pub(crate) fn with_timeouts(
        id: [u8; 32],
        profile: Profile,
        limits: TproxyLimits,
        budget: Arc<dyn Budget>,
        long_poll: Duration,
        backend_dial: Duration,
    ) -> Arc<Self> {
        let carrier = profile.carrier_mode;
        let notifier = Arc::new(Notifier::new());
        let mut inner = Inner::new(Instant::now());
        if carrier == CarrierMode::HttpsLanes {
            let lane = inner.new_lane();
            inner.carrier_lanes.insert(0, lane);
        }
        Arc::new(Self {
            id,
            profile,
            limits,
            long_poll,
            backend_dial,
            carrier,
            budget,
            notifier,
            inner: Mutex::new(inner),
        })
    }

    pub fn carrier_mode(&self) -> CarrierMode {
        self.carrier
    }

    fn uses_carrier_lanes(&self) -> bool {
        matches!(
            self.carrier,
            CarrierMode::HttpsLanes | CarrierMode::WebSocketLanes
        )
    }

    /// Захватывает WebSocket-канал: `lane == 0` для режима `websocket`,
    /// ненулевой идентификатор — для `websocket-lanes`.
    pub fn acquire_ws(&self, lane: u32) -> bool {
        let mut g = lock_unpoisoned(&self.inner);
        if g.closed {
            return false;
        }
        match self.carrier {
            CarrierMode::WebSocket => {
                if lane != 0 || g.websocket_active {
                    return false;
                }
                g.websocket_active = true;
                true
            }
            CarrierMode::WebSocketLanes => {
                if lane == 0 || lane > MAX_STREAM_ID || g.closed_streams.contains(&lane) {
                    return false;
                }
                if g.carrier_lanes
                    .get(&lane)
                    .is_some_and(|existing| existing.websocket_active)
                {
                    return false;
                }
                if !g.carrier_lanes.contains_key(&lane) {
                    if g.carrier_lanes.len() as u64
                        >= u64::from(self.limits.max_streams_per_session)
                    {
                        return false;
                    }
                    let created = g.new_lane();
                    g.carrier_lanes.insert(lane, created);
                }
                if let Some(existing) = g.carrier_lanes.get_mut(&lane) {
                    existing.websocket_active = true;
                }
                g.last_activity = Instant::now();
                true
            }
            _ => false,
        }
    }

    /// Освобождает WebSocket-полосу; для остальных режимов ничего не делает,
    /// как Go `ReleaseWebSocketLane`.
    pub fn release_ws(&self, lane_id: u32) {
        let mut g = lock_unpoisoned(&self.inner);
        if self.carrier != CarrierMode::WebSocketLanes {
            return;
        }
        if !g.carrier_lanes.contains_key(&lane_id) {
            return;
        }
        if let Some(lane) = g.carrier_lanes.get_mut(&lane_id) {
            lane.websocket_active = false;
        }
        let mut backend_to_close = None;
        if let Some(mut state) = g.streams.remove(&lane_id) {
            self.release_stream_writes_locked(&mut g, &mut state);
            self.remember_closed_locked(&mut g, lane_id);
            backend_to_close = Some(state.backend);
        }
        if let Some(mut lane) = g.carrier_lanes.remove(&lane_id) {
            self.release_lane_locked(&mut g, &mut lane);
        }
        g.last_activity = Instant::now();
        drop(g);
        self.budget.wake_quota_waiters();
        if let Some(backend) = backend_to_close {
            backend.close();
        }
    }

    /// Обрабатывает входящий пакет кадров. Для режимов без полос `lane == 0`.
    pub fn process_up(
        self: &Arc<Self>,
        lane: u32,
        sequence: u64,
        body: &[u8],
    ) -> Result<u64, Fault> {
        if self.uses_carrier_lanes() {
            if lane > MAX_STREAM_ID {
                return Err(Fault::Protocol);
            }
            return self.process_up_lane(lane, sequence, body);
        }
        if lane != 0 {
            return Err(Fault::Protocol);
        }
        self.process_up_single(sequence, body)
    }

    /// WebSocket-вариант `process_up`: при временном `Backpressure` сохраняет
    /// ту же последовательность и тело, ждёт реального освобождения квоты
    /// (включая другие сессии) до дедлайна Go `readWebSocket` и прекращает
    /// ожидание при закрытии сессии, отмене полосы или shutdown.
    pub(crate) fn process_up_ws(
        self: &Arc<Self>,
        lane: u32,
        sequence: u64,
        body: &[u8],
    ) -> Result<u64, Fault> {
        let seen = self.budget.quota_generation();
        match self.process_up(lane, sequence, body) {
            Err(Fault::Backpressure) => {
                let now = Instant::now();
                let deadline = now.checked_add(WS_BACKPRESSURE_WAIT).unwrap_or(now);
                self.retry_ws_backpressure(lane, sequence, body, seen, deadline)
            }
            result => result,
        }
    }

    fn ws_backpressure_cancelled(&self, lane: u32) -> Option<Fault> {
        let g = lock_unpoisoned(&self.inner);
        if g.closed {
            return Some(Fault::Closed);
        }
        if self.uses_carrier_lanes() {
            if lane == 0 || lane > MAX_STREAM_ID {
                return Some(Fault::Protocol);
            }
            if !g.carrier_lanes.contains_key(&lane) || g.closed_streams.contains(&lane) {
                return Some(Fault::Closed);
            }
        } else if lane != 0 {
            return Some(Fault::Protocol);
        }
        None
    }

    fn retry_ws_backpressure(
        self: &Arc<Self>,
        lane: u32,
        sequence: u64,
        body: &[u8],
        mut seen: usize,
        deadline: Instant,
    ) -> Result<u64, Fault> {
        loop {
            if let Some(fault) = self.ws_backpressure_cancelled(lane) {
                return Err(fault);
            }
            if Instant::now() >= deadline {
                return Err(Fault::Backpressure);
            }
            if !self.budget.wait_quota_change(seen, deadline) {
                return match self.ws_backpressure_cancelled(lane) {
                    Some(fault) => Err(fault),
                    None => Err(Fault::Backpressure),
                };
            }
            if let Some(fault) = self.ws_backpressure_cancelled(lane) {
                return Err(fault);
            }
            seen = self.budget.quota_generation();
            match self.process_up(lane, sequence, body) {
                Ok(ack) => return Ok(ack),
                Err(Fault::Backpressure) => {}
                Err(fault) => return Err(fault),
            }
        }
    }

    fn process_up_single(self: &Arc<Self>, sequence: u64, body: &[u8]) -> Result<u64, Fault> {
        let digest = body_digest(body);
        {
            let mut g = lock_unpoisoned(&self.inner);
            if g.closed {
                return Err(Fault::Closed);
            }
            g.last_activity = Instant::now();
            if sequence == g.last_up_sequence && sequence != 0 {
                let matches = g.last_up_digest == digest;
                drop(g);
                if !matches {
                    self.protocol_failure();
                    return Err(Fault::Protocol);
                }
                return Ok(sequence);
            }
            if sequence == 0 || g.last_up_sequence.checked_add(1) != Some(sequence) {
                drop(g);
                self.protocol_failure();
                return Err(Fault::Protocol);
            }
            if g.up_active {
                return Err(Fault::Concurrent);
            }
            g.up_active = true;
        }

        let frames_result =
            match relay_frame::parse_all(body, self.limits.max_frame_payload as usize) {
                Ok(frames) => {
                    let mut valid = true;
                    for frame in &frames {
                        if relay_frame::validate_client_shape(frame).is_err() {
                            valid = false;
                            break;
                        }
                    }
                    if valid {
                        Ok(frames)
                    } else {
                        Err(Fault::Protocol)
                    }
                }
                Err(error) => Err(error),
            };

        let mut g = lock_unpoisoned(&self.inner);
        g.up_active = false;
        if g.closed {
            return Err(Fault::Closed);
        }
        let frames = match frames_result {
            Ok(frames) => {
                if self.validate_batch_locked(&g, &frames) {
                    frames
                } else {
                    drop(g);
                    self.protocol_failure();
                    return Err(Fault::Protocol);
                }
            }
            Err(_) => {
                drop(g);
                self.protocol_failure();
                return Err(Fault::Protocol);
            }
        };

        let (reserved_cost, reserved_items) = self.backend_write_reservation_locked(&g, &frames);
        if (reserved_cost != 0 || reserved_items != 0)
            && !self.reserve_pending_locked(
                &mut g,
                reserved_cost,
                reserved_items,
                PendingClass::Uplink,
            )
        {
            return Err(Fault::Backpressure);
        }

        let ApplyOutcome {
            opened,
            closed,
            unused_cost,
            unused_items,
            applied,
        } = self.apply_batch_locked(&mut g, &frames, reserved_cost, reserved_items);
        if unused_cost != 0 || unused_items != 0 {
            self.release_pending_locked(&mut g, unused_cost, unused_items);
        }
        g.live_backends = g.live_backends.saturating_add(opened.len() as u64);
        if applied {
            g.last_up_sequence = sequence;
            g.last_up_digest = digest;
        }
        drop(g);

        for backend in closed {
            backend.close();
        }
        self.spawn_backends(opened);
        if !applied {
            self.close();
            return Err(Fault::Closed);
        }
        self.budget.traffic(body.len() as u64, 0);
        Ok(sequence)
    }

    fn process_up_lane(
        self: &Arc<Self>,
        lane_id: u32,
        sequence: u64,
        body: &[u8],
    ) -> Result<u64, Fault> {
        let digest = body_digest(body);
        let frames_result = relay_frame::parse_all(body, self.limits.max_frame_payload as usize)
            .and_then(|frames| {
                for frame in &frames {
                    relay_frame::validate_client_shape(frame)?;
                    if frame.stream_id != lane_id {
                        return Err(Fault::Protocol);
                    }
                }
                Ok(frames)
            });
        let frames = match frames_result {
            Ok(frames) => frames,
            Err(_) => {
                self.lane_protocol_failure(lane_id);
                return Err(Fault::Protocol);
            }
        };

        let mut g = lock_unpoisoned(&self.inner);
        if g.closed {
            return Err(Fault::Closed);
        }
        if !g.carrier_lanes.contains_key(&lane_id) {
            if lane_id != 0
                && !frames.is_empty()
                && frames[0].kind != relay_frame::OPEN
                && only_late_frames(&frames)
            {
                g.last_activity = Instant::now();
                return Ok(sequence);
            }
            if lane_id == 0 || frames.is_empty() || frames[0].kind != relay_frame::OPEN {
                drop(g);
                self.lane_protocol_failure(lane_id);
                return Err(Fault::Protocol);
            }
            let created = g.new_lane();
            g.carrier_lanes.insert(lane_id, created);
        }
        g.last_activity = Instant::now();

        let replay_or_reject = {
            let Some(lane) = g.carrier_lanes.get(&lane_id) else {
                return Err(Fault::Protocol);
            };
            if sequence == lane.last_up_sequence && sequence != 0 {
                Some(lane.last_up_digest == digest)
            } else if sequence == 0 || lane.last_up_sequence.checked_add(1) != Some(sequence) {
                Some(false)
            } else if lane.up_active {
                return Err(Fault::Concurrent);
            } else {
                None
            }
        };
        if let Some(matches) = replay_or_reject {
            drop(g);
            if matches {
                return Ok(sequence);
            }
            self.lane_protocol_failure(lane_id);
            return Err(Fault::Protocol);
        }
        if let Some(lane) = g.carrier_lanes.get_mut(&lane_id) {
            lane.up_active = true;
        }

        if !self.validate_batch_locked(&g, &frames) {
            if let Some(lane) = g.carrier_lanes.get_mut(&lane_id) {
                lane.up_active = false;
            }
            drop(g);
            self.lane_protocol_failure(lane_id);
            return Err(Fault::Protocol);
        }
        let (reserved_cost, reserved_items) = self.backend_write_reservation_locked(&g, &frames);
        if (reserved_cost != 0 || reserved_items != 0)
            && !self.reserve_pending_locked(
                &mut g,
                reserved_cost,
                reserved_items,
                PendingClass::Uplink,
            )
        {
            if let Some(lane) = g.carrier_lanes.get_mut(&lane_id) {
                lane.up_active = false;
            }
            return Err(Fault::Backpressure);
        }

        let ApplyOutcome {
            opened,
            closed,
            unused_cost,
            unused_items,
            applied,
        } = self.apply_batch_locked(&mut g, &frames, reserved_cost, reserved_items);
        if unused_cost != 0 || unused_items != 0 {
            self.release_pending_locked(&mut g, unused_cost, unused_items);
        }
        g.live_backends = g.live_backends.saturating_add(opened.len() as u64);
        if let Some(lane) = g.carrier_lanes.get_mut(&lane_id) {
            lane.up_active = false;
            if applied {
                lane.last_up_sequence = sequence;
                lane.last_up_digest = digest;
            }
        }
        drop(g);

        for backend in closed {
            backend.close();
        }
        self.spawn_backends(opened);
        if !applied {
            self.close();
            return Err(Fault::Closed);
        }
        self.budget.traffic(body.len() as u64, 0);
        Ok(sequence)
    }

    /// Возвращает очередную порцию нисходящего пакета или пустой ответ по
    /// таймауту/вытеснению. Третий элемент — закрыта ли полоса (`poll` по
    /// полосам); для режимов без полос всегда `false`.
    pub fn poll(&self, lane: u32, cursor: u64) -> Result<(Vec<u8>, u64, bool), Fault> {
        if self.uses_carrier_lanes() {
            if lane > MAX_STREAM_ID {
                return Err(Fault::Protocol);
            }
            return self.poll_lane(lane, cursor);
        }
        if lane != 0 {
            return Err(Fault::Protocol);
        }
        self.poll_single(cursor)
    }

    fn poll_single(&self, cursor: u64) -> Result<(Vec<u8>, u64, bool), Fault> {
        let deadline = Instant::now() + self.long_poll;
        let mut g = lock_unpoisoned(&self.inner);
        if g.closed {
            return Err(Fault::Closed);
        }
        g.last_activity = Instant::now();
        if !g.unacked.is_empty() {
            if cursor == g.unacked_base {
                let result = g.unacked.clone();
                let next = g.down_cursor;
                return Ok((result, next, false));
            }
            if cursor != g.down_cursor {
                drop(g);
                self.protocol_failure();
                return Err(Fault::Protocol);
            }
            let cost = g.unacked_cost;
            let items = g.unacked_items;
            g.unacked.clear();
            g.unacked_cost = 0;
            g.unacked_items = 0;
            self.release_pending_locked(&mut g, cost, items);
        } else if cursor != g.down_cursor {
            drop(g);
            self.protocol_failure();
            return Err(Fault::Protocol);
        }
        let waiter = g.next_waiter();
        g.superseded = Some(waiter);
        self.notifier.notify();
        drop(g);

        loop {
            let generation = self.notifier.generation();
            let mut g = lock_unpoisoned(&self.inner);
            if g.superseded != Some(waiter) {
                return Ok((Vec::new(), cursor, false));
            }
            if !g.pending_frames.is_empty() {
                let batch = self.take_down_batch_locked(&mut g);
                g.down_cursor = g.down_cursor.wrapping_add(1);
                g.unacked_base = cursor;
                g.unacked = batch.body.clone();
                g.unacked_cost = batch.cost;
                g.unacked_items = batch.items;
                g.superseded = None;
                let next = g.down_cursor;
                drop(g);
                self.budget.traffic(0, batch.body.len() as u64);
                return Ok((batch.body, next, false));
            }
            if g.closed {
                g.superseded = None;
                return Err(Fault::Closed);
            }
            let now = Instant::now();
            if now >= deadline {
                if g.superseded != Some(waiter) {
                    return Ok((Vec::new(), cursor, false));
                }
                if !g.pending_frames.is_empty() {
                    continue;
                }
                g.superseded = None;
                g.last_activity = Instant::now();
                return Ok((Vec::new(), cursor, false));
            }
            let remaining = deadline.duration_since(now);
            drop(g);
            let timed_out = self
                .notifier
                .wait_until_changed(generation, Some(remaining));
            if timed_out {
                let mut g = lock_unpoisoned(&self.inner);
                if g.superseded != Some(waiter) {
                    return Ok((Vec::new(), cursor, false));
                }
                if !g.pending_frames.is_empty() {
                    continue;
                }
                g.superseded = None;
                g.last_activity = Instant::now();
                return Ok((Vec::new(), cursor, false));
            }
        }
    }

    fn poll_lane(&self, lane_id: u32, cursor: u64) -> Result<(Vec<u8>, u64, bool), Fault> {
        let deadline = Instant::now() + self.long_poll;
        let mut g = lock_unpoisoned(&self.inner);
        if g.closed {
            return Err(Fault::Closed);
        }
        let Some(lane_generation) = g.carrier_lanes.get(&lane_id).map(|lane| lane.generation)
        else {
            return Err(Fault::Protocol);
        };
        g.last_activity = Instant::now();

        let mut replay = None;
        let mut release = None;
        let mut mismatch = false;
        {
            let Some(lane) = g.carrier_lanes.get_mut(&lane_id) else {
                return Err(Fault::Protocol);
            };
            if !lane.unacked.is_empty() {
                if cursor == lane.unacked_base {
                    replay = Some((lane.unacked.clone(), lane.down_cursor));
                } else if cursor != lane.down_cursor {
                    mismatch = true;
                } else {
                    release = Some((lane.unacked_cost, lane.unacked_items));
                    lane.unacked.clear();
                    lane.unacked_cost = 0;
                    lane.unacked_items = 0;
                }
            } else if cursor != lane.down_cursor {
                mismatch = true;
            }
        }
        if let Some((body, next)) = replay {
            return Ok((body, next, false));
        }
        if mismatch {
            drop(g);
            self.lane_protocol_failure(lane_id);
            return Err(Fault::Protocol);
        }
        if let Some((cost, items)) = release {
            self.release_pending_locked(&mut g, cost, items);
        }
        let waiter = g.next_waiter();
        if let Some(lane) = g.carrier_lanes.get_mut(&lane_id) {
            lane.superseded = Some(waiter);
        }
        self.notifier.notify();
        drop(g);

        loop {
            let generation = self.notifier.generation();
            let mut g = lock_unpoisoned(&self.inner);
            let Some(lane) = g.carrier_lanes.get(&lane_id) else {
                if g.closed {
                    return Err(Fault::Closed);
                }
                return Ok((Vec::new(), cursor, true));
            };
            if lane.generation != lane_generation {
                if g.closed {
                    return Err(Fault::Closed);
                }
                return Ok((Vec::new(), cursor, true));
            }
            if lane.superseded != Some(waiter) {
                return Ok((Vec::new(), cursor, false));
            }
            if !lane.pending_frames.is_empty() {
                let (body, next) = {
                    let Some(lane) = g.carrier_lanes.get_mut(&lane_id) else {
                        return Ok((Vec::new(), cursor, true));
                    };
                    let batch = self.take_lane_down_batch_locked(lane);
                    lane.down_cursor = lane.down_cursor.wrapping_add(1);
                    lane.unacked_base = cursor;
                    lane.unacked = batch.body.clone();
                    lane.unacked_cost = batch.cost;
                    lane.unacked_items = batch.items;
                    lane.superseded = None;
                    let next = lane.down_cursor;
                    (batch.body, next)
                };
                drop(g);
                self.budget.traffic(0, body.len() as u64);
                return Ok((body, next, false));
            }
            if g.closed {
                if let Some(lane) = g.carrier_lanes.get_mut(&lane_id) {
                    lane.superseded = None;
                }
                return Err(Fault::Closed);
            }
            if lane_id != 0 {
                let live = g.streams.contains_key(&lane_id);
                let closed = g.closed_streams.contains(&lane_id);
                if !live && closed {
                    if let Some(lane) = g.carrier_lanes.get_mut(&lane_id) {
                        lane.superseded = None;
                    }
                    return Ok((Vec::new(), cursor, true));
                }
            }
            let now = Instant::now();
            if now >= deadline {
                let pending = match g.carrier_lanes.get_mut(&lane_id) {
                    Some(lane) if lane.generation == lane_generation => {
                        if lane.superseded != Some(waiter) {
                            return Ok((Vec::new(), cursor, false));
                        }
                        let pending = !lane.pending_frames.is_empty();
                        if !pending {
                            lane.superseded = None;
                        }
                        pending
                    }
                    _ => return Ok((Vec::new(), cursor, false)),
                };
                if pending {
                    continue;
                }
                g.last_activity = Instant::now();
                return Ok((Vec::new(), cursor, false));
            }
            let remaining = deadline.duration_since(now);
            drop(g);
            let timed_out = self
                .notifier
                .wait_until_changed(generation, Some(remaining));
            if timed_out {
                let mut g = lock_unpoisoned(&self.inner);
                let pending = match g.carrier_lanes.get_mut(&lane_id) {
                    Some(lane) if lane.generation == lane_generation => {
                        if lane.superseded != Some(waiter) {
                            return Ok((Vec::new(), cursor, false));
                        }
                        let pending = !lane.pending_frames.is_empty();
                        if !pending {
                            lane.superseded = None;
                        }
                        pending
                    }
                    _ => return Ok((Vec::new(), cursor, false)),
                };
                if pending {
                    continue;
                }
                g.last_activity = Instant::now();
                return Ok((Vec::new(), cursor, false));
            }
        }
    }

    pub fn last_activity(&self) -> Instant {
        lock_unpoisoned(&self.inner).last_activity
    }

    /// Закрывает сессию; повторные вызовы безопасны. Обратный вызов
    /// `Budget::finished` выполняется вне блокировки сессии.
    pub fn close(&self) {
        let became_closed = {
            let mut g = lock_unpoisoned(&self.inner);
            self.close_locked(&mut g)
        };
        if became_closed {
            self.budget.wake_quota_waiters();
            self.budget.finished(self.id);
        }
        if !IN_BACKEND_THREAD.with(Cell::get) {
            self.wait_live_backends();
        }
    }

    fn wait_live_backends(&self) {
        loop {
            let generation = self.notifier.generation();
            {
                let g = lock_unpoisoned(&self.inner);
                if g.live_backends == 0 {
                    return;
                }
            }
            self.notifier.wait_until_changed(generation, None);
        }
    }

    pub fn is_closed(&self) -> bool {
        lock_unpoisoned(&self.inner).closed
    }

    fn close_locked(&self, g: &mut Inner) -> bool {
        if g.closed {
            return false;
        }
        g.closed = true;
        for lane in g.carrier_lanes.values_mut() {
            lane.pending_frames.clear();
            lane.pending_windows.clear();
            lane.unacked.clear();
            lane.unacked_cost = 0;
            lane.unacked_items = 0;
        }
        let backends: Vec<Arc<BackendStream>> =
            g.streams.drain().map(|(_, state)| state.backend).collect();
        for backend in &backends {
            backend.close();
        }
        if g.pending_cost != 0 || g.pending_items != 0 {
            let cost = budget_delta(g.pending_cost);
            let items = budget_delta(g.pending_items);
            let _ = self.budget.change_pending(-cost, -items);
            g.pending_cost = 0;
            g.pending_items = 0;
        }
        g.pending_frames.clear();
        g.pending_windows.clear();
        g.unacked.clear();
        g.unacked_cost = 0;
        g.unacked_items = 0;
        self.notifier.notify();
        true
    }

    fn protocol_failure(&self) {
        self.close();
    }

    fn lane_protocol_failure(&self, lane_id: u32) {
        if self.carrier == CarrierMode::WebSocketLanes {
            self.release_ws(lane_id);
        } else {
            self.protocol_failure();
        }
    }

    fn spawn_backends(self: &Arc<Self>, opened: Vec<Arc<BackendStream>>) {
        for backend in opened {
            let session = Arc::clone(self);
            let thread_backend = Arc::clone(&backend);
            let spawned = thread::Builder::new()
                .name("tproxy-backend".to_owned())
                .spawn(move || run_backend(session, thread_backend));
            if spawned.is_err() {
                backend.close();
                run_backend(Arc::clone(self), backend);
            }
        }
    }

    fn pending_control_reserve(&self) -> (u64, u64) {
        pending_control_reserve(&self.limits)
    }

    fn pending_uplink_reserve(&self) -> (u64, u64) {
        pending_uplink_reserve(&self.limits)
    }

    fn uplink_pending_limits(&self) -> (u64, u64) {
        let (reserve_cost, reserve_items) = self.pending_control_reserve();
        subtract_pending_reserve(
            u64::from(self.limits.max_pending_per_session),
            u64::from(self.limits.max_pending_items_per_session),
            reserve_cost,
            reserve_items,
        )
    }

    fn downlink_pending_limits(&self) -> (u64, u64) {
        let (cost, items) = self.uplink_pending_limits();
        let (reserve_cost, reserve_items) = self.pending_uplink_reserve();
        subtract_pending_reserve(cost, items, reserve_cost, reserve_items)
    }

    fn data_frame_allowance_locked(&self, g: &Inner, limit: usize) -> usize {
        let (cost_limit, item_limit) = self.downlink_pending_limits();
        if g.pending_items >= item_limit {
            return 0;
        }
        let (global_cost_avail, global_items_avail) = self.budget.downlink_pending_available();
        if global_items_avail == 0 {
            return 0;
        }
        let overhead = QUEUE_ITEM_COST + HEADER_SIZE as u64;
        let Some(floor) = g.pending_cost.checked_add(overhead) else {
            return 0;
        };
        let Some(local_avail) = cost_limit.checked_sub(floor) else {
            return 0;
        };
        let Some(global_payload_avail) = global_cost_avail.checked_sub(overhead) else {
            return 0;
        };
        let available = local_avail.min(global_payload_avail);
        if available == 0 {
            return 0;
        }
        let available = usize::try_from(available).unwrap_or(usize::MAX);
        limit.min(available)
    }

    fn reserve_pending_locked(
        &self,
        g: &mut Inner,
        cost: u64,
        items: u64,
        class: PendingClass,
    ) -> bool {
        let (cost_limit, item_limit) = match class {
            PendingClass::Uplink => self.uplink_pending_limits(),
            PendingClass::Downlink => self.downlink_pending_limits(),
            PendingClass::Control => (
                u64::from(self.limits.max_pending_per_session),
                u64::from(self.limits.max_pending_items_per_session),
            ),
        };
        if cost == 0 || cost > cost_limit || items > item_limit {
            return false;
        }
        if g.pending_cost > cost_limit - cost || g.pending_items > item_limit - items {
            return false;
        }
        let reserved = match class {
            PendingClass::Control => self
                .budget
                .change_pending_control(budget_delta(cost), budget_delta(items)),
            PendingClass::Downlink => self
                .budget
                .change_pending_downlink(budget_delta(cost), budget_delta(items)),
            PendingClass::Uplink => self
                .budget
                .change_pending(budget_delta(cost), budget_delta(items)),
        };
        if !reserved {
            return false;
        }
        g.pending_cost += cost;
        g.pending_items += items;
        true
    }

    fn release_pending_locked(&self, g: &mut Inner, cost: u64, items: u64) {
        if cost == 0 && items == 0 {
            return;
        }
        assert!(
            cost <= g.pending_cost && items <= g.pending_items,
            "invalid session pending budget release"
        );
        g.pending_cost -= cost;
        g.pending_items -= items;
        let _ = self
            .budget
            .change_pending(-budget_delta(cost), -budget_delta(items));
        self.notifier.notify();
    }

    fn release_stream_writes_locked(&self, g: &mut Inner, state: &mut StreamState) {
        if state.pending_write_cost != 0 || state.pending_write_items != 0 {
            self.release_pending_locked(g, state.pending_write_cost, state.pending_write_items);
        }
        state.pending_write_bytes = 0;
        state.pending_write_cost = 0;
        state.pending_write_items = 0;
        state.writes.clear();
    }

    fn release_lane_locked(&self, g: &mut Inner, lane: &mut CarrierLane) {
        let mut cost = lane.unacked_cost;
        let mut items = lane.unacked_items;
        for frame in &lane.pending_frames {
            cost = cost.saturating_add(frame.cost);
            items = items.saturating_add(1);
        }
        if cost != 0 || items != 0 {
            self.release_pending_locked(g, cost, items);
        }
        lane.pending_frames = Vec::new();
        lane.pending_windows.clear();
        lane.unacked.clear();
        lane.unacked_cost = 0;
        lane.unacked_items = 0;
        self.notifier.notify();
    }

    fn remember_closed_locked(&self, g: &mut Inner, id: u32) {
        if !g.closed_streams.insert(id) {
            return;
        }
        if self.carrier == CarrierMode::WebSocketLanes {
            self.budget.wake_quota_waiters();
        }
        let capacity = self.limits.max_closed_stream_ids as usize;
        if capacity == 0 {
            g.closed_streams.remove(&id);
            return;
        }
        if g.closed_order.len() < capacity {
            g.closed_order.push_back(id);
        } else {
            if let Some(old) = g.closed_order.pop_front() {
                g.closed_streams.remove(&old);
                if let Some(mut lane) = g.carrier_lanes.remove(&old) {
                    self.release_lane_locked(g, &mut lane);
                }
            }
            g.closed_order.push_back(id);
        }
        if g.carrier_lanes.contains_key(&id) {
            self.notifier.notify();
        }
    }

    fn validate_batch_locked(&self, g: &Inner, frames: &[relay_frame::Frame]) -> bool {
        let mut live: HashMap<u32, StreamSnapshot> = g
            .streams
            .iter()
            .map(|(id, state)| {
                (
                    *id,
                    StreamSnapshot {
                        receive_window: state.receive_window,
                        send_credit: state.send_credit,
                    },
                )
            })
            .collect();
        let mut closed_in_batch = HashSet::new();
        for frame in frames {
            if frame.stream_id == 0 {
                if frame.kind != relay_frame::PONG {
                    return false;
                }
                continue;
            }
            let id = frame.stream_id;
            let was_closed = g.closed_streams.contains(&id) || closed_in_batch.contains(&id);
            match frame.kind {
                relay_frame::OPEN => {
                    if live.contains_key(&id) || was_closed {
                        return false;
                    }
                    live.insert(
                        id,
                        StreamSnapshot {
                            receive_window: INITIAL_STREAM_WINDOW,
                            send_credit: u64::from(INITIAL_STREAM_WINDOW),
                        },
                    );
                }
                relay_frame::DATA => {
                    if was_closed {
                        continue;
                    }
                    let Some(state) = live.get_mut(&id) else {
                        return false;
                    };
                    let Ok(payload_len) = u64::try_from(frame.payload.len()) else {
                        return false;
                    };
                    if payload_len > u64::from(state.receive_window) {
                        return false;
                    }
                    let Ok(payload_len) = u32::try_from(payload_len) else {
                        return false;
                    };
                    state.receive_window -= payload_len;
                }
                relay_frame::WINDOW => {
                    if was_closed {
                        continue;
                    }
                    let Some(state) = live.get_mut(&id) else {
                        return false;
                    };
                    let Ok(amount) = relay_frame::window_amount(&frame.payload) else {
                        return false;
                    };
                    let credit = state
                        .send_credit
                        .saturating_add(u64::from(amount))
                        .min(u64::from(u32::MAX));
                    state.send_credit = credit;
                }
                relay_frame::CLOSE => {
                    if was_closed {
                        continue;
                    }
                    if live.remove(&id).is_none() {
                        return false;
                    }
                    closed_in_batch.insert(id);
                }
                _ => return false,
            }
        }
        true
    }

    fn backend_write_reservation_locked(
        &self,
        g: &Inner,
        frames: &[relay_frame::Frame],
    ) -> (u64, u64) {
        let mut live: HashSet<u32> = g.streams.keys().copied().collect();
        let mut cost = 0u64;
        let mut items = 0u64;
        for frame in frames {
            if frame.stream_id == 0 {
                continue;
            }
            match frame.kind {
                relay_frame::OPEN => {
                    live.insert(frame.stream_id);
                }
                relay_frame::DATA => {
                    if live.contains(&frame.stream_id) {
                        cost = cost
                            .saturating_add(frame.payload.len() as u64)
                            .saturating_add(QUEUE_ITEM_COST);
                        items = items.saturating_add(1);
                    }
                }
                relay_frame::CLOSE => {
                    live.remove(&frame.stream_id);
                }
                _ => {}
            }
        }
        (cost, items)
    }

    fn apply_batch_locked(
        &self,
        g: &mut Inner,
        frames: &[relay_frame::Frame],
        mut reserved_cost: u64,
        mut reserved_items: u64,
    ) -> ApplyOutcome {
        let mut opened = Vec::new();
        let mut closed = Vec::new();
        for frame in frames {
            if frame.stream_id == 0 {
                continue;
            }
            let id = frame.stream_id;
            let was_closed = g.closed_streams.contains(&id);
            match frame.kind {
                relay_frame::OPEN => {
                    if g.streams.len() as u64 >= u64::from(self.limits.max_streams_per_session)
                        || !self.budget.acquire_stream(&self.profile)
                    {
                        self.remember_closed_locked(g, id);
                        self.budget.stream_rejected();
                        if !self.queue_frame_locked(g, relay_frame::CLOSE, id, &[]) {
                            return ApplyOutcome {
                                opened,
                                closed,
                                unused_cost: reserved_cost,
                                unused_items: reserved_items,
                                applied: false,
                            };
                        }
                        continue;
                    }
                    let backend = BackendStream::new(
                        id,
                        self.profile.backend.clone(),
                        Arc::clone(&self.notifier),
                    );
                    let state = StreamState {
                        backend: Arc::clone(&backend),
                        receive_window: INITIAL_STREAM_WINDOW,
                        send_credit: u64::from(INITIAL_STREAM_WINDOW),
                        pending_write_bytes: 0,
                        pending_write_cost: 0,
                        pending_write_items: 0,
                        writes: VecDeque::new(),
                    };
                    g.streams.insert(id, state);
                    opened.push(backend);
                }
                relay_frame::DATA => {
                    if was_closed {
                        continue;
                    }
                    let Some(state) = g.streams.get_mut(&id) else {
                        continue;
                    };
                    let (cost, items) =
                        append_backend_write(state, &frame.payload, DATA_CHUNK as u64);
                    reserved_cost = reserved_cost.saturating_sub(cost);
                    reserved_items = reserved_items.saturating_sub(items);
                    let Ok(payload_len) = u32::try_from(frame.payload.len()) else {
                        continue;
                    };
                    state.receive_window = state.receive_window.saturating_sub(payload_len);
                    self.notifier.notify();
                }
                relay_frame::WINDOW => {
                    if was_closed {
                        continue;
                    }
                    if let Some(state) = g.streams.get_mut(&id) {
                        let amount = relay_frame::window_amount(&frame.payload);
                        if let Ok(amount) = amount {
                            state.send_credit = state
                                .send_credit
                                .saturating_add(u64::from(amount))
                                .min(u64::from(u32::MAX));
                        }
                        self.notifier.notify();
                    }
                }
                relay_frame::CLOSE => {
                    if was_closed {
                        continue;
                    }
                    if let Some(mut state) = g.streams.remove(&id) {
                        self.release_stream_writes_locked(g, &mut state);
                        self.remember_closed_locked(g, id);
                        closed.push(state.backend);
                    }
                }
                _ => {}
            }
        }
        ApplyOutcome {
            opened,
            closed,
            unused_cost: reserved_cost,
            unused_items: reserved_items,
            applied: true,
        }
    }

    fn queue_frame_locked(&self, g: &mut Inner, kind: u8, id: u32, payload: &[u8]) -> bool {
        if self.uses_carrier_lanes() {
            return self.queue_lane_frame_locked(g, kind, id, payload);
        }
        if kind == relay_frame::WINDOW
            && let Some(&index) = g.pending_windows.get(&id)
            && let Some(queued) = g.pending_frames.get_mut(index)
            && coalesce_window_frame(queued, payload)
        {
            self.notifier.notify();
            return true;
        }
        if data_can_coalesce(
            g.pending_frames.last(),
            kind,
            id,
            payload.len(),
            self.limits.max_frame_payload,
        ) {
            if !self.reserve_pending_locked(g, payload.len() as u64, 0, PendingClass::Downlink) {
                return false;
            }
            if let Some(last) = g.pending_frames.last_mut() {
                extend_data_frame(last, payload);
            }
            self.notifier.notify();
            return true;
        }
        let encoded = relay_frame::encode(kind, id, payload);
        let cost = encoded.len() as u64 + QUEUE_ITEM_COST;
        let class = if kind == relay_frame::DATA {
            PendingClass::Downlink
        } else {
            PendingClass::Control
        };
        if !self.reserve_pending_locked(g, cost, 1, class) {
            return false;
        }
        let index = g.pending_frames.len();
        g.pending_frames.push(QueuedFrame {
            encoded,
            type_code: kind,
            stream_id: id,
            cost,
        });
        if kind == relay_frame::WINDOW {
            g.pending_windows.insert(id, index);
        }
        self.notifier.notify();
        true
    }

    fn queue_lane_frame_locked(&self, g: &mut Inner, kind: u8, id: u32, payload: &[u8]) -> bool {
        if !g.carrier_lanes.contains_key(&id) {
            return false;
        }
        if kind == relay_frame::WINDOW
            && let Some(lane) = g.carrier_lanes.get_mut(&id)
            && let Some(&index) = lane.pending_windows.get(&id)
            && let Some(queued) = lane.pending_frames.get_mut(index)
            && coalesce_window_frame(queued, payload)
        {
            self.notifier.notify();
            return true;
        }
        let can_coalesce = g.carrier_lanes.get(&id).is_some_and(|lane| {
            data_can_coalesce(
                lane.pending_frames.last(),
                kind,
                id,
                payload.len(),
                self.limits.max_frame_payload,
            )
        });
        if can_coalesce {
            if !self.reserve_pending_locked(g, payload.len() as u64, 0, PendingClass::Downlink) {
                return false;
            }
            if let Some(lane) = g.carrier_lanes.get_mut(&id)
                && let Some(last) = lane.pending_frames.last_mut()
            {
                extend_data_frame(last, payload);
            }
            self.notifier.notify();
            return true;
        }
        let encoded = relay_frame::encode(kind, id, payload);
        let cost = encoded.len() as u64 + QUEUE_ITEM_COST;
        let class = if kind == relay_frame::DATA {
            PendingClass::Downlink
        } else {
            PendingClass::Control
        };
        if !self.reserve_pending_locked(g, cost, 1, class) {
            return false;
        }
        let Some(lane) = g.carrier_lanes.get_mut(&id) else {
            return false;
        };
        let index = lane.pending_frames.len();
        lane.pending_frames.push(QueuedFrame {
            encoded,
            type_code: kind,
            stream_id: id,
            cost,
        });
        if kind == relay_frame::WINDOW {
            lane.pending_windows.insert(id, index);
        }
        self.notifier.notify();
        true
    }

    fn take_down_batch_locked(&self, g: &mut Inner) -> DownBatch {
        let batch_limit = u64::from(self.limits.carrier_batch_bytes);
        let mut size = 0u64;
        let mut cost = 0u64;
        let mut count = 0usize;
        for frame in g.pending_frames.iter().take(MAX_BATCH_FRAMES) {
            let next = frame.encoded.len() as u64;
            if count != 0 && size.saturating_add(next) > batch_limit {
                break;
            }
            size = size.saturating_add(next);
            cost = cost.saturating_add(frame.cost);
            count += 1;
        }
        let mut result = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
        {
            let Inner {
                pending_frames,
                pending_windows,
                ..
            } = g;
            for (index, slot) in pending_frames.iter_mut().take(count).enumerate() {
                let queued = std::mem::take(slot);
                if queued.type_code == relay_frame::WINDOW
                    && pending_windows.get(&queued.stream_id) == Some(&index)
                {
                    pending_windows.remove(&queued.stream_id);
                }
                result.extend_from_slice(&queued.encoded);
            }
            drop(pending_frames.drain(..count));
            for index in pending_windows.values_mut() {
                *index = index.saturating_sub(count);
            }
            if pending_frames.is_empty() {
                *pending_frames = Vec::new();
            }
        }
        DownBatch {
            body: result,
            cost,
            items: count as u64,
        }
    }

    fn take_lane_down_batch_locked(&self, lane: &mut CarrierLane) -> DownBatch {
        let batch_limit = u64::from(self.limits.carrier_batch_bytes);
        let mut size = 0u64;
        let mut cost = 0u64;
        let mut count = 0usize;
        for frame in lane.pending_frames.iter().take(MAX_BATCH_FRAMES) {
            let next = frame.encoded.len() as u64;
            if count != 0 && size.saturating_add(next) > batch_limit {
                break;
            }
            size = size.saturating_add(next);
            cost = cost.saturating_add(frame.cost);
            count += 1;
        }
        let mut result = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
        {
            let CarrierLane {
                pending_frames,
                pending_windows,
                ..
            } = lane;
            for (index, slot) in pending_frames.iter_mut().take(count).enumerate() {
                let queued = std::mem::take(slot);
                if queued.type_code == relay_frame::WINDOW
                    && pending_windows.get(&queued.stream_id) == Some(&index)
                {
                    pending_windows.remove(&queued.stream_id);
                }
                result.extend_from_slice(&queued.encoded);
            }
            drop(pending_frames.drain(..count));
            for index in pending_windows.values_mut() {
                *index = index.saturating_sub(count);
            }
            if pending_frames.is_empty() {
                *pending_frames = Vec::new();
            }
        }
        DownBatch {
            body: result,
            cost,
            items: count as u64,
        }
    }

    fn next_write(&self, id: u32, backend: &BackendStream) -> Option<Vec<u8>> {
        loop {
            let generation = self.notifier.generation();
            {
                let mut g = lock_unpoisoned(&self.inner);
                if g.closed || backend.is_cancelled() {
                    return None;
                }
                let state = g.streams.get_mut(&id)?;
                if let Some(data) = state.writes.pop_front() {
                    return Some(data);
                }
            }
            self.notifier.wait_until_changed(generation, None);
        }
    }

    fn next_read_allowance(&self, id: u32, backend: &BackendStream) -> Option<usize> {
        loop {
            let seen_global = self.budget.quota_generation();
            let generation = self.notifier.generation();
            {
                let g = lock_unpoisoned(&self.inner);
                if g.closed || backend.is_cancelled() {
                    return None;
                }
                let state = g.streams.get(&id)?;
                if state.send_credit != 0 {
                    let chunk = u64::try_from(DATA_CHUNK).unwrap_or(u64::MAX);
                    let limit = usize::try_from(state.send_credit.min(chunk)).unwrap_or(DATA_CHUNK);
                    let allowance = self.data_frame_allowance_locked(&g, limit);
                    if allowance != 0 {
                        return Some(allowance);
                    }
                }
            }
            if !self
                .budget
                .wait_quota_change(seen_global, Instant::now() + Duration::from_millis(25))
            {
                let _ = self
                    .notifier
                    .wait_until_changed(generation, Some(Duration::from_millis(25)));
            }
        }
    }

    fn backend_drained(&self, id: u32, amount: usize) -> bool {
        let Ok(amount_u64) = u64::try_from(amount) else {
            return false;
        };
        let mut g = lock_unpoisoned(&self.inner);
        {
            let closed = g.closed;
            let Some(state) = g.streams.get_mut(&id) else {
                return false;
            };
            let Some(new_window) = u64::from(state.receive_window).checked_add(amount_u64) else {
                return false;
            };
            if closed
                || amount == 0
                || amount_u64 > state.pending_write_bytes
                || amount_u64 > state.pending_write_cost
                || new_window > u64::from(INITIAL_STREAM_WINDOW)
            {
                return false;
            }
            state.pending_write_bytes -= amount_u64;
            state.pending_write_cost -= amount_u64;
            state.receive_window = u32::try_from(new_window).unwrap_or(INITIAL_STREAM_WINDOW);
        }
        self.release_pending_locked(&mut g, amount_u64, 0);
        let Ok(window_amount) = u32::try_from(amount) else {
            return false;
        };
        let payload = window_amount.to_be_bytes();
        self.queue_frame_locked(&mut g, relay_frame::WINDOW, id, &payload)
    }

    fn backend_write_finished(&self, id: u32) -> bool {
        let mut g = lock_unpoisoned(&self.inner);
        {
            let closed = g.closed;
            let Some(state) = g.streams.get_mut(&id) else {
                return false;
            };
            if closed
                || state.pending_write_items == 0
                || state.pending_write_cost < QUEUE_ITEM_COST
            {
                return false;
            }
            state.pending_write_items -= 1;
            state.pending_write_cost -= QUEUE_ITEM_COST;
        }
        self.release_pending_locked(&mut g, QUEUE_ITEM_COST, 1);
        true
    }

    /// Ставит прочитанное от бэкенда в очередь к клиенту (`#1443`): если бюджет
    /// временно занят соседним потоком, ждёт его освобождения вместо обрыва потока.
    fn backend_data(&self, id: u32, mut data: &[u8], backend: &BackendStream) -> bool {
        if data.is_empty() {
            return false;
        }
        while !data.is_empty() {
            let seen_global = self.budget.quota_generation();
            let seen_local = self.notifier.generation();
            {
                let mut g = lock_unpoisoned(&self.inner);
                let Ok(remaining_len) = u64::try_from(data.len()) else {
                    return false;
                };
                let closed = g.closed || backend.is_cancelled();
                let Some(credit) = g.streams.get(&id).map(|s| s.send_credit) else {
                    return false;
                };
                if closed || remaining_len > credit {
                    return false;
                }
                let count = self.data_frame_allowance_locked(&g, data.len());
                if count != 0 && self.queue_frame_locked(&mut g, relay_frame::DATA, id, &data[..count]) {
                    if let Some(state) = g.streams.get_mut(&id) {
                        state.send_credit -= count as u64;
                    }
                    data = &data[count..];
                    continue;
                }
            }
            if !self
                .budget
                .wait_quota_change(seen_global, Instant::now() + Duration::from_millis(25))
            {
                let _ = self
                    .notifier
                    .wait_until_changed(seen_local, Some(Duration::from_millis(25)));
            }
        }
        true
    }

    fn backend_closed(&self, id: u32, backend: &Arc<BackendStream>) {
        let became_closed = {
            let mut g = lock_unpoisoned(&self.inner);
            let matches = !g.closed
                && g.streams
                    .get(&id)
                    .is_some_and(|state| Arc::ptr_eq(&state.backend, backend));
            let mut closes_session = false;
            if matches && let Some(mut state) = g.streams.remove(&id) {
                self.release_stream_writes_locked(&mut g, &mut state);
                self.remember_closed_locked(&mut g, id);
                if !self.queue_frame_locked(&mut g, relay_frame::CLOSE, id, &[]) {
                    closes_session = true;
                }
            }
            closes_session && self.close_locked(&mut g)
        };
        backend.close();
        if became_closed {
            self.budget.finished(self.id);
        }
    }
}

fn only_late_frames(frames: &[relay_frame::Frame]) -> bool {
    !frames.is_empty()
        && frames.iter().all(|frame| {
            matches!(
                frame.kind,
                relay_frame::DATA | relay_frame::WINDOW | relay_frame::CLOSE
            )
        })
}

fn coalesce_window_frame(queued: &mut QueuedFrame, payload: &[u8]) -> bool {
    if queued.encoded.len() < HEADER_SIZE + 4 {
        return false;
    }
    let previous = relay_frame::window_amount(&queued.encoded[HEADER_SIZE..]).unwrap_or(0);
    let amount = relay_frame::window_amount(payload).unwrap_or(0);
    let total = u64::from(previous) + u64::from(amount);
    let Ok(total) = u32::try_from(total) else {
        return false;
    };
    queued.encoded[HEADER_SIZE..HEADER_SIZE + 4].copy_from_slice(&total.to_be_bytes());
    true
}

fn data_can_coalesce(
    last: Option<&QueuedFrame>,
    kind: u8,
    id: u32,
    payload_len: usize,
    max_payload: u32,
) -> bool {
    let Some(last) = last else {
        return false;
    };
    if last.type_code != relay_frame::DATA || kind != relay_frame::DATA || last.stream_id != id {
        return false;
    }
    let Ok(encoded_len) = u64::try_from(last.encoded.len()) else {
        return false;
    };
    let Ok(payload_len) = u64::try_from(payload_len) else {
        return false;
    };
    let Some(body_len) = encoded_len.checked_sub(HEADER_SIZE as u64) else {
        return false;
    };
    body_len
        .checked_add(payload_len)
        .is_some_and(|total| total <= u64::from(max_payload))
}

fn extend_data_frame(queued: &mut QueuedFrame, payload: &[u8]) {
    queued.encoded.extend_from_slice(payload);
    queued.cost = queued.cost.saturating_add(payload.len() as u64);
    let Ok(new_len) = u32::try_from(queued.encoded.len().saturating_sub(HEADER_SIZE)) else {
        return;
    };
    if queued.encoded.len() >= HEADER_SIZE {
        queued.encoded[4..8].copy_from_slice(&new_len.to_be_bytes());
    }
}

fn append_backend_write(state: &mut StreamState, payload: &[u8], data_chunk: u64) -> (u64, u64) {
    let payload_len = payload.len() as u64;
    let coalesce = state.writes.back().is_some_and(|last| {
        let Ok(last_len) = u64::try_from(last.len()) else {
            return false;
        };
        last_len
            .checked_add(payload_len)
            .is_some_and(|total| total <= data_chunk)
    });
    let (cost, items) = if coalesce {
        if let Some(last) = state.writes.back_mut() {
            last.extend_from_slice(payload);
        }
        (payload_len, 0u64)
    } else {
        state.writes.push_back(payload.to_vec());
        (payload_len + QUEUE_ITEM_COST, 1u64)
    };
    state.pending_write_bytes = state.pending_write_bytes.saturating_add(payload_len);
    state.pending_write_cost = state.pending_write_cost.saturating_add(cost);
    state.pending_write_items = state.pending_write_items.saturating_add(items);
    (cost, items)
}

fn body_digest(body: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(body);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn pending_control_reserve(limits: &TproxyLimits) -> (u64, u64) {
    let fallback = (
        u64::from(limits.max_pending_per_session),
        u64::from(limits.max_pending_items_per_session),
    );
    let Some(stream_items) =
        u64::from(limits.max_streams_per_session).checked_mul(CONTROL_RESERVE_ITEMS_PER_STREAM)
    else {
        return fallback;
    };
    let Some(items) = stream_items.checked_add(CONTROL_RESERVE_EXTRA_ITEMS) else {
        return fallback;
    };
    let Some(cost) = items.checked_mul(CONTROL_ITEM_COST) else {
        return fallback;
    };
    (cost, items)
}

fn pending_uplink_reserve(limits: &TproxyLimits) -> (u64, u64) {
    let fallback = (
        u64::from(limits.max_pending_per_session),
        u64::from(limits.max_pending_items_per_session),
    );
    let mut items = u64::from(limits.max_body_bytes) / HEADER_SIZE as u64;
    if items > MAX_BATCH_FRAMES as u64 {
        items = MAX_BATCH_FRAMES as u64;
    }
    let Some(item_cost) = items.checked_mul(QUEUE_ITEM_COST) else {
        return fallback;
    };
    let Some(cost) = u64::from(limits.max_body_bytes).checked_add(item_cost) else {
        return fallback;
    };
    (cost, items)
}

fn subtract_pending_reserve(
    mut cost: u64,
    mut items: u64,
    reserve_cost: u64,
    reserve_items: u64,
) -> (u64, u64) {
    cost = cost.saturating_sub(reserve_cost);
    items = items.saturating_sub(reserve_items);
    (cost, items)
}

/// Проверяет, что резерв управления, умноженный на число сессий, не
/// исчерпывает глобальный бюджет очередей (аналог Go `ValidateBudget`).
pub fn validate_budget(limits: &TproxyLimits) -> Result<(), Fault> {
    let (reserve_cost, reserve_items) = pending_control_reserve(limits);
    let sessions = u64::from(limits.max_sessions_global);
    if sessions == 0 {
        return Err(Fault::Limit);
    }
    if reserve_cost > u64::from(limits.max_pending_global) / sessions {
        return Err(Fault::Limit);
    }
    if reserve_items > u64::from(limits.max_pending_items_global) / sessions {
        return Err(Fault::Limit);
    }
    Ok(())
}

struct BackendStream {
    id: u32,
    address: String,
    cancelled: AtomicBool,
    connection: Mutex<Option<Arc<TcpStream>>>,
    notifier: Arc<Notifier>,
}

impl BackendStream {
    fn new(id: u32, address: String, notifier: Arc<Notifier>) -> Arc<Self> {
        Arc::new(Self {
            id,
            address,
            cancelled: AtomicBool::new(false),
            connection: Mutex::new(None),
            notifier,
        })
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn close(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let connection = {
            let mut g = lock_unpoisoned(&self.connection);
            g.take()
        };
        if let Some(connection) = connection {
            let _ = connection.shutdown(Shutdown::Both);
        }
        self.notifier.notify();
    }

    fn dial(self: &Arc<Self>, session: &Session) -> Option<Arc<TcpStream>> {
        if self.is_cancelled() {
            session.budget.dial_finished(true);
            return None;
        }
        let result =
            self.address.parse::<SocketAddr>().ok().and_then(|address| {
                TcpStream::connect_timeout(&address, session.backend_dial).ok()
            });
        let cancelled = self.is_cancelled();
        let success = result.is_some() || cancelled;
        session.budget.dial_finished(success);
        let stream = result?;
        crate::tproxy_runtime::tune_loopback_tcp_stream(&stream);
        if cancelled || self.is_cancelled() {
            let _ = stream.shutdown(Shutdown::Both);
            return None;
        }
        let connection = Arc::new(stream);
        let mut g = lock_unpoisoned(&self.connection);
        if self.is_cancelled() {
            drop(g);
            let _ = connection.shutdown(Shutdown::Both);
            return None;
        }
        *g = Some(Arc::clone(&connection));
        drop(g);
        Some(connection)
    }

    fn run(self: &Arc<Self>, session: &Arc<Session>) {
        if let Some(connection) = self.dial(session) {
            let write_backend = Arc::clone(self);
            let write_session = Arc::clone(session);
            let write_connection = Arc::clone(&connection);
            let writer = thread::Builder::new()
                .name("tproxy-backend-write".to_owned())
                .spawn(move || {
                    backend_write_loop(&write_session, &write_backend, &write_connection);
                    write_backend.close();
                });
            match writer {
                Ok(handle) => {
                    self.read_loop(session, &connection);
                    self.close();
                    let _ = handle.join();
                }
                Err(_) => {
                    self.close();
                }
            }
        }
        session.backend_closed(self.id, self);
    }

    fn read_loop(self: &Arc<Self>, session: &Session, connection: &Arc<TcpStream>) {
        let mut buffer = vec![0u8; DATA_CHUNK];
        let mut reader: &TcpStream = connection.as_ref();
        loop {
            let Some(allowance) = session.next_read_allowance(self.id, self) else {
                return;
            };
            let length = allowance.min(buffer.len());
            match reader.read(&mut buffer[..length]) {
                Ok(0) => return,
                Ok(read) => {
                    if !session.backend_data(self.id, &buffer[..read], self) {
                        return;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return,
            }
        }
    }
}

fn run_backend(session: Arc<Session>, backend: Arc<BackendStream>) {
    IN_BACKEND_THREAD.with(|flag| flag.set(true));
    backend.run(&session);
    session.budget.stream_finished(&session.profile);
    {
        let mut g = lock_unpoisoned(&session.inner);
        g.live_backends = g.live_backends.saturating_sub(1);
    }
    session.notifier.notify();
    IN_BACKEND_THREAD.with(|flag| flag.set(false));
}

fn backend_write_loop(session: &Session, backend: &BackendStream, connection: &TcpStream) {
    let mut writer: &TcpStream = connection;
    loop {
        let Some(data) = session.next_write(backend.id, backend) else {
            return;
        };
        let mut offset = 0usize;
        while offset < data.len() {
            match writer.write(&data[offset..]) {
                Ok(0) => return,
                Ok(written) => {
                    offset += written;
                    if !session.backend_drained(backend.id, written) {
                        return;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return,
            }
        }
        if !session.backend_write_finished(backend.id) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProfileLimits;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicU64, AtomicUsize};
    use std::sync::mpsc;

    struct TestBudget {
        pending: Mutex<(i64, i64)>,
        global_bytes_limit: Option<i64>,
        global_items_limit: Option<i64>,
        acquire_ok: AtomicBool,
        acquire_calls: AtomicU64,
        dial_calls: Mutex<Vec<bool>>,
        streams_finished: AtomicU64,
        traffic_up: AtomicU64,
        traffic_down: AtomicU64,
        finished_ids: Mutex<Vec<[u8; 32]>>,
        data_pending_calls: AtomicU64,
        control_pending_calls: AtomicU64,
        stream_rejected_calls: AtomicU64,
        quota: Arc<QuotaSignal>,
        quota_generation_calls: AtomicUsize,
        quota_wait_calls: AtomicUsize,
        quota_wake_calls: AtomicUsize,
        quota_started: Mutex<usize>,
        quota_started_cv: Condvar,
    }

    impl TestBudget {
        fn new() -> Arc<Self> {
            Self::configured(None, None)
        }

        fn configured(
            global_bytes_limit: Option<i64>,
            global_items_limit: Option<i64>,
        ) -> Arc<Self> {
            Arc::new(Self {
                pending: Mutex::new((0, 0)),
                global_bytes_limit,
                global_items_limit,
                acquire_ok: AtomicBool::new(true),
                acquire_calls: AtomicU64::new(0),
                dial_calls: Mutex::new(Vec::new()),
                streams_finished: AtomicU64::new(0),
                traffic_up: AtomicU64::new(0),
                traffic_down: AtomicU64::new(0),
                finished_ids: Mutex::new(Vec::new()),
                data_pending_calls: AtomicU64::new(0),
                control_pending_calls: AtomicU64::new(0),
                stream_rejected_calls: AtomicU64::new(0),
                quota: Arc::new(QuotaSignal::new()),
                quota_generation_calls: AtomicUsize::new(0),
                quota_wait_calls: AtomicUsize::new(0),
                quota_wake_calls: AtomicUsize::new(0),
                quota_started: Mutex::new(0),
                quota_started_cv: Condvar::new(),
            })
        }

        fn pending(&self) -> (i64, i64) {
            *lock_unpoisoned(&self.pending)
        }

        fn finished_count(&self) -> usize {
            lock_unpoisoned(&self.finished_ids).len()
        }

        fn apply_pending(&self, bytes: i64, items: i64) -> bool {
            let released = {
                let mut pending = lock_unpoisoned(&self.pending);
                if bytes > 0 || items > 0 {
                    if let Some(limit) = self.global_bytes_limit
                        && (bytes > limit || pending.0 > limit - bytes)
                    {
                        return false;
                    }
                    if let Some(limit) = self.global_items_limit
                        && (items > limit || pending.1 > limit - items)
                    {
                        return false;
                    }
                }
                let old = *pending;
                pending.0 += bytes;
                pending.1 += items;
                assert!(pending.0 >= 0 && pending.1 >= 0, "negative test budget");
                pending.0 < old.0 || pending.1 < old.1
            };
            if released {
                self.quota.notify();
            }
            true
        }

        fn wait_for_quota_waiter(&self) {
            let mut started = lock_unpoisoned(&self.quota_started);
            while *started == 0 {
                started = self
                    .quota_started_cv
                    .wait(started)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        }
    }

    impl Budget for TestBudget {
        fn acquire_stream(&self, _profile: &Profile) -> bool {
            self.acquire_calls.fetch_add(1, Ordering::SeqCst);
            self.acquire_ok.load(Ordering::SeqCst)
        }

        fn dial_finished(&self, success: bool) {
            lock_unpoisoned(&self.dial_calls).push(success);
        }

        fn stream_finished(&self, _profile: &Profile) {
            self.streams_finished.fetch_add(1, Ordering::SeqCst);
        }

        fn change_pending(&self, bytes: i64, items: i64) -> bool {
            self.data_pending_calls.fetch_add(1, Ordering::SeqCst);
            self.apply_pending(bytes, items)
        }

        fn change_pending_control(&self, bytes: i64, items: i64) -> bool {
            self.control_pending_calls.fetch_add(1, Ordering::SeqCst);
            self.apply_pending(bytes, items)
        }

        fn traffic(&self, up: u64, down: u64) {
            self.traffic_up.fetch_add(up, Ordering::SeqCst);
            self.traffic_down.fetch_add(down, Ordering::SeqCst);
        }

        fn finished(&self, id: [u8; 32]) {
            lock_unpoisoned(&self.finished_ids).push(id);
        }

        fn stream_rejected(&self) {
            self.stream_rejected_calls.fetch_add(1, Ordering::SeqCst);
        }

        fn quota_generation(&self) -> usize {
            self.quota_generation_calls.fetch_add(1, Ordering::SeqCst);
            self.quota.generation()
        }

        fn wait_quota_change(&self, seen: usize, deadline: Instant) -> bool {
            self.quota_wait_calls.fetch_add(1, Ordering::SeqCst);
            {
                let mut started = lock_unpoisoned(&self.quota_started);
                *started += 1;
                self.quota_started_cv.notify_all();
            }
            self.quota.wait_change(seen, deadline)
        }

        fn wake_quota_waiters(&self) {
            self.quota_wake_calls.fetch_add(1, Ordering::SeqCst);
            self.quota.notify();
        }
    }

    fn profile(backend: &str, carrier_mode: CarrierMode) -> Profile {
        Profile {
            name: "default".to_owned(),
            backend: backend.to_owned(),
            carrier_mode,
            capability: [0u8; 32],
            limits: ProfileLimits::default(),
        }
    }

    fn make_session(
        backend: &str,
        carrier_mode: CarrierMode,
        limits: TproxyLimits,
        budget: &Arc<TestBudget>,
    ) -> Arc<Session> {
        let budget_dyn: Arc<dyn Budget> = budget.clone();
        Session::new(
            [0x5a; 32],
            profile(backend, carrier_mode),
            limits,
            budget_dyn,
        )
    }

    fn wait_until<F>(session: &Session, mut predicate: F)
    where
        F: FnMut(&Inner) -> bool,
    {
        loop {
            let generation = session.notifier.generation();
            {
                let g = lock_unpoisoned(&session.inner);
                if predicate(&g) {
                    return;
                }
            }
            session.notifier.wait_until_changed(generation, None);
        }
    }

    fn wait_live_backends_zero(session: &Session) {
        wait_until(session, |g| g.live_backends == 0);
    }

    fn close_and_wait(session: &Arc<Session>) {
        session.close();
        wait_live_backends_zero(session);
    }

    fn test_limits_small() -> TproxyLimits {
        TproxyLimits {
            max_streams_per_session: 1,
            max_body_bytes: 1024,
            max_pending_per_session: 64 * 1024,
            max_pending_items_per_session: 256,
            max_pending_global: 64 * 1024,
            max_pending_items_global: 256,
            max_sessions_global: 1,
            ..TproxyLimits::default()
        }
    }

    #[test]
    fn sequence_retry_and_mismatch() {
        let budget = TestBudget::new();
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::Https,
            TproxyLimits::default(),
            &budget,
        );
        let first = relay_frame::encode(relay_frame::OPEN, 1, &[]);
        assert_eq!(session.process_up(0, 1, &first), Ok(1));
        assert_eq!(session.process_up(0, 1, &first), Ok(1));
        let changed = relay_frame::encode(relay_frame::CLOSE, 1, &[]);
        assert_eq!(session.process_up(0, 1, &changed), Err(Fault::Protocol));
        assert!(session.is_closed());
        wait_live_backends_zero(&session);
        assert_eq!(budget.finished_count(), 1);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn lane_sequences_and_replay_are_independent() {
        let budget = TestBudget::new();
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::HttpsLanes,
            TproxyLimits::default(),
            &budget,
        );
        let first = relay_frame::encode(relay_frame::OPEN, 51, &[]);
        let second = relay_frame::encode(relay_frame::OPEN, 52, &[]);
        assert_eq!(session.process_up(51, 1, &first), Ok(1));
        assert_eq!(session.process_up(52, 1, &second), Ok(1));
        assert_eq!(session.process_up(51, 1, &first), Ok(1));
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn lane_rejects_cross_stream_frames() {
        let budget = TestBudget::new();
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::HttpsLanes,
            TproxyLimits::default(),
            &budget,
        );
        let mut body = relay_frame::encode(relay_frame::OPEN, 61, &[]);
        body.extend_from_slice(&relay_frame::encode(relay_frame::OPEN, 62, &[]));
        assert_eq!(session.process_up(61, 1, &body), Err(Fault::Protocol));
        assert!(session.is_closed());
        wait_live_backends_zero(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn closed_lane_replays_downlink_and_final_uplink() {
        let budget = TestBudget::new();
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::HttpsLanes,
            TproxyLimits::default(),
            &budget,
        );
        let lane_id = 71u32;
        let opened = relay_frame::encode(relay_frame::OPEN, lane_id, &[]);
        assert_eq!(session.process_up(lane_id, 1, &opened), Ok(1));
        wait_until(&session, |g| {
            !g.streams.contains_key(&lane_id) && g.closed_streams.contains(&lane_id)
        });
        let (body, cursor, closed) = session.poll(lane_id, 0).unwrap();
        assert!(!closed);
        assert_eq!(cursor, 1);
        let frames = relay_frame::parse_all(&body, 1024 * 1024).unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].kind, relay_frame::CLOSE);
        let (replayed, replay_cursor, replay_closed) = session.poll(lane_id, 0).unwrap();
        assert!(!replay_closed);
        assert_eq!(replay_cursor, cursor);
        assert_eq!(replayed, body);
        let (empty, final_cursor, final_closed) = session.poll(lane_id, cursor).unwrap();
        assert!(final_closed);
        assert!(empty.is_empty());
        assert_eq!(final_cursor, cursor);
        assert_eq!(session.process_up(lane_id, 1, &opened), Ok(1));
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn rejects_stream_reuse_and_window_overrun() {
        let budget = TestBudget::new();
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::Https,
            TproxyLimits::default(),
            &budget,
        );
        let mut batch = relay_frame::encode(relay_frame::OPEN, 7, &[]);
        batch.extend_from_slice(&relay_frame::encode(relay_frame::CLOSE, 7, &[]));
        assert_eq!(session.process_up(0, 1, &batch), Ok(1));
        let reuse = relay_frame::encode(relay_frame::OPEN, 7, &[]);
        assert_eq!(session.process_up(0, 2, &reuse), Err(Fault::Protocol));
        wait_live_backends_zero(&session);

        let budget2 = TestBudget::new();
        let session2 = make_session(
            "127.0.0.1:1",
            CarrierMode::Https,
            TproxyLimits::default(),
            &budget2,
        );
        let mut overrun = relay_frame::encode(relay_frame::OPEN, 8, &[]);
        let chunk = vec![1u8; 1024 * 1024];
        for _ in 0..4 {
            overrun.extend_from_slice(&relay_frame::encode(relay_frame::DATA, 8, &chunk));
        }
        overrun.extend_from_slice(&relay_frame::encode(relay_frame::DATA, 8, &[1]));
        assert_eq!(session2.process_up(0, 1, &overrun), Err(Fault::Protocol));
        wait_live_backends_zero(&session2);
    }

    #[test]
    fn pending_byte_limit_includes_backend_writes() {
        let budget = TestBudget::new();
        let limits = TproxyLimits {
            max_pending_per_session: 4,
            ..TproxyLimits::default()
        };
        let session = make_session("127.0.0.1:1", CarrierMode::Https, limits, &budget);
        let mut batch = relay_frame::encode(relay_frame::OPEN, 9, &[]);
        batch.extend_from_slice(&relay_frame::encode(relay_frame::DATA, 9, b"12345"));
        assert_eq!(session.process_up(0, 1, &batch), Err(Fault::Backpressure));
        {
            let g = lock_unpoisoned(&session.inner);
            assert_eq!(g.last_up_sequence, 0);
            assert!(!g.closed);
        }
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn global_pending_byte_limit_includes_backend_writes() {
        let budget = TestBudget::configured(Some(4), None);
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::Https,
            TproxyLimits::default(),
            &budget,
        );
        let mut batch = relay_frame::encode(relay_frame::OPEN, 10, &[]);
        batch.extend_from_slice(&relay_frame::encode(relay_frame::DATA, 10, b"12345"));
        assert_eq!(session.process_up(0, 1, &batch), Err(Fault::Backpressure));
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn global_pending_item_limit_includes_backend_writes() {
        let budget = TestBudget::configured(None, Some(1));
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::Https,
            TproxyLimits::default(),
            &budget,
        );
        let mut batch = relay_frame::encode(relay_frame::OPEN, 15, &[]);
        batch.extend_from_slice(&relay_frame::encode(relay_frame::DATA, 15, &[1]));
        batch.extend_from_slice(&relay_frame::encode(relay_frame::OPEN, 16, &[]));
        batch.extend_from_slice(&relay_frame::encode(relay_frame::DATA, 16, &[2]));
        assert_eq!(session.process_up(0, 1, &batch), Err(Fault::Backpressure));
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn pending_item_limit_includes_tiny_writes() {
        let budget = TestBudget::new();
        let limits = TproxyLimits {
            max_pending_items_per_session: 1,
            ..TproxyLimits::default()
        };
        let session = make_session("127.0.0.1:1", CarrierMode::Https, limits, &budget);
        let mut batch = relay_frame::encode(relay_frame::OPEN, 11, &[]);
        batch.extend_from_slice(&relay_frame::encode(relay_frame::DATA, 11, &[1]));
        batch.extend_from_slice(&relay_frame::encode(relay_frame::OPEN, 12, &[]));
        batch.extend_from_slice(&relay_frame::encode(relay_frame::DATA, 12, &[2]));
        assert_eq!(session.process_up(0, 1, &batch), Err(Fault::Backpressure));
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn control_frames_use_reserved_queue_headroom() {
        let budget = TestBudget::new();
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::Https,
            test_limits_small(),
            &budget,
        );
        let mut g = lock_unpoisoned(&session.inner);
        let (cost_limit, item_limit) = session.downlink_pending_limits();
        assert!(session.reserve_pending_locked(
            &mut g,
            cost_limit,
            item_limit,
            PendingClass::Downlink
        ));
        assert!(!session.queue_frame_locked(&mut g, relay_frame::DATA, 1, &[1]));
        let window = 1u32.to_be_bytes();
        assert!(session.queue_frame_locked(&mut g, relay_frame::WINDOW, 1, &window));
        assert!(session.queue_frame_locked(&mut g, relay_frame::CLOSE, 1, &[]));
        let closed = g.closed;
        drop(g);
        assert!(!closed);
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn downlink_budget_preserves_one_uplink_batch() {
        let budget = TestBudget::new();
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::Https,
            test_limits_small(),
            &budget,
        );
        {
            let mut g = lock_unpoisoned(&session.inner);
            let (cost_limit, item_limit) = session.downlink_pending_limits();
            assert!(session.reserve_pending_locked(
                &mut g,
                cost_limit,
                item_limit,
                PendingClass::Downlink
            ));
        }
        let mut body = relay_frame::encode(relay_frame::OPEN, 21, &[]);
        body.extend_from_slice(&relay_frame::encode(relay_frame::DATA, 21, &vec![1u8; 512]));
        assert_eq!(session.process_up(0, 1, &body), Ok(1));
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn window_frames_coalesce_across_other_control_frames() {
        let budget = TestBudget::new();
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::Https,
            TproxyLimits::default(),
            &budget,
        );
        {
            let mut g = lock_unpoisoned(&session.inner);
            let two = 2u32.to_be_bytes();
            let three = 3u32.to_be_bytes();
            assert!(session.queue_frame_locked(&mut g, relay_frame::WINDOW, 1, &two));
            assert!(session.queue_frame_locked(&mut g, relay_frame::CLOSE, 2, &[]));
            assert!(session.queue_frame_locked(&mut g, relay_frame::WINDOW, 1, &three));
            assert_eq!(g.pending_frames.len(), 2);
        }
        let (body, cursor, closed) = session.poll(0, 0).unwrap();
        assert!(!closed);
        assert_eq!(cursor, 1);
        let frames = relay_frame::parse_all(&body, 1024 * 1024).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(relay_frame::window_amount(&frames[0].payload), Ok(5));
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn downlink_budget_pauses_backend_reads() {
        let budget = TestBudget::new();
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::Https,
            test_limits_small(),
            &budget,
        );
        let backend = BackendStream::new(
            19,
            session.profile.backend.clone(),
            Arc::clone(&session.notifier),
        );
        {
            let mut g = lock_unpoisoned(&session.inner);
            g.streams.insert(
                19,
                StreamState {
                    backend: Arc::clone(&backend),
                    receive_window: 0,
                    send_credit: u64::from(INITIAL_STREAM_WINDOW),
                    pending_write_bytes: 0,
                    pending_write_cost: 0,
                    pending_write_items: 0,
                    writes: VecDeque::new(),
                },
            );
            let (cost_limit, item_limit) = session.downlink_pending_limits();
            assert!(session.reserve_pending_locked(
                &mut g,
                cost_limit,
                item_limit,
                PendingClass::Downlink
            ));
        }
        {
            let g = lock_unpoisoned(&session.inner);
            assert_eq!(session.data_frame_allowance_locked(&g, DATA_CHUNK), 0);
        }
        let (tx, rx) = mpsc::channel();
        let thread_session = Arc::clone(&session);
        let thread_backend = Arc::clone(&backend);
        let handle = thread::spawn(move || {
            let result = thread_session.next_read_allowance(19, &thread_backend);
            let _ = tx.send(result);
        });
        {
            let mut g = lock_unpoisoned(&session.inner);
            session.release_pending_locked(&mut g, 1024, 1);
        }
        let allowance = rx.recv().unwrap().expect("allowance after release");
        assert!(allowance > 0 && allowance <= 1024 - HEADER_SIZE - QUEUE_ITEM_COST as usize);
        handle.join().unwrap();
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn downlink_data_limit_does_not_close_session() {
        let budget = TestBudget::new();
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::Https,
            test_limits_small(),
            &budget,
        );
        let backend = BackendStream::new(
            20,
            session.profile.backend.clone(),
            Arc::clone(&session.notifier),
        );
        {
            let mut g = lock_unpoisoned(&session.inner);
            g.streams.insert(
                20,
                StreamState {
                    backend: Arc::clone(&backend),
                    receive_window: 0,
                    send_credit: u64::from(INITIAL_STREAM_WINDOW),
                    pending_write_bytes: 0,
                    pending_write_cost: 0,
                    pending_write_items: 0,
                    writes: VecDeque::new(),
                },
            );
            let (cost_limit, item_limit) = session.downlink_pending_limits();
            assert!(session.reserve_pending_locked(
                &mut g,
                cost_limit,
                item_limit,
                PendingClass::Downlink
            ));
        }
        // #1443: при занятом бюджете backend_data ждёт освобождения квоты вместо обрыва потока,
        // а при освобождении квоты досылает кадр и не закрывает сессию.
        let (tx, rx) = mpsc::channel();
        let session_bg = Arc::clone(&session);
        let backend_bg = Arc::clone(&backend);
        let handle = thread::spawn(move || {
            let _ = tx.send(session_bg.backend_data(20, &[1], &backend_bg));
        });
        assert!(rx.recv_timeout(Duration::from_millis(20)).is_err());
        assert!(!session.is_closed());
        {
            let mut g = lock_unpoisoned(&session.inner);
            session.release_pending_locked(&mut g, 1024, 1);
        }
        assert!(rx.recv_timeout(Duration::from_secs(2)).unwrap());
        handle.join().unwrap();
        assert!(!session.is_closed());

        // При повторно занятом бюджете отмена самого backend-потока завершает ожидание `false`
        // без закрытия всей сессии.
        {
            let mut g = lock_unpoisoned(&session.inner);
            let (cost_limit, item_limit) = session.downlink_pending_limits();
            let rem_cost = cost_limit.saturating_sub(g.pending_cost);
            let rem_items = item_limit.saturating_sub(g.pending_items);
            if rem_cost > 0 || rem_items > 0 {
                assert!(session.reserve_pending_locked(
                    &mut g,
                    rem_cost,
                    rem_items,
                    PendingClass::Downlink
                ));
            }
        }
        backend.close();
        assert!(!session.backend_data(20, &[2], &backend));
        assert!(!session.is_closed());
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn queued_frames_charge_overhead_and_limit_batch_count() {
        let budget = TestBudget::new();
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::Https,
            TproxyLimits::default(),
            &budget,
        );
        {
            let mut g = lock_unpoisoned(&session.inner);
            for id in 1..=(MAX_BATCH_FRAMES as u32 + 7) {
                assert!(session.queue_frame_locked(&mut g, relay_frame::CLOSE, id, &[]));
            }
            assert_eq!(
                g.pending_cost,
                (MAX_BATCH_FRAMES as u64 + 7) * (HEADER_SIZE as u64 + QUEUE_ITEM_COST)
            );
            assert_eq!(g.pending_items, MAX_BATCH_FRAMES as u64 + 7);
        }
        let (body, cursor, closed) = session.poll(0, 0).unwrap();
        assert!(!closed);
        assert_eq!(cursor, 1);
        let frames = relay_frame::parse_all(&body, 1024 * 1024).unwrap();
        assert_eq!(frames.len(), MAX_BATCH_FRAMES);
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn concurrent_uplink_is_rejected_and_newest_poll_wins() {
        let budget = TestBudget::new();
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::Https,
            TproxyLimits::default(),
            &budget,
        );
        let (first_tx, first_rx) = mpsc::channel();
        let first_session = Arc::clone(&session);
        let first_handle = thread::spawn(move || {
            let _ = first_tx.send(first_session.poll(0, 0));
        });
        wait_until(&session, |g| g.superseded.is_some());
        let (second_tx, second_rx) = mpsc::channel();
        let second_session = Arc::clone(&session);
        let second_handle = thread::spawn(move || {
            let _ = second_tx.send(second_session.poll(0, 0));
        });
        let first_result = first_rx.recv().unwrap();
        assert_eq!(first_result, Ok((Vec::new(), 0, false)));
        first_handle.join().unwrap();
        {
            let mut g = lock_unpoisoned(&session.inner);
            let payload = 2u32.to_be_bytes();
            assert!(session.queue_frame_locked(&mut g, relay_frame::WINDOW, 1, &payload));
        }
        let second_result = second_rx.recv().unwrap();
        let (body, cursor, closed) = second_result.unwrap();
        assert!(!closed);
        assert!(!body.is_empty());
        assert_eq!(cursor, 1);
        second_handle.join().unwrap();
        assert!(!session.is_closed());
        {
            let mut g = lock_unpoisoned(&session.inner);
            g.up_active = true;
        }
        let open = relay_frame::encode(relay_frame::OPEN, 13, &[]);
        assert_eq!(session.process_up(0, 1, &open), Err(Fault::Concurrent));
        {
            let mut g = lock_unpoisoned(&session.inner);
            g.up_active = false;
        }
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn session_close_stops_backend_threads() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (accepted_tx, accepted_rx) = mpsc::channel();
        let accept_thread = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let _ = accepted_tx.send(stream);
        });
        let budget = TestBudget::new();
        let session = make_session(
            &address,
            CarrierMode::Https,
            TproxyLimits::default(),
            &budget,
        );
        let open = relay_frame::encode(relay_frame::OPEN, 14, &[]);
        assert_eq!(session.process_up(0, 1, &open), Ok(1));
        let mut peer = accepted_rx.recv().unwrap();
        accept_thread.join().unwrap();
        session.close();
        session.close();
        wait_live_backends_zero(&session);
        let mut buffer = [0u8; 1];
        assert!(matches!(peer.read(&mut buffer), Ok(0) | Err(_)));
        assert_eq!(budget.finished_count(), 1);
        assert_eq!(budget.streams_finished.load(Ordering::SeqCst), 1);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn backend_eof_closes_only_its_stream() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let accept_thread = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            drop(stream);
        });
        let budget = TestBudget::new();
        let session = make_session(
            &address,
            CarrierMode::Https,
            TproxyLimits::default(),
            &budget,
        );
        let open = relay_frame::encode(relay_frame::OPEN, 17, &[]);
        assert_eq!(session.process_up(0, 1, &open), Ok(1));
        wait_until(&session, |g| {
            !g.streams.contains_key(&17) && g.closed_streams.contains(&17)
        });
        accept_thread.join().unwrap();
        let (body, cursor, closed) = session.poll(0, 0).unwrap();
        assert!(!closed);
        assert_eq!(cursor, 1);
        let frames = relay_frame::parse_all(&body, 1024 * 1024).unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].kind, relay_frame::CLOSE);
        assert_eq!(frames[0].stream_id, 17);
        assert!(!session.is_closed());
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn stream_cancellation_wakes_zero_credit_waiter() {
        let budget = TestBudget::new();
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::Https,
            TproxyLimits::default(),
            &budget,
        );
        let backend = BackendStream::new(
            18,
            session.profile.backend.clone(),
            Arc::clone(&session.notifier),
        );
        {
            let mut g = lock_unpoisoned(&session.inner);
            g.streams.insert(
                18,
                StreamState {
                    backend: Arc::clone(&backend),
                    receive_window: 0,
                    send_credit: 0,
                    pending_write_bytes: 0,
                    pending_write_cost: 0,
                    pending_write_items: 0,
                    writes: VecDeque::new(),
                },
            );
        }
        let (tx, rx) = mpsc::channel();
        let thread_session = Arc::clone(&session);
        let thread_backend = Arc::clone(&backend);
        let handle = thread::spawn(move || {
            let _ = tx.send(thread_session.next_read_allowance(18, &thread_backend));
        });
        backend.close();
        assert_eq!(rx.recv().unwrap(), None);
        handle.join().unwrap();
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn evicted_lane_releases_budget_and_ignores_late_frames() {
        let budget = TestBudget::new();
        let limits = TproxyLimits {
            max_closed_stream_ids: 4,
            ..TproxyLimits::default()
        };
        let session = make_session("127.0.0.1:1", CarrierMode::HttpsLanes, limits, &budget);
        let total = 4u32 + 3;
        for id in 1..=total {
            let open = relay_frame::encode(relay_frame::OPEN, id, &[]);
            assert_eq!(session.process_up(id, 1, &open), Ok(1));
            wait_until(&session, |g| {
                !g.streams.contains_key(&id)
                    && (g.closed_streams.contains(&id) || !g.carrier_lanes.contains_key(&id))
            });
        }
        let evicted = {
            let g = lock_unpoisoned(&session.inner);
            (1..=total)
                .filter(|id| !g.carrier_lanes.contains_key(id))
                .count()
        };
        assert!(evicted > 0);
        for id in 1..=total {
            let present = {
                let g = lock_unpoisoned(&session.inner);
                g.carrier_lanes.contains_key(&id)
            };
            if !present {
                continue;
            }
            let mut cursor = 0u64;
            loop {
                let (body, next, closed) = session.poll(id, cursor).unwrap();
                if closed {
                    break;
                }
                assert!(!body.is_empty());
                cursor = next;
            }
        }
        {
            let g = lock_unpoisoned(&session.inner);
            assert_eq!(g.pending_cost, 0);
            assert_eq!(g.pending_items, 0);
        }
        assert_eq!(budget.pending(), (0, 0));
        let late = relay_frame::encode(relay_frame::DATA, 1, b"late");
        assert_eq!(session.process_up(1, 7, &late), Ok(7));
        assert!(!session.is_closed());
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn validate_budget_checks_control_reserve() {
        let limits = TproxyLimits::default();
        assert_eq!(validate_budget(&limits), Ok(()));
        let ok_cost = TproxyLimits {
            max_sessions_global: 1,
            max_pending_global: 107_200,
            ..TproxyLimits::default()
        };
        assert_eq!(validate_budget(&ok_cost), Ok(()));
        let low_cost = TproxyLimits {
            max_sessions_global: 1,
            max_pending_global: 107_199,
            ..TproxyLimits::default()
        };
        assert_eq!(validate_budget(&low_cost), Err(Fault::Limit));
        let low_items = TproxyLimits {
            max_sessions_global: 1,
            max_pending_items_global: 399,
            ..TproxyLimits::default()
        };
        assert_eq!(validate_budget(&low_items), Err(Fault::Limit));
        let no_sessions = TproxyLimits {
            max_sessions_global: 0,
            ..TproxyLimits::default()
        };
        assert_eq!(validate_budget(&no_sessions), Err(Fault::Limit));
    }

    #[test]
    fn websocket_acquire_release_and_lane_tombstones() {
        let budget = TestBudget::new();
        let ws = make_session(
            "127.0.0.1:1",
            CarrierMode::WebSocket,
            TproxyLimits::default(),
            &budget,
        );
        assert!(ws.acquire_ws(0));
        assert!(!ws.acquire_ws(0));
        ws.release_ws(0);
        ws.close();
        assert_eq!(budget.pending(), (0, 0));

        let budget = TestBudget::new();
        let lanes = make_session(
            "127.0.0.1:1",
            CarrierMode::WebSocketLanes,
            TproxyLimits::default(),
            &budget,
        );
        assert!(!lanes.acquire_ws(0));
        assert!(lanes.acquire_ws(1));
        assert!(!lanes.acquire_ws(1));
        assert!(lanes.acquire_ws(2));
        lanes.release_ws(1);
        wait_until(&lanes, |g| !g.carrier_lanes.contains_key(&1));
        assert!(lanes.acquire_ws(1));
        lanes.release_ws(2);
        wait_until(&lanes, |g| !g.carrier_lanes.contains_key(&2));

        assert!(lanes.acquire_ws(7));
        let open = relay_frame::encode(relay_frame::OPEN, 7, &[]);
        assert_eq!(lanes.process_up(7, 1, &open), Ok(1));
        lanes.release_ws(7);
        wait_until(&lanes, |g| !g.carrier_lanes.contains_key(&7));
        assert!(!lanes.acquire_ws(7));
        let late = relay_frame::encode(relay_frame::DATA, 7, b"x");
        assert_eq!(lanes.process_up(7, 9, &late), Ok(9));
        assert!(!lanes.is_closed());
        close_and_wait(&lanes);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn pending_reservations_route_control_and_data_callbacks() {
        let budget = TestBudget::new();
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::Https,
            TproxyLimits::default(),
            &budget,
        );
        {
            let mut g = lock_unpoisoned(&session.inner);
            assert!(session.queue_frame_locked(&mut g, relay_frame::DATA, 1, &[1]));
            assert!(session.queue_frame_locked(&mut g, relay_frame::CLOSE, 1, &[]));
        }
        assert_eq!(budget.data_pending_calls.load(Ordering::SeqCst), 1);
        assert_eq!(budget.control_pending_calls.load(Ordering::SeqCst), 1);
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn stream_rejection_calls_budget_for_session_and_manager_limits() {
        let budget = TestBudget::new();
        let limits = TproxyLimits {
            max_streams_per_session: 1,
            ..TproxyLimits::default()
        };
        let session = make_session("127.0.0.1:1", CarrierMode::Https, limits, &budget);
        let mut batch = relay_frame::encode(relay_frame::OPEN, 30, &[]);
        batch.extend_from_slice(&relay_frame::encode(relay_frame::OPEN, 31, &[]));
        assert_eq!(session.process_up(0, 1, &batch), Ok(1));
        assert_eq!(budget.acquire_calls.load(Ordering::SeqCst), 1);
        assert_eq!(budget.stream_rejected_calls.load(Ordering::SeqCst), 1);
        let (body, cursor, closed) = session.poll(0, 0).expect("poll close");
        assert!(!closed);
        assert_eq!(cursor, 1);
        let frames = relay_frame::parse_all(&body, 1024 * 1024).expect("frames");
        assert!(
            frames
                .iter()
                .any(|frame| { frame.kind == relay_frame::CLOSE && frame.stream_id == 31 })
        );
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));

        let budget2 = TestBudget::new();
        budget2.acquire_ok.store(false, Ordering::SeqCst);
        let session2 = make_session(
            "127.0.0.1:1",
            CarrierMode::Https,
            TproxyLimits::default(),
            &budget2,
        );
        let open = relay_frame::encode(relay_frame::OPEN, 32, &[]);
        assert_eq!(session2.process_up(0, 1, &open), Ok(1));
        assert_eq!(budget2.acquire_calls.load(Ordering::SeqCst), 1);
        assert_eq!(budget2.stream_rejected_calls.load(Ordering::SeqCst), 1);
        assert!(!session2.is_closed());
        close_and_wait(&session2);
        assert_eq!(budget2.pending(), (0, 0));
    }

    #[test]
    fn backend_round_trip_over_loopback_tcp() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 4];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(&request, b"ping");
            stream.write_all(b"pong").unwrap();
        });
        let budget = TestBudget::new();
        let session = make_session(
            &address,
            CarrierMode::Https,
            TproxyLimits::default(),
            &budget,
        );
        let open = relay_frame::encode(relay_frame::OPEN, 5, &[]);
        assert_eq!(session.process_up(0, 1, &open), Ok(1));
        let data = relay_frame::encode(relay_frame::DATA, 5, b"ping");
        assert_eq!(session.process_up(0, 2, &data), Ok(2));
        let mut cursor = 0u64;
        let mut saw_window = false;
        let mut saw_pong = false;
        let mut saw_close = false;
        let mut expected_down = 0u64;
        while !(saw_window && saw_pong && saw_close) {
            let (body, next, closed) = session.poll(0, cursor).unwrap();
            assert!(!closed);
            assert!(!body.is_empty());
            expected_down += body.len() as u64;
            let frames = relay_frame::parse_all(&body, 1024 * 1024).unwrap();
            for frame in frames {
                if frame.stream_id != 5 {
                    continue;
                }
                match frame.kind {
                    relay_frame::WINDOW => {
                        if relay_frame::window_amount(&frame.payload) == Ok(4) {
                            saw_window = true;
                        }
                    }
                    relay_frame::DATA => {
                        if frame.payload.as_slice() == b"pong".as_slice() {
                            saw_pong = true;
                        }
                    }
                    relay_frame::CLOSE => saw_close = true,
                    _ => {}
                }
            }
            cursor = next;
        }
        server.join().unwrap();
        assert_eq!(
            budget.traffic_up.load(Ordering::SeqCst),
            (open.len() + data.len()) as u64
        );
        assert_eq!(budget.traffic_down.load(Ordering::SeqCst), expected_down);
        assert_eq!(budget.acquire_calls.load(Ordering::SeqCst), 1);
        assert_eq!(*lock_unpoisoned(&budget.dial_calls), vec![true]);
        close_and_wait(&session);
        assert_eq!(budget.streams_finished.load(Ordering::SeqCst), 1);
        assert_eq!(*lock_unpoisoned(&budget.finished_ids), vec![[0x5a; 32]]);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn ws_backpressure_waits_for_release_and_delivers_once() {
        let budget = TestBudget::configured(Some(1024), None);
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::WebSocket,
            TproxyLimits::default(),
            &budget,
        );
        assert!(budget.change_pending(1020, 0));
        let mut body = relay_frame::encode(relay_frame::OPEN, 33, &[]);
        body.extend_from_slice(&relay_frame::encode(relay_frame::DATA, 33, b"hello"));

        let thread_session = Arc::clone(&session);
        let thread_body = body.clone();
        let handle = thread::spawn(move || thread_session.process_up_ws(0, 1, &thread_body));
        budget.wait_for_quota_waiter();
        assert!(!session.is_closed());

        assert!(budget.change_pending(-1020, 0));
        assert_eq!(handle.join().expect("ws reader"), Ok(1));
        assert_eq!(budget.quota_wait_calls.load(Ordering::SeqCst), 1);
        assert_eq!(budget.quota.waiters.load(Ordering::SeqCst), 0);
        assert_eq!(budget.traffic_up.load(Ordering::SeqCst), body.len() as u64);
        {
            let g = lock_unpoisoned(&session.inner);
            assert_eq!(g.last_up_sequence, 1);
            assert!(!g.up_active);
        }

        // Повторная доставка той же последовательности/тела — только replay,
        // без повторного применения и повторного учёта трафика.
        assert_eq!(session.process_up_ws(0, 1, &body), Ok(1));
        assert_eq!(budget.traffic_up.load(Ordering::SeqCst), body.len() as u64);
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn ws_normal_frame_skips_wait_and_extra_budget_work() {
        let budget = TestBudget::new();
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::WebSocket,
            TproxyLimits::default(),
            &budget,
        );
        let pong = relay_frame::encode(relay_frame::PONG, 0, b"ok");
        assert_eq!(session.process_up_ws(0, 1, &pong), Ok(1));
        assert_eq!(budget.quota_generation_calls.load(Ordering::SeqCst), 1);
        assert_eq!(budget.quota_wait_calls.load(Ordering::SeqCst), 0);
        assert_eq!(budget.data_pending_calls.load(Ordering::SeqCst), 0);
        assert_eq!(budget.traffic_up.load(Ordering::SeqCst), pong.len() as u64);
        assert_eq!(session.process_up_ws(0, 2, &pong), Ok(2));
        assert_eq!(budget.quota_generation_calls.load(Ordering::SeqCst), 2);
        assert_eq!(budget.quota_wait_calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            budget.traffic_up.load(Ordering::SeqCst),
            (pong.len() * 2) as u64
        );
        close_and_wait(&session);
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn ws_backpressure_deadline_returns_backpressure_without_waiting() {
        let budget = TestBudget::configured(Some(1024), None);
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::WebSocket,
            TproxyLimits::default(),
            &budget,
        );
        assert!(budget.change_pending(1020, 0));
        let mut body = relay_frame::encode(relay_frame::OPEN, 34, &[]);
        body.extend_from_slice(&relay_frame::encode(relay_frame::DATA, 34, b"x"));
        let seen = budget.quota.generation();
        assert_eq!(
            session.retry_ws_backpressure(0, 1, &body, seen, Instant::now()),
            Err(Fault::Backpressure)
        );
        assert_eq!(budget.quota_wait_calls.load(Ordering::SeqCst), 0);
        assert_eq!(session.process_up(0, 1, &body), Err(Fault::Backpressure));
        assert!(budget.change_pending(-1020, 0));
        assert_eq!(budget.pending(), (0, 0));
        assert!(!session.is_closed());
        close_and_wait(&session);
    }

    #[test]
    fn ws_backpressure_stops_on_session_close() {
        let budget = TestBudget::configured(Some(1024), None);
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::WebSocket,
            TproxyLimits::default(),
            &budget,
        );
        assert!(budget.change_pending(1020, 0));
        let mut body = relay_frame::encode(relay_frame::OPEN, 35, &[]);
        body.extend_from_slice(&relay_frame::encode(relay_frame::DATA, 35, b"x"));

        let thread_session = Arc::clone(&session);
        let handle = thread::spawn(move || thread_session.process_up_ws(0, 1, &body));
        budget.wait_for_quota_waiter();
        session.close();
        assert_eq!(handle.join().expect("ws reader"), Err(Fault::Closed));
        assert!(session.is_closed());
        assert!(budget.quota_wake_calls.load(Ordering::SeqCst) >= 1);
        assert_eq!(budget.quota.waiters.load(Ordering::SeqCst), 0);
        assert_eq!(budget.finished_count(), 1);
        assert_eq!(budget.traffic_up.load(Ordering::SeqCst), 0);
        assert!(budget.change_pending(-1020, 0));
        assert_eq!(budget.pending(), (0, 0));
    }

    #[test]
    fn ws_backpressure_stops_on_lane_release_without_closing_session() {
        let budget = TestBudget::configured(Some(1024), None);
        let session = make_session(
            "127.0.0.1:1",
            CarrierMode::WebSocketLanes,
            TproxyLimits::default(),
            &budget,
        );
        let lane = 41u32;
        assert!(session.acquire_ws(lane));
        assert!(budget.change_pending(1020, 0));
        let mut body = relay_frame::encode(relay_frame::OPEN, lane, &[]);
        body.extend_from_slice(&relay_frame::encode(relay_frame::DATA, lane, b"x"));

        let thread_session = Arc::clone(&session);
        let handle = thread::spawn(move || thread_session.process_up_ws(lane, 1, &body));
        budget.wait_for_quota_waiter();
        session.release_ws(lane);
        assert_eq!(handle.join().expect("ws reader"), Err(Fault::Closed));
        assert!(!session.is_closed());
        assert!(budget.quota_wake_calls.load(Ordering::SeqCst) >= 1);
        assert_eq!(budget.traffic_up.load(Ordering::SeqCst), 0);
        assert!(budget.change_pending(-1020, 0));
        assert_eq!(budget.pending(), (0, 0));
        close_and_wait(&session);
        assert_eq!(budget.finished_count(), 1);
    }
}
