//! Состояние HTTP API: замки, снимки ядра, публикации, снятие регистраций.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use awgm_proto::core::Core;
use awgm_proto::log;
use awgm_proto::tunnel::Tunnel;
use awgm_store::StoreHandle;
use tokio::sync::{mpsc, watch};

use crate::autoswap::{self, Auto};
use crate::data::{Ifaces, ModuleData, read_store, update_store};
use crate::error::FreeVpnError;
use crate::fetch::FetchClient;
use crate::get_warp::{GetWarpStatus, WAITS, Waits};
use crate::proton_http::{self, Pinger, ProtonRuntime, apply_tokens_overlay};
use crate::runtime::{self, IfaceIpv4, SnapshotDir};
use crate::scanner::{FindJunkStatus, ScanStatus};
use crate::scanner_exec::ScannerRuntime;
use crate::warp::WarpAccount;
use crate::warp_http;
use super::{Route, effective_route};

#[derive(Clone)]
pub struct St {
    pub(crate) store: StoreHandle<ModuleData>,
    pub(crate) core: Core,
    pub(crate) ready: Arc<AtomicBool>,
    pub(crate) viewers: Arc<AtomicBool>,
    pub(crate) op_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) proton_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) fetch: FetchClient,
    pub(crate) proton_rt: Arc<ProtonRuntime>,
    pub(crate) scanner: ScannerRuntime,
    iface_ipv4: IfaceIpv4,
    pub(crate) pinger: Pinger,
    /// Отметка каждого `tunnel.changed` и `tunnel.deleted` (и переподключения к `/events`): её ждёт
    /// проверка связи.
    tunnel_changes: Arc<watch::Sender<()>>,
    pub(crate) waits: Waits,
    retire_tx: Arc<std::sync::Mutex<Option<mpsc::UnboundedSender<Route>>>>,
    op_tx: Arc<std::sync::Mutex<Option<mpsc::Sender<()>>>>,
    pub(super) retiring_ids: Arc<std::sync::Mutex<BTreeSet<String>>>,
    auto: Arc<std::sync::Mutex<Auto>>,
    /// Туннель → его интерфейс ядра по последнему сведению.
    pub(crate) ifaces: Arc<std::sync::Mutex<Ifaces>>,
    /// Что карточка показывала при последней инвалидации (B80).
    pub(crate) card_shown: Arc<std::sync::Mutex<Option<crate::card::Shown>>>,
}

struct RetireInFlightGuard {
    retiring_ids: Arc<std::sync::Mutex<BTreeSet<String>>>,
    id: String,
}

impl Drop for RetireInFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = self.retiring_ids.lock() {
            set.remove(&self.id);
        }
    }
}

impl St {
    pub fn new(
        store: StoreHandle<ModuleData>,
        core: Core,
        ready: Arc<AtomicBool>,
        fetch: FetchClient,
    ) -> Self {
        Self::with_runtime(
            store,
            core,
            ready,
            fetch,
            Arc::new(AtomicBool::new(false)),
            ScannerRuntime::new(PathBuf::new()),
        )
    }

    pub fn with_runtime(
        store: StoreHandle<ModuleData>,
        core: Core,
        ready: Arc<AtomicBool>,
        fetch: FetchClient,
        viewers: Arc<AtomicBool>,
        scanner: ScannerRuntime,
    ) -> Self {
        Self::with_runtime_and_hooks(store, core, ready, fetch, viewers, scanner, None, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_runtime_and_hooks(
        store: StoreHandle<ModuleData>,
        core: Core,
        ready: Arc<AtomicBool>,
        fetch: FetchClient,
        viewers: Arc<AtomicBool>,
        scanner: ScannerRuntime,
        now_fn: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
        worker_tx: Option<watch::Sender<(u64, bool)>>,
    ) -> Self {
        Self {
            store,
            core,
            ready,
            viewers,
            op_lock: Arc::new(tokio::sync::Mutex::new(())),
            proton_lock: Arc::new(tokio::sync::Mutex::new(())),
            fetch,
            proton_rt: Arc::new(ProtonRuntime::new(now_fn, worker_tx)),
            scanner,
            iface_ipv4: Arc::new(|| Ok(Vec::new())),
            pinger: proton_http::pinger(),
            tunnel_changes: Arc::new(watch::Sender::new(())),
            waits: WAITS,
            retire_tx: Arc::new(std::sync::Mutex::new(None)),
            op_tx: Arc::new(std::sync::Mutex::new(None)),
            retiring_ids: Arc::new(std::sync::Mutex::new(BTreeSet::new())),
            auto: Arc::default(),
            ifaces: Arc::default(),
            card_shown: Arc::default(),
        }
    }

    /// Автоподмена в памяти. Замок — только на чтение и правку полей.
    pub(crate) fn auto(&self) -> std::sync::MutexGuard<'_, Auto> {
        self.auto.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Будит исполнителя автоподмены.
    pub(crate) fn signal(&self, sig: autoswap::Signal) {
        if let Some(tx) = &self.auto().tx {
            let _ = tx.send(sig);
        }
    }

    /// Откуда снимок берёт адреса интерфейсов роутера; без вызова занятыми считаются только адреса
    /// туннелей ядра.
    pub fn with_iface_ipv4(mut self, source: IfaceIpv4) -> Self {
        self.iface_ipv4 = source;
        self
    }

    /// Чем меряется задержка до серверов ProtonVPN; без вызова — ICMP.
    pub fn with_pinger(mut self, pinger: Pinger) -> Self {
        self.pinger = pinger;
        self
    }

    /// Сроки «Получить WARP» после записи туннеля; без вызова — `WAITS`.
    pub fn with_waits(mut self, waits: Waits) -> Self {
        self.waits = waits;
        self
    }

    pub(crate) fn note_tunnel_changed(&self) {
        self.tunnel_changes.send_replace(());
    }

    pub(crate) fn tunnel_changes(&self) -> watch::Receiver<()> {
        self.tunnel_changes.subscribe()
    }

    pub fn set_viewers(&self, present: bool) {
        self.viewers.store(present, Ordering::SeqCst);
    }

    pub fn should_publish_streams(&self) -> bool {
        self.viewers.load(Ordering::SeqCst)
    }

    pub fn scanner(&self) -> &ScannerRuntime {
        &self.scanner
    }

    pub fn data(&self) -> ModuleData {
        let mut data = read_store(&self.store);
        self.proton_rt.apply_unsaved_tokens(&mut data);
        data
    }

    /// Чистая мутация через `awgm-store::update`: при ошибке файл и состояние не меняются.
    /// Несохранённые одноразовые токены ProtonVPN из памяти подмешиваются перед записью и
    /// снимаются из памяти после успешного сохранения.
    pub async fn update<T, F>(&self, f: F) -> Result<T, FreeVpnError>
    where
        T: Send + 'static,
        F: FnOnce(&mut ModuleData) -> Result<T, FreeVpnError> + Send + 'static,
    {
        let unsaved = self.proton_rt.unsaved_tokens();
        let unsaved_in = unsaved.clone();
        let res = update_store(&self.store, move |d| {
            if let Some(tokens) = &unsaved_in {
                apply_tokens_overlay(d, tokens);
            }
            f(d)
        })
        .await;
        if res.is_ok()
            && let Some(tokens) = &unsaved
        {
            self.proton_rt.clear_unsaved_tokens_if_eq(tokens);
        }
        res
    }

    pub(crate) fn set_retire_tx(&self, tx: Option<mpsc::UnboundedSender<Route>>) {
        if let Ok(mut guard) = self.retire_tx.lock() {
            *guard = tx;
        }
    }

    pub(crate) fn set_op_tx(&self, tx: Option<mpsc::Sender<()>>) {
        if let Ok(mut guard) = self.op_tx.lock() {
            *guard = tx;
        }
    }

    pub(super) fn op_guard(&self) -> Option<mpsc::Sender<()>> {
        self.op_tx.lock().ok().and_then(|guard| guard.clone())
    }

    /// Сигнал снять всё из `pending_retire`. Снятие остановлено — записи остаются на диске до
    /// следующего запуска модуля.
    pub(crate) fn wake_retire(&self, route: Route) {
        if let Ok(guard) = self.retire_tx.lock()
            && let Some(tx) = guard.as_ref()
        {
            let _ = tx.send(route);
        }
    }

    /// Снимает одну регистрацию вне `op_lock`: атомарно проверяет в задаче хранилища, что запись не
    /// стала рабочим аккаунтом или аккаунтом живого туннеля и всё ещё находится в `pending_retire`,
    /// помечает ID как снимаемый на время сетевого `DELETE`, и убирает из `pending_retire` только после
    /// подтверждённого 2xx / 404.
    pub(crate) async fn retire_pending_account(
        &self,
        account: &WarpAccount,
        explicit_route: Route,
    ) -> bool {
        if self.fetch.is_stopped() || !account.can_retire_remotely() {
            return false;
        }
        let check = account.clone();
        let retiring = self.retiring_ids.clone();
        let claim = self
            .update(move |d| {
                // Ставшую рабочей запись `update` на входе уже убрал (`normalize_in_place`).
                if !d.has_pending_retire(&check) {
                    return Ok(None);
                }
                let id = check.id.trim().to_owned();
                retiring
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(id.clone());
                let route = effective_route(explicit_route, &d.config.warp_api_route);
                Ok(Some((
                    RetireInFlightGuard {
                        retiring_ids: retiring,
                        id,
                    },
                    route,
                )))
            })
            .await;
        let Ok(Some((_in_flight, route))) = claim else {
            return false;
        };

        let context = "регистрация WARP не снята удалённо";
        if !warp_http::retire_account_confirmed(&self.fetch, account, route, context).await {
            return false;
        }
        let done = account.clone();
        match self
            .update(move |d| Ok(d.remove_pending_retire(&done)))
            .await
        {
            Ok(removed) => removed,
            Err(e) => {
                log::warn(format_args!(
                    "не удалось убрать снятую регистрацию WARP из pendingRetire: {e}"
                ));
                false
            }
        }
    }

    /// Свежий `GET /tunnels`. У запросов к ядру срока нет, поэтому остановка модуля ответа не ждёт.
    pub(crate) async fn snapshot(&self, data: &ModuleData) -> Result<SnapshotDir, FreeVpnError> {
        tokio::select! {
            biased;
            () = self.fetch.stopped() => Err(FreeVpnError::TunnelsUnavailable(
                "модуль останавливается".to_owned(),
            )),
            res = runtime::snapshot(&self.core, data) => res.map(|s| self.with_router_ipv4(s)),
        }
    }

    /// Туннель после записи с неизвестным исходом, перечитанный один раз. Ядро не ответило — `unknown` с причиной.
    pub(crate) async fn reread_tunnel(
        &self,
        id: &str,
        unknown: &(impl Fn(&str) -> FreeVpnError + Sync),
    ) -> Result<Tunnel, FreeVpnError> {
        let fresh = match self.snapshot(&self.data()).await {
            Ok(fresh) => fresh,
            Err(e) => return Err(unknown(&e.to_string())),
        };
        fresh.raw_tunnel(id).ok_or_else(|| FreeVpnError::TunnelGone(format!("туннель {id} не найден")))
    }

    fn with_router_ipv4(&self, mut snapshot: SnapshotDir) -> SnapshotDir {
        match (self.iface_ipv4)() {
            Ok(ips) => snapshot.add_used_ipv4(ips),
            Err(e) => log::warn(format_args!("адреса интерфейсов роутера не прочитаны: {e}")),
        }
        snapshot
    }

    /// Свежий снимок туннелей, WAN-интерфейсов и маршрута по умолчанию; остановка ответа не ждёт. `fresh` —
    /// список интерфейсов роутера читается заново.
    pub(crate) async fn snapshot_with_routes(
        &self,
        data: &ModuleData,
        fresh: bool,
    ) -> Result<SnapshotDir, FreeVpnError> {
        tokio::select! {
            biased;
            () = self.fetch.stopped() => Err(FreeVpnError::TunnelsUnavailable(
                "модуль останавливается".to_owned(),
            )),
            res = runtime::snapshot_with_routes(&self.core, data, fresh) => {
                res.map(|s| self.with_router_ipv4(s))
            }
        }
    }

    /// Инвалидация состояния и карточки; остановка модуля ответа ядра не ждёт.
    pub async fn publish(&self, reason: &str) {
        tokio::select! {
            biased;
            () = self.fetch.stopped() => {}
            () = crate::card::publish_state(self, reason) => {}
        }
    }

    pub(crate) async fn publish_scan_stream(&self, status: &ScanStatus) {
        tokio::select! {
            biased;
            () = self.fetch.stopped() => {}
            () = runtime::publish_scan_stream(&self.core, status) => {}
        }
    }

    pub(crate) async fn publish_find_junk_stream(&self, status: &FindJunkStatus) {
        tokio::select! {
            biased;
            () = self.fetch.stopped() => {}
            () = runtime::publish_find_junk_stream(&self.core, status) => {}
        }
    }

    /// Автоподмену страница видит в `/state.autoswap`, поток — об операции пользователя.
    pub(crate) async fn publish_get_warp_stream(&self, status: &GetWarpStatus) {
        if status.auto {
            return;
        }
        tokio::select! {
            biased;
            () = self.fetch.stopped() => {}
            () = runtime::publish_get_warp_stream(&self.core, status) => {}
        }
    }
}
