//! Следующие серверы туннеля ProtonVPN — для автоподмены (B82).

use super::*;

/// Учётная запись, на ключе которой стоит туннель. Ключ автоподмена не меняет, поэтому с истёкшим или
/// прежним ей делать нечего.
fn account_of<'a>(d: &'a ModuleData, tun: &TunnelRef, now: i64) -> Result<&'a ProtonAccount, FreeVpnError> {
    let acct = d.proton.as_ref().ok_or_else(|| FreeVpnError::NoAccount("ProtonVPN не подключён".to_owned()))?;
    if acct.is_expired(now) {
        return Err(FreeVpnError::ProtonKeyExpired(
            "срок ключа ProtonVPN истёк — нажмите «Сменить ключ»".to_owned(),
        ));
    }
    if tun.local_public_key.trim() != acct.public_key.trim() {
        return Err(FreeVpnError::Conflict(format!(
            "туннель «{}» ещё не переведён на новый ключ ProtonVPN",
            tun.name
        )));
    }
    Ok(acct)
}

/// Чем заменить сервер туннеля: порядок — списка учётной записи, умершие у этого туннеля — последними.
/// Нынешнего и уже поставленных за обрыв (`tried`) нет.
pub(crate) fn next_servers(
    d: &ModuleData,
    tun: &TunnelRef,
    tried: &[String],
    now: i64,
) -> Result<Vec<ProtonServer>, FreeVpnError> {
    let acct = account_of(d, tun, now)?;
    let dead = d.dead_servers(&tun.id);
    let fresh = |s: &&ProtonServer| s.endpoint != tun.endpoint && !tried.contains(&s.endpoint);
    let mut next: Vec<ProtonServer> = acct.servers.iter().filter(fresh).cloned().collect();
    next.sort_by_key(|s| dead.contains(&s.endpoint));
    Ok(next)
}

/// Сервер `endpoint` из списка учётной записи — своему туннелю ProtonVPN.
pub(crate) fn server_for_auto(
    d: &ModuleData,
    tun: &TunnelRef,
    endpoint: &str,
) -> Result<ProtonServer, FreeVpnError> {
    check_owned_proton_target(tun, tun.mode, &tun.id, d)?;
    let srv = d.proton.as_ref().and_then(|p| p.find_server(endpoint));
    srv.cloned().ok_or_else(|| FreeVpnError::NoWorkingAttempt(format!("сервера {endpoint} больше нет в списке ProtonVPN")))
}
