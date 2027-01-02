//! The API of the module behind the core's proxy, `/api/m/shoes/*`
//! (BEHAVIOR.md, "API and events").

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use awgm_proto::{DIAGNOSTICS_PATH, SHARED_PATH, TRAFFIC_PATH};
use awgm_proto::body;
use awgm_proto::core::Core;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::log;
use awgm_proto::ndms::FRESH;
use awgm_proto::routes::{refusals, same_version};
use awgm_proto::whole;
use awgm_store::{StoreHandle, UpdateError};
use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::{get, post, put};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{Notify, RwLock, oneshot};
use tokio::time::error::Elapsed;

use crate::config::{GROUP_CHECK_URL, GROUP_PREFIX, PROXY_PREFIX, node_name};
use crate::controller::{Client, ControllerError, Delay, PATIENCE, latency};
use crate::data::{Data, Exit, GroupKindModel, LIST_ROUTE_LIMIT, Member, PickModel, ProxyReport, report};
use crate::engine::{Engine, EngineInfo, Feature, missing_features};
use crate::exits::{Exits, IfaceView};
use crate::firc::Firc;
use crate::manager::{self, Msg, Shared, Snapshot, lock};
use crate::shared;
use crate::tun;

mod autolist;
mod choice;
mod close;
mod model;
mod preview;
mod proxies;
mod proxy_nodes;
mod refresh;
mod sources;
mod right;
mod router_dns;
mod rule_match;

#[cfg(test)]
pub(crate) use proxy_nodes::NodeNow;
pub(crate) use proxy_nodes::ProxyNodes;
pub(crate) use refresh::{Downloads, keep_times, schedule};
pub(crate) use right::{RightOut, right};

#[derive(Clone)]
pub struct St {
    pub core: Core,
    pub store: StoreHandle<Data>,
    pub tx: Sender<Msg>,
    pub shared: Arc<Mutex<Shared>>,
    pub engine: Arc<Engine>,
    pub run_dir: PathBuf,
    /// The directory of the data file.
    pub data_dir: PathBuf,
    /// One validation at a time: they share a file.
    pub validating: Arc<tokio::sync::Mutex<()>>,
    /// One choice at a time: shoes and the data file end with the same one.
    pub selecting: Arc<tokio::sync::Mutex<()>>,
    pub firc: Firc,
    /// [`crate::exits::NET`].
    pub net: Arc<Path>,
    /// Read by every change that runs (B66). The stop asks to write: it waits for
    /// them, and no other begins.
    pub changes: Arc<RwLock<()>>,
    pub downloads: Arc<Downloads>,
    /// The sites of the autolist are to be read ([`crate::autolist::follow`]).
    pub autolist: Arc<Notify>,
}

pub fn router(st: St) -> Router {
    let app = Router::new()
        .route("/api/m/shoes/state", get(state))
        .route(DIAGNOSTICS_PATH, get(state))
        .route("/api/m/shoes/card", get(crate::card::get))
        .route(&format!("{SHARED_PATH}/{}", shared::CONNECTIONS), get(shared::connections))
        .route(TRAFFIC_PATH, get(crate::traffic::get))
        .route(&format!("{SHARED_PATH}/{}", shared::entry::ENTRY), get(shared::entry::get))
        .route("/api/m/shoes/enable", post(enable))
        .route("/api/m/shoes/disable", post(disable))
        .route("/api/m/shoes/model", get(model::get).put(model::put))
        .route("/api/m/shoes/model/autolist", get(autolist::get).put(autolist::put))
        .route("/api/m/shoes/model/rule-match", post(rule_match::post))
        .route("/api/m/shoes/ifaces", get(ifaces))
        .route("/api/m/shoes/router-dns", get(router_dns::get))
        .route("/api/m/shoes/nodes", get(nodes))
        .route("/api/m/shoes/delay", post(choice::delay))
        .route("/api/m/shoes/select", post(choice::select))
        .route("/api/m/shoes/connections/close", post(close::post))
        .route("/api/m/shoes/proxies", get(proxies::list).post(proxies::create))
        .route("/api/m/shoes/proxies/{id}", put(proxies::update).delete(proxies::remove))
        .route("/api/m/shoes/proxies/{id}/sources", post(sources::add_source))
        .route(
            "/api/m/shoes/proxies/{id}/sources/{sid}",
            put(sources::update_source).delete(sources::remove_source),
        )
        .route("/api/m/shoes/proxies/{id}/sources/{sid}/reveal", get(sources::reveal))
        .route("/api/m/shoes/proxies/{id}/sources/{sid}/refresh", post(refresh::post))
        .route("/api/m/shoes/sources/preview", post(preview::post))
        .route("/api/m/shoes/proxies/{id}/nodes/{key}", put(sources::set_node));
    same_version(refusals(app)).with_state(st)
}

pub(crate) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, Fail> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| Fail::common(Code::Internal, e.to_string()))
}

/// B66: a change in a task of its own. A client that goes away drops only the
/// wait for it. The commands of the manager need none: they run on its thread.
async fn whole<T: Send + 'static>(
    st: &St,
    change: impl Future<Output = Result<T, Fail>> + Send + 'static,
) -> Result<T, Fail> {
    let running = Arc::clone(&st.changes)
        .try_read_owned()
        .map_err(|_| manager::gone())?;
    whole::whole(async move {
        let _running = running;
        change.await
    })
    .await
}

async fn engine(st: &St) -> Result<Result<EngineInfo, String>, Fail> {
    let engine = Arc::clone(&st.engine);
    blocking(move || engine.detect().map_err(|e| e.to_string())).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StateOut {
    engine: EngineOut,
    missing: Vec<&'static str>,
    right: RightOut,
    /// The member of each selector, whether shoes runs or not.
    choices: BTreeMap<String, Member>,
    list_route_limit: usize,
    /// Off or on: a page has to name it when it is to be taken off the router.
    client_dns: &'static str,
    /// Counts only: the diagnostics report is this answer.
    proxy_counts: ProxyReport,
    autolist: Option<autolist::AutolistOut>,
    #[serde(flatten)]
    snapshot: Snapshot,
}

#[derive(Serialize, Default)]
struct EngineOut {
    status: &'static str,
    version: Option<String>,
    build: Option<String>,
    reason: Option<String>,
}

/// B49. The binary and the right are read now.
async fn state(State(st): State<St>) -> Result<Json<StateOut>, Fail> {
    let mut missing = Vec::new();
    let engine = match engine(&st).await? {
        Ok(EngineInfo::Ready { version, build }) => {
            missing = missing_features(version)
                .into_iter()
                .map(|feature| match feature {
                    Feature::DesyncReset => "desyncReset",
                    Feature::BandwidthTest => "bandwidthTest",
                })
                .collect();
            EngineOut {
                status: "ready",
                version: Some(version.to_string()),
                build: Some(build),
                reason: None,
            }
        }
        Ok(EngineInfo::Absent) => EngineOut {
            status: "absent",
            ..EngineOut::default()
        },
        Ok(EngineInfo::Unsupported(reason)) => EngineOut {
            status: "unsupported",
            reason: Some(reason.to_string()),
            ..EngineOut::default()
        },
        Err(e) => EngineOut {
            status: "unsupported",
            reason: Some(e),
            ..EngineOut::default()
        },
    };
    let right = right(&st).await?;
    let (snapshot, absent) = {
        let shared = lock(&st.shared);
        (shared.snapshot.clone(), shared.autolist_absent)
    };
    let data = st.store.get();
    Ok(Json(StateOut {
        engine,
        missing,
        right,
        choices: data.model.choices(&data.choices),
        list_route_limit: LIST_ROUTE_LIMIT,
        client_dns: tun::CLIENT_DNS,
        proxy_counts: report(&data, &st.downloads.seen()),
        autolist: autolist::state(&data, absent),
        snapshot,
    }))
}

async fn command(
    st: &St,
    msg: impl FnOnce(oneshot::Sender<Result<(), Fail>>) -> Msg,
) -> Result<StatusCode, Fail> {
    let (done, result) = oneshot::channel();
    st.tx.send(msg(done)).map_err(|_| manager::gone())?;
    result.await.map_err(|_| manager::gone())??;
    Ok(StatusCode::NO_CONTENT)
}

async fn enable(State(st): State<St>) -> Result<StatusCode, Fail> {
    command(&st, Msg::Enable).await
}

async fn disable(State(st): State<St>) -> Result<StatusCode, Fail> {
    command(&st, Msg::Disable).await
}

/// What was asked is about rules that are others now.
fn rules_changed() -> Fail {
    Fail::module(409, "shoes.rules_changed", "the rules have changed")
}

pub(crate) fn client(st: &St) -> Result<Arc<Client>, Fail> {
    lock(&st.shared)
        .client
        .clone()
        .ok_or_else(|| Fail::module(409, "shoes.not_running", "shoes is not running"))
}

pub(crate) fn engine_error(error: ControllerError) -> Fail {
    Fail::module(502, "shoes.engine_error", error.to_string())
}

/// How long shoes is waited for in all: the core gives up after 5 s.
pub(crate) const BUDGET: Duration = Duration::from_secs(4);

pub(crate) fn late(_: Elapsed) -> Fail {
    Fail::module(502, "shoes.engine_error", "shoes did not answer in time")
}

/// The connections of the router to choose from, and those in use (B89).
/// `?fresh=true`: from a list read anew.
async fn ifaces(State(st): State<St>, RawQuery(query): RawQuery) -> Result<Json<Vec<IfaceView>>, Fail> {
    let fresh = query.as_deref() == Some(FRESH);
    let exits = Exits::read(&st.core, &st.net, Some(fresh)).await.map_err(Fail::from)?;
    let data = st.store.get();
    let used = data.exits().into_iter().chain(data.model.named_exits()).collect();
    Ok(Json(exits.shown(&used)))
}

/// The member behind a name of the controller; the
/// `via.` and `px.` names stay inside.
fn id_of(name: &str) -> &str {
    let id = name.strip_prefix(GROUP_PREFIX);
    id.or_else(|| name.strip_prefix(PROXY_PREFIX)).unwrap_or(name)
}

#[derive(Serialize)]
pub(crate) struct NodesOut {
    pub(crate) tunnels: Vec<TunnelNode>,
    pub(crate) groups: Vec<GroupNode>,
    pub(crate) proxies: Vec<ProxyNodes>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TunnelNode {
    pub(crate) id: Exit,
    pub(crate) name: Option<String>,
    pub(crate) delay_ms: Option<u16>,
}

#[derive(Serialize)]
pub(crate) struct GroupNode {
    pub(crate) tag: String,
    pub(crate) kind: GroupKindModel,
    /// The id of a member, as those of `members`.
    pub(crate) now: Option<String>,
    pub(crate) members: Vec<String>,
}

/// B53.
pub(crate) async fn nodes(State(st): State<St>) -> Result<Json<NodesOut>, Fail> {
    read_nodes(st, PATIENCE).await.map(Json)
}

/// What [`nodes`] answers; shoes is waited for `patience` a read.
pub(crate) async fn read_nodes(st: St, patience: Duration) -> Result<NodesOut, Fail> {
    let client = client(&st)?;
    let nodes = blocking(move || client.nodes_within(patience))
        .await?
        .map_err(engine_error)?;
    let data = st.store.get();
    let used = data.model.exits();
    let known = Exits::read_for(&st.core, &st.net, &used).await.map_err(Fail::from)?;
    let proxies = proxy_nodes::listed(&data, &nodes);
    let model = data.model.clone();
    let tunnels = used
        .into_iter()
        .map(|id| {
            // The checks of the groups go to the `via.` name (B14), `POST delay`
            // of a tunnel to its own.
            let names = [id.to_string(), format!("{GROUP_PREFIX}{id}")];
            TunnelNode {
                name: known.name(&id),
                delay_ms: latency(names.iter().filter_map(|name| nodes.get(name))),
                id,
            }
        })
        .collect();
    let groups = model
        .groups
        .into_iter()
        .map(|group| GroupNode {
            now: nodes
                .get(&group.tag)
                .and_then(|n| n.now.as_deref())
                .map(|now| id_of(now).to_owned()),
            members: group.members.iter().map(Member::to_string).collect(),
            tag: group.tag,
            kind: group.kind,
        })
        .collect();
    Ok(NodesOut { tunnels, groups, proxies })
}
