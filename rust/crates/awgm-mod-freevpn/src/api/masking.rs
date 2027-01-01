//! `POST /masking`: маскировка одного подключения — туннелю и в настройки (B90).

use awgm_proto::body;
use awgm_proto::fail::Fail;
use axum::body::Bytes;
use axum::extract::State;
use axum::extract::rejection::BytesRejection;
use axum::response::Json;
use serde::Deserialize;
use serde_json::{Value, json};

use super::ops::spawn_account_op;
use super::require_ready;
use super::scanner::publish_applied;
use super::st::St;
use super::swap::{SwapBy, look, swap_locked};
use crate::data::ModuleData;
use crate::error::FreeVpnError;
use crate::runtime;
use crate::scanner::FindJunkApplyRequest;
use crate::warp::{self, ApplyRequest, AwgParams, Protocol};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MaskingRequest {
    tunnel_id: String,
    awg: Option<AwgParams>,
    run_id: Option<u64>,
    attempt: Option<u32>,
}

enum Masking {
    /// Дана человеком: проверена, сигнатура собрана.
    Own(AwgParams),
    /// Попытка подбора.
    Picked(FindJunkApplyRequest),
}

impl MaskingRequest {
    fn masking(&mut self) -> Result<Masking, FreeVpnError> {
        match (self.awg.take(), self.run_id, self.attempt) {
            (Some(awg), None, None) => Ok(Masking::Own(warp::resolve_awg_for_conf(&awg, None, Protocol::Awg)?)),
            (None, Some(run_id), attempt) => Ok(Masking::Picked(FindJunkApplyRequest {
                run_id,
                attempt: attempt.unwrap_or_default(),
                ..FindJunkApplyRequest::default()
            })),
            _ => Err(FreeVpnError::InvalidInput(
                "нужна либо маскировка (awg), либо подбор (runId)".to_owned(),
            )),
        }
    }
}

pub(super) async fn masking_post(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, Fail> {
    require_ready(&st)?;
    let mut req: MaskingRequest = body::json(b)?;
    let masking = req.masking()?;
    let awg = spawn_account_op(st, None, move |st| async move {
        let _turn = st.scanner.yield_auto().await;
        set_masking(&st, req.tunnel_id, masking).await
    })
    .await?;
    Ok(Json(json!({"awg": awg})))
}

/// Сначала туннель, потом настройки: отказ ядра их не меняет. Весь путь — под одним `op_lock`, иначе
/// встречная правка оставила бы в настройках не то, что в туннеле. Настройки и отметка, чья маскировка, —
/// одной записью файла.
async fn set_masking(st: &St, id: String, masking: Masking) -> Result<AwgParams, FreeVpnError> {
    let lock = st.op_lock.lock().await;
    let seen = look(st, true, false).await?;
    let tunnel = seen
        .snapshot
        .raw_tunnel(&id)
        .ok_or_else(|| FreeVpnError::TunnelGone(format!("туннель {id} не найден")))?;
    let (awg, picked) = match masking {
        Masking::Own(awg) => (awg, None),
        Masking::Picked(req) => {
            let now = runtime::warp_awg_from_proto(&tunnel.interface.awg);
            let (awg, attempt) = st.scanner.find_junk_coordinator_snapshot().pick(&req, &now)?;
            (awg, Some((req.run_id, attempt)))
        }
    };
    let put = ApplyRequest {
        action: "swap".to_owned(),
        endpoint: tunnel.peer.endpoint,
        colo: String::new(),
        mode: None,
        target_id: id.clone(),
        name: String::new(),
        address_v4: String::new(),
        protocol: String::new(),
        awg: Some(awg.clone()),
        reuse_account: false,
    };
    let own = picked.is_none();
    let save = move |d: &mut ModuleData| {
        if own {
            d.set_mask(&id, None);
        }
        d.set_awg(awg)
    };
    let Some((_, saved, lock)) = swap_locked(st, lock, seen, put, SwapBy::User, save).await? else {
        return Err(FreeVpnError::Upstream("смена маскировки отменена".to_owned()));
    };
    let saved = saved?;
    let applied = picked.and_then(|(run_id, n)| st.scanner.mark_find_junk_applied(run_id, n));
    drop(lock);
    publish_applied(st, "masking_saved", applied).await;
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{OWN_ID, state_with_own_tunnel, written};

    // B90: настройки и отметка «собрал модуль» — одной записью файла, сервер и поля туннеля — из одного чтения.
    #[tokio::test]
    async fn settings_and_mark_in_one_write() {
        let (_dir, fake, st) = state_with_own_tunnel("fv-mask-one-write").await;
        st.update(|d| {
            d.set_mask(OWN_ID, Some("собрана модулем".to_owned()));
            Ok(())
        })
        .await
        .unwrap();
        let seen = written(&st, |d| (d.masks.len(), d.config.awg.jc));
        let own = Masking::Own(AwgParams { jc: 11, ..AwgParams::default() });
        set_masking(&st, OWN_ID.to_owned(), own).await.unwrap();
        tokio::task::yield_now().await;
        assert_eq!(*seen.lock().unwrap(), [(0, 11)]);
        let calls = fake.requests();
        let put = calls.iter().position(|r| r.method == "PUT").unwrap();
        assert_eq!(calls[..put].iter().filter(|r| r.path == "/tunnels").count(), 1);
    }

    // Правка настроек, ждущая замка, встаёт после всей смены, а не между туннелем и настройками.
    #[tokio::test]
    async fn nothing_gets_between_the_tunnel_and_the_settings() {
        let (_dir, _fake, st) = state_with_own_tunnel("fv-mask-lock").await;
        let later = async {
            let _lock = st.op_lock.lock().await;
            st.update(|d| {
                d.config.awg.jc = 5;
                Ok(())
            })
            .await
        };
        let own = Masking::Own(AwgParams { jc: 11, ..AwgParams::default() });
        let (masking, later) = tokio::join!(set_masking(&st, OWN_ID.to_owned(), own), later);
        assert_eq!((masking.unwrap().jc, later.is_ok()), (11, true));
        assert_eq!(st.data().config.awg.jc, 5);
    }
}
