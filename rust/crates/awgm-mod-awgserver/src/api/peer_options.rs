//! Подсказки окна клиента (B17, B42): адрес и готовые списки `AllowedIPs`. Чтение роутера в момент запроса.

use std::net::Ipv4Addr;

use awgm_proto::fail::Fail;
use axum::extract::{Path, RawQuery, State};
use axum::response::Json;
use serde::Serialize;

use crate::api::peers::lan;
use crate::api::server_id;
use crate::ops::St;
use crate::presets::presets;
use crate::subnet::{free_address, server_net};
use crate::{acl, check, conf};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerOptions {
    /// Первый свободный; нет — свободных не осталось.
    #[serde(skip_serializing_if = "Option::is_none")]
    address: Option<Ipv4Addr>,
    home_only: Vec<String>,
    all_but_home: Vec<String>,
}

/// `?dns=a,b` — DNS, вписанный в окне; не прислан — как у клиента без своего.
pub async fn get(State(st): State<St>, Path(id): Path<String>, RawQuery(query): RawQuery) -> Result<Json<PeerOptions>, Fail> {
    let data = st.store.get();
    let server = data.server(&server_id(&id)?)?;
    let own = check::ips(&asked(query.as_deref().unwrap_or_default()))?;
    // Без списка сегментов «только домашняя сеть» молча вышла бы без дома.
    let list = st.core.ndms_interfaces(true).await?;
    let dns: Vec<_> = conf::resolvers(server, &own, lan(&list)).iter().filter_map(|a| a.parse().ok()).collect();
    let ready = presets(server_net(server.address, server.prefix), &acl::chosen(server, &list), &dns);
    Ok(Json(PeerOptions { address: free_address(server), home_only: ready.home_only, all_but_home: ready.all_but_home }))
}

/// Адреса из `dns=`. Из того, что браузер кодирует, в списке IP бывают только запятая и двоеточие.
fn asked(query: &str) -> Vec<String> {
    let value = query.split('&').find_map(|p| p.strip_prefix("dns=")).unwrap_or_default();
    value.to_ascii_uppercase().replace("%2C", ",").replace("%3A", ":").split(',').map(str::to_owned).collect()
}

#[cfg(test)]
mod tests;
