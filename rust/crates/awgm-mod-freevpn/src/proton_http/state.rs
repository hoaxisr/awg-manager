//! Состояние потока ProtonVPN в памяти: занятость, ошибки, наблюдение за туннелями.

use super::*;

/// Одноразовые токены, выданные `/auth/v4/refresh`, но не попавшие на диск из-за сбоя записи.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct UnsavedProtonTokens {
    pub public_key: String,
    pub uid: String,
    pub access_token: String,
    pub refresh_token: String,
}

impl Drop for UnsavedProtonTokens {
    fn drop(&mut self) {
        self.public_key.zeroize();
        self.uid.zeroize();
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}

/// Наблюдаемое состояние ProtonVPN в памяти (не хранится в `AWGM_DATA_FILE`).
pub(crate) struct ProtonRuntime {
    inner: Mutex<ProtonRuntimeInner>,
    now_fn: Arc<dyn Fn() -> i64 + Send + Sync>,
    custom_clock: bool,
    worker_tx: watch::Sender<(u64, bool)>,
    core_write_tx: watch::Sender<bool>,
}

/// Отказ продления: код состояния, текст и код самой причины (пусто — её нет или она в тексте).
#[derive(Clone, Default)]
pub(crate) struct RenewError {
    pub(crate) code: &'static str,
    pub(crate) text: String,
    pub(crate) cause: &'static str,
}

impl RenewError {
    pub(super) fn renew(why: &FreeVpnError) -> Self {
        Self { code: PROTON_ERR_RENEW_FAILED, text: format!("Продление ключа не удалось: {why}"), cause: why.code() }
    }

    /// Сертификат уже продлён, не пришёл только список.
    pub(super) fn servers(why: &FreeVpnError) -> Self {
        let text = format!("Ключ продлён, список серверов обновить не удалось: {why}");
        Self { code: PROTON_ERR_SERVERS_REFRESH_FAILED, text, cause: why.code() }
    }
}

struct ProtonRuntimeInner {
    proton_error: RenewError,
    proton_move_error: String,
    proton_move_error_code: String,
    no_auto: bool,
    servers_refresh_pending: bool,
    tried_renew_key: String,
    tried_move_reason: Option<u64>,
    reason_seq: u64,
    moving: bool,
    core_write_in_flight: bool,
    failed_move_at: Option<Instant>,
    down_tunnels: BTreeSet<String>,
    /// Туннели, какими их застал последний `tunnel.changed`.
    seen: BTreeMap<String, Tunnel>,
    proton_tunnel_ids: BTreeSet<String>,
    wake_tx: Option<mpsc::UnboundedSender<()>>,
    unsaved_tokens: Option<UnsavedProtonTokens>,
}

/// Туннель без счётчиков и хода проверки: из неё важно только, лежит ли он.
fn settled(t: &Tunnel) -> Tunnel {
    let mut t = t.clone();
    (t.handshake, t.rx, t.tx) = (None, 0, 0);
    (t.check.fails, t.check.failing_since, t.check.last) = (0, None, None);
    if t.check.state != CheckState::Down {
        t.check.state = CheckState::Ok;
    }
    t
}

pub(super) struct MoveGuard<'a>(&'a ProtonRuntime);

impl Drop for MoveGuard<'_> {
    fn drop(&mut self) {
        self.0.lock().moving = false;
    }
}

/// Страж занятости на время записи туннеля ProtonVPN в ядро (вне `op_lock`).
pub(crate) struct ProtonCoreWriteGuard<'a>(&'a ProtonRuntime);

impl Drop for ProtonCoreWriteGuard<'_> {
    fn drop(&mut self) {
        let mut g = self.0.lock();
        g.core_write_in_flight = false;
        let _ = self.0.core_write_tx.send(false);
    }
}

impl ProtonRuntime {
    pub(crate) fn new(
        now_fn: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
        worker_tx: Option<watch::Sender<(u64, bool)>>,
    ) -> Self {
        let custom_clock = now_fn.is_some();
        let clock = now_fn.unwrap_or_else(|| {
            Arc::new(|| {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0)
            })
        });
        let worker_tx = worker_tx.unwrap_or_else(|| watch::channel((0, false)).0);
        let (core_write_tx, _) = watch::channel(false);
        Self {
            inner: Mutex::new(ProtonRuntimeInner {
                proton_error: RenewError::default(),
                proton_move_error: String::new(),
                proton_move_error_code: String::new(),
                no_auto: false,
                servers_refresh_pending: false,
                tried_renew_key: String::new(),
                tried_move_reason: None,
                reason_seq: 0,
                moving: false,
                core_write_in_flight: false,
                failed_move_at: None,
                down_tunnels: BTreeSet::new(),
                seen: BTreeMap::new(),
                proton_tunnel_ids: BTreeSet::new(),
                wake_tx: None,
                unsaved_tokens: None,
            }),
            now_fn: clock,
            custom_clock,
            worker_tx,
            core_write_tx,
        }
    }

    fn lock(&self) -> MutexGuard<'_, ProtonRuntimeInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn now_unix(&self) -> i64 {
        (self.now_fn)()
    }

    pub(crate) fn uses_custom_clock(&self) -> bool {
        self.custom_clock
    }

    pub(crate) fn set_wake_tx(&self, tx: Option<mpsc::UnboundedSender<()>>) {
        self.lock().wake_tx = tx;
    }

    pub(crate) fn errors(&self) -> (RenewError, String, String) {
        let g = self.lock();
        (
            g.proton_error.clone(),
            g.proton_move_error_code.clone(),
            g.proton_move_error.clone(),
        )
    }

    pub(crate) fn note_proton_tunnel(&self, tunnel_id: &str) {
        let tid = tunnel_id.trim();
        if !tid.is_empty() {
            self.lock().proton_tunnel_ids.insert(tid.to_owned());
        }
    }

    pub(crate) fn remove_observed_proton_tunnel(&self, tunnel_id: &str) -> bool {
        let tid = tunnel_id.trim();
        if tid.is_empty() {
            return false;
        }
        let mut g = self.lock();
        g.down_tunnels.remove(tid);
        g.seen.remove(tid);
        g.proton_tunnel_ids.remove(tid)
    }

    pub(super) fn set_servers_refresh_pending(&self, pending: bool) {
        self.lock().servers_refresh_pending = pending;
    }

    pub(super) fn is_servers_refresh_pending(&self) -> bool {
        self.lock().servers_refresh_pending
    }

    pub(super) fn clear_proton_error_only(&self) {
        let mut g = self.lock();
        g.proton_error = RenewError::default();
    }

    pub(super) fn clear_clock_hint_if_set(&self) -> bool {
        let mut g = self.lock();
        if g.proton_error.code == PROTON_ERR_CLOCK_SKEW {
            g.proton_error = RenewError::default();
            true
        } else {
            false
        }
    }

    pub(crate) fn wake(&self) {
        let tx = self.lock().wake_tx.clone();
        if let Some(tx) = tx {
            let _ = tx.send(());
        }
    }

    /// Фиксирует целевую внешнюю причину повторить неудавшееся продление или перевод и будит
    /// фоновую задачу.
    pub(crate) fn note_reason_and_wake(&self) {
        let tx = {
            let mut g = self.lock();
            g.reason_seq = g.reason_seq.wrapping_add(1);
            g.wake_tx.clone()
        };
        if let Some(tx) = tx {
            let _ = tx.send(());
        }
    }

    pub(super) fn mark_worker_busy(&self, busy: bool) {
        self.worker_tx.send_modify(|s| s.1 = busy);
    }

    pub(super) fn mark_worker_pass_done(&self) {
        self.worker_tx.send_modify(|s| {
            s.0 = s.0.saturating_add(1);
            s.1 = false;
        });
    }

    pub(super) fn reason_seq(&self) -> u64 {
        self.lock().reason_seq
    }

    pub(super) fn is_no_auto(&self) -> bool {
        self.lock().no_auto
    }

    pub(super) fn set_no_auto(&self, text: String, cause: &'static str) {
        let mut g = self.lock();
        g.no_auto = true;
        g.proton_error = RenewError { code: PROTON_ERR_NEED_KEY, text, cause };
        g.tried_renew_key.clear();
    }

    pub(super) fn clear_no_auto(&self) {
        self.lock().no_auto = false;
    }

    pub(super) fn clear_renew_error(&self, tried_key: String) {
        let mut g = self.lock();
        g.proton_error = RenewError::default();
        g.tried_renew_key = tried_key;
    }

    pub(super) fn set_renew_error(&self, tried_key: String, error: RenewError) {
        let mut g = self.lock();
        g.proton_error = error;
        g.tried_renew_key = tried_key;
    }

    pub(super) fn mark_renew_tried(&self, tried_key: String) {
        self.lock().tried_renew_key = tried_key;
    }

    pub(super) fn clear_tried_renew_key(&self) {
        self.lock().tried_renew_key.clear();
    }

    pub(super) fn should_skip_renew(&self, why: &str) -> bool {
        self.lock().tried_renew_key == why
    }

    pub(super) fn begin_move(&self) -> MoveGuard<'_> {
        self.lock().moving = true;
        MoveGuard(self)
    }

    pub(crate) fn core_write_rx(&self) -> watch::Receiver<bool> {
        self.core_write_tx.subscribe()
    }

    pub(crate) fn is_core_write_in_flight(&self) -> bool {
        self.lock().core_write_in_flight
    }

    pub(crate) fn begin_core_write(&self) -> Result<ProtonCoreWriteGuard<'_>, FreeVpnError> {
        let mut g = self.lock();
        if g.core_write_in_flight {
            return Err(FreeVpnError::Conflict(PROTON_CORE_WRITE_BUSY.to_owned()));
        }
        g.core_write_in_flight = true;
        let _ = self.core_write_tx.send(true);
        Ok(ProtonCoreWriteGuard(self))
    }

    pub(super) fn mark_failed_put(&self) {
        self.lock().failed_move_at = Some(Instant::now());
    }

    pub(super) fn mark_tunnel_down(&self, id: &str) {
        self.lock().down_tunnels.insert(id.to_owned());
    }

    pub(super) fn clear_move_error(&self) {
        let mut g = self.lock();
        g.proton_move_error.clear();
        g.proton_move_error_code.clear();
        g.tried_move_reason = None;
        g.failed_move_at = None;
    }

    pub(super) fn set_move_error(&self, reason: Option<u64>, code: impl Into<String>, msg: String) {
        let mut g = self.lock();
        g.proton_move_error = msg;
        g.proton_move_error_code = code.into();
        g.tried_move_reason = reason;
    }

    pub(super) fn should_skip_move(&self, reason: u64) -> bool {
        self.lock().tried_move_reason == Some(reason)
    }

    pub(crate) fn set_unsaved_tokens(&self, tokens: UnsavedProtonTokens) {
        self.lock().unsaved_tokens = Some(tokens);
    }

    pub(crate) fn unsaved_tokens(&self) -> Option<UnsavedProtonTokens> {
        self.lock().unsaved_tokens.clone()
    }

    pub(crate) fn clear_unsaved_tokens_if_eq(&self, expected: &UnsavedProtonTokens) {
        let mut g = self.lock();
        if g.unsaved_tokens.as_ref() == Some(expected) {
            g.unsaved_tokens = None;
        }
    }

    pub(crate) fn clear_unsaved_tokens(&self) {
        self.lock().unsaved_tokens = None;
    }

    pub(crate) fn apply_unsaved_tokens(&self, data: &mut ModuleData) {
        let g = self.lock();
        if let Some(tokens) = &g.unsaved_tokens {
            apply_tokens_overlay(data, tokens);
        }
    }

    /// Проверяет, нужно ли вообще опрашивать ядро по `IfaceChanged`: при спокойном состоянии
    /// (нет `oldKeys`, нет `protonError`, `certRefreshUnix` в будущем, `needKey`/`no_auto` сняты)
    /// событие отбрасывается без `GET /tunnels` и `GET /ndms/interfaces`.
    pub(crate) fn needs_iface_retry_check(&self, data: &ModuleData) -> bool {
        let Some(p) = data.proton.as_ref() else {
            return false;
        };
        let now = self.now_unix();
        let g = self.lock();
        !p.old_keys.is_empty()
            || (p.source == ProtonSource::Free
                && p.has_session()
                && p.need_key.is_empty()
                && !g.no_auto
                && (!g.proton_error.code.is_empty()
                    || g.servers_refresh_pending
                    || p.needs_cert_refresh(now)
                    || p.needs_initial_servers()))
    }

    /// Обновляет память выключенных туннелей и наблюдаемых туннелей ProtonVPN из снимка.
    pub(crate) fn observe_tunnels(&self, snapshot: &SnapshotDir) {
        let mut g = self.lock();
        g.proton_tunnel_ids = snapshot
            .tunnels()
            .iter()
            .filter(|t| t.is_proton)
            .map(|t| t.id.clone())
            .collect();
        g.seen = snapshot.raw_tunnels().iter().map(|t| (t.id.to_string(), settled(t))).collect();
        for t in snapshot.tunnels() {
            if !t.running {
                g.down_tunnels.insert(t.id.clone());
            } else {
                g.down_tunnels.remove(&t.id);
            }
        }
    }

    /// Обновляет состояние туннелей и решает, является ли пакет `tunnel.changed` целевой причиной
    /// повторить продление/перевод:
    /// - выключенный туннель (`!running`) не даёт причину, а фиксируется для будущего `down -> up`;
    /// - эхо собственного неудачного `PUT` в пределах `PROTON_FAILED_PUT_ECHO` гасится, если
    ///   туннель не прошёл `down -> up`;
    /// - ядро шлёт его и на каждую серию провалов проверки: туннель, который лежит, как лежал, причины
    ///   не даёт — иначе повторы шли бы по времени.
    pub(crate) fn observe_tunnels_and_check_retry(
        &self,
        changed_ids: &BTreeSet<String>,
        data: &ModuleData,
        snapshot: &SnapshotDir,
    ) -> bool {
        let mut g = self.lock();
        g.proton_tunnel_ids = snapshot
            .tunnels()
            .iter()
            .filter(|t| t.is_proton)
            .map(|t| t.id.clone())
            .collect();
        let echo = g.moving
            || g.failed_move_at
                .is_some_and(|t| t.elapsed() < PROTON_FAILED_PUT_ECHO);
        for t in snapshot.tunnels() {
            if !changed_ids.contains(&t.id) {
                if !t.running {
                    g.down_tunnels.insert(t.id.clone());
                } else {
                    g.down_tunnels.remove(&t.id);
                }
            }
        }
        let mut wake = false;
        for id in changed_ids {
            let tid = id.trim();
            if tid.is_empty() {
                continue;
            }
            let mut found = snapshot.tunnels().iter().zip(snapshot.raw_tunnels());
            let Some((tun, raw)) = found.find(|(t, _)| t.id == tid) else {
                continue;
            };
            let now = settled(raw);
            let changed = g.seen.insert(tid.to_owned(), now.clone()).is_none_or(|mut was| {
                if now.check.state == CheckState::Down {
                    was.check.state = CheckState::Down;
                }
                was != now
            });
            if !tun.running {
                g.down_tunnels.insert(tid.to_owned());
                continue;
            }
            let came_up = g.down_tunnels.remove(tid);
            if (changed || came_up)
                && is_proton_retry_tunnel(tid, data, snapshot)
                && !(tun.is_proton && echo && !came_up)
            {
                wake = true;
            }
        }
        wake
    }

    pub(super) fn echo_suppresses_tunnel(&self, tunnel_id: &str) -> bool {
        let g = self.lock();
        let echo = g.moving
            || g.failed_move_at
                .is_some_and(|t| t.elapsed() < PROTON_FAILED_PUT_ECHO);
        echo && !g.down_tunnels.contains(tunnel_id)
    }

    pub(super) fn clear_all(&self) {
        let mut g = self.lock();
        g.proton_error = RenewError::default();
        g.proton_move_error.clear();
        g.proton_move_error_code.clear();
        g.no_auto = false;
        g.servers_refresh_pending = false;
        g.tried_renew_key.clear();
        g.tried_move_reason = None;
        g.failed_move_at = None;
        g.proton_tunnel_ids.clear();
        g.unsaved_tokens = None;
    }
}

pub(crate) fn apply_tokens_overlay(data: &mut ModuleData, tokens: &UnsavedProtonTokens) {
    if let Some(cur) = data.proton.as_mut()
        && cur.public_key == tokens.public_key
        && cur.secrets.uid == tokens.uid
    {
        cur.secrets.access_token = tokens.access_token.clone();
        cur.secrets.refresh_token = tokens.refresh_token.clone();
    }
}
