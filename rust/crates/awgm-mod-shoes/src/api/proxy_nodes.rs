//! The nodes of proxies as the running shoes has them: what it tells of them,
//! their delay tests and the node the user chooses (B83-B86).

use super::choice::{DELAY_TIMEOUT, Taken, keep, not_selectable, outcome};
use super::proxies::{no_node, place};
use super::*;
use crate::controller::{Node, failed};
use crate::link::node_key;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProxyNodes {
    pub(crate) id: String,
    /// The title of the proxy.
    pub(crate) name: String,
    /// The key of the node in use.
    pub(crate) now: Option<String>,
    /// That of an automatic group for UDP.
    pub(crate) udp_now: Option<String>,
    pub(crate) nodes: Vec<NodeNow>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NodeNow {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) delay_ms: Option<u16>,
    /// The latest test of the node did not get through (not merely none yet).
    pub(crate) failed: bool,
    pub(crate) udp: bool,
}

/// The key of a node `name` of `group`. The stand-in of a group without nodes
/// is none.
fn key_of<'a>(group: &str, name: &'a str) -> Option<&'a str> {
    let key = name.strip_prefix(group)?.strip_prefix('.')?;
    (key != "none").then_some(key)
}

/// Every proxy with the nodes shoes has of it, in their order.
pub(super) fn listed(data: &Data, engine: &BTreeMap<String, Node>) -> Vec<ProxyNodes> {
    data.proxies
        .iter()
        .map(|proxy| {
            let mut names = BTreeMap::new();
            for source in &proxy.sources {
                for entry in &source.nodes {
                    names.entry(node_key(&source.id, &entry.name)).or_insert(&entry.name);
                }
            }
            let group = Member::Proxy(proxy.id.clone()).engine_name();
            let found = engine.get(&group);
            let now = |name: Option<&String>| name.and_then(|n| key_of(&group, n)).map(str::to_owned);
            let members = found.into_iter().flat_map(|group| &group.all);
            let nodes = members.filter_map(|member| {
                let key = key_of(&group, member)?;
                let node = engine.get(member);
                Some(NodeNow {
                    name: (*names.get(key)?).clone(),
                    key: key.to_owned(),
                    delay_ms: latency(node),
                    failed: failed(node),
                    udp: node.is_some_and(|node| node.udp),
                })
            });
            ProxyNodes {
                id: proxy.id.clone(),
                name: proxy.title.clone(),
                now: now(found.and_then(|g| g.now.as_ref())),
                udp_now: now(found.and_then(|g| g.udp_now.as_ref())),
                nodes: nodes.collect(),
            }
        })
        .collect()
}

/// A node the proxy has and shoes is to have: on, and one it can use.
fn known(data: &Data, proxy: usize, key: &str) -> Result<(), Fail> {
    let proxy = &data.proxies[proxy];
    if !proxy.node_keys().contains(key) {
        return Err(no_node());
    }
    if !proxy.usable_keys(&data.model).contains(key) {
        return Err(Fail::module(400, "shoes.node_unused", "the node is off or cannot be used"));
    }
    Ok(())
}

async fn running(st: &St) -> Result<(Arc<Client>, BTreeMap<String, Node>), Fail> {
    let client = client(st)?;
    let of = Arc::clone(&client);
    let nodes = blocking(move || of.nodes_within(PATIENCE)).await?.map_err(engine_error)?;
    Ok((client, nodes))
}

/// The test of one node, or of every node shoes has of the proxy. A node that
/// is off or cannot be used is not among those.
pub(super) async fn delay(
    st: St,
    id: String,
    node: Option<String>,
    url: String,
) -> Result<Json<serde_json::Value>, Fail> {
    let data = st.store.get().clone();
    let at = place(&data, &id)?;
    if let Some(key) = &node {
        known(&data, at, key)?;
    }
    let (client, engine) = running(&st).await?;
    let group = Member::Proxy(id).engine_name();
    let members = engine.get(&group).map(|g| g.all.as_slice()).unwrap_or_default();
    if let Some(key) = node {
        let name = node_name(&group, &key);
        if !members.contains(&name) {
            let message = "shoes does not have the node now";
            return Err(Fail::module(400, "shoes.node_unused", message));
        }
        let result = blocking(move || client.delay(&name, &url, DELAY_TIMEOUT))
            .await?
            .map_err(engine_error)?;
        return Ok(Json(outcome(result)));
    }
    let (keys, names): (Vec<String>, Vec<String>) = members
        .iter()
        .filter_map(|member| Some((key_of(&group, member)?.to_owned(), member.clone())))
        .unzip();
    let results = blocking(move || client.delays(&names, &url, DELAY_TIMEOUT))
        .await?
        .map_err(engine_error)?;
    // As a test of a group: those that did not answer are absent.
    let answered: BTreeMap<String, u16> = keys
        .into_iter()
        .zip(results)
        .filter_map(|(key, result)| match result {
            Delay::Millis(ms) => Some((key, ms)),
            Delay::TimedOut | Delay::Failed => None,
        })
        .collect();
    Ok(Json(json!({ "members": answered })))
}

/// The node the user chooses in a proxy. A group of shoes that does not have
/// it (no link of the uplink, the proxy off) is given it once it does (B85).
pub(super) async fn choose(st: St, id: String, key: String) -> Result<StatusCode, Fail> {
    let _turn = st.selecting.lock().await;
    let data = st.store.get().clone();
    let at = place(&data, &id)?;
    let proxy = &data.proxies[at];
    if proxy.pick != PickModel::Manual {
        return Err(not_selectable("the proxy chooses its node itself"));
    }
    known(&data, at, &key)?;
    let (client, engine) = running(&st).await?;
    let group = Member::Proxy(id.clone()).engine_name();
    let name = node_name(&group, &key);
    let found = engine.get(&group).filter(|g| g.all.contains(&name));
    let now = found.map(|g| g.now.clone().unwrap_or_else(|| name.clone()));
    let before = now.as_deref().and_then(|now| key_of(&group, now));
    let taken = Taken {
        client,
        shown: [key.clone(), before.unwrap_or_default().to_owned()],
        put: now.map(|now| [name, now]),
        group,
    };
    let write = move |data: &mut Data| {
        let at = place(data, &id)?;
        let proxy = &mut data.proxies[at];
        if !proxy.node_keys().contains(&key) {
            return Err(no_node());
        }
        proxy.chosen = Some(key);
        Ok(())
    };
    keep(&st, taken, manager::PROXIES, write).await
}
