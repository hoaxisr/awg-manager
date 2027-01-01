//! Исход `PUT`, на который ядро не ответило.

use super::*;

/// Исход `PUT` неизвестен (обрыв, 5xx): один раз перечитывает туннель. `Ok` — правка применена. Уходил и
/// новый ключ — решает он: по нему видно и судьбу регистраций. Сервер прежний — решает маскировка, если
/// она уходила.
pub(super) async fn check_swap_applied(
    st: &St,
    prepared: &PreparedWarpSwap,
    old: &Tunnel,
    new_key: Option<&str>,
    err: FreeVpnError,
) -> Result<(), FreeVpnError> {
    let same_server = old.peer.endpoint == prepared.target_endpoint;
    let mask = runtime::written_awg(&prepared.swap_opts).filter(|_| same_server);
    let what = if mask.is_some() { "новая маскировка" } else { "смена сервера" };
    let unknown = |why: &str| {
        log::warn(format_args!(
            "исход правки туннеля {} неизвестен: {err}; {why}",
            prepared.target_id
        ));
        FreeVpnError::OutcomeUnknown(format!(
            "неизвестно, применилась ли {what} — проверьте туннель, прежде чем повторять"
        ))
    };
    let t = st.reread_tunnel(&prepared.target_id, &unknown).await?;
    if let Some(new_key) = new_key {
        let key = t.public_key.as_deref().ok_or_else(|| unknown("ключа туннеля ядро не назвало"))?;
        return if key == new_key { Ok(()) } else { Err(err) };
    }
    if let Some(mask) = mask {
        let now = runtime::mask_print(&t.interface.awg);
        return if now == runtime::mask_print(&mask) {
            Ok(())
        } else if now == runtime::mask_print(&old.interface.awg) {
            Err(err)
        } else {
            Err(unknown("у туннеля не прежняя маскировка и не новая"))
        };
    }
    let applied = t.peer.endpoint == prepared.target_endpoint;
    if applied && same_server {
        return Err(unknown("прежний и новый адрес совпадают"));
    }
    if applied { Ok(()) } else { Err(err) }
}
