//! Единый асинхронный рабочий путь ProtonVPN поверх [`crate::fetch::FetchClient`],
//! `awgm-store` и `awgm_proto::Core`:
//! - официальный гостевой поток `https://vpn-api.proton.me` (`sessions` → `credentialless` → `certificate` → `logicals`);
//! - `Mode: "persistent"`, `Duration: "10080 min"`, `Renew: true` для уже зарегистрированного ключа;
//! - немедленная запись токенов после `/auth/v4/refresh` (с 4 с доведением при остановке и
//!   удержанием новых токенов в памяти при сбое диска) и срока сертификата до списка серверов;
//! - смена ключа без удаления собственных туннелей (`oldKeys` + `PUT /tunnels/{id}`);
//! - автопродление по `timerfd` (`CLOCK_REALTIME`, `TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET`)
//!   и целевым событиям (маршрут / WAN и туннели ProtonVPN) без таймерных повторов и опроса.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use awgm_proto::check::CheckState;
use awgm_proto::log;
use awgm_proto::tunnel::{Tunnel, WanRef};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use zeroize::Zeroize;

use crate::api::{Route, St, effective_warp_route, ensure_not_getting_warp};
use crate::data::{ModuleData, Place};
use crate::error::FreeVpnError;
use crate::fetch::{FetchClient, FetchError, FetchRequest};
use crate::proton::{
    PROTON_CERT_DURATION, PROTON_TUNNEL_IPV4, ParsedLogicals, ProtonAccount, ProtonApiError,
    ProtonApplyRequest, ProtonImportRequest, ProtonSecrets, ProtonServer, ProtonSource,
    PublicProtonAccount, apply_cert_times, check_owned_proton_target,
    check_proton_key_free_for_delete, check_proton_key_moveable, generate_proton_keys,
    merge_proton_servers, parse_import_confs, proton_cert_public_pem, proton_key_owners,
    proton_used_servers, stream_parse_free_servers,
};
use crate::runtime::{self, CoreWriteError, SnapshotDir, TunnelCreateSpec};
use crate::warp::{self, ApplyResult, BeforeWrite, TargetMode, TunnelRef};
use crate::warp_http::random_secret_bytes;

/// Официальный API ProtonVPN.
pub const PROTON_API_BASE: &str = "https://vpn-api.proton.me";
/// Заголовок `x-pm-appversion`, без которого API Proton отвечает 422.
pub const PROTON_APP_VERSION: &str = "android-vpn@5.22.38.0";
/// Заголовок `user-agent` клиента API Proton.
pub const PROTON_USER_AGENT: &str = "AWGM/3.0.0";

const PROTON_ACCEPT: &str = "application/vnd.protonmail.v1+json";
/// Предел тела и срок для коротких управляющих вызовов API Proton.
pub const PROTON_CTRL_MAX_BYTES: u64 = 4 << 20;
pub const PROTON_CTRL_TIMEOUT_SEC: u64 = 30;
/// Предел тела и срок для каталога `/vpn/v1/logicals` (8 МиБ для роутеров со 128 МБ ОЗУ).
pub const PROTON_LOGICALS_MAX_BYTES: u64 = 8 << 20;
pub const PROTON_LOGICALS_TIMEOUT_SEC: u64 = 60;
/// Время на завершение уже отправленного `/auth/v4/refresh` при остановке модуля
/// (меньше 5 с таймаута остановки ядра, чтобы успеть записать одноразовый токен на диск).
pub const PROTON_REFRESH_STOP_GRACE: Duration = Duration::from_secs(4);
/// Окно подавления собственного эха после неудачного `PUT /tunnels/{id}` (как `protonEcho` в 2.x).
pub const PROTON_FAILED_PUT_ECHO: Duration = Duration::from_secs(30);

/// v2 не отдаёт `Status` и `Load` логического сервера (проверено на настоящем API 26.12.2026).
const PROTON_LOGICALS_PATH: &str =
    "/vpn/v1/logicals?Tier=0&WithEntriesForProtocols=WireGuardUDP";
pub(crate) const PROTON_CLOCK_HINT: &str =
    "по часам роутера ключ истёк сразу после продления — проверьте время роутера";
pub(crate) const PROTON_CORE_WRITE_BUSY: &str =
    "изменение туннеля ProtonVPN уже выполняется в ядре — дождитесь завершения";
pub(crate) const PROTON_CREATE_UNKNOWN: &str =
    "неизвестно, создан ли туннель: он мог появиться — проверьте список туннелей, прежде чем создавать снова";
pub(crate) const PROTON_SWAP_UNKNOWN: &str =
    "неизвестно, применилась ли смена сервера — проверьте туннель, прежде чем повторять";
pub(crate) const PROTON_KEY_MOVE_UNKNOWN: &str =
    "неизвестно, применилась ли смена ключа — проверьте туннель, прежде чем повторять";
pub const PROTON_ERR_NEED_KEY: &str = "freevpn.proton_need_key";
pub const PROTON_ERR_CLOCK_SKEW: &str = "freevpn.proton_clock_skew";
pub const PROTON_ERR_RENEW_FAILED: &str = "freevpn.proton_renew_failed";
pub const PROTON_ERR_SERVERS_REFRESH_FAILED: &str = "freevpn.proton_servers_refresh_failed";
pub const PROTON_ERR_SERVERS_EMPTY: &str = "freevpn.proton_servers_empty";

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

struct ProtonRuntimeInner {
    proton_error: String,
    proton_error_code: String,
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

struct MoveGuard<'a>(&'a ProtonRuntime);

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
                proton_error: String::new(),
                proton_error_code: String::new(),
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

    pub(crate) fn errors(&self) -> (String, String, String, String) {
        let g = self.lock();
        (
            g.proton_error_code.clone(),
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

    fn set_servers_refresh_pending(&self, pending: bool) {
        self.lock().servers_refresh_pending = pending;
    }

    fn is_servers_refresh_pending(&self) -> bool {
        self.lock().servers_refresh_pending
    }

    fn clear_proton_error_only(&self) {
        let mut g = self.lock();
        g.proton_error.clear();
        g.proton_error_code.clear();
    }

    fn clear_clock_hint_if_set(&self) -> bool {
        let mut g = self.lock();
        if g.proton_error_code == PROTON_ERR_CLOCK_SKEW || g.proton_error == PROTON_CLOCK_HINT {
            g.proton_error.clear();
            g.proton_error_code.clear();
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

    fn mark_worker_busy(&self, busy: bool) {
        self.worker_tx.send_modify(|s| s.1 = busy);
    }

    fn mark_worker_pass_done(&self) {
        self.worker_tx.send_modify(|s| {
            s.0 = s.0.saturating_add(1);
            s.1 = false;
        });
    }

    fn reason_seq(&self) -> u64 {
        self.lock().reason_seq
    }

    fn is_no_auto(&self) -> bool {
        self.lock().no_auto
    }

    fn set_no_auto(&self, msg: String) {
        let mut g = self.lock();
        g.no_auto = true;
        g.proton_error = msg;
        g.proton_error_code = PROTON_ERR_NEED_KEY.to_owned();
        g.tried_renew_key.clear();
    }

    fn clear_no_auto(&self) {
        self.lock().no_auto = false;
    }

    fn clear_renew_error(&self, tried_key: String) {
        let mut g = self.lock();
        g.proton_error.clear();
        g.proton_error_code.clear();
        g.tried_renew_key = tried_key;
    }

    fn set_renew_error(&self, tried_key: String, code: impl Into<String>, msg: String) {
        let mut g = self.lock();
        g.proton_error = msg;
        g.proton_error_code = code.into();
        g.tried_renew_key = tried_key;
    }

    fn mark_renew_tried(&self, tried_key: String) {
        self.lock().tried_renew_key = tried_key;
    }

    fn clear_tried_renew_key(&self) {
        self.lock().tried_renew_key.clear();
    }

    fn should_skip_renew(&self, why: &str) -> bool {
        self.lock().tried_renew_key == why
    }

    fn begin_move(&self) -> MoveGuard<'_> {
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

    fn mark_failed_put(&self) {
        self.lock().failed_move_at = Some(Instant::now());
    }

    fn mark_tunnel_down(&self, id: &str) {
        self.lock().down_tunnels.insert(id.to_owned());
    }

    fn clear_move_error(&self) {
        let mut g = self.lock();
        g.proton_move_error.clear();
        g.proton_move_error_code.clear();
        g.tried_move_reason = None;
        g.failed_move_at = None;
    }

    fn set_move_error(&self, reason: Option<u64>, code: impl Into<String>, msg: String) {
        let mut g = self.lock();
        g.proton_move_error = msg;
        g.proton_move_error_code = code.into();
        g.tried_move_reason = reason;
    }

    fn should_skip_move(&self, reason: u64) -> bool {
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
                && (!g.proton_error.is_empty()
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

    fn echo_suppresses_tunnel(&self, tunnel_id: &str) -> bool {
        let g = self.lock();
        let echo = g.moving
            || g.failed_move_at
                .is_some_and(|t| t.elapsed() < PROTON_FAILED_PUT_ECHO);
        echo && !g.down_tunnels.contains(tunnel_id)
    }

    fn clear_all(&self) {
        let mut g = self.lock();
        g.proton_error.clear();
        g.proton_error_code.clear();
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

struct GuestSession {
    uid: String,
    access_token: String,
    refresh_token: String,
}

struct CertInfo {
    expiration_unix: i64,
    refresh_unix: i64,
}

struct ProtonCall<'a> {
    method: &'a str,
    path: &'a str,
    uid: &'a str,
    access_token: &'a str,
    body: Option<&'a str>,
    route: Option<&'a (String, Vec<String>)>,
    timeout_sec: u64,
    max_bytes: u64,
    stop_grace: Option<Duration>,
}

async fn send_proton_raw(
    fetch: &FetchClient,
    call: ProtonCall<'_>,
) -> Result<(u16, String), ProtonApiError> {
    let url = format!("{}{}", PROTON_API_BASE.trim_end_matches('/'), call.path);
    let mut headers: Vec<(&str, String)> = Vec::with_capacity(6);
    headers.push(("x-pm-appversion", PROTON_APP_VERSION.to_owned()));
    headers.push(("user-agent", PROTON_USER_AGENT.to_owned()));
    headers.push(("accept", PROTON_ACCEPT.to_owned()));
    if call.body.is_some() {
        headers.push(("content-type", "application/json".to_owned()));
    }
    if !call.uid.is_empty() {
        headers.push(("x-pm-uid", call.uid.to_owned()));
    }
    if !call.access_token.is_empty() {
        headers.push(("authorization", format!("Bearer {}", call.access_token)));
    }
    let header_refs: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let (status, _hdrs, reply) = fetch
        .request_with_stop_grace(
            FetchRequest {
                method: call.method,
                url: &url,
                headers: &header_refs,
                body: call.body.unwrap_or(""),
                route: call.route,
                timeout_sec: Some(call.timeout_sec),
                max_bytes: Some(call.max_bytes),
            },
            call.stop_grace,
        )
        .await
        .map_err(|e| {
            let cancelled = matches!(e, FetchError::Cancelled);
            ProtonApiError::transport(e.message().to_owned(), cancelled)
        })?;
    Ok((status, reply))
}

async fn send_proton(
    fetch: &FetchClient,
    call: ProtonCall<'_>,
) -> Result<(u16, Value), ProtonApiError> {
    let (status, reply_body) = send_proton_raw(fetch, call).await?;
    let val = parse_envelope(status, &reply_body)?;
    Ok((status, val))
}

impl<'a> ProtonCall<'a> {
    fn ctrl(
        method: &'a str,
        path: &'a str,
        uid: &'a str,
        access_token: &'a str,
        body: Option<&'a str>,
        route: Option<&'a (String, Vec<String>)>,
    ) -> Self {
        Self {
            method,
            path,
            uid,
            access_token,
            body,
            route,
            timeout_sec: PROTON_CTRL_TIMEOUT_SEC,
            max_bytes: PROTON_CTRL_MAX_BYTES,
            stop_grace: None,
        }
    }
}

fn parse_envelope(status: u16, body: &str) -> Result<Value, ProtonApiError> {
    let value: Value =
        serde_json::from_str(body).map_err(|e| ProtonApiError::parse_or_http(status, &e))?;
    let code = value.get("Code").and_then(Value::as_i64).unwrap_or(0);
    let message = value
        .get("Error")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if status != 200 || code != 1000 {
        let code = i32::try_from(code).unwrap_or(if code < 0 { i32::MIN } else { i32::MAX });
        return Err(ProtonApiError::api(status, code, message));
    }
    Ok(value)
}

fn clean_json_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn required_json_field(status: u16, value: &Value, key: &str) -> Result<String, ProtonApiError> {
    clean_json_field(value, key).ok_or_else(|| {
        ProtonApiError::api(
            status,
            0,
            format!("API Proton: в ответе нет обязательного поля {key}"),
        )
    })
}

async fn fetch_guest_session(
    fetch: &FetchClient,
    route: Option<&(String, Vec<String>)>,
) -> Result<GuestSession, ProtonApiError> {
    let (init_status, init) = send_proton(
        fetch,
        ProtonCall::ctrl("POST", "/auth/v4/sessions", "", "", Some("{}"), route),
    )
    .await?;
    let init_uid = required_json_field(init_status, &init, "UID")?;
    let init_access = required_json_field(init_status, &init, "AccessToken")?;
    let init_refresh = clean_json_field(&init, "RefreshToken").unwrap_or_default();

    let (guest_status, guest) = send_proton(
        fetch,
        ProtonCall::ctrl(
            "POST",
            "/auth/v4/credentialless",
            &init_uid,
            &init_access,
            Some("{}"),
            route,
        ),
    )
    .await?;
    let uid = clean_json_field(&guest, "UID").unwrap_or(init_uid);
    let access_token = clean_json_field(&guest, "AccessToken").unwrap_or(init_access);
    let refresh_token = clean_json_field(&guest, "RefreshToken").unwrap_or(init_refresh);
    if uid.is_empty() || access_token.is_empty() {
        return Err(ProtonApiError::api(
            guest_status,
            0,
            "API Proton: сервис вернул неполную гостевую сессию",
        ));
    }
    Ok(GuestSession {
        uid,
        access_token,
        refresh_token,
    })
}

async fn refresh_access_token(
    fetch: &FetchClient,
    secrets: &ProtonSecrets,
    route: Option<&(String, Vec<String>)>,
) -> Result<(String, Option<String>), ProtonApiError> {
    if secrets.refresh_token.trim().is_empty() {
        return Err(ProtonApiError::session_dead(
            401,
            0,
            "сессия устарела".to_owned(),
        ));
    }
    #[derive(Serialize)]
    struct RefreshBody<'a> {
        #[serde(rename = "UID")]
        uid: &'a str,
        #[serde(rename = "RefreshToken")]
        refresh_token: &'a str,
        #[serde(rename = "ResponseType")]
        response_type: &'static str,
        #[serde(rename = "GrantType")]
        grant_type: &'static str,
        #[serde(rename = "RedirectURI")]
        redirect_uri: &'static str,
    }
    #[derive(Deserialize, Default)]
    struct RefreshResp {
        #[serde(rename = "AccessToken", default)]
        access_token: Option<String>,
        #[serde(rename = "RefreshToken", default)]
        refresh_token: Option<String>,
    }

    let body = serde_json::to_string(&RefreshBody {
        uid: &secrets.uid,
        refresh_token: &secrets.refresh_token,
        response_type: "token",
        grant_type: "refresh_token",
        redirect_uri: "https://protonmail.ch",
    })
    .map_err(|e| ProtonApiError::transport(format!("API Proton: тело запроса: {e}"), false))?;

    // Токен одноразовый: остановка модуля не обрывает уже отправленный запрос сразу,
    // давая ему короткий срок (4 с) дойти и сохраниться.
    let mut call = ProtonCall::ctrl(
        "POST",
        "/auth/v4/refresh",
        &secrets.uid,
        "",
        Some(&body),
        route,
    );
    call.stop_grace = Some(PROTON_REFRESH_STOP_GRACE);
    let (status, value) = match send_proton(fetch, call).await {
        Ok(v) => v,
        Err(err) if matches!(err.status, 400 | 401 | 422) => {
            return Err(ProtonApiError::session_dead(
                err.status,
                err.code,
                err.message,
            ));
        }
        Err(err) => return Err(err),
    };
    let resp: RefreshResp = serde_json::from_value(value)
        .map_err(|e| ProtonApiError::api(status, 0, format!("API Proton: разбор refresh: {e}")))?;
    let access_token = resp.access_token.unwrap_or_default();
    if access_token.is_empty() {
        return Err(ProtonApiError::api(status, 0, "API Proton: пустой токен"));
    }
    let refresh_token = resp.refresh_token.filter(|t| !t.is_empty());
    Ok((access_token, refresh_token))
}

async fn register_certificate(
    fetch: &FetchClient,
    secrets: &ProtonSecrets,
    cert_pem: &str,
    renew: bool,
    route: Option<&(String, Vec<String>)>,
) -> Result<CertInfo, ProtonApiError> {
    #[derive(Serialize)]
    struct CertBody<'a> {
        #[serde(rename = "ClientPublicKey")]
        client_public_key: &'a str,
        #[serde(rename = "Mode")]
        mode: &'static str,
        #[serde(rename = "DeviceName")]
        device_name: &'static str,
        #[serde(rename = "Duration")]
        duration: &'static str,
        #[serde(rename = "Renew", skip_serializing_if = "std::ops::Not::not")]
        renew: bool,
    }
    #[derive(Deserialize, Default)]
    struct CertResp {
        #[serde(rename = "ExpirationTime", default)]
        expiration_time: Option<Value>,
        #[serde(rename = "RefreshTime", default)]
        refresh_time: Option<Value>,
    }

    let body = serde_json::to_string(&CertBody {
        client_public_key: cert_pem,
        mode: "persistent",
        device_name: "AWG Manager",
        duration: PROTON_CERT_DURATION,
        renew,
    })
    .map_err(|e| ProtonApiError::transport(format!("API Proton: тело запроса: {e}"), false))?;

    let (status, value) = send_proton(
        fetch,
        ProtonCall::ctrl(
            "POST",
            "/vpn/v1/certificate",
            &secrets.uid,
            &secrets.access_token,
            Some(&body),
            route,
        ),
    )
    .await?;
    let resp: CertResp = serde_json::from_value(value)
        .map_err(|e| ProtonApiError::api(status, 0, format!("API Proton: разбор сертификата: {e}")))?;
    let expiration_unix = resp
        .expiration_time
        .as_ref()
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let refresh_unix = resp
        .refresh_time
        .as_ref()
        .and_then(Value::as_i64)
        .unwrap_or(0);
    Ok(CertInfo {
        expiration_unix,
        refresh_unix,
    })
}

async fn fetch_free_servers(
    fetch: &FetchClient,
    secrets: &ProtonSecrets,
    watched_endpoints: &BTreeSet<String>,
    route: Option<&(String, Vec<String>)>,
) -> Result<ParsedLogicals, ProtonApiError> {
    let (status, reply_body) = send_proton_raw(
        fetch,
        ProtonCall {
            method: "GET",
            path: PROTON_LOGICALS_PATH,
            uid: &secrets.uid,
            access_token: &secrets.access_token,
            body: None,
            route,
            timeout_sec: PROTON_LOGICALS_TIMEOUT_SEC,
            max_bytes: PROTON_LOGICALS_MAX_BYTES,
            stop_grace: None,
        },
    )
    .await?;
    stream_parse_free_servers(status, &reply_body, watched_endpoints)
}

enum AuthedError {
    Api(ProtonApiError),
    Domain(FreeVpnError),
}

impl AuthedError {
    fn needs_new_key(&self) -> bool {
        matches!(self, Self::Api(e) if e.needs_new_key())
    }

    fn is_cancelled(&self) -> bool {
        matches!(self, Self::Api(e) if e.cancelled)
    }

    fn into_domain(self) -> FreeVpnError {
        match self {
            Self::Api(e) => e.to_domain_error(),
            Self::Domain(e) => e,
        }
    }
}

async fn update_proton_for_key(
    st: &St,
    expected_pub: &str,
    f: impl FnOnce(&mut ProtonAccount) + Send + 'static,
) -> Result<(), FreeVpnError> {
    let key = expected_pub.to_owned();
    st.update(move |d| {
        if let Some(cur) = d.proton.as_mut()
            && cur.public_key == key
        {
            f(cur);
        }
        Ok(())
    })
    .await
}

/// Выполняет `call` с сессией `acct`; на `401` однократно обновляет токен через
/// `/auth/v4/refresh` (не обрывая запрос сразу по остановке), держит новые токены в памяти
/// при сбое записи на диск и немедленно сохраняет их на диск до повтора.
async fn proton_authed<T, F, Fut>(
    st: &St,
    acct: &mut ProtonAccount,
    route: Option<&(String, Vec<String>)>,
    mut call: F,
) -> Result<T, AuthedError>
where
    F: FnMut(ProtonSecrets) -> Fut,
    Fut: Future<Output = Result<T, ProtonApiError>>,
{
    match call(acct.secrets.clone()).await {
        Ok(v) => Ok(v),
        Err(err) if err.is_unauthorized() => {
            let (new_access, new_refresh) =
                refresh_access_token(&st.fetch, &acct.secrets, route)
                    .await
                    .map_err(AuthedError::Api)?;
            let expected_uid = acct.secrets.uid.clone();
            acct.secrets.access_token = new_access.clone();
            if let Some(rt) = &new_refresh {
                acct.secrets.refresh_token = rt.clone();
            }
            // Refresh-токен одноразовый: держим в памяти до успешной записи на диск, чтобы
            // сбой I/O не откатил память на уже погашенный токен.
            st.proton_rt.set_unsaved_tokens(UnsavedProtonTokens {
                public_key: acct.public_key.clone(),
                uid: expected_uid.clone(),
                access_token: acct.secrets.access_token.clone(),
                refresh_token: acct.secrets.refresh_token.clone(),
            });
            update_proton_for_key(st, &acct.public_key, move |cur| {
                if cur.secrets.uid == expected_uid {
                    cur.secrets.access_token = new_access;
                    if let Some(rt) = new_refresh {
                        cur.secrets.refresh_token = rt;
                    }
                }
            })
            .await
            .map_err(AuthedError::Domain)?;
            if st.fetch.is_stopped() {
                return Err(AuthedError::Api(ProtonApiError::transport(
                    "операция прервана при остановке модуля".to_owned(),
                    true,
                )));
            }
            call(acct.secrets.clone()).await.map_err(AuthedError::Api)
        }
        Err(err) => Err(AuthedError::Api(err)),
    }
}

/// Загружает `/vpn/v1/logicals`, сливает с рабочими серверами своих туннелей от прежней записи
/// Free (`prev_free`) и сохраняет обновлённый список серверов в `d.proton`.
async fn load_and_save_servers(
    st: &St,
    acct: &mut ProtonAccount,
    prev_free: Option<&ProtonAccount>,
    route: Option<&(String, Vec<String>)>,
) -> Result<(), AuthedError> {
    let fresh_data = st.data();
    let snapshot = st.snapshot(&fresh_data).await.map_err(AuthedError::Domain)?;
    let watched = watched_proton_endpoints(snapshot.tunnels());
    let parsed = proton_authed(st, acct, route, |sec| {
        let f = st.fetch.clone();
        let w = watched.clone();
        let r = route.cloned();
        async move { fetch_free_servers(&f, &sec, &w, r.as_ref()).await }
    })
    .await?;

    if parsed.servers.is_empty() {
        return Err(AuthedError::Domain(FreeVpnError::Upstream(
            "список серверов: бесплатных серверов в работе нет — повторите позже".to_owned(),
        )));
    }

    let used = proton_used_servers(
        snapshot.tunnels(),
        prev_free,
        &parsed.servers,
        &parsed.down_endpoints,
    );
    let merged = merge_proton_servers(parsed.servers, used);
    let now_list = st.proton_rt.now_unix();
    acct.servers = merged.clone();
    acct.servers_at_unix = now_list;
    update_proton_for_key(st, &acct.public_key, move |cur| {
        cur.servers = merged;
        cur.servers_at_unix = now_list;
    })
    .await
    .map_err(AuthedError::Domain)?;
    st.proton_rt.set_servers_refresh_pending(false);
    Ok(())
}

/// Останавливает автозамену ключа при отказе автоматической регистрации нового аккаунта.
/// Флаг `no_auto` выставляется в памяти до записи на диск, чтобы сломанный диск не вернул повторы.
async fn stop_auto_replace(st: &St, err: &FreeVpnError) {
    let msg = format!(
        "ключ больше не действует, а новый зарегистрировать не удалось: {err} — нажмите «Сменить ключ»"
    );
    log::warn(format_args!("ProtonVPN: {msg}"));
    st.proton_rt.set_no_auto(msg.clone());
    if let Err(se) = st
        .update(move |d| {
            if let Some(a) = d.proton.as_mut() {
                a.need_key = msg;
            }
            Ok(())
        })
        .await
    {
        log::warn(format_args!(
            "ProtonVPN: состояние needKey не сохранено: {se}"
        ));
    }
    st.publish("proton_need_key").await;
}

async fn stop_auto_if_needed(st: &St, by_user: bool, cancelled: bool, err: &FreeVpnError) {
    if !by_user && !cancelled && !st.fetch.is_stopped() {
        stop_auto_replace(st, err).await;
    }
}

enum ProtonRenewFailure {
    Renew(FreeVpnError),
    Servers(FreeVpnError),
}

impl ProtonRenewFailure {
    fn into_error(self) -> FreeVpnError {
        match self {
            Self::Renew(e) | Self::Servers(e) => e,
        }
    }
}

/// Подключение новой гостевой учётной записи ProtonVPN Free или «Смена ключа» с переводом
/// собственных туннелей без их удаления. Выполняется под `st.proton_lock`.
pub(crate) async fn connect_or_rotate(
    st: &St,
    explicit_route: Route,
    by_user: bool,
) -> Result<PublicProtonAccount, FreeVpnError> {
    connect_or_rotate_inner(st, explicit_route, by_user)
        .await
        .map_err(ProtonRenewFailure::into_error)
}

async fn connect_or_rotate_inner(
    st: &St,
    explicit_route: Route,
    by_user: bool,
) -> Result<PublicProtonAccount, ProtonRenewFailure> {
    let data = st.data();
    // Снимаем прежнюю запись Free ДО сохранения новой: серверы своих конфигов (`custom`)
    // никогда не переносятся в список Free.
    let prev_free = data
        .proton
        .clone()
        .filter(|p| p.source == ProtonSource::Free);
    let route = effective_warp_route(explicit_route, &data.config);
    let snapshot = st.snapshot(&data).await.map_err(ProtonRenewFailure::Renew)?;
    check_proton_key_moveable(snapshot.tunnels(), &data, &data.proton_keys(), "")
        .map_err(ProtonRenewFailure::Renew)?;

    let keys = generate_proton_keys(random_secret_bytes().map_err(ProtonRenewFailure::Renew)?);
    check_proton_key_moveable(snapshot.tunnels(), &data, &[], &keys.wg_public_key)
        .map_err(ProtonRenewFailure::Renew)?;

    let session = match fetch_guest_session(&st.fetch, route.as_ref()).await {
        Ok(s) => s,
        Err(err) => {
            let dom = err.to_domain_error();
            stop_auto_if_needed(st, by_user, err.cancelled, &dom).await;
            return Err(ProtonRenewFailure::Renew(dom));
        }
    };

    let secrets = ProtonSecrets {
        private_key: keys.wg_private_key.clone(),
        uid: session.uid,
        access_token: session.access_token,
        refresh_token: session.refresh_token,
    };

    let cert = match register_certificate(
        &st.fetch,
        &secrets,
        &keys.cert_public_pem,
        false,
        route.as_ref(),
    )
    .await
    {
        Ok(c) => c,
        Err(err) => {
            let dom = err.to_domain_error();
            stop_auto_if_needed(st, by_user, err.cancelled, &dom).await;
            return Err(ProtonRenewFailure::Renew(dom));
        }
    };

    let now = st.proton_rt.now_unix();
    let mut promoted = ProtonAccount {
        source: ProtonSource::Free,
        public_key: keys.wg_public_key.clone(),
        cert_expires_unix: 0,
        cert_refresh_unix: 0,
        servers: prev_free
            .as_ref()
            .map(|p| p.servers.clone())
            .unwrap_or_default(),
        servers_at_unix: 0,
        old_keys: Vec::new(),
        need_key: String::new(),
        secrets,
    };
    apply_cert_times(&mut promoted, cert.expiration_unix, cert.refresh_unix, now);

    // П. 17: сохраняем новый аккаунт, токены, срок сертификата и `oldKeys` СРАЗУ после
    // `/vpn/v1/certificate`, до загрузки `/vpn/v1/logicals`.
    let mut active = match st
        .update(move |d| {
            let mut next = promoted;
            next.old_keys = d
                .proton_keys()
                .into_iter()
                .filter(|k| k != &next.public_key)
                .collect();
            d.proton = Some(next.clone());
            Ok(next)
        })
        .await
    {
        Ok(a) => a,
        Err(dom) => {
            stop_auto_if_needed(st, by_user, false, &dom).await;
            return Err(ProtonRenewFailure::Renew(dom));
        }
    };
    st.proton_rt.clear_no_auto();
    st.proton_rt.clear_unsaved_tokens();
    st.proton_rt.clear_renew_error(String::new());
    st.proton_rt.set_servers_refresh_pending(true);

    if let Err(err) = load_and_save_servers(st, &mut active, prev_free.as_ref(), route.as_ref()).await {
        let cancelled = err.is_cancelled();
        let dom = err.into_domain();
        let now_fail = st.proton_rt.now_unix();
        let why_fail = renew_why(
            st.proton_rt.reason_seq(),
            &route_key_from_config(&st.data()),
            &active,
            now_fail,
            st.proton_rt.is_servers_refresh_pending(),
        );
        // Помечаем текущую причину исчерпанной: фоновая задача проснётся, взведёт срок
        // сертификата и не уйдёт в мгновенный повтор без нового события.
        st.proton_rt.mark_renew_tried(why_fail);
        // Переводим туннели на новый ключ, только если уже есть рабочие серверы Free
        // (при переходе с custom без списка Free сервер из конфига не подходит).
        // В фоновом режиме при активной «Получить WARP» отпускаем `proton_lock` и даём
        // `maintain_move_old_keys` дождаться её окончания без удержания замка.
        if !active.old_keys.is_empty()
            && !active.servers.is_empty()
            && !cancelled
            && !st.fetch.is_stopped()
            && (by_user || !st.scanner.is_operation_busy_for_account())
        {
            let _ = move_proton_tunnels(st, &mut active, Some(st.proton_rt.reason_seq())).await;
        }
        st.publish("proton_connected").await;
        return Err(ProtonRenewFailure::Servers(dom));
    }

    let move_res = if !by_user
        && !active.old_keys.is_empty()
        && st.scanner.is_operation_busy_for_account()
    {
        Ok(())
    } else {
        move_proton_tunnels(st, &mut active, Some(st.proton_rt.reason_seq())).await
    };
    st.publish("proton_connected").await;
    // Автозамена: аккаунт уже новый, ошибка перевода видна в `protonMoveError`.
    if let Err(err) = move_res
        && by_user
    {
        return Err(ProtonRenewFailure::Renew(err));
    }
    let final_acct = st.data().proton.unwrap_or(active);
    log::info(format_args!(
        "ProtonVPN: зарегистрирован ключ, серверов: {}",
        final_acct.servers.len()
    ));
    Ok(final_acct.to_public(st.proton_rt.now_unix()))
}

/// Продление сертификата и обновление серверов ProtonVPN Free (ручное и автоматическое).
/// Выполняется под `st.proton_lock`.
pub(crate) async fn refresh_proton(
    st: &St,
    explicit_route: Route,
    by_user: bool,
) -> Result<PublicProtonAccount, FreeVpnError> {
    refresh_proton_inner(st, explicit_route, by_user)
        .await
        .map_err(ProtonRenewFailure::into_error)
}

async fn refresh_proton_inner(
    st: &St,
    explicit_route: Route,
    by_user: bool,
) -> Result<PublicProtonAccount, ProtonRenewFailure> {
    let data = st.data();
    let mut acct = data.proton.clone().ok_or_else(|| {
        ProtonRenewFailure::Renew(FreeVpnError::NoAccount("ProtonVPN не подключён".to_owned()))
    })?;
    if acct.source != ProtonSource::Free || !acct.has_session() {
        return Err(ProtonRenewFailure::Renew(FreeVpnError::ProtonNoSession(
            "импортированный аккаунт ProtonVPN не имеет сессии для обновления".to_owned(),
        )));
    }

    let route = effective_warp_route(explicit_route.clone(), &data.config);
    let now = st.proton_rt.now_unix();
    let need_cert = by_user || acct.needs_cert_refresh(now);
    let need_servers = by_user
        || need_cert
        || acct.needs_initial_servers()
        || st.proton_rt.is_servers_refresh_pending();

    if need_cert {
        let cert_pem = proton_cert_public_pem(&acct.secrets.private_key).map_err(|_| {
            ProtonRenewFailure::Renew(FreeVpnError::Storage(
                "повреждённый ключ учётной записи ProtonVPN".to_owned(),
            ))
        })?;
        let renew_flag = acct.cert_expires_unix > 0;
        let cert_res = proton_authed(st, &mut acct, route.as_ref(), |sec| {
            let f = st.fetch.clone();
            let pem = cert_pem.clone();
            let r = route.clone();
            async move { register_certificate(&f, &sec, &pem, renew_flag, r.as_ref()).await }
        })
        .await;

        let cert = match cert_res {
            Ok(c) => c,
            Err(err) if err.needs_new_key() => {
                let dom = err.into_domain();
                log::warn(format_args!(
                    "ProtonVPN: прежний ключ продлить нельзя, регистрирую новый: {dom}"
                ));
                return connect_or_rotate_inner(st, explicit_route, by_user).await;
            }
            Err(err) => return Err(ProtonRenewFailure::Renew(err.into_domain())),
        };

        apply_cert_times(&mut acct, cert.expiration_unix, cert.refresh_unix, now);
        acct.need_key.clear();

        // П. 17: срок сертификата сохраняется СРАЗУ после `/vpn/v1/certificate`,
        // до загрузки `/vpn/v1/logicals`.
        let exp = acct.cert_expires_unix;
        let ref_t = acct.cert_refresh_unix;
        update_proton_for_key(st, &acct.public_key, move |cur| {
            cur.cert_expires_unix = exp;
            cur.cert_refresh_unix = ref_t;
            cur.need_key.clear();
        })
        .await
        .map_err(ProtonRenewFailure::Renew)?;
        st.proton_rt.clear_no_auto();
        st.proton_rt.clear_proton_error_only();
        st.proton_rt.set_servers_refresh_pending(true);
    }

    if need_servers {
        let prev_for_merge = acct.clone();
        if let Err(err) =
            load_and_save_servers(st, &mut acct, Some(&prev_for_merge), route.as_ref()).await
        {
            if err.needs_new_key() {
                let dom = err.into_domain();
                log::warn(format_args!(
                    "ProtonVPN: сессия недействительна при загрузке серверов, регистрирую новый ключ: {dom}"
                ));
                return connect_or_rotate_inner(st, explicit_route, by_user).await;
            }
            let cancelled = err.is_cancelled();
            let dom = err.into_domain();
            if by_user {
                let why_fail = renew_why(
                    st.proton_rt.reason_seq(),
                    &route_key_from_config(&st.data()),
                    &acct,
                    st.proton_rt.now_unix(),
                    st.proton_rt.is_servers_refresh_pending(),
                );
                if cancelled || st.fetch.is_stopped() {
                    st.proton_rt.clear_renew_error(why_fail);
                } else {
                    let msg = format!("Ключ продлён, список серверов обновить не удалось: {dom}");
                    log::warn(format_args!("ProtonVPN: {msg}"));
                    st.proton_rt.set_renew_error(
                        why_fail,
                        PROTON_ERR_SERVERS_REFRESH_FAILED,
                        msg,
                    );
                }
                st.publish("proton_refreshed").await;
            }
            return Err(ProtonRenewFailure::Servers(dom));
        }
    }

    if by_user {
        st.proton_rt.clear_renew_error(String::new());
    } else if !acct.is_expired(st.proton_rt.now_unix()) {
        st.proton_rt.clear_proton_error_only();
    }
    let move_res = if !by_user
        && !acct.old_keys.is_empty()
        && st.scanner.is_operation_busy_for_account()
    {
        Ok(())
    } else {
        move_proton_tunnels(st, &mut acct, Some(st.proton_rt.reason_seq())).await
    };
    st.publish("proton_refreshed").await;
    if let Err(err) = move_res
        && by_user
    {
        return Err(ProtonRenewFailure::Renew(err));
    }
    let final_acct = st.data().proton.unwrap_or(acct);
    Ok(final_acct.to_public(st.proton_rt.now_unix()))
}

/// Импорт пользовательских `.conf` ProtonVPN (с переводом собственных туннелей на новый ключ).
/// Выполняется под `st.proton_lock`.
pub(crate) async fn import_proton(
    st: &St,
    req: ProtonImportRequest,
) -> Result<PublicProtonAccount, FreeVpnError> {
    let (priv_key, pub_key, servers) = parse_import_confs(&req)?;
    let now = st.proton_rt.now_unix();

    let data = st.data();
    let snapshot = st.snapshot(&data).await?;
    let old_keys: Vec<String> = data
        .proton_keys()
        .into_iter()
        .filter(|k| k != &pub_key)
        .collect();
    check_proton_key_moveable(snapshot.tunnels(), &data, &old_keys, &pub_key)?;

    let mut acct = ProtonAccount {
        source: ProtonSource::Custom,
        public_key: pub_key,
        cert_expires_unix: 0,
        cert_refresh_unix: 0,
        servers,
        servers_at_unix: now,
        old_keys,
        need_key: String::new(),
        secrets: ProtonSecrets {
            private_key: priv_key,
            uid: String::new(),
            access_token: String::new(),
            refresh_token: String::new(),
        },
    };
    let save = acct.clone();
    st.update(move |d| {
        d.proton = Some(save);
        Ok(())
    })
    .await?;
    st.proton_rt.clear_no_auto();
    st.proton_rt.set_servers_refresh_pending(false);
    st.proton_rt.clear_unsaved_tokens();
    st.proton_rt.clear_renew_error(String::new());

    let move_res = move_proton_tunnels(st, &mut acct, Some(st.proton_rt.reason_seq())).await;
    st.publish("proton_imported").await;
    move_res?;
    let final_acct = st.data().proton.unwrap_or(acct);
    Ok(final_acct.to_public(now))
}

/// Удаление учётной записи ProtonVPN (только если её ключ не занят ни одним туннелем).
/// Выполняется под `st.proton_lock`.
pub(crate) async fn delete_proton(st: &St) -> Result<(), FreeVpnError> {
    {
        let _op = st.op_lock.lock().await;
        let data = st.data();
        let snapshot = st.snapshot(&data).await?;
        check_proton_key_free_for_delete(snapshot.tunnels(), &data)?;
        st.update(|d| {
            d.proton = None;
            Ok(())
        })
        .await?;
    }
    st.proton_rt.clear_all();
    st.publish("proton_deleted").await;
    Ok(())
}

/// Переводит собственные туннели ProtonVPN с `acct.old_keys` на `acct.public_key` через
/// `PUT /tunnels/{id}` без удаления туннелей. Выполняется под `st.proton_lock`; на время
/// `PUT /tunnels/{id}` и сверки `op_lock` отпускается, а занятость держит `ProtonCoreWriteGuard`.
pub(crate) async fn move_proton_tunnels(
    st: &St,
    acct: &mut ProtonAccount,
    reason_for_retry: Option<u64>,
) -> Result<(), FreeVpnError> {
    if acct.old_keys.is_empty() {
        st.proton_rt.clear_move_error();
        return Ok(());
    }
    // При переходе с custom на Free до загрузки `/logicals` серверов Free ещё нет:
    // оставлять туннель на custom-сервере с бесплатным ключом нельзя — ждём список Free.
    if acct.source == ProtonSource::Free && acct.servers.is_empty() {
        let msg = "список серверов ProtonVPN Free пуст — перевод туннелей отложен".to_owned();
        st.proton_rt
            .set_move_error(reason_for_retry, PROTON_ERR_SERVERS_EMPTY, msg.clone());
        return Err(FreeVpnError::TunnelsUnavailable(msg));
    }
    let _move_guard = st.proton_rt.begin_move();
    let (data, snapshot) = {
        let _op = st.op_lock.lock().await;
        let data = st.data();
        let snapshot = match st.snapshot(&data).await {
            Ok(s) => s,
            Err(e) => {
                st.proton_rt
                    .set_move_error(reason_for_retry, e.code(), e.to_string());
                return Err(e);
            }
        };
        (data, snapshot)
    };
    let owners = proton_key_owners(snapshot.tunnels(), &data, &acct.old_keys);
    let foreign: Vec<String> = owners
        .iter()
        .filter(|t| !t.owned || t.protected)
        .map(|t| t.name.clone())
        .collect();
    if !foreign.is_empty() {
        let err = FreeVpnError::KeyInUse {
            message: format!(
                "новый ключ ProtonVPN сохранён, но чужие туннели остались на прежнем ключе: {}",
                foreign.join(", ")
            ),
            tunnels: foreign,
        };
        st.proton_rt
            .set_move_error(reason_for_retry, err.code(), err.to_string());
        return Err(err);
    }

    let mut failed_msgs: Vec<String> = Vec::new();
    let mut first_err_code: Option<&'static str> = None;
    let mut had_unknown = false;
    for tun in owners {
        if st.fetch.is_stopped() {
            let msg = "модуль останавливается — перевод туннеля на новый ключ ProtonVPN продолжится после запуска".to_owned();
            st.proton_rt
                .set_move_error(reason_for_retry, "freevpn.tunnels_unavailable", msg.clone());
            return Err(FreeVpnError::TunnelsUnavailable(msg));
        }

        let was_in_owned = data.is_owned(&tun.id);

        // Туннель уже на новом ключе (например, `PUT` прошёл ранее, но `places` не записалось):
        // не правим его повторно, только сохраняем место (убирает цикл перезапусков и эхо).
        let (moved, srv_name, place, _core_guard) =
            if tun.local_public_key.trim() == acct.public_key.trim() {
                let place = acct
                    .find_server(&tun.endpoint)
                    .and_then(|s| Place::for_proton(&s.city, &s.endpoint, st.proton_rt.now_unix() as u64));
                (true, tun.endpoint.clone(), place, None)
            } else {
                let Some(raw) = snapshot.raw_tunnel(tun.mode, &tun.id) else {
                    first_err_code.get_or_insert("freevpn.tunnel_gone");
                    failed_msgs.push(format!("туннель {:?} не найден", tun.name));
                    continue;
                };
                let target = select_server_for_move(acct, &tun, st.proton_rt.now_unix());
                let tid = match runtime::tunnel_id(&tun.id) {
                    Ok(id) => id,
                    Err(e) => {
                        first_err_code.get_or_insert(e.code());
                        failed_msgs.push(format!("туннель {:?}: {e}", tun.name));
                        continue;
                    }
                };
                let body = runtime::build_proton_edit_body(
                    &raw,
                    &target.endpoint,
                    &target.peer_public_key,
                    Some(&acct.secrets.private_key),
                )?;
                let core_guard = st.proton_rt.begin_core_write()?;
                let edit_res = st.core.edit_tunnel(&tid, &body).await;
                let ok = match edit_res {
                    Ok(()) => true,
                    Err(e) => match runtime::write_error(e) {
                        CoreWriteError::Definite(err_domain) => {
                            st.proton_rt.mark_failed_put();
                            if !tun.running {
                                st.proton_rt.mark_tunnel_down(&tun.id);
                            }
                            first_err_code.get_or_insert(err_domain.code());
                            failed_msgs.push(format!(
                                "новый ключ зарегистрирован, но туннель {:?} остался на прежнем: {err_domain}",
                                tun.name
                            ));
                            false
                        }
                        CoreWriteError::Ambiguous(err_domain) => {
                            // Исход PUT неизвестен: перечитываем ядро один раз; если перечитать не
                            // вышло либо ядро не вернуло `publicKey` — туннель мог уже сменить ключ,
                            // возвращаем `outcome_unknown`.
                            match st.snapshot(&st.data()).await {
                                Ok(fresh) => match fresh.raw_tunnel(tun.mode, &tun.id) {
                                    Some(cur) => {
                                        let cur_pub = cur
                                            .public_key
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty());
                                        if cur_pub == Some(acct.public_key.trim())
                                            && cur.peer.endpoint == target.endpoint
                                            && cur.peer.public_key == target.peer_public_key
                                        {
                                            true
                                        } else if cur_pub.is_none() {
                                            log::warn(format_args!(
                                                "ProtonVPN: исход смены ключа туннеля {:?} ({}) неизвестен: {err_domain}; ядро не вернуло publicKey",
                                                tun.name, tun.id
                                            ));
                                            st.proton_rt.mark_failed_put();
                                            if !tun.running {
                                                st.proton_rt.mark_tunnel_down(&tun.id);
                                            }
                                            had_unknown = true;
                                            false
                                        } else {
                                            st.proton_rt.mark_failed_put();
                                            if !tun.running {
                                                st.proton_rt.mark_tunnel_down(&tun.id);
                                            }
                                            first_err_code.get_or_insert(err_domain.code());
                                            failed_msgs.push(format!(
                                                "новый ключ зарегистрирован, но туннель {:?} остался на прежнем: {err_domain}",
                                                tun.name
                                            ));
                                            false
                                        }
                                    }
                                    None => {
                                        st.proton_rt.mark_failed_put();
                                        first_err_code.get_or_insert("freevpn.tunnel_gone");
                                        failed_msgs.push(format!(
                                            "новый ключ зарегистрирован, но туннель {:?} не найден: {err_domain}",
                                            tun.name
                                        ));
                                        false
                                    }
                                },
                                Err(read_err) => {
                                    log::warn(format_args!(
                                        "ProtonVPN: исход смены ключа туннеля {:?} ({}) неизвестен: {err_domain}; {read_err}",
                                        tun.name, tun.id
                                    ));
                                    st.proton_rt.mark_failed_put();
                                    if !tun.running {
                                        st.proton_rt.mark_tunnel_down(&tun.id);
                                    }
                                    had_unknown = true;
                                    false
                                }
                            }
                        }
                    },
                };
                (ok, target.name, target.place, Some(core_guard))
            };

        if moved {
            let _op = st.op_lock.lock().await;
            let id = tun.id.clone();
            let should_mark_owned = !was_in_owned && tun.owned;
            if let Err(e) = st
                .update(move |d| {
                    if should_mark_owned && !d.is_owned(&id) {
                        d.mark_owned(id.clone());
                    }
                    if d.is_owned(&id) {
                        d.set_place(&id, place);
                    }
                    Ok(())
                })
                .await
            {
                first_err_code.get_or_insert(e.code());
                failed_msgs.push(format!("данные туннеля {:?} не сохранены: {e}", tun.name));
            } else {
                log::info(format_args!(
                    "ProtonVPN: туннель {:?} переведён на новый ключ, сервер {srv_name}",
                    tun.name
                ));
            }
        }
        drop(_core_guard);
    }

    if had_unknown {
        if !failed_msgs.is_empty() {
            log::warn(format_args!("ProtonVPN: {}", failed_msgs.join("; ")));
        }
        let msg = PROTON_KEY_MOVE_UNKNOWN.to_owned();
        st.proton_rt
            .set_move_error(reason_for_retry, "freevpn.outcome_unknown", msg.clone());
        return Err(FreeVpnError::OutcomeUnknown(msg));
    }

    if !failed_msgs.is_empty() {
        let msg = failed_msgs.join("; ");
        log::warn(format_args!("ProtonVPN: {msg}"));
        st.proton_rt.set_move_error(
            reason_for_retry,
            first_err_code.unwrap_or("freevpn.tunnels_unavailable"),
            msg.clone(),
        );
        return Err(FreeVpnError::TunnelsUnavailable(msg));
    }

    {
        let _op = st.op_lock.lock().await;
        if let Err(e) = update_proton_for_key(st, &acct.public_key, |cur| cur.old_keys.clear()).await
        {
            let msg = format!("список старых ключей ProtonVPN не очищен на диске: {e}");
            log::warn(format_args!("ProtonVPN: {msg}"));
            st.proton_rt.set_move_error(reason_for_retry, e.code(), msg);
            return Err(e);
        }
    }
    acct.old_keys.clear();
    st.proton_rt.clear_move_error();
    Ok(())
}

struct MoveServerTarget {
    endpoint: String,
    peer_public_key: String,
    name: String,
    place: Option<Place>,
}

fn select_server_for_move(acct: &ProtonAccount, tun: &TunnelRef, now: i64) -> MoveServerTarget {
    if let Some(srv) = acct
        .find_server(&tun.endpoint)
        .or_else(|| acct.servers.first())
    {
        return MoveServerTarget {
            endpoint: srv.endpoint.clone(),
            peer_public_key: srv.public_key.clone(),
            name: srv.name.clone(),
            place: Place::for_proton(&srv.city, &srv.endpoint, now as u64),
        };
    }
    MoveServerTarget {
        endpoint: tun.endpoint.clone(),
        peer_public_key: tun.peer_public_key.clone(),
        name: tun.endpoint.clone(),
        place: None,
    }
}

fn proton_place_from(
    srv: Option<&ProtonServer>,
    fallback_colo: &str,
    endpoint: &str,
    now: i64,
) -> Option<Place> {
    let city = srv
        .map(|s| s.city.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_colo);
    Place::for_proton(city, endpoint, now as u64)
}

fn find_created_proton_tunnel(
    fresh: &SnapshotDir,
    known_ids: &BTreeSet<String>,
    expected_local_pub: &str,
    expected_peer_pub: &str,
) -> Option<(String, String)> {
    let local_pub = expected_local_pub.trim();
    let peer_pub = expected_peer_pub.trim();
    fresh.raw_tunnels().iter().find_map(|raw| {
        let id = raw.id.to_string();
        let is_creator = raw
            .created_by
            .as_ref()
            .is_some_and(|m| m.as_str() == crate::api::NAME);
        if !is_creator || known_ids.contains(&id) {
            return None;
        }
        let key_match = raw.public_key.as_deref().map(str::trim) == Some(local_pub);
        let peer_match = raw.peer.public_key.trim() == peer_pub;
        (key_match && peer_match).then(|| (id, raw.name.clone()))
    })
}

struct ProtonSwapCheck<'a> {
    mode: TargetMode,
    target_id: &'a str,
    old_endpoint: &'a str,
    old_peer_pub: &'a str,
    old_local_pub: &'a str,
    new_endpoint: &'a str,
    new_peer_pub: &'a str,
    new_local_pub: &'a str,
}

/// Исход `PUT /tunnels/{id}` при смене сервера ProtonVPN неизвестен (обрыв, 5xx):
/// один раз перечитывает туннель и отвечает по факту либо `freevpn.outcome_unknown`.
async fn check_proton_swap_applied(
    st: &St,
    chk: &ProtonSwapCheck<'_>,
    err: FreeVpnError,
) -> Result<(), FreeVpnError> {
    let unknown = |why: &str| {
        log::warn(format_args!(
            "исход смены сервера туннеля ProtonVPN {} неизвестен: {err}; {why}",
            chk.target_id
        ));
        FreeVpnError::OutcomeUnknown(PROTON_SWAP_UNKNOWN.to_owned())
    };
    let fresh = match st.snapshot(&st.data()).await {
        Ok(fresh) => fresh,
        Err(read_err) => return Err(unknown(&read_err.to_string())),
    };
    let Some(t) = fresh.raw_tunnel(chk.mode, chk.target_id) else {
        return Err(FreeVpnError::TunnelGone(format!(
            "туннель {} не найден",
            chk.target_id
        )));
    };
    let server_matches = t.peer.endpoint == chk.new_endpoint && t.peer.public_key == chk.new_peer_pub;
    if !server_matches {
        return Err(err);
    }
    let cur_pub = t
        .public_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let server_changed =
        chk.old_endpoint != chk.new_endpoint || chk.old_peer_pub != chk.new_peer_pub;
    let unchanged_target =
        !server_changed && chk.old_local_pub.trim() == chk.new_local_pub.trim();
    match cur_pub {
        Some(pk) if pk == chk.new_local_pub.trim() => {
            if unchanged_target {
                Err(unknown("прежние и новые параметры сервера и ключа совпадают"))
            } else {
                Ok(())
            }
        }
        None => {
            if server_changed {
                Ok(())
            } else {
                Err(unknown("ядро не вернуло publicKey при неизменном сервере"))
            }
        }
        Some(_) => Err(err),
    }
}

fn select_active_proton_server(
    data: &ModuleData,
    now: i64,
    endpoint: &str,
    expired_msg: &str,
) -> Result<(ProtonAccount, ProtonServer), FreeVpnError> {
    let acct = data
        .proton
        .clone()
        .ok_or_else(|| FreeVpnError::NoAccount("ProtonVPN не подключён".to_owned()))?;
    if acct.is_expired(now) {
        return Err(FreeVpnError::ProtonKeyExpired(expired_msg.to_owned()));
    }
    let srv = acct
        .find_server(endpoint)
        .cloned()
        .ok_or_else(|| {
            FreeVpnError::InvalidInput(format!("сервера {} нет в списке ProtonVPN", endpoint))
        })?;
    Ok((acct, srv))
}

/// Создание собственного туннеля ProtonVPN (`POST /api/m/freevpn/apply`, `provider="proton"`,
/// `action="create"`). Ввод уже проверен в `api.rs`. Выполняется под `st.proton_lock`;
/// `op_lock` отпускается на время `POST /tunnels` и сверки, занятость держит `ProtonCoreWriteGuard`.
pub(crate) async fn proton_create(
    st: &St,
    req: ProtonApplyRequest,
) -> Result<ApplyResult, FreeVpnError> {
    let (acct, srv, place, mask, name, known_ids, body, core_guard) = {
        let _op = st.op_lock.lock().await;
        ensure_not_getting_warp(st)?;
        let data = st.data();
        let snapshot = st.snapshot(&data).await?;
        let (acct, srv) = select_active_proton_server(
            &data,
            st.proton_rt.now_unix(),
            &req.endpoint,
            "срок ключа ProtonVPN истёк — нажмите «Сменить ключ» и создайте туннель снова",
        )?;
        let awg = warp::resolve_awg_for_conf(&data.config.awg, req.awg.as_ref(), req.protocol)?;
        let mask = runtime::generated_mask_print(&awg, Some(req.protocol));

        // Ключ Proton на два туннеля не делится (как в Go 2.x).
        let owners = proton_key_owners(snapshot.tunnels(), &data, &data.proton_keys());
        if !owners.is_empty() {
            let names: Vec<String> = owners.into_iter().map(|t| t.name).collect();
            return Err(FreeVpnError::KeyInUse {
                message: format!(
                    "ключ ProtonVPN уже используется туннелями: {} — смените сервер в нём",
                    names.join(", ")
                ),
                tunnels: names,
            });
        }

        let name = if req.name.trim().is_empty() {
            "ProtonVPN".to_owned()
        } else {
            req.name.trim().to_owned()
        };
        let known_ids: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
        let body = runtime::build_tunnel_create_body(TunnelCreateSpec {
            mode: req.mode,
            name: &name,
            private_key: &acct.secrets.private_key,
            address_v4: PROTON_TUNNEL_IPV4,
            peer_public_key: &srv.public_key,
            endpoint: &srv.endpoint,
            protocol: req.protocol,
            awg: &awg,
            exclude_colos: None,
        })?;
        let place = proton_place_from(Some(&srv), &req.colo, &srv.endpoint, st.proton_rt.now_unix());
        let core_guard = st.proton_rt.begin_core_write()?;
        (acct, srv, place, mask, name, known_ids, body, core_guard)
    };

    let (tunnel_id, final_name) = match st.core.create_tunnel(&body).await {
        Ok(id) => (id.to_string(), name),
        Err(e) => match runtime::write_error(e) {
            CoreWriteError::Definite(err) => return Err(err),
            CoreWriteError::Ambiguous(err) => {
                let data_now = st.data();
                match st.snapshot(&data_now).await {
                    Ok(fresh) => {
                        if let Some(found) = find_created_proton_tunnel(
                            &fresh,
                            &known_ids,
                            &acct.public_key,
                            &srv.public_key,
                        ) {
                            found
                        } else {
                            return Err(err);
                        }
                    }
                    Err(read_err) => {
                        log::warn(format_args!(
                            "исход создания туннеля ProtonVPN неизвестен: {err}; {read_err}"
                        ));
                        return Err(FreeVpnError::OutcomeUnknown(
                            PROTON_CREATE_UNKNOWN.to_owned(),
                        ));
                    }
                }
            }
        },
    };

    {
        let _op = st.op_lock.lock().await;
        let tid_save = tunnel_id.clone();
        st.update(move |d| {
            d.mark_owned(tid_save.clone());
            d.set_place(&tid_save, place);
            d.set_mask(&tid_save, mask);
            Ok(())
        })
        .await?;
        st.proton_rt.note_proton_tunnel(&tunnel_id);
    }
    drop(core_guard);

    let result = ApplyResult {
        tunnel_id,
        name: final_name,
        endpoint: srv.endpoint,
        account_reused: false,
        warnings: Vec::new(),
        before: BeforeWrite::NEW,
    };
    st.publish("apply_create").await;
    Ok(result)
}

/// Смена сервера собственного туннеля ProtonVPN (`POST /api/m/freevpn/apply`, `provider="proton"`,
/// `action="swap"`). Ввод уже проверен в `api.rs`. Выполняется под `st.proton_lock`;
/// `op_lock` отпускается на время `PUT /tunnels/{id}` и сверки, занятость держит `ProtonCoreWriteGuard`.
pub(crate) async fn proton_swap(
    st: &St,
    req: ProtonApplyRequest,
) -> Result<ApplyResult, FreeVpnError> {
    let target_id = req.target_id.trim();
    let endpoint = req.endpoint.trim();

    let (tun, mut acct_for_move, srv, place, raw_t, tid, body, core_guard) = {
        let _op = st.op_lock.lock().await;
        ensure_not_getting_warp(st)?;
        let data = st.data();
        let snapshot = st.snapshot(&data).await?;

        let tun = snapshot.get_tunnel(req.mode, target_id)?;
        check_owned_proton_target(&tun, req.mode, target_id, &data)?;

        let (acct, srv) = select_active_proton_server(
            &data,
            st.proton_rt.now_unix(),
            endpoint,
            "срок ключа ProtonVPN истёк — нажмите «Сменить ключ» и повторите смену сервера",
        )?;
        let raw_t = snapshot.raw_tunnel(req.mode, target_id).ok_or_else(|| {
            FreeVpnError::TunnelGone(format!("туннель {target_id} не найден"))
        })?;
        let tid = runtime::tunnel_id(target_id)?;
        let body = runtime::build_proton_edit_body(
            &raw_t,
            &srv.endpoint,
            &srv.public_key,
            Some(&acct.secrets.private_key),
        )?;
        let place = proton_place_from(Some(&srv), &req.colo, &srv.endpoint, st.proton_rt.now_unix());
        let core_guard = st.proton_rt.begin_core_write()?;
        (tun, acct, srv, place, raw_t, tid, body, core_guard)
    };

    if let Err(e) = st.core.edit_tunnel(&tid, &body).await {
        match runtime::write_error(e) {
            CoreWriteError::Definite(err) => return Err(err),
            CoreWriteError::Ambiguous(err) => {
                let chk = ProtonSwapCheck {
                    mode: req.mode,
                    target_id,
                    old_endpoint: &raw_t.peer.endpoint,
                    old_peer_pub: &raw_t.peer.public_key,
                    old_local_pub: &tun.local_public_key,
                    new_endpoint: &srv.endpoint,
                    new_peer_pub: &srv.public_key,
                    new_local_pub: &acct_for_move.public_key,
                };
                check_proton_swap_applied(st, &chk, err).await?;
            }
        }
    }

    {
        let _op = st.op_lock.lock().await;
        let id_save = target_id.to_owned();
        st.update(move |d| {
            if d.is_owned(&id_save) {
                d.set_place(&id_save, place);
            }
            Ok(())
        })
        .await?;
    }
    drop(core_guard);

    let result = ApplyResult {
        tunnel_id: tun.id,
        name: tun.name,
        endpoint: srv.endpoint,
        account_reused: false,
        warnings: Vec::new(),
        before: BeforeWrite::NEW,
    };

    if !acct_for_move.old_keys.is_empty()
        && let Err(err @ (FreeVpnError::Storage(_) | FreeVpnError::OutcomeUnknown(_))) =
            move_proton_tunnels(st, &mut acct_for_move, Some(st.proton_rt.reason_seq())).await
    {
        st.publish("apply_swap").await;
        return Err(err);
    }
    st.publish("apply_swap").await;
    Ok(result)
}

fn watched_proton_endpoints(tunnels: &[TunnelRef]) -> BTreeSet<String> {
    tunnels
        .iter()
        .filter(|t| t.is_proton && !t.endpoint.trim().is_empty())
        .map(|t| t.endpoint.trim().to_owned())
        .collect()
}

// ── Фильтрация причин повтора (как в 2.x: маршрут/WAN и туннели ProtonVPN) ──

/// Является ли событие `iface.changed` для `iface_id` причиной повторить продление/перевод:
/// - работающий туннель ProtonVPN (без собственного эха неудачного `PUT`) или его родитель;
/// - интерфейс выбранного `config.warpApiRoute` (в т.ч. NDMS ID → kernel WAN);
/// - WAN-интерфейс (по метаданным NDMS без LAN-VLAN), если маршрут не задан.
pub(crate) fn is_proton_retry_iface(
    iface_id: &str,
    data: &ModuleData,
    snapshot: &SnapshotDir,
    rt: &ProtonRuntime,
) -> bool {
    let iface = iface_id.trim();
    if iface.is_empty() {
        return false;
    }
    let matches_link = |raw: &awgm_proto::tunnel::Tunnel| {
        raw.link
            .as_ref()
            .is_some_and(|l| l.ndms == iface || l.kernel == iface)
    };

    // 1. Туннели ProtonVPN и их родительский маршрут (`wan`).
    for (tun, raw) in snapshot.tunnels().iter().zip(snapshot.raw_tunnels().iter()) {
        if !tun.is_proton {
            continue;
        }
        if matches_link(raw) && tun.running && !rt.echo_suppresses_tunnel(&tun.id) {
            return true;
        }
        match &raw.wan {
            WanRef::Iface(w) if w == iface => return true,
            WanRef::Tunnel(pid)
                if snapshot
                    .tunnels()
                    .iter()
                    .zip(snapshot.raw_tunnels().iter())
                    .any(|(pt, p)| p.id == *pid && pt.running && matches_link(p)) =>
            {
                return true;
            }
            _ => {}
        }
    }

    // 2. Явно выбранный маршрут `config.warpApiRoute` (включая NDMS -> kernel для WAN).
    if let Some(route) = &data.config.warp_api_route {
        return snapshot.matches_route_iface(iface, &route.ifname);
    }

    // 3. Маршрут не выбран — только WAN из `SnapshotDir` (LAN-VLAN без IP отсеиваются).
    snapshot.is_wan_iface(iface)
}

/// Является ли `tunnel.changed` для работающего `tunnel_id` причиной повторить продление/перевод:
/// туннель ProtonVPN, родитель туннеля ProtonVPN или туннель выбранного маршрута.
pub(crate) fn is_proton_retry_tunnel(
    tunnel_id: &str,
    data: &ModuleData,
    snapshot: &SnapshotDir,
) -> bool {
    let tid = tunnel_id.trim();
    if tid.is_empty() {
        return false;
    }
    for (tun, raw) in snapshot.tunnels().iter().zip(snapshot.raw_tunnels().iter()) {
        if tun.id == tid && tun.is_proton {
            return true;
        }
        if tun.is_proton
            && matches!(&raw.wan, WanRef::Tunnel(pid) if pid.to_string() == tid)
        {
            return true;
        }
    }
    if let Some(route) = &data.config.warp_api_route {
        return snapshot.raw_tunnels().iter().any(|raw| {
            raw.id.to_string() == tid
                && raw
                    .link
                    .as_ref()
                    .is_some_and(|l| l.kernel == route.ifname || l.ndms == route.ifname)
        });
    }
    false
}

// ── Фоновая задача продления и `timerfd` по `CLOCK_REALTIME` ───────────────

/// Безопасная верхняя граница `tv_sec` для `CLOCK_REALTIME` (ниже `KTIME_MAX ≈ 292 года`).
#[cfg(target_os = "linux")]
const KTIME_SAFE_MAX_SECS: i64 = 4_102_444_800; // 2100-01-01T00:00:00Z
/// Дальний рубеж для отслеживания перевода часов назад (`TFD_TIMER_CANCEL_ON_SET`),
/// когда `cert_refresh_unix <= now` и будущего дедлайна нет.
#[cfg(target_os = "linux")]
const CLOCK_WATCH_HORIZON_SECS: i64 = 365 * 86_400;

#[cfg(target_os = "linux")]
trait TimespecField: Copy {
    const MAX_SEC: i64;
    fn from_i64_clamped(val: i64, max_i64: i64) -> Self;
}

#[cfg(target_os = "linux")]
impl TimespecField for i64 {
    const MAX_SEC: i64 = KTIME_SAFE_MAX_SECS;
    fn from_i64_clamped(val: i64, max_i64: i64) -> Self {
        val.clamp(0, max_i64)
    }
}

#[cfg(target_os = "linux")]
impl TimespecField for i32 {
    const MAX_SEC: i64 = i32::MAX as i64;
    fn from_i64_clamped(val: i64, max_i64: i64) -> Self {
        val.clamp(0, max_i64.min(i64::from(i32::MAX))) as i32
    }
}

#[cfg(target_os = "linux")]
fn set_timespec_field<T: TimespecField>(dst: &mut T, val: i64, max_i64: i64) {
    *dst = T::from_i64_clamped(val, max_i64);
}

#[cfg(target_os = "linux")]
fn timespec_max_sec<T: TimespecField>(_: &T) -> i64 {
    T::MAX_SEC
}

/// Вычисляет целевой `tv_sec` для `TFD_TIMER_CANCEL_ON_SET` при `cert_refresh_unix <= now`.
/// Возвращает `None`, если стенные часы уже вплотную к верхнему пределу `timespec` (защита
/// от мгновенного срабатывания `timerfd` и цикла на 100% CPU при сбитом RTC).
#[cfg(target_os = "linux")]
pub fn watch_clock_set_target(now_unix: i64) -> Option<i64> {
    // SAFETY: `libc::timespec` — C POD-структура, используется только для вывода типа `tv_sec`.
    let spec: libc::timespec = unsafe { std::mem::zeroed() };
    let max_sec = timespec_max_sec(&spec.tv_sec);
    if now_unix >= max_sec - 60 {
        return None;
    }
    Some(now_unix.saturating_add(CLOCK_WATCH_HORIZON_SECS).min(max_sec))
}

/// Создаёт и взводит Linux `timerfd` по `CLOCK_REALTIME` с флагами
/// `TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET` на абсолютное время `(tv_sec, tv_nsec)`.
#[cfg(target_os = "linux")]
pub fn arm_realtime_timerfd(tv_sec: i64, tv_nsec: i64) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    // SAFETY: стандартный системный вызов Linux с валидными константами `CLOCK_REALTIME` и флагами `TFD_*`.
    let fd = unsafe {
        libc::timerfd_create(libc::CLOCK_REALTIME, libc::TFD_NONBLOCK | libc::TFD_CLOEXEC)
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: дескриптор только что создан `timerfd_create` и целиком принадлежит `OwnedFd`.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };

    // В Linux нулевой `it_value` снимает таймер; минимальное ненулевое время — 1 нс.
    // На 32-битном musl 1.2+ (`mips`/`mipsel`) у `libc::timespec` есть приватное поле `__pad0`,
    // поэтому структуру обнуляем через `mem::zeroed`, а поля присваиваем без `libc::time_t`.
    let sec_clamped = tv_sec.clamp(0, KTIME_SAFE_MAX_SECS);
    let nsec_clamped = tv_nsec.clamp(0, 999_999_999);
    let (sec, nsec) = if sec_clamped == 0 && nsec_clamped == 0 {
        (0, 1)
    } else {
        (sec_clamped, nsec_clamped)
    };
    // SAFETY: `libc::itimerspec` — C POD-структура, нулевые байты допустимы.
    let mut spec: libc::itimerspec = unsafe { std::mem::zeroed() };
    set_timespec_field(&mut spec.it_value.tv_sec, sec, KTIME_SAFE_MAX_SECS);
    set_timespec_field(&mut spec.it_value.tv_nsec, nsec, 999_999_999);
    // SAFETY: `owned` — валидный открытый fd `timerfd`, `&spec` указывает на инициализированную
    // `itimerspec`, `old_value == NULL` допустим по контракту `timerfd_settime(2)`.
    let rc = unsafe {
        libc::timerfd_settime(
            owned.as_raw_fd(),
            libc::TFD_TIMER_ABSTIME | libc::TFD_TIMER_CANCEL_ON_SET,
            &spec,
            std::ptr::null_mut(),
        )
    };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(owned)
}

/// Ждёт абсолютного стенного времени `(tv_sec, tv_nsec)` по `CLOCK_REALTIME` через Linux
/// `timerfd` с `TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET`: срабатывает вовремя при переводе
/// часов вперёд и просыпается по `ECANCELED` при переводе часов назад, чтобы пересчитать дедлайн.
#[cfg(target_os = "linux")]
pub async fn wait_realtime_timespec(tv_sec: i64, tv_nsec: i64) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    use tokio::io::{Interest, unix::AsyncFd};

    let owned = match arm_realtime_timerfd(tv_sec, tv_nsec) {
        // Часы перевели между созданием таймера и взводом (`timerfd_create(2)`): срок пересчитает задача.
        Err(e) if e.raw_os_error() == Some(libc::ECANCELED) => return Ok(()),
        armed => armed?,
    };

    // SAFETY: `owned` — открытый `OwnedFd` от `timerfd_create`, переданный `AsyncFd` во владение:
    // он не закрывается и не подменяется, пока жив `AsyncFd`, а `as_raw_fd` всегда возвращает его же.
    let async_fd = unsafe { AsyncFd::register_with_interest(owned, Interest::READABLE) }?;
    loop {
        let mut guard = async_fd.readable().await?;
        let mut expirations = 0u64;
        // SAFETY: fd принадлежит живому `AsyncFd`, `expirations` — валидный 8-байтный буфер.
        let n = unsafe {
            libc::read(
                async_fd.get_ref().as_raw_fd(),
                (&mut expirations as *mut u64).cast::<libc::c_void>(),
                std::mem::size_of::<u64>(),
            )
        };
        if n == std::mem::size_of::<u64>() as isize {
            return Ok(());
        }
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ECANCELED) {
                // Стенные часы перевели: возвращаем `Ok(())`, чтобы задача пересчитала срок.
                return Ok(());
            }
            if err.kind() == std::io::ErrorKind::WouldBlock
                || err.kind() == std::io::ErrorKind::Interrupted
            {
                guard.clear_ready();
                continue;
            }
            return Err(err);
        }
        guard.clear_ready();
    }
}

enum RefreshWait {
    None,
    At(i64),
    WatchClockSet,
}

async fn wait_refresh_deadline(st: &St, wait: RefreshWait) {
    match wait {
        RefreshWait::None => std::future::pending::<()>().await,
        RefreshWait::At(target) => {
            #[cfg(target_os = "linux")]
            if !st.proton_rt.uses_custom_clock() {
                if let Err(e) = wait_realtime_timespec(target, 0).await {
                    log::warn(format_args!("ProtonVPN: timerfd CLOCK_REALTIME недоступен ({e})"));
                    std::future::pending::<()>().await;
                }
                return;
            }
            let secs = u64::try_from(target.saturating_sub(st.proton_rt.now_unix())).unwrap_or(0);
            tokio::time::sleep(Duration::from_secs(secs)).await;
        }
        RefreshWait::WatchClockSet => {
            #[cfg(target_os = "linux")]
            if !st.proton_rt.uses_custom_clock()
                && let Some(target) = watch_clock_set_target(st.proton_rt.now_unix())
            {
                if let Err(e) = wait_realtime_timespec(target, 0).await {
                    log::warn(format_args!(
                        "ProtonVPN: timerfd CLOCK_REALTIME недоступен ({e})"
                    ));
                    std::future::pending::<()>().await;
                }
                return;
            }
            std::future::pending::<()>().await;
        }
    }
}

/// Фоновая задача автопродления сертификата ProtonVPN и доведения перевода туннелей:
/// - работает строго после `POST /ready`, останавливается немедленно по `stop`;
/// - держит `timerfd` (`CLOCK_REALTIME`, `TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET`) взведённым
///   всегда (и при `now < cert_refresh_unix`, и при `now >= cert_refresh_unix` на случай перевода
///   часов назад);
/// - после неудачи ждёт только целевого события (маршрут/WAN, туннель ProtonVPN, `connected`,
///   смена маршрута или действие пользователя), не повторяя по таймеру.
pub(crate) async fn run_proton_worker(st: St, mut wake_rx: mpsc::UnboundedReceiver<()>) {
    loop {
        if st.fetch.is_stopped() {
            break;
        }
        st.proton_rt.mark_worker_busy(true);
        proton_maintain_once(&st).await;
        st.proton_rt.mark_worker_pass_done();
        if st.fetch.is_stopped() {
            break;
        }
        let next_wait = next_refresh_wait(&st);
        tokio::select! {
            biased;
            () = st.fetch.stopped() => break,
            msg = wake_rx.recv() => {
                if msg.is_none() {
                    break;
                }
                while wake_rx.try_recv().is_ok() {}
            }
            () = wait_refresh_deadline(&st, next_wait) => {}
        }
    }
}

fn next_refresh_wait(st: &St) -> RefreshWait {
    if st.proton_rt.is_no_auto() {
        return RefreshWait::None;
    }
    let data = st.data();
    let Some(acct) = data.proton.as_ref() else {
        return RefreshWait::None;
    };
    if acct.source != ProtonSource::Free || !acct.has_session() || !acct.need_key.is_empty() {
        return RefreshWait::None;
    }
    let now = st.proton_rt.now_unix();
    if acct.cert_refresh_unix > now {
        RefreshWait::At(acct.cert_refresh_unix)
    } else {
        // Срок уже наступил: повтор по таймеру запрещён, но держим `timerfd` с
        // `TFD_TIMER_CANCEL_ON_SET`, чтобы перевод часов назад разбудил задачу и взвёл новый срок.
        RefreshWait::WatchClockSet
    }
}

fn route_key_from_config(data: &ModuleData) -> String {
    data.config
        .warp_api_route
        .as_ref()
        .map(|r| format!("{}:{}", r.ifname, r.dns.join(",")))
        .unwrap_or_default()
}

fn renew_why(
    reason: u64,
    route_key: &str,
    acct: &ProtonAccount,
    now: i64,
    servers_refresh_pending: bool,
) -> String {
    format!(
        "{reason}|{route_key}|{}|{}|{}|{}|{}|{servers_refresh_pending}",
        acct.public_key,
        acct.cert_refresh_unix,
        acct.needs_cert_refresh(now),
        acct.needs_initial_servers(),
        acct.is_expired(now),
    )
}

/// Возвращает `(reason, route_key, why)`, если автопродление/загрузка серверов требуются и
/// ещё не исчерпаны для текущей причины.
fn pending_auto_renew(st: &St, data: &ModuleData) -> Option<(u64, String, String)> {
    if st.proton_rt.is_no_auto() {
        return None;
    }
    let acct = data.proton.as_ref()?;
    if acct.source != ProtonSource::Free || !acct.has_session() || !acct.need_key.is_empty() {
        return None;
    }
    let now = st.proton_rt.now_unix();
    let servers_pending = st.proton_rt.is_servers_refresh_pending();
    if !acct.needs_cert_refresh(now) && !acct.needs_initial_servers() && !servers_pending {
        st.proton_rt.clear_tried_renew_key();
        return None;
    }
    let route_key = route_key_from_config(data);
    let reason = st.proton_rt.reason_seq();
    let why = renew_why(reason, &route_key, acct, now, servers_pending);
    (!st.proton_rt.should_skip_renew(&why)).then_some((reason, route_key, why))
}

async fn lock_proton_or_stop(st: &St) -> Option<tokio::sync::MutexGuard<'_, ()>> {
    tokio::select! {
        biased;
        () = st.fetch.stopped() => None,
        guard = st.proton_lock.lock() => Some(guard),
    }
}

async fn wait_get_warp_or_stop(st: &St) -> bool {
    if !st.scanner.is_operation_busy_for_account() {
        return true;
    }
    tokio::select! {
        biased;
        () = st.fetch.stopped() => false,
        () = st.scanner.wait_account_idle() => true,
    }
}

fn can_move_old_keys(acct: &ProtonAccount) -> bool {
    if acct.old_keys.is_empty() {
        return false;
    }
    acct.source != ProtonSource::Free || !acct.servers.is_empty()
}

/// Доводит фоновый перевод туннелей с `oldKeys`, дожидаясь окончания «Получить WARP»
/// БЕЗ удержания `st.proton_lock` (чтобы ручные запросы Proton не висели на замке).
async fn maintain_move_old_keys(st: &St) {
    if !st.data().proton.as_ref().is_some_and(can_move_old_keys) {
        return;
    }
    loop {
        let reason_pre = st.proton_rt.reason_seq();
        if st.proton_rt.should_skip_move(reason_pre) {
            return;
        }
        if !wait_get_warp_or_stop(st).await {
            return;
        }
        let Some(_guard) = lock_proton_or_stop(st).await else {
            return;
        };
        if st.scanner.is_operation_busy_for_account() {
            drop(_guard);
            continue;
        }
        let reason = st.proton_rt.reason_seq();
        if !st.proton_rt.should_skip_move(reason)
            && let Some(mut acct) = st.data().proton
            && can_move_old_keys(&acct)
        {
            if move_proton_tunnels(st, &mut acct, Some(reason)).await.is_ok() {
                st.publish("proton_tunnels_moved").await;
            } else {
                st.publish("proton_move_failed").await;
            }
        }
        return;
    }
}

async fn proton_maintain_once(st: &St) {
    if let Some(acct) = st.data().proton.as_ref()
        && !acct.is_expired(st.proton_rt.now_unix())
        && st.proton_rt.clear_clock_hint_if_set()
    {
        st.publish("proton_clock_ok").await;
    }

    // 1. Сначала доводим незавершённый перевод туннелей (`oldKeys`), если уже есть подходящий
    //    список серверов (при переходе с custom на Free без `/logicals` перевод ждёт шага 2).
    //    Если идёт «Получить WARP» — дожидаемся её окончания без удержания `proton_lock`.
    maintain_move_old_keys(st).await;

    // 2. Автопродление сертификата Free по дедлайну `certRefreshUnix` и целевым событиям
    //    (включая догрузку списка серверов после частичного продления).
    let data = st.data();
    if pending_auto_renew(st, &data).is_some() {
        // Ждём замок (с выходом по остановке), не пропуская проход из-за занятости.
        let Some(_guard) = lock_proton_or_stop(st).await else {
            return;
        };

        // Перепроверяем после захвата замка: ручной запрос мог уже продлить сертификат или
        // зафиксировать попытку по той же причине.
        let fresh_data = st.data();
        if let Some((reason, route_key, why)) = pending_auto_renew(st, &fresh_data) {
            let res = refresh_proton_inner(st, None, false).await;
            let now_done = st.proton_rt.now_unix();
            let fresh_after = st.data();
            let servers_pending_after = st.proton_rt.is_servers_refresh_pending();
            let why_after = fresh_after
                .proton
                .as_ref()
                .map(|a| renew_why(reason, &route_key, a, now_done, servers_pending_after))
                .unwrap_or(why);

            match res {
                Ok(pub_acct) => {
                    if pub_acct.expired {
                        log::warn(format_args!("ProtonVPN: {PROTON_CLOCK_HINT}"));
                        st.proton_rt.set_renew_error(
                            why_after,
                            PROTON_ERR_CLOCK_SKEW,
                            PROTON_CLOCK_HINT.to_owned(),
                        );
                        st.publish("proton_clock_skew").await;
                    } else {
                        // Запоминаем пост-состояние и при успехе: если сервер вернул `RefreshTime <= now`,
                        // повторный вызов без новой причины не случится; когда наступит будущий дедлайн,
                        // `needs_cert_refresh(now)` сменится с `false` на `true` и ключ причины изменится.
                        st.proton_rt.clear_renew_error(why_after);
                    }
                }
                Err(failure) => {
                    if !st.fetch.is_stopped()
                        && !st.proton_rt.is_no_auto()
                        && fresh_after
                            .proton
                            .as_ref()
                            .is_none_or(|a| a.need_key.is_empty())
                    {
                        let (code, msg) = match failure {
                            ProtonRenewFailure::Servers(err) => (
                                PROTON_ERR_SERVERS_REFRESH_FAILED,
                                format!(
                                    "Ключ продлён, список серверов обновить не удалось: {err}"
                                ),
                            ),
                            ProtonRenewFailure::Renew(err) => (
                                PROTON_ERR_RENEW_FAILED,
                                format!("Продление ключа не удалось: {err}"),
                            ),
                        };
                        log::warn(format_args!("ProtonVPN: {msg}"));
                        st.proton_rt.set_renew_error(why_after, code, msg);
                        st.publish("proton_renew_failed").await;
                    }
                }
            }
        }
    }

    // 3. Если шаг 2 создал или разблокировал `oldKeys` во время активной «Получить WARP»
    //    (автозамена мёртвой сессии или загрузка `/logicals` после custom -> Free), дожидаемся
    //    окончания «Получить WARP» уже БЕЗ `proton_lock` и переводим туннели.
    if !st.fetch.is_stopped() {
        maintain_move_old_keys(st).await;
    }
}
