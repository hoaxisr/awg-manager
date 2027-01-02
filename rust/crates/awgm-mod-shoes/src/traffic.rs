//! The traffic of the proxies for the overview and the traffic monitor
//! (MODULES.md §6, B106). The core asks and keeps the history.

use std::collections::BTreeMap;

use awgm_proto::core::CoreError;
use awgm_proto::fail::Fail;
use awgm_proto::proxy_traffic::{LINES_MAX, ProxyLine, ProxyTraffic, Uplink, line_name};
use axum::extract::State;
use axum::response::Json;

use crate::api::{BUDGET, St, blocking, client, engine_error, late};
use crate::config::proxy_name;
use crate::controller::Carried;
use crate::data::{Data, Exit, ProxyModel};
use crate::exits::Exits;

/// The list of the proxies in the panel.
const PAGE: &str = "/engine/shoes/proxy";

pub(crate) async fn get(State(st): State<St>) -> Result<Json<ProxyTraffic>, Fail> {
    let data = st.store.get();
    let mut lines = Vec::new();
    if !data.proxies.is_empty() {
        let client = client(&st)?;
        let read = async { tokio::try_join!(blocking(move || client.traffic(BUDGET)), async { Ok(links(&st, &data).await?) }) };
        let (carried, links) = tokio::time::timeout(BUDGET, read).await.map_err(late)??;
        // A shoes that does not count has no lines: the panel would show zeros for traffic there is.
        if let Some(carried) = carried.map_err(engine_error)? {
            // More than that the core takes none of.
            lines.extend(data.proxies.iter().take(LINES_MAX).filter_map(|proxy| line(proxy, &carried, &links)));
        }
    }
    Ok(Json(ProxyTraffic { href: PAGE.to_owned(), lines }))
}

/// The devices of the tunnels, when a proxy goes through one. A connection of the
/// router is not asked for: the panel shows no traffic of it to count twice.
async fn links(st: &St, data: &Data) -> Result<BTreeMap<Exit, String>, CoreError> {
    if !data.proxies.iter().any(|proxy| matches!(proxy.uplink, Some(Exit::Tunnel(_)))) {
        return Ok(BTreeMap::new());
    }
    Ok(Exits::read(&st.core, &st.net, None).await?.links())
}

/// Every way out through the group of the proxy is its traffic, whichever node
/// it took and whichever group of the user chose it. `None`: an id only a file
/// changed by hand can have, which shoes does not get either.
fn line(proxy: &ProxyModel, carried: &[Carried], links: &BTreeMap<Exit, String>) -> Option<ProxyLine> {
    let group = proxy_name(&proxy.id);
    let own = carried.iter().filter(|way| way.chains.contains(&group));
    let (rx, tx) = own.fold((0, 0), |(rx, tx), way| (rx + way.download, tx + way.upload));
    Some(ProxyLine {
        id: proxy.id.parse().ok()?,
        name: line_name(&proxy.title).unwrap_or_else(|| proxy.id.clone()),
        rx,
        tx,
        uplink: proxy.uplink.as_ref().and_then(|exit| links.get(exit)).cloned().map(Uplink::Device),
    })
}
