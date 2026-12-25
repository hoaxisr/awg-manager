//! Менеджер сессий веб-прокси: жизненный цикл bootstrap- и сессионных токенов,
//! учёт потоков/диалогов/трафика и глобальных резервов, квоты и лимиты частоты,
//! отзыв сессий при обновлении профилей, истечение по требованию и детерминированная
//! очистка. Порт `internal/tgwebproxy/tproxy/session/manager.go`.

use std::collections::{HashMap, HashSet};
#[cfg(target_has_atomic = "64")]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
#[cfg(not(target_has_atomic = "64"))]
struct AtomicU64(std::sync::Mutex<u64>);
#[cfg(not(target_has_atomic = "64"))]
impl AtomicU64 {
    fn new(value: u64) -> Self {
        Self(std::sync::Mutex::new(value))
    }
    fn load(&self, _: Ordering) -> u64 {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn fetch_add(&self, amount: u64, _: Ordering) -> u64 {
        let mut v = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let before = *v;
        *v = before.wrapping_add(amount);
        before
    }
}
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::config::{ProfileLimits, TproxyLimits, ValidatedTproxyConfig};
use crate::relay_frame as frame;
use crate::relay_session::{Budget, QuotaSignal, Session, validate_budget};
use crate::relay_token::{Kind, Tokens, token_hash};
use crate::relay_types::{Fault, Profile};

/// Результат `POST /api/v1/session`: токен сессии, кадр WELCOME и сама сессия.
pub struct Created {
    pub token: String,
    pub welcome: Vec<u8>,
    pub session: Arc<Session>,
}

/// Счётчики менеджера (поля Go `Metrics` в snake_case).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Metrics {
    pub sessions_created: u64,
    pub sessions_closed: u64,
    pub streams_opened: u64,
    pub streams_rejected: u64,
    pub backend_dial_failures: u64,
    pub bytes_up: u64,
    pub bytes_down: u64,
    pub limit_hits: u64,
}

/// Текущая занятость ресурсов (поля Go `Capacity` в snake_case).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Capacity {
    pub sessions: u64,
    pub streams: u64,
    pub backend_dials_in_flight: u64,
    pub pending_bytes: u64,
    pub pending_items: u64,
}

struct ProfileSnapshot {
    profiles: Vec<Profile>,
    capability_prefixes: HashSet<u64>,
}

impl ProfileSnapshot {
    fn build(profiles: &[Profile], global_limits: &TproxyLimits) -> Self {
        let normalized: Vec<Profile> = profiles
            .iter()
            .map(|profile| {
                let mut cloned = profile.clone();
                cloned.limits = cloned.limits.with_defaults(global_limits);
                cloned
            })
            .collect();
        let capability_prefixes = normalized
            .iter()
            .map(|profile| capability_prefix(&profile.capability))
            .collect();
        Self {
            profiles: normalized,
            capability_prefixes,
        }
    }

    fn match_capability(&self, value: &[u8; 32]) -> Option<Profile> {
        if !self.capability_prefixes.contains(&capability_prefix(value)) {
            return None;
        }
        let mut matched = None;
        for profile in &self.profiles {
            if bool::from(profile.capability[..].ct_eq(&value[..])) {
                matched = Some(profile);
            }
        }
        matched.cloned()
    }
}

fn capability_prefix(value: &[u8; 32]) -> u64 {
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&value[..8]);
    u64::from_le_bytes(bytes)
}

fn is_profile_retained(
    old: &Profile,
    new_profiles: &[Profile],
    global_limits: &TproxyLimits,
) -> bool {
    let old_limits = old.limits.with_defaults(global_limits);
    new_profiles.iter().any(|profile| {
        profile.name == old.name
            && profile.backend == old.backend
            && profile.carrier_mode == old.carrier_mode
            && profile.limits == old_limits
            && bool::from(profile.capability[..].ct_eq(&old.capability[..]))
    })
}

struct Bootstrap {
    seq: u64,
    expires: Instant,
    profile: Profile,
    issuance_ip: String,
    body_digest: [u8; 32],
    session_token: Option<String>,
    session: Option<Arc<Session>>,
    session_id: Option<[u8; 32]>,
    used: bool,
}

struct SessionEntry {
    session: Arc<Session>,
    profile: Profile,
    client_ip: String,
}

#[derive(Clone, Copy, Default)]
struct RateState {
    tokens: f64,
    last: Option<Instant>,
}

struct State {
    snapshot: Arc<ProfileSnapshot>,
    bootstrap_seq: u64,
    bootstraps: HashMap<[u8; 32], Bootstrap>,
    bootstraps_per_ip: HashMap<String, u64>,
    sessions: HashMap<[u8; 32], SessionEntry>,
    closed_tokens: HashMap<[u8; 32], Instant>,
    sessions_per_ip: HashMap<String, u64>,
    sessions_per_profile: HashMap<String, u64>,
    streams_per_profile: HashMap<String, u64>,
    dials_per_profile: HashMap<String, u64>,
    bootstrap_rate: RateState,
    session_rate: RateState,
    stream_rate: RateState,
    profile_session_rates: HashMap<String, RateState>,
    profile_stream_rates: HashMap<String, RateState>,
    streams_live: u64,
    backend_dials_in_flight: u64,
    pending_global_cost: i64,
    pending_global_items: i64,
    closed: bool,
    shutdown_done: bool,
}

impl State {
    fn new(snapshot: Arc<ProfileSnapshot>) -> Self {
        Self {
            snapshot,
            bootstrap_seq: 0,
            bootstraps: HashMap::new(),
            bootstraps_per_ip: HashMap::new(),
            sessions: HashMap::new(),
            closed_tokens: HashMap::new(),
            sessions_per_ip: HashMap::new(),
            sessions_per_profile: HashMap::new(),
            streams_per_profile: HashMap::new(),
            dials_per_profile: HashMap::new(),
            bootstrap_rate: RateState::default(),
            session_rate: RateState::default(),
            stream_rate: RateState::default(),
            profile_session_rates: HashMap::new(),
            profile_stream_rates: HashMap::new(),
            streams_live: 0,
            backend_dials_in_flight: 0,
            pending_global_cost: 0,
            pending_global_items: 0,
            closed: false,
            shutdown_done: false,
        }
    }
}

struct WorkerSignal {
    generation: u64,
    stop: bool,
    worker_thread: Option<ThreadId>,
}

struct WorkerShared {
    signal: Mutex<WorkerSignal>,
    cv: Condvar,
}

impl WorkerShared {
    fn new() -> Self {
        Self {
            signal: Mutex::new(WorkerSignal {
                generation: 0,
                stop: false,
                worker_thread: None,
            }),
            cv: Condvar::new(),
        }
    }

    fn wake(&self) {
        let mut signal = self.signal.lock().unwrap_or_else(|e| e.into_inner());
        signal.generation = signal.generation.wrapping_add(1);
        drop(signal);
        self.cv.notify_all();
    }

    fn stop(&self) {
        let mut signal = self.signal.lock().unwrap_or_else(|e| e.into_inner());
        signal.stop = true;
        signal.generation = signal.generation.wrapping_add(1);
        drop(signal);
        self.cv.notify_all();
    }

    fn mark_worker_thread(&self) {
        let mut signal = self.signal.lock().unwrap_or_else(|e| e.into_inner());
        signal.worker_thread = Some(thread::current().id());
    }

    fn worker_thread(&self) -> Option<ThreadId> {
        self.signal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .worker_thread
    }
}

/// Менеджер сессий веб-прокси. Сессии держат `Weak<Manager>` в бюджете, поэтому
/// циклов владения нет; колбэк завершения всегда вызывается вне блокировок менеджера.
pub struct Manager {
    limits: TproxyLimits,
    bootstrap_lifetime: Duration,
    reconnect_grace: Duration,
    long_poll: Duration,
    backend_dial: Duration,
    tokens: Tokens,
    state: Mutex<State>,
    cv: Condvar,
    quota: Arc<QuotaSignal>,
    worker: Arc<WorkerShared>,
    worker_handle: Mutex<Option<JoinHandle<()>>>,
    sessions_created: AtomicU64,
    sessions_closed: AtomicU64,
    streams_opened: AtomicU64,
    streams_rejected: AtomicU64,
    backend_dial_failures: AtomicU64,
    bytes_up: AtomicU64,
    bytes_down: AtomicU64,
    limit_hits: AtomicU64,
}

impl Drop for Manager {
    fn drop(&mut self) {
        self.worker.stop();
        if self.worker.worker_thread() == Some(thread::current().id()) {
            return;
        }
        let handle = self
            .worker_handle
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

impl Manager {
    /// Создаёт менеджер, проверяя бюджет глобальных ожидающих очередей.
    pub fn new(
        cfg: ValidatedTproxyConfig,
        profiles: Vec<Profile>,
        key: [u8; 32],
    ) -> Result<Arc<Self>, Fault> {
        validate_budget(&cfg.limits)?;
        let bootstrap_lifetime =
            parse_go_duration(&cfg.timeouts.bootstrap_lifetime).ok_or(Fault::Protocol)?;
        let reconnect_grace =
            parse_go_duration(&cfg.timeouts.reconnect_grace).ok_or(Fault::Protocol)?;
        let snapshot = Arc::new(ProfileSnapshot::build(&profiles, &cfg.limits));
        let worker = Arc::new(WorkerShared::new());
        let manager = Arc::new(Self {
            limits: cfg.limits,
            bootstrap_lifetime,
            reconnect_grace,
            long_poll: parse_go_duration(&cfg.timeouts.long_poll).ok_or(Fault::Protocol)?,
            backend_dial: parse_go_duration(&cfg.timeouts.backend_dial).ok_or(Fault::Protocol)?,
            tokens: Tokens::new(key),
            state: Mutex::new(State::new(snapshot)),
            cv: Condvar::new(),
            quota: Arc::new(QuotaSignal::new()),
            worker: Arc::clone(&worker),
            worker_handle: Mutex::new(None),
            sessions_created: AtomicU64::new(0),
            sessions_closed: AtomicU64::new(0),
            streams_opened: AtomicU64::new(0),
            streams_rejected: AtomicU64::new(0),
            backend_dial_failures: AtomicU64::new(0),
            bytes_up: AtomicU64::new(0),
            bytes_down: AtomicU64::new(0),
            limit_hits: AtomicU64::new(0),
        });
        let weak = Arc::downgrade(&manager);
        let handle = thread::Builder::new()
            .name("tproxy-expiry".to_owned())
            .spawn(move || worker_loop(weak, worker))
            .map_err(|_| Fault::Io)?;
        *manager
            .worker_handle
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(handle);
        Ok(manager)
    }

    fn lock_state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wake_worker(&self) {
        self.worker.wake();
    }

    /// Один шаг фонового работника: удаляет наступившие bootstrap/надгробия и
    /// возвращает ближайший будущий дедлайн (bootstrap, надгробие или простой сессии).
    fn worker_step(&self) -> Option<Instant> {
        let now = Instant::now();
        let mut next = None;
        let sessions: Vec<Arc<Session>> = {
            let mut st = self.lock_state();
            if st.closed {
                return None;
            }
            let removed = remove_due_bootstraps_locked(&mut st, now);
            let mut expiries: Vec<Instant> =
                st.bootstraps.values().map(|entry| entry.expires).collect();
            expiries.extend(st.closed_tokens.values().copied());
            let sessions = st
                .sessions
                .values()
                .map(|entry| entry.session.clone())
                .collect();
            drop(st);
            if removed {
                self.cv.notify_all();
            }
            for expires in expiries {
                consider_deadline(&mut next, expires, now);
            }
            sessions
        };
        for session in sessions {
            if session.is_closed() {
                continue;
            }
            let last = session.last_activity();
            let deadline = add_duration(last, self.reconnect_grace);
            let check_now = Instant::now();
            if check_now < deadline {
                consider_deadline(&mut next, deadline, check_now);
                continue;
            }
            // Перепроверяем активность непосредственно перед закрытием: долгий poll
            // обновляет last_activity и не должен быть закрыт по устаревшему дедлайну.
            let latest = session.last_activity();
            let recheck_now = Instant::now();
            let latest_deadline = add_duration(latest, self.reconnect_grace);
            if recheck_now >= latest_deadline {
                if !session.is_closed() {
                    session.close();
                }
            } else {
                consider_deadline(&mut next, latest_deadline, recheck_now);
            }
        }
        next
    }

    /// Нормализованный снимок активных профилей.
    pub fn profiles(&self) -> Vec<Profile> {
        self.lock_state().snapshot.profiles.clone()
    }

    /// Ищет активный профиль по отпечатку capability.
    pub fn match_capability(&self, capability: &[u8; 32]) -> Option<Profile> {
        self.lock_state().snapshot.match_capability(capability)
    }

    /// Заменяет снимок профилей, отзывая bootstrap'ы и закрывая сессии изменившихся профилей.
    pub fn update_profiles(&self, profiles: Vec<Profile>) -> Result<(), Fault> {
        let snapshot = Arc::new(ProfileSnapshot::build(&profiles, &self.limits));
        let revoked: Vec<([u8; 32], Arc<Session>)> = {
            let mut st = self.lock_state();
            if st.closed {
                return Err(Fault::Closed);
            }
            validate_budget(&self.limits)?;
            st.snapshot = snapshot.clone();
            let stale_bootstraps: Vec<[u8; 32]> = st
                .bootstraps
                .iter()
                .filter(|(_, entry)| {
                    !is_profile_retained(&entry.profile, &snapshot.profiles, &self.limits)
                })
                .map(|(hash, _)| *hash)
                .collect();
            for hash in stale_bootstraps {
                remove_bootstrap_locked(&mut st, hash);
            }
            st.sessions
                .iter()
                .filter(|(_, entry)| {
                    !is_profile_retained(&entry.profile, &snapshot.profiles, &self.limits)
                })
                .map(|(id, entry)| (*id, entry.session.clone()))
                .collect()
        };
        self.wake_worker();
        for (_, session) in &revoked {
            session.close();
        }
        let ids: Vec<[u8; 32]> = revoked.iter().map(|(id, _)| *id).collect();
        self.wait_sessions_removed(&ids);
        Ok(())
    }

    /// Выдаёт одноразовый bootstrap-токен для профиля из указанного IP.
    pub fn issue_bootstrap(&self, profile: &Profile, ip: &str) -> Result<String, Fault> {
        if self.match_capability(&profile.capability).is_none() {
            return Err(Fault::Authentication);
        }
        let (token, hash) = self.tokens.issue(Kind::Bootstrap)?;
        let mut st = self.lock_state();
        if st.closed {
            return Err(Fault::Closed);
        }
        let active = {
            let snapshot = &st.snapshot;
            match snapshot.match_capability(&profile.capability) {
                Some(active) if is_profile_retained(profile, &snapshot.profiles, &self.limits) => {
                    active
                }
                _ => return Err(Fault::Authentication),
            }
        };
        let now = Instant::now();
        remove_expired_bootstraps_locked(&mut st, now);
        let per_ip = count(&st.bootstraps_per_ip, ip);
        let over_ip = self.limits.max_bootstraps_per_ip != 0
            && per_ip >= u64::from(self.limits.max_bootstraps_per_ip);
        if over_ip
            || !take_rate(
                &mut st.bootstrap_rate,
                now,
                self.limits.new_bootstraps_per_minute,
                self.limits.new_bootstraps_burst,
            )
        {
            self.limit_hits.fetch_add(1, Ordering::Relaxed);
            return Err(Fault::Limit);
        }
        if st.bootstraps.len() as u64 >= u64::from(self.limits.max_bootstraps_global)
            && !evict_oldest_unused_bootstrap_locked(&mut st)
        {
            self.limit_hits.fetch_add(1, Ordering::Relaxed);
            return Err(Fault::Limit);
        }
        st.bootstrap_seq = st.bootstrap_seq.wrapping_add(1);
        let seq = st.bootstrap_seq;
        st.bootstraps.insert(
            hash,
            Bootstrap {
                seq,
                expires: add_duration(now, self.bootstrap_lifetime),
                profile: active,
                issuance_ip: ip.to_owned(),
                body_digest: [0u8; 32],
                session_token: None,
                session: None,
                session_id: None,
                used: false,
            },
        );
        increment(&mut st.bootstraps_per_ip, ip);
        drop(st);
        self.wake_worker();
        Ok(token)
    }

    /// Обменивает bootstrap-токен на сессию; повтор с тем же телом идемпотентен.
    pub fn create(self: &Arc<Self>, token: &str, ip: &str, body: &[u8]) -> Result<Created, Fault> {
        if frame::parse_hello(body).is_err() {
            return Err(Fault::Protocol);
        }
        let token_hash = token_hash(token).map_err(|_| Fault::Authentication)?;
        let mut body_digest = [0u8; 32];
        body_digest.copy_from_slice(&Sha256::digest(body));
        let now = Instant::now();
        let mut st = self.lock_state();
        let Some(entry) = st.bootstraps.get(&token_hash) else {
            return Err(Fault::Authentication);
        };
        if now > entry.expires {
            return Err(Fault::Authentication);
        }
        let retained = {
            let snapshot = &st.snapshot;
            snapshot
                .match_capability(&entry.profile.capability)
                .is_some()
                && is_profile_retained(&entry.profile, &snapshot.profiles, &self.limits)
        };
        if !retained {
            remove_bootstrap_locked(&mut st, token_hash);
            return Err(Fault::Authentication);
        }
        if entry.used {
            let matching = bool::from(entry.body_digest[..].ct_eq(&body_digest[..]));
            let session = entry.session.clone();
            let session_token = entry.session_token.clone();
            if !matching {
                return Err(Fault::Authentication);
            }
            return match (session, session_token) {
                (Some(session), Some(session_token)) => Ok(Created {
                    token: session_token,
                    welcome: welcome_frame(),
                    session,
                }),
                _ => Err(Fault::Authentication),
            };
        }
        let profile = entry.profile.clone();
        let issuance_ip = entry.issuance_ip.clone();
        let profile_limits = profile.limits.clone();
        let over_sessions = st.closed
            || st.sessions.len() as u64 >= u64::from(self.limits.max_sessions_global)
            || count(&st.sessions_per_profile, &profile.name)
                >= u64::from(profile_limits.max_sessions)
            || (self.limits.max_sessions_per_ip != 0
                && count(&st.sessions_per_ip, ip) >= u64::from(self.limits.max_sessions_per_ip));
        if over_sessions {
            self.limit_hits.fetch_add(1, Ordering::Relaxed);
            return Err(Fault::Limit);
        }
        let state = &mut *st;
        if !allow_profile_rate(
            &mut state.session_rate,
            &mut state.profile_session_rates,
            &profile.name,
            now,
            (
                self.limits.new_sessions_per_minute,
                self.limits.new_sessions_burst,
            ),
            (
                profile_limits.new_sessions_per_minute,
                profile_limits.new_sessions_burst,
            ),
        ) {
            self.limit_hits.fetch_add(1, Ordering::Relaxed);
            return Err(Fault::Limit);
        }
        let (session_token, session_hash) = self.tokens.issue(Kind::Session)?;
        let mut session_limits = self.limits.clone();
        session_limits.max_streams_per_session = profile_limits.max_streams_per_session;
        session_limits.max_pending_per_session = profile_limits.max_pending_per_session;
        let budget: Arc<dyn Budget> = Arc::new(ManagerBudget {
            manager: Arc::downgrade(self),
            profile: profile.clone(),
            quota: Arc::clone(&self.quota),
        });
        let session = Session::with_timeouts(
            session_hash,
            profile.clone(),
            session_limits,
            budget,
            self.long_poll,
            self.backend_dial,
        );
        st.sessions.insert(
            session_hash,
            SessionEntry {
                session: session.clone(),
                profile: profile.clone(),
                client_ip: ip.to_owned(),
            },
        );
        increment(&mut st.sessions_per_ip, ip);
        increment(&mut st.sessions_per_profile, &profile.name);
        decrement_remove(&mut st.bootstraps_per_ip, &issuance_ip);
        if let Some(entry) = st.bootstraps.get_mut(&token_hash) {
            entry.used = true;
            entry.body_digest = body_digest;
            entry.session_token = Some(session_token.clone());
            entry.session = Some(session.clone());
            entry.session_id = Some(session_hash);
        }
        self.sessions_created.fetch_add(1, Ordering::Relaxed);
        drop(st);
        self.wake_worker();
        Ok(Created {
            token: session_token,
            welcome: welcome_frame(),
            session,
        })
    }

    /// Есть ли действующий (не истёкший) bootstrap с таким токеном.
    pub fn has_bootstrap(&self, token: &str) -> bool {
        let Ok(hash) = token_hash(token) else {
            return false;
        };
        let now = Instant::now();
        let st = self.lock_state();
        st.bootstraps
            .get(&hash)
            .is_some_and(|entry| now <= entry.expires)
    }

    /// Возвращает живую сессию по её токену.
    pub fn get(&self, token: &str) -> Result<Arc<Session>, Fault> {
        let hash = token_hash(token).map_err(|_| Fault::Authentication)?;
        let st = self.lock_state();
        st.sessions
            .get(&hash)
            .map(|entry| entry.session.clone())
            .ok_or(Fault::Authentication)
    }

    /// В Rust-порте динамического IPGuard нет; проверка всегда разрешает запрос.
    pub fn observe_client_ip(&self, _session: &Arc<Session>, _ip: &str) -> bool {
        true
    }

    /// Закрывает сессию по токену; повторное закрытие уже закрытой сессии идемпотентно.
    pub fn close_token(&self, token: &str) -> Result<(), Fault> {
        let hash = token_hash(token).map_err(|_| Fault::Authentication)?;
        let (session, tombstoned) = {
            let st = self.lock_state();
            (
                st.sessions.get(&hash).map(|entry| entry.session.clone()),
                st.closed_tokens.contains_key(&hash),
            )
        };
        let Some(session) = session else {
            return if tombstoned {
                Ok(())
            } else {
                Err(Fault::Authentication)
            };
        };
        session.close();
        self.wait_sessions_removed(&[hash]);
        Ok(())
    }

    /// Снимок метрик.
    pub fn metrics(&self) -> Metrics {
        Metrics {
            sessions_created: self.sessions_created.load(Ordering::Relaxed),
            sessions_closed: self.sessions_closed.load(Ordering::Relaxed),
            streams_opened: self.streams_opened.load(Ordering::Relaxed),
            streams_rejected: self.streams_rejected.load(Ordering::Relaxed),
            backend_dial_failures: self.backend_dial_failures.load(Ordering::Relaxed),
            bytes_up: self.bytes_up.load(Ordering::Relaxed),
            bytes_down: self.bytes_down.load(Ordering::Relaxed),
            limit_hits: self.limit_hits.load(Ordering::Relaxed),
        }
    }

    /// Снимок занятости ресурсов и глобального ожидающего бюджета.
    pub fn capacity(&self) -> Capacity {
        let st = self.lock_state();
        Capacity {
            sessions: st.sessions.len() as u64,
            streams: st.streams_live,
            backend_dials_in_flight: st.backend_dials_in_flight,
            pending_bytes: st.pending_global_cost.max(0) as u64,
            pending_items: st.pending_global_items.max(0) as u64,
        }
    }

    /// Закрывает все сессии и дожидается завершения их учёта. Идемпотентно.
    pub fn shutdown(&self) {
        let sessions: Vec<Arc<Session>> = {
            let mut st = self.lock_state();
            if st.closed {
                while !st.shutdown_done {
                    st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
                }
                return;
            }
            st.closed = true;
            st.sessions
                .values()
                .map(|entry| entry.session.clone())
                .collect()
        };
        self.worker.stop();
        for session in sessions {
            session.close();
        }
        let mut st = self.lock_state();
        while !st.sessions.is_empty()
            || st.streams_live != 0
            || st.backend_dials_in_flight != 0
            || st.pending_global_cost != 0
            || st.pending_global_items != 0
        {
            st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        drop(st);
        let handle = self
            .worker_handle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
        let mut st = self.lock_state();
        st.shutdown_done = true;
        drop(st);
        self.cv.notify_all();
    }

    /// Удаляет истёкшие bootstrap'ы/надгробия токенов и закрывает сессии,
    /// превысившие `reconnect_grace` с последней активности.
    pub fn sweep(&self) {
        let now = Instant::now();
        let candidates: Vec<([u8; 32], Arc<Session>)> = {
            let mut st = self.lock_state();
            remove_expired_bootstraps_locked(&mut st, now);
            st.sessions
                .iter()
                .map(|(id, entry)| (*id, entry.session.clone()))
                .collect()
        };
        let mut closed = Vec::new();
        for (id, session) in candidates {
            let last = session.last_activity();
            if now.saturating_duration_since(last) > self.reconnect_grace {
                let latest = session.last_activity();
                if Instant::now().saturating_duration_since(latest) > self.reconnect_grace {
                    closed.push(id);
                    session.close();
                }
            }
        }
        self.wait_sessions_removed(&closed);
        self.cv.notify_all();
        self.wake_worker();
    }

    /// Токены менеджера (выдача и классификация).
    pub fn tokens(&self) -> &Tokens {
        &self.tokens
    }

    fn wait_sessions_removed(&self, ids: &[[u8; 32]]) {
        if ids.is_empty() {
            return;
        }
        let mut st = self.lock_state();
        while ids.iter().any(|id| st.sessions.contains_key(id)) {
            st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn acquire_stream_budget(&self, profile: &Profile) -> bool {
        let now = Instant::now();
        let limits = &self.limits;
        let profile_limits: ProfileLimits = profile.limits.with_defaults(limits);
        let mut guard = self.lock_state();
        let st = &mut *guard;
        if st.closed
            || st.streams_live >= u64::from(limits.max_streams_global)
            || st.backend_dials_in_flight >= u64::from(limits.max_backend_dials_in_flight)
            || count(&st.streams_per_profile, &profile.name)
                >= u64::from(profile_limits.max_streams)
            || count(&st.dials_per_profile, &profile.name)
                >= u64::from(profile_limits.max_backend_dials_in_flight)
            || !allow_profile_rate(
                &mut st.stream_rate,
                &mut st.profile_stream_rates,
                &profile.name,
                now,
                (limits.new_streams_per_minute, limits.new_streams_burst),
                (
                    profile_limits.new_streams_per_minute,
                    profile_limits.new_streams_burst,
                ),
            )
        {
            return false;
        }
        st.streams_live += 1;
        st.backend_dials_in_flight += 1;
        increment(&mut st.streams_per_profile, &profile.name);
        increment(&mut st.dials_per_profile, &profile.name);
        drop(guard);
        self.streams_opened.fetch_add(1, Ordering::Relaxed);
        true
    }

    fn stream_rejected_budget(&self) {
        self.streams_rejected.fetch_add(1, Ordering::Relaxed);
        self.limit_hits.fetch_add(1, Ordering::Relaxed);
    }

    fn dial_finished_budget(&self, profile: &Profile, success: bool) {
        let mut st = self.lock_state();
        st.backend_dials_in_flight = st.backend_dials_in_flight.saturating_sub(1);
        decrement_remove(&mut st.dials_per_profile, &profile.name);
        drop(st);
        if !success {
            self.backend_dial_failures.fetch_add(1, Ordering::Relaxed);
        }
        self.cv.notify_all();
    }

    fn stream_finished_budget(&self, profile: &Profile) {
        let mut st = self.lock_state();
        st.streams_live = st.streams_live.saturating_sub(1);
        decrement_remove(&mut st.streams_per_profile, &profile.name);
        drop(st);
        self.cv.notify_all();
    }

    fn change_pending_budget(&self, bytes: i64, items: i64, control: bool, downlink: bool) -> bool {
        let mut st = self.lock_state();
        if bytes > 0 || items > 0 {
            let (mut cost_limit, mut item_limit) = if control {
                (
                    i64::from(self.limits.max_pending_global),
                    i64::from(self.limits.max_pending_items_global),
                )
            } else {
                self.global_data_limits()
            };
            // #1443: загрузки (downlink) ограничены 3/4 глобального бюджета данных;
            // оставшаяся четверть гарантирована отправке (uplink).
            if !control && downlink {
                cost_limit -= cost_limit / 4;
                item_limit -= item_limit / 4;
            }
            if bytes > cost_limit || st.pending_global_cost > cost_limit.saturating_sub(bytes) {
                self.limit_hits.fetch_add(1, Ordering::Relaxed);
                return false;
            }
            if items > item_limit || st.pending_global_items > item_limit.saturating_sub(items) {
                self.limit_hits.fetch_add(1, Ordering::Relaxed);
                return false;
            }
        }
        let old_cost = st.pending_global_cost;
        let old_items = st.pending_global_items;
        st.pending_global_cost = old_cost.saturating_add(bytes).max(0);
        st.pending_global_items = old_items.saturating_add(items).max(0);
        let released = st.pending_global_cost < old_cost || st.pending_global_items < old_items;
        drop(st);
        self.cv.notify_all();
        if released {
            self.quota.notify();
        }
        true
    }

    fn downlink_pending_available_budget(&self) -> (u64, u64) {
        let st = self.lock_state();
        let (mut cost_limit, mut item_limit) = self.global_data_limits();
        cost_limit -= cost_limit / 4;
        item_limit -= item_limit / 4;
        let cost_avail = cost_limit.saturating_sub(st.pending_global_cost).max(0) as u64;
        let item_avail = item_limit.saturating_sub(st.pending_global_items).max(0) as u64;
        (cost_avail, item_avail)
    }

    /// Глобальный лимит для обычных (не control) резервов: из общего бюджета
    /// вычтена доля control-резерва на каждую возможную сессию.
    fn global_data_limits(&self) -> (i64, i64) {
        let (reserve_cost, reserve_items) = pending_control_reserve(&self.limits);
        let sessions = u64::from(self.limits.max_sessions_global);
        let cost_cap = u64::from(self.limits.max_pending_global);
        let item_cap = u64::from(self.limits.max_pending_items_global);
        let cost = match reserve_cost.checked_mul(sessions) {
            Some(total) if total <= cost_cap => cost_cap - total,
            _ => 0,
        };
        let items = match reserve_items.checked_mul(sessions) {
            Some(total) if total <= item_cap => item_cap - total,
            _ => 0,
        };
        (cost as i64, items as i64)
    }

    fn traffic_budget(&self, up: u64, down: u64) {
        self.bytes_up.fetch_add(up, Ordering::Relaxed);
        self.bytes_down.fetch_add(down, Ordering::Relaxed);
    }

    fn session_finished(&self, id: [u8; 32]) {
        let mut st = self.lock_state();
        let now = Instant::now();
        if let Some(entry) = st.sessions.remove(&id) {
            let closed_cap = u64::from(self.limits.max_sessions_global).saturating_mul(16);
            if st.closed_tokens.len() as u64 >= closed_cap {
                let oldest = st
                    .closed_tokens
                    .iter()
                    .min_by_key(|(hash, expires)| (**expires, **hash))
                    .map(|(hash, _)| *hash);
                if let Some(oldest) = oldest {
                    st.closed_tokens.remove(&oldest);
                }
            }
            st.closed_tokens
                .insert(id, add_duration(now, self.bootstrap_lifetime));
            decrement_remove(&mut st.sessions_per_ip, &entry.client_ip);
            decrement_remove(&mut st.sessions_per_profile, &entry.profile.name);
        }
        let associated: Vec<[u8; 32]> = st
            .bootstraps
            .iter()
            .filter(|(_, entry)| entry.session_id == Some(id))
            .map(|(hash, _)| *hash)
            .collect();
        for hash in associated {
            remove_bootstrap_locked(&mut st, hash);
        }
        self.sessions_closed.fetch_add(1, Ordering::Relaxed);
        drop(st);
        self.cv.notify_all();
        self.wake_worker();
    }
}

/// Бюджет одной сессии: держит `Weak<Manager>` и профиль сессии (для `dial_finished`,
/// который не передаёт профиль аргументом).
struct ManagerBudget {
    manager: Weak<Manager>,
    profile: Profile,
    quota: Arc<QuotaSignal>,
}

impl Budget for ManagerBudget {
    fn acquire_stream(&self, profile: &Profile) -> bool {
        match self.manager.upgrade() {
            Some(manager) => manager.acquire_stream_budget(profile),
            None => false,
        }
    }

    fn dial_finished(&self, success: bool) {
        if let Some(manager) = self.manager.upgrade() {
            manager.dial_finished_budget(&self.profile, success);
        }
    }

    fn stream_finished(&self, profile: &Profile) {
        if let Some(manager) = self.manager.upgrade() {
            manager.stream_finished_budget(profile);
        }
    }

    fn change_pending(&self, bytes: i64, items: i64) -> bool {
        match self.manager.upgrade() {
            Some(manager) => manager.change_pending_budget(bytes, items, false, false),
            None => true,
        }
    }

    fn change_pending_downlink(&self, bytes: i64, items: i64) -> bool {
        match self.manager.upgrade() {
            Some(manager) => manager.change_pending_budget(bytes, items, false, true),
            None => true,
        }
    }

    fn downlink_pending_available(&self) -> (u64, u64) {
        match self.manager.upgrade() {
            Some(manager) => manager.downlink_pending_available_budget(),
            None => (u64::MAX, u64::MAX),
        }
    }

    fn change_pending_control(&self, bytes: i64, items: i64) -> bool {
        match self.manager.upgrade() {
            Some(manager) => manager.change_pending_budget(bytes, items, true, false),
            None => true,
        }
    }

    fn traffic(&self, up: u64, down: u64) {
        if let Some(manager) = self.manager.upgrade() {
            manager.traffic_budget(up, down);
        }
    }

    fn finished(&self, id: [u8; 32]) {
        if let Some(manager) = self.manager.upgrade() {
            manager.session_finished(id);
        }
    }

    fn stream_rejected(&self) {
        if let Some(manager) = self.manager.upgrade() {
            manager.stream_rejected_budget();
        }
    }

    fn quota_generation(&self) -> usize {
        self.quota.generation()
    }

    fn wait_quota_change(&self, seen: usize, deadline: Instant) -> bool {
        self.quota.wait_change(seen, deadline)
    }

    fn wake_quota_waiters(&self) {
        self.quota.notify();
    }
}

fn count(map: &HashMap<String, u64>, key: &str) -> u64 {
    map.get(key).copied().unwrap_or(0)
}

fn increment(map: &mut HashMap<String, u64>, key: &str) {
    let value = map.entry(key.to_owned()).or_insert(0);
    *value = value.saturating_add(1);
}

fn decrement_remove(map: &mut HashMap<String, u64>, key: &str) {
    let remove = match map.get_mut(key) {
        Some(value) => {
            *value = value.saturating_sub(1);
            *value == 0
        }
        None => false,
    };
    if remove {
        map.remove(key);
    }
}

fn release_unused_bootstrap_locked(
    bootstraps_per_ip: &mut HashMap<String, u64>,
    entry: &Bootstrap,
) {
    if !entry.used {
        decrement_remove(bootstraps_per_ip, &entry.issuance_ip);
    }
}

fn remove_bootstrap_locked(st: &mut State, hash: [u8; 32]) {
    if let Some(entry) = st.bootstraps.remove(&hash) {
        release_unused_bootstrap_locked(&mut st.bootstraps_per_ip, &entry);
    }
}

fn evict_oldest_unused_bootstrap_locked(st: &mut State) -> bool {
    let mut oldest: Option<([u8; 32], u64, Instant)> = None;
    for (hash, entry) in &st.bootstraps {
        if entry.used {
            continue;
        }
        let replace = match oldest {
            None => true,
            Some((_, seq, expires)) => {
                entry.expires < expires || (entry.expires == expires && entry.seq < seq)
            }
        };
        if replace {
            oldest = Some((*hash, entry.seq, entry.expires));
        }
    }
    match oldest {
        Some((hash, _, _)) => {
            remove_bootstrap_locked(st, hash);
            true
        }
        None => false,
    }
}

fn remove_expired_bootstraps_locked(st: &mut State, now: Instant) {
    let expired: Vec<[u8; 32]> = st
        .bootstraps
        .iter()
        .filter(|(_, entry)| now > entry.expires)
        .map(|(hash, _)| *hash)
        .collect();
    for hash in expired {
        remove_bootstrap_locked(st, hash);
    }
    let expired_tokens: Vec<[u8; 32]> = st
        .closed_tokens
        .iter()
        .filter(|(_, expires)| now > **expires)
        .map(|(hash, _)| *hash)
        .collect();
    for hash in expired_tokens {
        st.closed_tokens.remove(&hash);
    }
}

fn remove_due_bootstraps_locked(st: &mut State, now: Instant) -> bool {
    let mut changed = false;
    let due: Vec<[u8; 32]> = st
        .bootstraps
        .iter()
        .filter(|(_, entry)| now >= entry.expires)
        .map(|(hash, _)| *hash)
        .collect();
    for hash in due {
        remove_bootstrap_locked(st, hash);
        changed = true;
    }
    let due_tokens: Vec<[u8; 32]> = st
        .closed_tokens
        .iter()
        .filter(|(_, expires)| now >= **expires)
        .map(|(hash, _)| *hash)
        .collect();
    for hash in due_tokens {
        st.closed_tokens.remove(&hash);
        changed = true;
    }
    changed
}

fn consider_deadline(next: &mut Option<Instant>, candidate: Instant, now: Instant) {
    if candidate > now && next.is_none_or(|current| candidate < current) {
        *next = Some(candidate);
    }
}

/// Единственный фоновый работник срока действия на менеджер. Держит только
/// `Weak<Manager>` между пробуждениями и не удерживает менеджер во время ожидания
/// на condvar; просыпается по ближайшему дедлайну или сигналу изменения/остановки.
fn worker_loop(weak: Weak<Manager>, shared: Arc<WorkerShared>) {
    shared.mark_worker_thread();
    loop {
        let observed_generation = {
            let signal = shared.signal.lock().unwrap_or_else(|e| e.into_inner());
            if signal.stop {
                break;
            }
            signal.generation
        };
        let Some(manager) = weak.upgrade() else {
            break;
        };
        let next = manager.worker_step();
        drop(manager);
        let signal = shared.signal.lock().unwrap_or_else(|e| e.into_inner());
        if signal.stop {
            break;
        }
        if signal.generation != observed_generation {
            continue;
        }
        match next {
            Some(deadline) => {
                let now = Instant::now();
                if deadline <= now {
                    continue;
                }
                let wait = deadline.saturating_duration_since(now);
                let (_signal, _) = shared
                    .cv
                    .wait_timeout(signal, wait)
                    .unwrap_or_else(|e| e.into_inner());
            }
            None => {
                let _signal = shared.cv.wait(signal).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}

fn take_rate(state: &mut RateState, now: Instant, per_minute: u32, burst_limit: u32) -> bool {
    let burst = f64::from(burst_limit);
    match state.last {
        None => {
            state.tokens = burst;
            state.last = Some(now);
        }
        Some(last) => {
            let elapsed = now.saturating_duration_since(last).as_secs_f64();
            let per_second = f64::from(per_minute) / 60.0;
            state.tokens += elapsed * per_second;
            if state.tokens > burst {
                state.tokens = burst;
            }
            state.last = Some(now);
        }
    }
    if state.tokens < 1.0 {
        return false;
    }
    state.tokens -= 1.0;
    true
}

fn allow_profile_rate(
    global: &mut RateState,
    profiles: &mut HashMap<String, RateState>,
    profile_name: &str,
    now: Instant,
    global_rate: (u32, u32),
    profile_rate: (u32, u32),
) -> bool {
    let mut updated_global = *global;
    let mut updated_profile = profiles.get(profile_name).copied().unwrap_or_default();
    let global_allowed = take_rate(&mut updated_global, now, global_rate.0, global_rate.1);
    let profile_allowed = take_rate(&mut updated_profile, now, profile_rate.0, profile_rate.1);
    if !global_allowed || !profile_allowed {
        return false;
    }
    *global = updated_global;
    profiles.insert(profile_name.to_owned(), updated_profile);
    true
}

fn pending_control_reserve(limits: &TproxyLimits) -> (u64, u64) {
    const QUEUE_ITEM_COST: u64 = 256;
    const CONTROL_RESERVE_EXTRA_ITEMS: u64 = 16;
    const CONTROL_RESERVE_ITEMS_PER_STREAM: u64 = 3;
    const COST_PER_ITEM: u64 = QUEUE_ITEM_COST + 8 + 4;
    let fallback = (
        u64::from(limits.max_pending_per_session),
        u64::from(limits.max_pending_items_per_session),
    );
    let Some(extra_items) = u64::from(limits.max_streams_per_session)
        .checked_mul(CONTROL_RESERVE_ITEMS_PER_STREAM)
        .and_then(|value| value.checked_add(CONTROL_RESERVE_EXTRA_ITEMS))
    else {
        return fallback;
    };
    match extra_items.checked_mul(COST_PER_ITEM) {
        Some(cost) => (cost, extra_items),
        None => fallback,
    }
}

fn add_duration(now: Instant, duration: Duration) -> Instant {
    now.checked_add(duration).unwrap_or(now)
}

fn welcome_frame() -> Vec<u8> {
    frame::encode(frame::WELCOME, 0, &[])
}

/// Разбирает неотрицательную Go-длительность (`"5s"`, `"2m"`, `"1.5s"`, `"1m30s"`, `"500ms"`).
fn parse_go_duration(raw: &str) -> Option<Duration> {
    let mut rest = raw.strip_prefix('+').unwrap_or(raw);
    if rest.is_empty() || rest.starts_with('-') {
        return None;
    }
    let mut total_ns: u128 = 0;
    let max_ns = i64::MAX as u128;
    while !rest.is_empty() {
        let int_len = rest.bytes().take_while(u8::is_ascii_digit).count();
        let int_str = &rest[..int_len];
        rest = &rest[int_len..];
        let frac_str = if let Some(after_dot) = rest.strip_prefix('.') {
            let frac_len = after_dot.bytes().take_while(u8::is_ascii_digit).count();
            let fraction = &after_dot[..frac_len];
            rest = &after_dot[frac_len..];
            fraction
        } else {
            ""
        };
        if int_str.is_empty() && frac_str.is_empty() {
            return None;
        }
        let int_val: u128 = if int_str.is_empty() {
            0
        } else {
            int_str.parse().ok()?
        };
        let unit_len = rest
            .char_indices()
            .find(|&(_, ch)| ch.is_ascii_digit() || ch == '.')
            .map_or(rest.len(), |(idx, _)| idx);
        let unit = &rest[..unit_len];
        rest = &rest[unit_len..];
        let mult: u128 = match unit {
            "ns" => 1,
            "us" | "µs" | "μs" => 1_000,
            "ms" => 1_000_000,
            "s" => 1_000_000_000,
            "m" => 60_000_000_000,
            "h" => 3_600_000_000_000,
            _ => return None,
        };
        let int_ns = int_val.checked_mul(mult)?;
        let mut frac_ns: u128 = 0;
        let mut scale = mult;
        for byte in frac_str.bytes() {
            if scale == 0 {
                break;
            }
            scale /= 10;
            frac_ns = frac_ns.checked_add(u128::from(byte - b'0').checked_mul(scale)?)?;
        }
        total_ns = total_ns.checked_add(int_ns)?.checked_add(frac_ns)?;
        if total_ns > max_ns {
            return None;
        }
    }
    let nanos = u64::try_from(total_ns).ok()?;
    Some(Duration::from_nanos(nanos))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CarrierMode, TproxyTimeouts};
    use std::net::TcpListener;

    fn base_config() -> ValidatedTproxyConfig {
        ValidatedTproxyConfig {
            public_hostname: "proxy.example.com".to_owned(),
            base_path: String::new(),
            listen: "127.0.0.1:8080".to_owned(),
            admin_listen: "127.0.0.1:8081".to_owned(),
            public_dir: String::new(),
            public_upstream: String::new(),
            public_fallback: "builtin".to_owned(),
            static_routes: "exact".to_owned(),
            token_key_file: "token.key".to_owned(),
            profiles_file: "profiles.json".to_owned(),
            enable_pprof: false,
            limits: TproxyLimits::default(),
            timeouts: TproxyTimeouts::default(),
        }
    }

    fn make_profile(name: &str, cap: u8, limits: ProfileLimits) -> Profile {
        Profile {
            name: name.to_owned(),
            backend: "127.0.0.1:1".to_owned(),
            carrier_mode: CarrierMode::WebSocket,
            capability: [cap; 32],
            limits,
        }
    }

    fn make_profile_at(name: &str, cap: u8, backend: &str, limits: ProfileLimits) -> Profile {
        let mut profile = make_profile(name, cap, limits);
        profile.backend = backend.to_owned();
        profile
    }

    fn loopback_backend() -> (TcpListener, String) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("test listener");
        let address = listener.local_addr().expect("listener address").to_string();
        (listener, address)
    }

    fn hello() -> Vec<u8> {
        frame::encode(frame::HELLO, 0, &[1])
    }

    fn expire_bootstrap(manager: &Manager, token: &str) {
        let hash = token_hash(token).expect("token hash");
        let mut st = manager.lock_state();
        let entry = st.bootstraps.get_mut(&hash).expect("bootstrap entry");
        entry.expires = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .expect("monotonic clock uptime");
    }

    fn wait_for_state(manager: &Manager, condition: impl Fn(&State) -> bool) {
        let mut st = manager.lock_state();
        while !condition(&st) {
            st = manager.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }

    #[test]
    fn b_lifecycle_bootstrap_idempotence_and_shutdown() {
        let config = base_config();
        let profile = make_profile("alice", 1, ProfileLimits::default());
        let manager = Manager::new(config, vec![profile.clone()], [7u8; 32]).expect("manager");

        assert_eq!(manager.profiles().len(), 1);
        assert_eq!(
            manager.profiles()[0].limits,
            profile.limits.with_defaults(&manager.limits)
        );
        assert!(manager.match_capability(&profile.capability).is_some());

        let bootstrap = manager
            .issue_bootstrap(&profile, "198.51.100.1")
            .expect("bootstrap");
        assert!(manager.has_bootstrap(&bootstrap));
        assert!(!manager.has_bootstrap("not-a-token"));

        assert_eq!(
            manager.create(&bootstrap, "198.51.100.1", b"bad").err(),
            Some(Fault::Protocol)
        );
        let created = manager
            .create(&bootstrap, "198.51.100.1", &hello())
            .expect("create");
        assert_eq!(created.welcome, welcome_frame());
        assert!(Arc::ptr_eq(
            &created.session,
            &manager.get(&created.token).expect("get")
        ));

        let retry = manager
            .create(&bootstrap, "198.51.100.2", &hello())
            .expect("idempotent retry");
        assert_eq!(retry.token, created.token);
        assert!(Arc::ptr_eq(&retry.session, &created.session));
        assert!(manager.observe_client_ip(&created.session, "198.51.100.2"));

        assert_eq!(manager.metrics().sessions_created, 1);
        assert_eq!(manager.capacity().sessions, 1);
        assert_eq!(
            manager.close_token("bad").err(),
            Some(Fault::Authentication)
        );
        let unknown = manager
            .tokens()
            .issue(Kind::Session)
            .expect("unregistered token")
            .0;
        assert_eq!(
            manager.close_token(&unknown).err(),
            Some(Fault::Authentication)
        );

        manager.close_token(&created.token).expect("close token");
        assert_eq!(
            manager.get(&created.token).err(),
            Some(Fault::Authentication)
        );
        assert!(!manager.has_bootstrap(&bootstrap));
        assert_eq!(manager.capacity().sessions, 0);
        assert_eq!(manager.metrics().sessions_closed, 1);
        manager
            .close_token(&created.token)
            .expect("idempotent close");
        assert_eq!(
            manager.create(&bootstrap, "198.51.100.1", &hello()).err(),
            Some(Fault::Authentication)
        );

        manager.shutdown();
        manager.shutdown();
        assert_eq!(manager.capacity().sessions, 0);
        assert_eq!(
            manager.issue_bootstrap(&profile, "198.51.100.3").err(),
            Some(Fault::Closed)
        );
        assert_eq!(
            manager.update_profiles(vec![profile]).err(),
            Some(Fault::Closed)
        );
    }

    #[test]
    fn bootstrap_expiry_releases_ip_quota_and_sweep_cleans() {
        let mut config = base_config();
        config.limits.max_bootstraps_per_ip = 1;
        let profile = make_profile("alice", 1, ProfileLimits::default());
        let manager = Manager::new(config, vec![profile.clone()], [1u8; 32]).expect("manager");

        let first = manager
            .issue_bootstrap(&profile, "198.51.100.9")
            .expect("first bootstrap");
        assert_eq!(
            manager.issue_bootstrap(&profile, "198.51.100.9").err(),
            Some(Fault::Limit)
        );
        expire_bootstrap(&manager, &first);
        assert!(!manager.has_bootstrap(&first));
        assert_eq!(
            manager.create(&first, "198.51.100.9", &hello()).err(),
            Some(Fault::Authentication)
        );
        let second = manager
            .issue_bootstrap(&profile, "198.51.100.9")
            .expect("expired bootstrap released its per-IP slot");
        assert!(manager.has_bootstrap(&second));
        expire_bootstrap(&manager, &second);
        manager.sweep();
        {
            let st = manager.lock_state();
            assert!(st.bootstraps.is_empty());
            assert!(st.bootstraps_per_ip.is_empty());
        }
        manager.shutdown();
    }

    #[test]
    fn global_bootstrap_pool_evicts_oldest_unused() {
        let mut config = base_config();
        config.limits.max_bootstraps_global = 2;
        config.limits.new_bootstraps_burst = 10;
        config.limits.new_bootstraps_per_minute = 600;
        let profile = make_profile("alice", 1, ProfileLimits::default());
        let manager = Manager::new(config, vec![profile.clone()], [1u8; 32]).expect("manager");

        let oldest = manager
            .issue_bootstrap(&profile, "198.51.100.13")
            .expect("oldest bootstrap");
        let second = manager
            .issue_bootstrap(&profile, "198.51.100.13")
            .expect("second bootstrap");
        let third = manager
            .issue_bootstrap(&profile, "198.51.100.14")
            .expect("third bootstrap evicts oldest");
        assert!(manager.has_bootstrap(&second));
        assert!(manager.has_bootstrap(&third));
        assert_eq!(
            manager.create(&oldest, "198.51.100.13", &hello()).err(),
            Some(Fault::Authentication)
        );
        manager
            .create(&second, "198.51.100.13", &hello())
            .expect("second create");
        manager
            .create(&third, "198.51.100.14", &hello())
            .expect("third create");
        manager.shutdown();
        assert_eq!(manager.metrics().sessions_closed, 2);
    }

    #[test]
    fn global_bootstrap_rate_is_shared_across_ips() {
        let mut config = base_config();
        config.limits.max_bootstraps_per_ip = 10;
        config.limits.max_bootstraps_global = 10;
        config.limits.new_bootstraps_burst = 2;
        config.limits.new_bootstraps_per_minute = 1;
        let profile = make_profile("alice", 1, ProfileLimits::default());
        let manager = Manager::new(config, vec![profile.clone()], [1u8; 32]).expect("manager");

        manager
            .issue_bootstrap(&profile, "198.51.100.13")
            .expect("first");
        manager
            .issue_bootstrap(&profile, "198.51.100.13")
            .expect("second");
        assert_eq!(
            manager.issue_bootstrap(&profile, "198.51.100.14").err(),
            Some(Fault::Limit)
        );
        assert!(manager.metrics().limit_hits >= 1);
        manager.shutdown();
    }

    #[test]
    fn rotating_client_address_keeps_bootstrap_and_accounts_sessions() {
        let mut config = base_config();
        config.limits.max_bootstraps_per_ip = 1;
        config.limits.max_sessions_per_ip = 1;
        let profile = make_profile("alice", 1, ProfileLimits::default());
        let manager = Manager::new(config, vec![profile.clone()], [1u8; 32]).expect("manager");

        let bootstrap = manager
            .issue_bootstrap(&profile, "198.51.100.31")
            .expect("bootstrap");
        let created = manager
            .create(&bootstrap, "198.51.100.32", &hello())
            .expect("rotating egress");
        let retried = manager
            .create(&bootstrap, "198.51.100.33", &hello())
            .expect("idempotent retry from another address");
        assert_eq!(retried.token, created.token);
        assert!(Arc::ptr_eq(&retried.session, &created.session));

        manager
            .issue_bootstrap(&profile, "198.51.100.31")
            .expect("consumption released the issuance address slot");
        let second = manager
            .issue_bootstrap(&profile, "198.51.100.34")
            .expect("second bootstrap");
        assert_eq!(
            manager.create(&second, "198.51.100.32", &hello()).err(),
            Some(Fault::Limit)
        );
        manager
            .create(&second, "198.51.100.35", &hello())
            .expect("address change recovers from the per-IP quota");
        assert_eq!(manager.capacity().sessions, 2);
        manager.shutdown();
    }

    #[test]
    fn disabled_per_ip_session_limit_allows_shared_address() {
        let mut config = base_config();
        config.limits.max_sessions_per_ip = 0;
        config.limits.max_sessions_global = 8;
        config.limits.new_sessions_burst = 8;
        config.limits.new_sessions_per_minute = 600;
        let profile = make_profile("alice", 1, ProfileLimits::default());
        let manager = Manager::new(config, vec![profile.clone()], [1u8; 32]).expect("manager");

        for _ in 0..5 {
            let bootstrap = manager
                .issue_bootstrap(&profile, "198.51.100.20")
                .expect("bootstrap");
            manager
                .create(&bootstrap, "198.51.100.20", &hello())
                .expect("shared address session");
        }
        assert_eq!(manager.capacity().sessions, 5);
        manager.shutdown();
    }

    #[test]
    fn profile_session_limit_does_not_consume_global_capacity() {
        let mut config = base_config();
        config.limits.max_sessions_global = 4;
        config.limits.new_sessions_burst = 10;
        config.limits.new_sessions_per_minute = 600;
        let alice = make_profile(
            "alice",
            1,
            ProfileLimits {
                max_sessions: 1,
                ..Default::default()
            },
        );
        let bob = make_profile("bob", 2, ProfileLimits::default());
        let manager =
            Manager::new(config, vec![alice.clone(), bob.clone()], [1u8; 32]).expect("manager");

        let first = manager
            .issue_bootstrap(&alice, "198.51.100.22")
            .expect("first alice bootstrap");
        manager
            .create(&first, "198.51.100.22", &hello())
            .expect("first alice session");
        let limited = manager
            .issue_bootstrap(&alice, "198.51.100.23")
            .expect("second alice bootstrap");
        assert_eq!(
            manager.create(&limited, "198.51.100.23", &hello()).err(),
            Some(Fault::Limit)
        );
        let bob_boot = manager
            .issue_bootstrap(&bob, "198.51.100.24")
            .expect("bob bootstrap");
        manager
            .create(&bob_boot, "198.51.100.24", &hello())
            .expect("one profile limit does not block another");
        assert_eq!(manager.capacity().sessions, 2);
        manager.shutdown();
    }

    #[test]
    fn global_session_creation_rate_is_enforced() {
        let mut config = base_config();
        config.limits.new_sessions_burst = 1;
        config.limits.new_sessions_per_minute = 1;
        let profile = make_profile("alice", 1, ProfileLimits::default());
        let manager = Manager::new(config, vec![profile.clone()], [1u8; 32]).expect("manager");

        let first = manager
            .issue_bootstrap(&profile, "198.51.100.25")
            .expect("first bootstrap");
        manager
            .create(&first, "198.51.100.25", &hello())
            .expect("first session");
        let second = manager
            .issue_bootstrap(&profile, "198.51.100.26")
            .expect("second bootstrap");
        assert_eq!(
            manager.create(&second, "198.51.100.26", &hello()).err(),
            Some(Fault::Limit)
        );
        assert!(manager.metrics().limit_hits >= 1);
        manager.shutdown();
    }

    #[test]
    fn update_profiles_revokes_changed_profile_sessions_and_bootstraps() {
        let config = base_config();
        let alice = make_profile("alice", 1, ProfileLimits::default());
        let bob = make_profile("bob", 2, ProfileLimits::default());
        let manager =
            Manager::new(config, vec![alice.clone(), bob.clone()], [1u8; 32]).expect("manager");

        let used_boot = manager
            .issue_bootstrap(&alice, "198.51.100.10")
            .expect("alice bootstrap");
        let created = manager
            .create(&used_boot, "198.51.100.10", &hello())
            .expect("alice session");
        let unused_boot = manager
            .issue_bootstrap(&alice, "198.51.100.11")
            .expect("unused alice bootstrap");
        let stale = alice.clone();

        manager
            .update_profiles(vec![bob.clone()])
            .expect("update profiles");

        assert_eq!(
            manager.get(&created.token).err(),
            Some(Fault::Authentication)
        );
        assert_eq!(
            manager.create(&used_boot, "198.51.100.10", &hello()).err(),
            Some(Fault::Authentication)
        );
        assert_eq!(
            manager
                .create(&unused_boot, "198.51.100.11", &hello())
                .err(),
            Some(Fault::Authentication)
        );
        assert_eq!(
            manager.issue_bootstrap(&stale, "198.51.100.12").err(),
            Some(Fault::Authentication)
        );
        assert!(manager.match_capability(&alice.capability).is_none());
        assert!(manager.match_capability(&bob.capability).is_some());
        assert_eq!(manager.profiles().len(), 1);
        assert_eq!(manager.capacity().sessions, 0);
        assert_eq!(manager.metrics().sessions_created, 1);
        assert_eq!(manager.metrics().sessions_closed, 1);

        let bob_boot = manager
            .issue_bootstrap(&bob, "198.51.100.10")
            .expect("bob bootstrap");
        manager
            .create(&bob_boot, "198.51.100.10", &hello())
            .expect("bob session");
        manager.shutdown();
    }

    #[test]
    fn update_profiles_limit_change_revokes_stale_profile_objects() {
        let config = base_config();
        let profile_v1 = make_profile(
            "alice",
            1,
            ProfileLimits {
                max_sessions: 4,
                max_streams: 16,
                max_streams_per_session: 8,
                ..Default::default()
            },
        );
        let manager = Manager::new(config, vec![profile_v1.clone()], [1u8; 32]).expect("manager");

        let boot1 = manager
            .issue_bootstrap(&profile_v1, "198.51.100.20")
            .expect("bootstrap");
        let session1 = manager
            .create(&boot1, "198.51.100.20", &hello())
            .expect("session");
        let unused_boot = manager
            .issue_bootstrap(&profile_v1, "198.51.100.21")
            .expect("unused bootstrap");

        let mut profile_v2 = profile_v1.clone();
        profile_v2.limits.max_sessions = 1;
        manager
            .update_profiles(vec![profile_v2])
            .expect("update with reduced limit");

        assert_eq!(
            manager.get(&session1.token).err(),
            Some(Fault::Authentication)
        );
        assert_eq!(
            manager
                .create(&unused_boot, "198.51.100.21", &hello())
                .err(),
            Some(Fault::Authentication)
        );
        let active = manager.profiles()[0].clone();
        let new_boot1 = manager
            .issue_bootstrap(&active, "198.51.100.22")
            .expect("new bootstrap");
        manager
            .create(&new_boot1, "198.51.100.22", &hello())
            .expect("first session under new limit");
        let new_boot2 = manager
            .issue_bootstrap(&active, "198.51.100.23")
            .expect("second new bootstrap");
        assert_eq!(
            manager.create(&new_boot2, "198.51.100.23", &hello()).err(),
            Some(Fault::Limit)
        );
        manager.shutdown();
    }

    #[test]
    fn concurrent_stale_profile_bootstraps_never_survive_update() {
        let config = base_config();
        let alice = make_profile("alice", 1, ProfileLimits::default());
        let bob = make_profile("bob", 2, ProfileLimits::default());
        let manager =
            Manager::new(config, vec![alice.clone(), bob.clone()], [1u8; 32]).expect("manager");

        let handles: Vec<_> = (0..4u32)
            .map(|worker| {
                let manager = Arc::clone(&manager);
                let profile = alice.clone();
                std::thread::spawn(move || {
                    let mut issued = Vec::new();
                    for j in 0..8u32 {
                        let ip = format!("198.51.100.{}", 100 + worker * 8 + j);
                        if let Ok(token) = manager.issue_bootstrap(&profile, &ip) {
                            issued.push(token);
                        }
                    }
                    issued
                })
            })
            .collect();

        manager
            .update_profiles(vec![bob.clone()])
            .expect("update profiles");
        let mut issued = Vec::new();
        for handle in handles {
            issued.extend(handle.join().expect("worker"));
        }
        for token in issued {
            assert_eq!(
                manager.create(&token, "198.51.100.200", &hello()).err(),
                Some(Fault::Authentication)
            );
        }
        assert_eq!(
            manager.issue_bootstrap(&alice, "198.51.100.9").err(),
            Some(Fault::Authentication)
        );
        manager.shutdown();
    }

    #[test]
    fn sweep_expires_tombstones_and_idle_sessions() {
        let config = base_config();
        let profile = make_profile("alice", 1, ProfileLimits::default());
        let manager = Manager::new(config, vec![profile.clone()], [3u8; 32]).expect("manager");

        let bootstrap = manager
            .issue_bootstrap(&profile, "198.51.100.40")
            .expect("bootstrap");
        let created = manager
            .create(&bootstrap, "198.51.100.40", &hello())
            .expect("session");
        manager.sweep();
        assert!(manager.get(&created.token).is_ok());
        manager.close_token(&created.token).expect("close");
        let hash = token_hash(&created.token).expect("hash");
        let past = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .expect("uptime");
        {
            let mut st = manager.lock_state();
            let expires = st.closed_tokens.get_mut(&hash).expect("tombstone");
            *expires = past;
        }
        manager.sweep();
        assert_eq!(
            manager.close_token(&created.token).err(),
            Some(Fault::Authentication)
        );
        manager.shutdown();

        let mut idle_config = base_config();
        idle_config.timeouts.reconnect_grace = "0s".to_owned();
        let idle_manager =
            Manager::new(idle_config, vec![profile.clone()], [4u8; 32]).expect("idle manager");
        let idle_boot = idle_manager
            .issue_bootstrap(&profile, "198.51.100.41")
            .expect("bootstrap");
        let idle_created = idle_manager
            .create(&idle_boot, "198.51.100.41", &hello())
            .expect("session");
        let _ = idle_manager.tokens().issue(Kind::Session).expect("token");
        idle_manager.sweep();
        assert_eq!(
            idle_manager.get(&idle_created.token).err(),
            Some(Fault::Authentication)
        );
        assert_eq!(idle_manager.capacity().sessions, 0);
        idle_manager.shutdown();
    }

    #[test]
    fn manager_new_rejects_impossible_global_budget() {
        let mut config = base_config();
        config.limits.max_sessions_global = 100;
        config.limits.max_streams_per_session = 128;
        config.limits.max_pending_global = 1_000_000;
        config.limits.max_pending_items_global = 250_000;
        let profile = make_profile("alice", 1, ProfileLimits::default());
        assert!(Manager::new(config, vec![profile], [1u8; 32]).is_err());
    }

    #[test]
    fn budget_accounting_rates_streams_traffic_and_global_reservations() {
        let mut config = base_config();
        config.limits.max_sessions_global = 2;
        config.limits.max_streams_per_session = 1;
        config.limits.max_pending_per_session = 200_000;
        config.limits.max_pending_items_per_session = 100;
        config.limits.max_pending_global = 1_000_000;
        config.limits.max_pending_items_global = 1000;
        config.limits.max_streams_global = 4;
        config.limits.max_backend_dials_in_flight = 2;
        config.limits.new_streams_burst = 10;
        config.limits.new_streams_per_minute = 600;
        let alice = make_profile(
            "alice",
            1,
            ProfileLimits {
                max_streams: 1,
                max_backend_dials_in_flight: 1,
                ..Default::default()
            },
        );
        let bob = make_profile("bob", 2, ProfileLimits::default());
        let manager =
            Manager::new(config, vec![alice.clone(), bob.clone()], [5u8; 32]).expect("manager");
        let budget_a = ManagerBudget {
            manager: Arc::downgrade(&manager),
            profile: alice.clone(),
            quota: Arc::clone(&manager.quota),
        };
        let budget_b = ManagerBudget {
            manager: Arc::downgrade(&manager),
            profile: bob.clone(),
            quota: Arc::clone(&manager.quota),
        };

        assert!(budget_a.acquire_stream(&alice));
        assert!(!budget_a.acquire_stream(&alice));
        budget_a.stream_rejected();
        assert!(budget_b.acquire_stream(&bob));
        assert!(!budget_b.acquire_stream(&bob));
        budget_b.stream_rejected();
        let capacity = manager.capacity();
        assert_eq!(capacity.streams, 2);
        assert_eq!(capacity.backend_dials_in_flight, 2);
        assert_eq!(manager.metrics().streams_opened, 2);
        assert_eq!(manager.metrics().streams_rejected, 2);
        assert_eq!(manager.metrics().limit_hits, 2);

        budget_a.traffic(100, 40);
        budget_b.traffic(5, 7);
        assert_eq!(manager.metrics().bytes_up, 105);
        assert_eq!(manager.metrics().bytes_down, 47);

        budget_a.dial_finished(false);
        assert_eq!(manager.capacity().backend_dials_in_flight, 1);
        assert_eq!(manager.metrics().backend_dial_failures, 1);
        budget_b.dial_finished(true);
        assert_eq!(manager.capacity().backend_dials_in_flight, 0);
        assert_eq!(manager.metrics().backend_dial_failures, 1);

        budget_a.stream_finished(&alice);
        budget_b.stream_finished(&bob);
        assert_eq!(manager.capacity().streams, 0);

        // Control reserve: 16 + 1*3 = 19 items * 268 = 5092 bytes per session.
        // For two sessions data limits are 1_000_000 - 10_184 = 989_816 bytes
        // and 1000 - 38 = 962 items.
        assert!(!budget_a.change_pending(0, 963));
        assert!(budget_a.change_pending(0, 962));
        assert_eq!(manager.capacity().pending_items, 962);
        assert!(!budget_a.change_pending(0, 1));
        assert!(budget_a.change_pending(0, -962));
        assert_eq!(manager.capacity().pending_items, 0);

        assert!(!budget_a.change_pending(989_817, 0));
        assert!(budget_b.change_pending(989_816, 0));
        assert_eq!(manager.capacity().pending_bytes, 989_816);
        assert!(!budget_a.change_pending(1, 0));
        assert!(budget_b.change_pending(-989_816, 0));
        assert_eq!(manager.capacity().pending_bytes, 0);
        assert_eq!(manager.capacity().pending_items, 0);
        assert_eq!(manager.metrics().limit_hits, 6);
        manager.shutdown();
    }

    #[test]
    fn worker_expires_bootstrap_without_sweep() {
        let mut config = base_config();
        config.limits.max_bootstraps_per_ip = 1;
        config.timeouts.bootstrap_lifetime = "20ms".to_owned();
        let profile = make_profile("alice", 1, ProfileLimits::default());
        let manager = Manager::new(config, vec![profile.clone()], [11u8; 32]).expect("manager");

        let bootstrap = manager
            .issue_bootstrap(&profile, "198.51.100.60")
            .expect("bootstrap");
        wait_for_state(&manager, |st| {
            st.bootstraps.is_empty() && st.bootstraps_per_ip.is_empty()
        });
        assert!(!manager.has_bootstrap(&bootstrap));
        assert_eq!(
            manager.create(&bootstrap, "198.51.100.60", &hello()).err(),
            Some(Fault::Authentication)
        );
        manager
            .issue_bootstrap(&profile, "198.51.100.60")
            .expect("worker released the per-IP slot");
        manager.shutdown();
    }

    #[test]
    fn worker_closes_idle_session_without_sweep() {
        let mut config = base_config();
        config.timeouts.bootstrap_lifetime = "1m".to_owned();
        config.timeouts.reconnect_grace = "20ms".to_owned();
        let profile = make_profile("alice", 1, ProfileLimits::default());
        let manager = Manager::new(config, vec![profile.clone()], [12u8; 32]).expect("manager");

        let bootstrap = manager
            .issue_bootstrap(&profile, "198.51.100.61")
            .expect("bootstrap");
        let created = manager
            .create(&bootstrap, "198.51.100.61", &hello())
            .expect("session");
        wait_for_state(&manager, |st| st.sessions.is_empty());
        assert_eq!(
            manager.get(&created.token).err(),
            Some(Fault::Authentication)
        );
        assert!(!manager.has_bootstrap(&bootstrap));
        assert_eq!(manager.capacity().sessions, 0);
        assert_eq!(manager.metrics().sessions_closed, 1);
        manager
            .close_token(&created.token)
            .expect("closed session stays tombstoned");
        manager.shutdown();
    }

    #[test]
    fn global_pending_control_reservation_uses_full_global_limit() {
        let mut config = base_config();
        config.limits.max_sessions_global = 2;
        config.limits.max_streams_per_session = 1;
        config.limits.max_pending_per_session = 200_000;
        config.limits.max_pending_items_per_session = 100;
        config.limits.max_pending_global = 1_000_000;
        config.limits.max_pending_items_global = 1000;
        let profile = make_profile("alice", 1, ProfileLimits::default());
        let manager = Manager::new(config, vec![profile.clone()], [21u8; 32]).expect("manager");
        let budget = ManagerBudget {
            manager: Arc::downgrade(&manager),
            profile: profile.clone(),
            quota: Arc::clone(&manager.quota),
        };

        // Для данных резерв управления двух сессий вычитается: 1000 - 2*19 = 962
        // элемента и 1_000_000 - 2*5092 = 989_816 байт.
        assert!(!budget.change_pending(0, 963));
        assert!(budget.change_pending_control(0, 963));
        assert_eq!(manager.capacity().pending_items, 963);
        assert!(budget.change_pending_control(0, 37));
        assert_eq!(manager.capacity().pending_items, 1000);
        assert!(!budget.change_pending_control(0, 1));
        assert!(!budget.change_pending(0, 1));
        assert!(budget.change_pending(0, -1000));
        assert_eq!(manager.capacity().pending_items, 0);

        assert!(!budget.change_pending(990_000, 0));
        assert!(budget.change_pending_control(990_000, 0));
        assert_eq!(manager.capacity().pending_bytes, 990_000);
        assert!(budget.change_pending_control(10_000, 0));
        assert_eq!(manager.capacity().pending_bytes, 1_000_000);
        assert!(!budget.change_pending_control(1, 0));
        assert!(budget.change_pending(-1_000_000, 0));
        assert_eq!(manager.capacity().pending_bytes, 0);

        assert!(budget.change_pending(989_816, 0));
        assert_eq!(manager.capacity().pending_bytes, 989_816);
        assert!(budget.change_pending(-989_816, 0));
        assert_eq!(manager.metrics().limit_hits, 5);
        assert_eq!(manager.metrics().streams_rejected, 0);
        manager.shutdown();
        assert_eq!(manager.capacity().pending_bytes, 0);
        assert_eq!(manager.capacity().pending_items, 0);
    }

    #[test]
    fn per_session_stream_cap_rejection_is_counted_once() {
        let (listener, backend) = loopback_backend();
        let config = base_config();
        let profile = make_profile_at(
            "alice",
            1,
            &backend,
            ProfileLimits {
                max_streams: 4,
                max_streams_per_session: 1,
                ..Default::default()
            },
        );
        let manager = Manager::new(config, vec![profile.clone()], [22u8; 32]).expect("manager");
        let bootstrap = manager
            .issue_bootstrap(&profile, "198.51.100.71")
            .expect("bootstrap");
        let created = manager
            .create(&bootstrap, "198.51.100.71", &hello())
            .expect("create");

        let mut batch = frame::encode(frame::OPEN, 1, &[]);
        batch.extend_from_slice(&frame::encode(frame::OPEN, 2, &[]));
        assert_eq!(created.session.process_up(0, 1, &batch), Ok(1));
        let metrics = manager.metrics();
        assert_eq!(metrics.streams_opened, 1);
        assert_eq!(metrics.streams_rejected, 1);
        assert_eq!(metrics.limit_hits, 1);
        assert_eq!(manager.capacity().streams, 1);

        let (body, cursor, closed) = created.session.poll(0, 0).expect("poll close");
        assert!(!closed);
        assert_eq!(cursor, 1);
        let frames = frame::parse_all(&body, 1024 * 1024).expect("frames");
        assert_eq!(
            frames
                .iter()
                .filter(|entry| entry.kind == frame::CLOSE && entry.stream_id == 2)
                .count(),
            1
        );

        manager.shutdown();
        assert_eq!(manager.capacity().streams, 0);
        assert_eq!(manager.metrics().streams_rejected, 1);
        drop(listener);
    }

    #[test]
    fn acquire_stream_rejection_is_counted_once_via_session_callback() {
        let (listener, backend) = loopback_backend();
        let mut config = base_config();
        config.limits.max_streams_global = 2;
        config.limits.max_streams_per_session = 2;
        let profile = make_profile_at(
            "alice",
            1,
            &backend,
            ProfileLimits {
                max_streams: 2,
                max_streams_per_session: 2,
                ..Default::default()
            },
        );
        let manager = Manager::new(config, vec![profile.clone()], [23u8; 32]).expect("manager");
        let boot_a = manager
            .issue_bootstrap(&profile, "198.51.100.72")
            .expect("bootstrap a");
        let session_a = manager
            .create(&boot_a, "198.51.100.72", &hello())
            .expect("session a")
            .session;
        let boot_b = manager
            .issue_bootstrap(&profile, "198.51.100.73")
            .expect("bootstrap b");
        let session_b = manager
            .create(&boot_b, "198.51.100.73", &hello())
            .expect("session b")
            .session;
        assert_eq!(
            session_a.process_up(0, 1, &frame::encode(frame::OPEN, 1, &[])),
            Ok(1)
        );
        assert_eq!(
            session_b.process_up(0, 1, &frame::encode(frame::OPEN, 1, &[])),
            Ok(1)
        );
        let second = frame::encode(frame::OPEN, 2, &[]);
        assert_eq!(session_a.process_up(0, 2, &second), Ok(2));

        let metrics = manager.metrics();
        assert_eq!(metrics.streams_opened, 2);
        assert_eq!(metrics.streams_rejected, 1);
        assert_eq!(metrics.limit_hits, 1);
        assert_eq!(manager.capacity().streams, 2);
        let (body, cursor, closed) = session_a.poll(0, 0).expect("poll close");
        assert!(!closed);
        assert_eq!(cursor, 1);
        let frames = frame::parse_all(&body, 1024 * 1024).expect("frames");
        assert_eq!(
            frames
                .iter()
                .filter(|entry| entry.kind == frame::CLOSE && entry.stream_id == 2)
                .count(),
            1
        );

        manager.shutdown();
        assert_eq!(manager.capacity().streams, 0);
        assert_eq!(manager.metrics().streams_rejected, 1);
        drop(listener);
    }

    #[test]
    fn worker_does_not_retain_manager_when_dropped_without_shutdown() {
        let config = base_config();
        let profile = make_profile("alice", 1, ProfileLimits::default());
        let manager = Manager::new(config, vec![profile], [13u8; 32]).expect("manager");
        let weak = Arc::downgrade(&manager);
        drop(manager);
        for _ in 0..100_000 {
            if weak.upgrade().is_none() {
                break;
            }
            std::thread::yield_now();
        }
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn quota_release_notifies_other_session_waiters() {
        let mut config = base_config();
        config.limits.max_sessions_global = 2;
        config.limits.max_streams_per_session = 1;
        config.limits.max_pending_per_session = 200_000;
        config.limits.max_pending_items_per_session = 100;
        config.limits.max_pending_global = 1_000_000;
        config.limits.max_pending_items_global = 1000;
        let profile = make_profile("alice", 1, ProfileLimits::default());
        let manager = Manager::new(config, vec![profile.clone()], [31u8; 32]).expect("manager");
        let budget_a = ManagerBudget {
            manager: Arc::downgrade(&manager),
            profile: profile.clone(),
            quota: Arc::clone(&manager.quota),
        };
        let budget_b = ManagerBudget {
            manager: Arc::downgrade(&manager),
            profile,
            quota: Arc::clone(&manager.quota),
        };

        let generation = budget_a.quota_generation();
        assert!(budget_b.change_pending(0, 1));
        assert_eq!(
            budget_a.quota_generation(),
            generation,
            "positive reservation is not a release"
        );

        let seen = budget_a.quota_generation();
        let waiter_quota = Arc::clone(&budget_a.quota);
        let handle = thread::spawn(move || {
            waiter_quota.wait_change(seen, Instant::now() + Duration::from_secs(5))
        });
        assert!(budget_b.change_pending(0, -1));
        assert!(handle.join().expect("quota waiter"));
        assert_ne!(budget_a.quota_generation(), seen);

        let before_wake = budget_a.quota_generation();
        budget_a.wake_quota_waiters();
        assert_ne!(budget_a.quota_generation(), before_wake);
        manager.shutdown();
    }

    #[test]
    fn downlink_global_three_quarter_cap_reserves_quarter_for_uplink_and_unblocks_on_release() {
        let mut config = base_config();
        config.limits.max_sessions_global = 2;
        config.limits.max_streams_per_session = 4;
        config.limits.max_pending_per_session = 4 * 1024 * 1024;
        config.limits.max_pending_items_per_session = 1024;
        config.limits.max_pending_global = 16 * 1024 * 1024;
        config.limits.max_pending_items_global = 4096;
        let profile = make_profile("alice", 1, ProfileLimits::default());
        let manager = Manager::new(config, vec![profile.clone()], [37u8; 32]).expect("manager");
        let budget = ManagerBudget {
            manager: Arc::downgrade(&manager),
            profile,
            quota: Arc::clone(&manager.quota),
        };

        let (dl_cost, dl_items) = budget.downlink_pending_available();
        assert!(dl_cost > 0 && dl_items > 1);
        // Заполняем 3/4 глобального бюджета данных почти до упора (оставляя 512 байт).
        let fill = (dl_cost - 512) as i64;
        assert!(budget.change_pending_downlink(fill, 1));
        assert_eq!(budget.downlink_pending_available().0, 512);
        // Запрос сверх оставшихся 512 байт downlink отклонён, но 512 байт проходят.
        assert!(!budget.change_pending_downlink(513, 1));
        assert!(budget.change_pending_downlink(512, 1));
        assert_eq!(budget.downlink_pending_available().0, 0);
        // При исчерпанной 3/4-квоте downlink отправка (uplink) всё равно получает свою четверть.
        assert!(budget.change_pending(4096, 1));
        // После освобождения downlink-квоты ожидание пробуждается и остаток снова доступен.
        let seen = budget.quota_generation();
        assert!(budget.change_pending(-fill, -1));
        assert_ne!(budget.quota_generation(), seen);
        assert!(budget.downlink_pending_available().0 >= 4096);
        assert!(budget.change_pending(-512 - 4096, -2));
        manager.shutdown();
    }
}
