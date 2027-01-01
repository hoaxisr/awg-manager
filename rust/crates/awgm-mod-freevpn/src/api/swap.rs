//! Смена и возврат сервера туннеля WARP; у ProtonVPN — от автоподмены.

use awgm_proto::check::CheckCause;
use awgm_proto::log;
use awgm_proto::tunnel::Tunnel;
use tokio::sync::watch;

use crate::autoswap;
use crate::data::{Place, SwapRecord, exclusions_for};
use crate::error::FreeVpnError;
use crate::get_warp::Before;
use crate::proton_http;
use crate::runtime::{self, CoreWriteError};
use crate::warp::{ApplyRequest, ApplyResult, AwgParams, BeforeWrite, PreparedWarpSwap, WarpAccount};
use super::unix_now;
use super::st::St;
use super::guards::{ensure_not_getting_warp, ensure_primary_key_not_scanning, reconcile_pending_if_any};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SwapStep {
    First,
    /// Прежний сервер этой же операции не ответил.
    Next,
    /// То же у туннеля, который она создала: это ещё создание, и имя даёт она.
    Created,
}

/// Кто меняет сервер.
pub(crate) enum SwapBy {
    /// `/apply`.
    User,
    /// Операция «Получить WARP».
    GetWarp(GetWarpPut),
}

pub(crate) struct GetWarpPut {
    pub cancel: watch::Receiver<bool>,
    pub ping_ms: u32,
    pub step: SwapStep,
    pub auto: Option<AutoPut>,
}

/// Операцию начала автоподмена.
pub(crate) struct AutoPut {
    pub cause: Option<CheckCause>,
    pub moved_to: Option<String>,
    /// Задержка, мс, из-за которой сервер искали (B87).
    pub slow: Option<u32>,
    /// Отпечаток маскировки, с которой операция туннель застала или которую поставила сама. Другую
    /// поставил человек.
    pub mask: String,
    /// Туннель получает и новый ключ.
    pub key: Option<Box<NewKey>>,
}

/// Новый ключ туннеля; его регистрация уже лежит в `pendingCreate`.
pub(crate) struct NewKey {
    pub account: WarpAccount,
    /// Открытый ключ, который Cloudflare не принял. У туннеля другой — его поставил человек.
    pub old: String,
}

/// Единый путь смены сервера для `/apply` (`action="swap"`) и стадии `swap` операции «Получить
/// WARP», B41, B47. Операция сама и есть то, чем занят поиск,
/// поэтому занятость она не проверяет и черновики регистраций не сводит: незавершённая регистрация
/// может ещё идти. От чужих правок на время `PUT` её защищает `mark_create_in_flight`, поэтому
/// `op_lock` она отпускает: остальные получают отказ сразу, а не ждут ядро (B48).
/// `None` — операция отменена до отправки `PUT`, туннель не тронут; у автоподмены — ещё и когда
/// туннель к этому времени ожил, выключен либо выключена она сама. Новый ключ тогда остаётся в
/// `pendingCreate`: его снимает тот, кто получил.
pub(crate) async fn warp_swap_unified(
    st: &St,
    mut put: ApplyRequest,
    by: SwapBy,
) -> Result<Option<ApplyResult>, FreeVpnError> {
    let (get_warp_cancel, ping_ms, step, mut auto) = match by {
        SwapBy::User => (None, 0, SwapStep::First, None),
        SwapBy::GetWarp(GetWarpPut { cancel, ping_ms, step, auto }) => (Some(cancel), ping_ms, step, auto),
    };
    let key = auto.as_mut().and_then(|a| a.key.take());
    let created = step == SwapStep::Created;
    let result = {
        let lock = st.op_lock.lock().await;
        if get_warp_cancel.is_none() {
            ensure_not_getting_warp(st)?;
        }
        let mut data = st.data();
        if put.reuse_account {
            ensure_primary_key_not_scanning(st, &data)?;
        }
        let mut snapshot = st.snapshot(&data).await?;
        if get_warp_cancel.is_none() {
            reconcile_pending_if_any(st, &mut data, &mut snapshot).await?;
        }
        let target_id = put.target_id.trim();
        let tun = snapshot.get_tunnel(put.mode, target_id)?;
        let raw_t = snapshot.raw_tunnel(target_id).ok_or_else(|| {
            FreeVpnError::TunnelsUnavailable("туннель исчез из снимка перед обновлением".to_owned())
        })?;
        // Маскировку за время операции поправил человек: сменится только сервер.
        if auto.as_ref().is_some_and(|a| a.mask != runtime::mask_print(&raw_t.interface.awg)) {
            put.awg = None;
            put.protocol.clear();
        }
        // `/apply` туннель ProtonVPN сюда не приводит: там другой путь, и ключ уходит вместе с сервером.
        let proton = match &auto {
            Some(_) if tun.is_proton => Some(proton_http::server_for_auto(&data, &tun, &put.endpoint)?),
            _ => None,
        };
        let prepared = match &proton {
            Some(srv) => PreparedWarpSwap::same_mask(&tun, &srv.endpoint),
            None => PreparedWarpSwap::prepare(&data, &tun, snapshot.tunnels(), &put, created)?,
        };
        let tunnel_id = runtime::tunnel_id(&prepared.target_id)?;
        let old = &raw_t.peer.endpoint;
        let old_colo = data.colo_of(target_id, old).map(str::to_owned);
        let found = get_warp_cancel.is_some();
        let place_at = |since| match &proton {
            Some(srv) => Place::for_proton(&srv.city, &srv.endpoint, since),
            None => Place::new(&put.colo, &prepared.target_endpoint, since, found),
        };
        let colo = place_at(0)
            .map(|p| p.colo)
            .or_else(|| old_colo.clone().filter(|_| *old == prepared.target_endpoint));
        let body = match &proton {
            Some(srv) => runtime::build_proton_edit_body(&raw_t, &srv.endpoint, &srv.public_key, None)?,
            None => {
                let body = runtime::build_swap_body(
                    &raw_t,
                    &prepared.target_endpoint,
                    prepared.new_name.as_deref(),
                    &prepared.swap_opts,
                    exclusions_for(&data.config, colo.as_deref()),
                    key.as_ref().map(|k| &k.account),
                );
                serde_json::to_value(&body).map_err(|e| FreeVpnError::InvalidInput(format!("тело PUT: {e}")))?
            }
        };
        // Перевод на новый ключ мог начаться раньше операции.
        let _core_write = proton.as_ref().map(|_| st.proton_rt.begin_core_write()).transpose()?;

        if get_warp_cancel.as_ref().is_some_and(|c| *c.borrow())
            || auto.as_ref().is_some_and(|a| {
                !(autoswap::wanted(&data, &snapshot, &raw_t, step != SwapStep::First, a.slow.is_some())
                    && key.as_ref().is_none_or(|k| raw_t.public_key.as_ref() == Some(&k.old))
                    && st.auto().book.placing(target_id, old, &prepared.target_endpoint))
            })
        {
            return Ok(None);
        }
        // С этого места регистрация — туннеля, а не черновик: чей ключ у него в итоге, скажет ядро.
        if let Some(key) = &key {
            let (id, account) = (prepared.target_id.clone(), key.account.clone());
            let begun = st.update(move |d| {
                d.begin_rekey(&id, account);
                Ok(())
            });
            if let Err(e) = begun.await {
                st.auto().book.not_placed(target_id);
                return Err(e);
            }
        }
        let new_key = key.as_ref().map(|k| k.account.public_key.as_str());
        let lock = get_warp_cancel.is_none().then_some(lock);
        let written = match st.core.edit_tunnel(&tunnel_id, &body).await.map_err(runtime::write_error) {
            Ok(()) => Ok(()),
            Err(CoreWriteError::Definite(err)) => Err(err),
            Err(CoreWriteError::Ambiguous(err)) => {
                check_swap_applied(st, &prepared, &raw_t.peer.endpoint, new_key, err).await
            }
        };
        let unsure = match written {
            Ok(()) => None,
            // Сервер, может быть, сменён: итог скажет проверка, и ему нужна запись в истории. Не
            // сменён — исполнитель её уберёт.
            Err(e @ FreeVpnError::OutcomeUnknown(_)) if auto.is_some() => Some(e),
            Err(e) => {
                if auto.is_some() {
                    st.auto().book.not_placed(target_id);
                }
                if let Some(key) = &key {
                    let _lock = st.op_lock.lock().await;
                    let (mode, id, old) = (prepared.target_mode, prepared.target_id.clone(), key.old.clone());
                    match st.update(move |d| Ok(d.settle_key(mode, &id, &old))).await {
                        Ok(true) => st.wake_retire(None),
                        Ok(false) => {}
                        // Сведёт следующее чтение туннелей.
                        Err(e) => log::warn(format_args!("новый ключ туннеля {target_id} не убран: {e}")),
                    }
                }
                return Err(e);
            }
        };

        // Сервер уже сменён: отказ записи истории, места и отпечатка не делает смену неудачной.
        let _lock = match lock {
            Some(lock) => lock,
            None => st.op_lock.lock().await,
        };
        let now = unix_now() as u64;
        let place = place_at(now);
        // Место и отпечаток прежнего сервера затирать нечем: встал ли новый, неизвестно.
        let place = place.filter(|_| unsure.is_none());
        let id = prepared.target_id.clone();
        // Тот же сервер — правка одной маскировки, а не смена.
        let swapped = raw_t.peer.endpoint != prepared.target_endpoint;
        let record = ((swapped || key.is_some()) && !created).then(|| SwapRecord {
            at: now,
            auto: auto.is_some(),
            cause: auto.as_ref().and_then(|a| a.cause),
            slow_ms: auto.as_ref().and_then(|a| a.slow),
            moved_to: auto.and_then(|a| a.moved_to),
            old_endpoint: raw_t.peer.endpoint.clone(),
            new_endpoint: prepared.target_endpoint.clone(),
            old_colo: old_colo.unwrap_or_default(),
            colo: colo.unwrap_or_default(),
            ping_ms,
            verdict: None,
            closed: false,
            unsure: unsure.is_some(),
            new_key: key.is_some(),
        });
        // Снаружи `None` — маскировку смена не трогала.
        let opts = &prepared.swap_opts;
        let mask = match (&opts.awg, opts.protocol) {
            (Some(awg), protocol) => Some(runtime::generated_mask_print(awg, protocol)),
            // WireGuard — без маскировки, терять нечего.
            (None, Some(wg)) => Some(runtime::generated_mask_print(&AwgParams::default(), Some(wg))),
            (None, None) => None,
        };
        let mask = mask.filter(|_| unsure.is_none());
        let mode = prepared.target_mode;
        let new_key = new_key.filter(|_| unsure.is_none()).map(str::to_owned);
        let saved = st
            .update(move |d| {
                d.set_place(&id, place);
                if let Some(record) = record {
                    d.record_swap(&id, record, step == SwapStep::Next);
                }
                if let Some(mask) = mask {
                    d.set_mask(&id, mask);
                }
                Ok(new_key.is_some_and(|key| d.settle_key(mode, &id, &key)))
            })
            .await;
        match saved {
            Ok(true) => st.wake_retire(None),
            Ok(false) => {}
            Err(e) => log::warn(format_args!(
                "история, место сервера и отпечаток маскировки туннеля {} не записаны: {e}",
                prepared.target_id
            )),
        }
        if let Some(e) = unsure {
            return Err(e);
        }

        let final_name = prepared
            .new_name
            .clone()
            .unwrap_or_else(|| prepared.current_name.clone());
        let before = BeforeWrite {
            enabled: raw_t.enabled,
            handshake: raw_t.handshake,
            reason: raw_t.reason,
        };
        prepared.finish(final_name, before)
    };

    st.publish("apply_swap").await;
    Ok(Some(result))
}

/// Возвращает туннелю сервер, маскировку и место, с которыми его застала операция (B67, B88). Не трогает
/// его, если сервер `from`, который она поставила, сменил человек либо туннель выключен или удалён.
/// Маскировка возвращается, только если нынешняя (отпечаток `mask`) — от операции, а не от человека.
/// `moved` — прежний сервер работал; иначе он нужен, только пока правка так и не применена.
/// `endpoint` этого не говорит: сервер уже новый, но маршрут к нему не встал — а в `endpoint` ещё прежний.
/// Туннелю ProtonVPN сменили ключ — прежний сервер ему уже не нужен: тот от другой учётной записи.
/// `true` — прежний сервер снова в записи туннеля.
pub(crate) async fn return_server(
    st: &St,
    before: &Before,
    from: &str,
    mask: &str,
    moved: bool,
) -> Result<bool, FreeVpnError> {
    // До чтения: перевод на новый ключ между чтением и записью иначе не заметить.
    let _core_write = before.proton.then(|| st.proton_rt.begin_core_write()).transpose()?;
    let snapshot = st.snapshot(&st.data()).await?;
    let now = snapshot.own_auto().find(|t| t.id == before.tunnel.id);
    let same_key = |t: &Tunnel| !before.proton || t.public_key == before.tunnel.public_key;
    let needed = |t: &Tunnel| (moved || t.stale) && same_key(t);
    let Some(now) = now.filter(|t| t.enabled && t.peer.endpoint == from && needed(t)) else {
        return Ok(false);
    };
    let own_mask = runtime::mask_print(&now.interface.awg) == mask;
    let body = serde_json::to_value(runtime::build_return_body(now, &before.tunnel, own_mask))
        .map_err(|e| FreeVpnError::InvalidInput(format!("тело PUT: {e}")))?;
    match st.core.edit_tunnel(&now.id, &body).await.map_err(runtime::write_error) {
        Ok(()) => {}
        Err(CoreWriteError::Definite(err)) => return Err(err),
        // Исход неизвестен: один раз перечитываем туннель, как после обычной смены.
        Err(CoreWriteError::Ambiguous(err)) => {
            let old = &before.tunnel;
            let read = st.snapshot(&st.data()).await;
            let mut own = read.iter().flat_map(|s| s.own_auto());
            if !own.any(|t| t.id == old.id && t.peer.endpoint == old.peer.endpoint) {
                return Err(err);
            }
        }
    }
    let _lock = st.op_lock.lock().await;
    let (id, from) = (before.tunnel.id.to_string(), from.to_owned());
    let (place, mask) = (before.place.clone(), before.mask.clone().filter(|_| own_mask));
    st.update(move |d| {
        d.undo_swap(&id, &from, place, mask);
        Ok(true)
    })
    .await
}

/// Исход `PUT` неизвестен (обрыв, 5xx): один раз перечитывает туннель. `Ok` — сервер сменён. Уходил и
/// новый ключ — решает он: по нему видно и судьбу регистраций.
async fn check_swap_applied(
    st: &St,
    prepared: &PreparedWarpSwap,
    old_endpoint: &str,
    new_key: Option<&str>,
    err: FreeVpnError,
) -> Result<(), FreeVpnError> {
    let unknown = |why: &str| {
        log::warn(format_args!(
            "исход смены сервера туннеля {} неизвестен: {err}; {why}",
            prepared.target_id
        ));
        FreeVpnError::OutcomeUnknown(
            "неизвестно, применилась ли смена сервера — проверьте туннель, прежде чем повторять"
                .to_owned(),
        )
    };
    let t = st.reread_tunnel(&prepared.target_id, &unknown).await?;
    if let Some(new_key) = new_key {
        let key = t.public_key.as_deref().ok_or_else(|| unknown("ключа туннеля ядро не назвало"))?;
        return if key == new_key { Ok(()) } else { Err(err) };
    }
    let applied = t.peer.endpoint == prepared.target_endpoint;
    if applied && old_endpoint == prepared.target_endpoint {
        return Err(unknown("прежний и новый адрес совпадают"));
    }
    if applied { Ok(()) } else { Err(err) }
}
