//! Смена сервера вместе с ключом: прежний Cloudflare не принимает (B68).

use awgm_proto::log;

use crate::autoswap;
use crate::error::FreeVpnError;
use crate::runtime::SnapshotDir;
use crate::warp::{self, ApplyRequest, ApplyResult};
use crate::warp_http::{self, DraftParams};
use super::guards::{abort_pending_create, reconcile_draft_if_any};
use super::st::St;
use super::swap::{GetWarpPut, NewKey, SwapBy, SwapStep, warp_swap_unified};
use super::{effective_route, unix_now};

/// Получает туннелю вместо ключа `old` новый и ставит его одной записью с сервером. `None` — операция
/// отменена, туннель не тронут. Регистрация, которая до туннеля не дошла, снимается.
pub(crate) async fn swap_with_new_key(
    st: &St,
    req: ApplyRequest,
    mut put: GetWarpPut,
    old: String,
) -> Result<Option<ApplyResult>, FreeVpnError> {
    let id = req.target_id.clone();
    let mut data = st.data();
    let mut snapshot = st.snapshot(&data).await?;
    reconcile_draft_if_any(st, &mut data, &mut snapshot, None).await?;
    let same = req.mode.and_then(|mode| snapshot.raw_tunnel(mode, &id)).filter(|t| t.public_key.as_ref() == Some(&old));
    if !same.is_some_and(|t| autoswap::wanted(&data, &snapshot, &t, put.step != SwapStep::First)) {
        return Ok(None);
    }

    let own = data.tunnel_accounts.iter().find(|ta| Some(ta.tunnel_mode) == req.mode && ta.tunnel_id == id);
    let own = own.map(|ta| &ta.account).filter(|a| warp::should_carry_license(Some(a)));
    let route = effective_route(None, &data.config.warp_api_route);
    let draft = DraftParams {
        relay_base: "",
        secret: warp_http::random_secret_bytes()?,
        now_unix: unix_now(),
        route: route.clone(),
        address_v4: address_of(&snapshot, &id)?,
        donor: own.or(data.account.as_ref()),
        cancel_rx: Some(&put.cancel),
        move_to_retire_on_fail: true,
        op_lock: Some(&st.op_lock),
    };
    let got = warp_http::register_draft(&st.fetch, &st.store, draft).await;
    if !st.data().pending_retire.is_empty() {
        st.wake_retire(route.clone());
    }
    let got = got.map_err(|e| {
        FreeVpnError::KeyNotRenewed(format!(
            "Cloudflare не принимает ключ туннеля {id}, а новый получить не удалось: {e}"
        ))
    })?;
    let Some((account, warnings)) = got else {
        return Ok(None);
    };
    let renewed = id.clone();
    st.update(move |d| {
        d.renewed_keys.insert(renewed);
        Ok(())
    })
    .await?;

    let draft_id = account.id.clone();
    if let Some(auto) = &mut put.auto {
        auto.key = Some(Box::new(NewKey { account, old }));
    }
    let result = warp_swap_unified(st, req, SwapBy::GetWarp(put)).await;
    if let Some(left) = st.data().pending_create.filter(|p| p.account.id == draft_id) {
        abort_pending_create(st, Some(&left.account), route, true).await;
    }
    if let Ok(Some(_)) = &result {
        log::info(format_args!(
            "туннель {id} получил новый ключ WARP: прежний Cloudflare не принимает — серверы отвечали \
             поиску, а туннелю нет"
        ));
        if let Some(why) = warnings.first() {
            log::warn(format_args!("WARP+ на новый ключ туннеля {id} не перенесён полностью: {why:?}"));
        }
    }
    result
}

/// Адрес туннеля с новым ключом: прежний, если им не пользуется другой туннель, иначе свободный.
fn address_of(snapshot: &SnapshotDir, id: &str) -> Result<String, FreeVpnError> {
    let now = snapshot.tunnels().iter().find(|t| t.id == id).map_or("", |t| t.address_v4.as_str());
    let shared = snapshot.tunnels().iter().any(|t| t.id != id && t.address_v4 == now);
    if !now.is_empty() && !shared {
        return Ok(now.to_owned());
    }
    warp::resolve_create_address_v4("", now, snapshot.used_ipv4())
}
