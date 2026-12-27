//! Заботы о снятии занятости: брони старта, регистрации, создания и очереди пользователя.

use super::*;

pub(super) struct StartingRun {
    pub(super) kind: StartingKind,
    pub(super) seq: u64,
    pub(super) run_id: u64,
    pub(super) cancelled: bool,
    pub(super) cancel_tx: watch::Sender<bool>,
    pub(super) done_rx: watch::Receiver<bool>,
    pub(super) protected_keys: Vec<String>,
}

pub(super) struct StartingGuard {
    pub(super) inner: Arc<StdMutex<ScannerInner>>,
    pub(super) st: St,
    pub(super) seq: u64,
    pub(super) kind: StartingKind,
    pub(super) run_id: u64,
    pub(super) done_tx: watch::Sender<bool>,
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
pub(super) struct BgTaskGuard {
    pub(super) inner: Arc<StdMutex<ScannerInner>>,
    pub(super) id: u64,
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

pub(super) struct InFlightRegGuard {
    pub(super) inner: Arc<StdMutex<ScannerInner>>,
    pub(super) kind: InFlightRegKind,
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
    pub(super) inner: Arc<StdMutex<ScannerInner>>,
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
    pub(super) inner: Arc<StdMutex<ScannerInner>>,
}

impl Drop for UserTurn {
    fn drop(&mut self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.user_turns = g.user_turns.saturating_sub(1);
    }
}
