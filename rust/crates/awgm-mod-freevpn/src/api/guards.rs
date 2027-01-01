//! Проверки перед записью: занятость сканером и хвосты незавершённых созданий.

use crate::data::ModuleData;
use crate::error::FreeVpnError;
use crate::module;
use crate::runtime::SnapshotDir;
use crate::warp::WarpAccount;
use crate::warp_http::{self, LicenseSlot};
use super::Route;
use super::st::St;

pub(crate) fn ensure_not_getting_warp(st: &St) -> Result<(), FreeVpnError> {
    if st.scanner.is_operation_busy_for_account() {
        return Err(FreeVpnError::ScannerBusy(
            "выполняется операция «Получить WARP» или завершается фоновая регистрация — дождитесь завершения или отмените её"
                .to_owned(),
        ));
    }
    Ok(())
}

fn ensure_key_not_scanning(st: &St, pub_key: &str) -> Result<(), FreeVpnError> {
    ensure_not_getting_warp(st)?;
    let key = pub_key.trim();
    if key.is_empty() {
        return Ok(());
    }
    if st.scanner.is_key_protected(key) {
        return Err(FreeVpnError::KeyInUse {
            message: "ключ учётной записи WARP занят активным или подготавливаемым сканером — остановите скан"
                .to_owned(),
            tunnels: Vec::new(),
        });
    }
    Ok(())
}

pub(super) fn ensure_primary_key_not_scanning(st: &St, data: &ModuleData) -> Result<(), FreeVpnError> {
    ensure_not_getting_warp(st)?;
    if let Some(acct) = &data.account {
        ensure_key_not_scanning(st, &acct.public_key)?;
    }
    Ok(())
}

pub(super) fn ensure_slot_not_scanning(
    st: &St,
    data: &ModuleData,
    slot: &LicenseSlot,
) -> Result<(), FreeVpnError> {
    match slot.account(data) {
        Some(acct) => ensure_key_not_scanning(st, &acct.public_key),
        None => ensure_not_getting_warp(st),
    }
}

pub(super) fn ensure_scan_slot_not_scanning(st: &St, data: &ModuleData) -> Result<(), FreeVpnError> {
    if let Some(acct) = &data.scan_account {
        ensure_key_not_scanning(st, &acct.public_key)?;
    }
    Ok(())
}

/// Под `op_lock` сводит незавершённые `pending_create` и `pending_register` со снимком ядра
/// до проверок занятости ключа и владения, затем перечитывает состояние и снимок.
pub(super) async fn reconcile_pending_if_any(
    st: &St,
    data: &mut ModuleData,
    snapshot: &mut SnapshotDir,
) -> Result<(), FreeVpnError> {
    if data.pending_create.is_some() || data.pending_register.is_some() {
        let snap_rec = snapshot.clone();
        st.update(move |d| {
            module::reconcile_pending_create(d, &snap_rec);
            module::reconcile_pending_register(d);
            Ok(())
        })
        .await?;
        *data = st.data();
        *snapshot = st.snapshot(data).await?;
    }
    Ok(())
}

/// Под `op_lock` переносит брошенный черновик `pending_register` в `pending_retire` (без `GET /tunnels`).
pub(super) async fn reconcile_pending_register_if_any(
    st: &St,
    data: &mut ModuleData,
) -> Result<(), FreeVpnError> {
    if data.pending_register.is_some() {
        st.update(|d| Ok(module::reconcile_pending_register(d)))
            .await?;
        *data = st.data();
    }
    Ok(())
}

/// Хвост `pending_create` от прежнего сбоя для операций, которые `op_lock` поверх сети не держат: сводит
/// его с ядром, затем перечитывает состояние и снимок.
pub(super) async fn reconcile_draft_if_any(
    st: &St,
    data: &mut ModuleData,
    snapshot: &mut SnapshotDir,
    route: Route,
) -> Result<(), FreeVpnError> {
    if data.pending_create.is_none() {
        return Ok(());
    }
    let snap_rec = snapshot.clone();
    let queued = {
        let _short_lock = st.op_lock.lock().await;
        st.update(move |d| Ok(module::reconcile_pending_create(d, &snap_rec))).await?
    };
    if queued {
        st.wake_retire(route);
    }
    *data = st.data();
    *snapshot = st.snapshot(data).await?;
    Ok(())
}

/// Единый откат записи туннеля, до которой дело не дошло: `temp` — её временная регистрация. Делегирует
/// `warp_http::rollback_and_clear_pending_create` и при переносе в `pendingRetire` будит фоновое снятие.
pub(super) async fn abort_pending_create(
    st: &St,
    temp: Option<&WarpAccount>,
    create_route: Route,
    move_to_retire_on_fail: bool,
) {
    let queued = warp_http::rollback_and_clear_pending_create(
        &st.fetch,
        &st.store,
        temp,
        create_route.clone(),
        move_to_retire_on_fail,
        move_to_retire_on_fail.then_some(&st.op_lock),
    )
    .await;
    if queued {
        st.wake_retire(create_route);
    }
}
