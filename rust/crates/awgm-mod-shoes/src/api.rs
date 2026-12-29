//! The API of the module behind the core's proxy, `/api/m/shoes/*`
//! (BEHAVIOR.md, "API and events").

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use awgm_proto::DIAGNOSTICS_PATH;
use awgm_proto::body;
use awgm_proto::core::{Core, CoreError};
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::log;
use awgm_proto::routes::{refusals, same_version};
use awgm_proto::tunnel::TunnelId;
use awgm_store::{StoreHandle, UpdateError};
use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::{get, post, put};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{RwLock, oneshot};

use crate::config::{GROUP_CHECK_URL, GROUP_PREFIX, PROXY_PREFIX, node_name};
use crate::controller::{Client, ControllerError, Delay, PATIENCE, latency};
use crate::data::{Data, GroupKindModel, LIST_ROUTE_LIMIT, Member, PickModel};
use crate::engine::{Engine, EngineInfo, Feature, missing_features};
use crate::firc::Firc;
use crate::manager::{self, Msg, Shared, Snapshot, lock};
use crate::tun;

/// The time one delay test may take, as the group checks of shoes have it.
const DELAY_TIMEOUT: Duration = Duration::from_secs(5);

mod model;
mod proxies;
mod proxy_nodes;
mod sources;
mod right;

#[cfg(test)]
pub(crate) use proxy_nodes::NodeNow;
pub(crate) use proxy_nodes::ProxyNodes;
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
    /// Read by every change that runs (B66). The stop asks to write: it waits for
    /// them, and no other begins.
    pub changes: Arc<RwLock<()>>,
}

pub fn router(st: St) -> Router {
    let app = Router::new()
        .route("/api/m/shoes/state", get(state))
        .route(DIAGNOSTICS_PATH, get(state))
        .route("/api/m/shoes/card", get(crate::card::get))
        .route("/api/m/shoes/enable", post(enable))
        .route("/api/m/shoes/disable", post(disable))
        .route("/api/m/shoes/model", get(model::get).put(model::put))
        .route("/api/m/shoes/nodes", get(nodes))
        .route("/api/m/shoes/delay", post(delay))
        .route("/api/m/shoes/select", post(select))
        .route("/api/m/shoes/proxies", get(proxies::list).post(proxies::create))
        .route("/api/m/shoes/proxies/{id}", put(proxies::update).delete(proxies::remove))
        .route("/api/m/shoes/proxies/{id}/sources", post(sources::add_source))
        .route(
            "/api/m/shoes/proxies/{id}/sources/{sid}",
            put(sources::update_source).delete(sources::remove_source),
        )
        .route("/api/m/shoes/proxies/{id}/sources/{sid}/reveal", get(sources::reveal))
        .route("/api/m/shoes/proxies/{id}/nodes/{key}", put(sources::set_node));
    same_version(refusals(app)).with_state(st)
}

/// What the core answered is passed on with its details.
pub fn from_core(error: CoreError) -> Fail {
    match error {
        CoreError::Api { status, body } => Fail(
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
            body,
        ),
        other => Fail::common(Code::Unavailable, other.to_string()),
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, Fail> {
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
    tokio::spawn(async move {
        let _running = running;
        change.await
    })
    .await
    .map_err(|e| Fail::common(Code::Internal, e.to_string()))?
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
    let snapshot = lock(&st.shared).snapshot.clone();
    let data = st.store.get();
    Ok(Json(StateOut {
        engine,
        missing,
        right,
        choices: data.model.choices(&data.choices),
        list_route_limit: LIST_ROUTE_LIMIT,
        client_dns: tun::CLIENT_DNS,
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

fn client(st: &St) -> Result<Arc<Client>, Fail> {
    lock(&st.shared)
        .client
        .clone()
        .ok_or_else(|| Fail::module(409, "shoes.not_running", "shoes is not running"))
}

fn engine_error(error: ControllerError) -> Fail {
    Fail::module(502, "shoes.engine_error", error.to_string())
}

/// The id of the tunnel or the proxy behind a name of the controller; the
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
    pub(crate) id: TunnelId,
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
    let known = st.core.tunnels().await.map_err(from_core)?;
    let data = st.store.get();
    let proxies = proxy_nodes::listed(&data, &nodes);
    let model = data.model.clone();
    let tunnels = model
        .tunnels()
        .into_iter()
        .map(|id| {
            // The checks of the groups go to the `via.` name (B14), `POST delay`
            // of a tunnel to its own.
            let names = [id.to_string(), format!("{GROUP_PREFIX}{id}")];
            TunnelNode {
                name: known.iter().find(|t| t.id == id).map(|t| t.name.clone()),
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DelayIn {
    tunnel: Option<TunnelId>,
    group: Option<String>,
    proxy: Option<String>,
    node: Option<String>,
    url: Option<String>,
}

fn outcome(result: Delay) -> serde_json::Value {
    match result {
        Delay::Millis(ms) => json!({ "outcome": "ok", "delayMs": ms }),
        Delay::TimedOut => json!({ "outcome": "timeout" }),
        Delay::Failed => json!({ "outcome": "failed" }),
    }
}

async fn delay(
    State(st): State<St>,
    raw: Result<Bytes, BytesRejection>,
) -> Result<Json<serde_json::Value>, Fail> {
    let DelayIn { tunnel, group, proxy, node, url } = body::json(raw)?;
    let url = url.unwrap_or_else(|| GROUP_CHECK_URL.to_owned());
    let model = st.store.get().model.clone();
    let unknown = || Fail::common(Code::NotFound, "the model has no such tunnel or group");
    match (tunnel, group, proxy, node) {
        (None, None, Some(id), node) => proxy_nodes::delay(st, id, node, url).await,
        (Some(id), None, None, None) => {
            if !model.tunnels().contains(&id) {
                return Err(unknown());
            }
            let client = client(&st)?;
            let result = blocking(move || client.delay(&id.to_string(), &url, DELAY_TIMEOUT))
                .await?
                .map_err(engine_error)?;
            Ok(Json(outcome(result)))
        }
        (None, Some(tag), None, None) => {
            if !model.groups.iter().any(|g| g.tag == tag) {
                return Err(unknown());
            }
            let client = client(&st)?;
            let result = blocking(move || client.group_delay(&tag, &url, DELAY_TIMEOUT))
                .await?
                .map_err(engine_error)?;
            let members: BTreeMap<&str, u16> = result
                .iter()
                .map(|(name, ms)| (id_of(name), *ms))
                .collect();
            Ok(Json(json!({ "members": members })))
        }
        _ => Err(Fail::common(
            Code::InvalidBody,
            "give one of tunnel, group or proxy",
        )),
    }
}

/// A member of a group, `{group, tunnel}` or `{group, proxy}`, or a node of a
/// proxy, `{proxy, node}`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectIn {
    group: Option<String>,
    tunnel: Option<TunnelId>,
    proxy: Option<String>,
    node: Option<String>,
}

async fn select(
    State(st): State<St>,
    raw: Result<Bytes, BytesRejection>,
) -> Result<StatusCode, Fail> {
    let SelectIn { group, tunnel, proxy, node } = body::json(raw)?;
    match (group, tunnel, proxy, node) {
        (Some(group), Some(id), None, None) => {
            whole(&st.clone(), choose(st, group, Member::Tunnel(id))).await
        }
        (Some(group), None, Some(id), None) => {
            whole(&st.clone(), choose(st, group, Member::Proxy(id))).await
        }
        (None, None, Some(id), Some(key)) => {
            whole(&st.clone(), proxy_nodes::choose(st, id, key)).await
        }
        _ => Err(Fail::common(
            Code::InvalidBody,
            "give group with tunnel or proxy, or proxy with node",
        )),
    }
}

fn not_selectable(message: &str) -> Fail {
    Fail::module(400, "shoes.not_selectable", message)
}

async fn choose(st: St, group: String, chosen: Member) -> Result<StatusCode, Fail> {
    let _turn = st.selecting.lock().await;
    let data = st.store.get();
    let Some(found) = data.model.groups.iter().find(|g| g.tag == group) else {
        return Err(Fail::common(Code::NotFound, "there is no such group"));
    };
    if found.kind != GroupKindModel::Selector {
        return Err(not_selectable("the group chooses its member itself"));
    }
    if !found.members.contains(&chosen) {
        return Err(Fail::common(Code::NotFound, "the group has no such member"));
    }
    let choices = data.model.choices(&data.choices);
    let before = choices.get(&group).expect("the group has a member");
    let taken = Taken {
        client: client(&st)?,
        put: Some([chosen.engine_name(), before.engine_name()]),
        shown: [chosen.to_string(), before.to_string()],
        group: group.clone(),
    };
    let write = move |data: &mut Data| {
        data.choices.insert(group, chosen);
        Ok(())
    };
    keep(&st, taken, manager::STATE, write).await
}

/// A choice on its way into shoes and the data file.
struct Taken {
    client: Arc<Client>,
    /// The name of the group in shoes.
    group: String,
    /// The member shoes is given and the one it goes back to; `None` when
    /// shoes does not have the chosen one now.
    put: Option<[String; 2]>,
    /// The same two, as a message names them.
    shown: [String; 2],
}

/// Gives shoes the choice and writes it with `write`; `resource` is published.
/// One that is not written is taken back from shoes. The caller has the lock of
/// the choices.
async fn keep(
    st: &St,
    taken: Taken,
    resource: &str,
    write: impl FnOnce(&mut Data) -> Result<(), Fail> + Send + 'static,
) -> Result<StatusCode, Fail> {
    let Taken { client, group, put, shown: [chosen, before] } = taken;
    let give = async |member: &str| {
        let (client, group, member) = (Arc::clone(&client), group.clone(), member.to_owned());
        blocking(move || client.select(&group, &member)).await
    };
    if let Some([member, _]) = &put {
        give(member).await?.map_err(engine_error)?;
    }
    // What shoes keeps of it is gone with the next start of the module.
    let error = match st.store.update(write).await {
        Ok(_) => {
            manager::publish_change(&st.core, resource).await;
            return Ok(StatusCode::NO_CONTENT);
        }
        Err(UpdateError::Rejected(e)) => return Err(e),
        Err(UpdateError::Io(e)) => e,
        // The module stops, and shoes with it.
        Err(UpdateError::Closed) => return Err(manager::gone()),
    };
    // The state gives the choice of the file, so shoes goes back to it.
    if let Some([_, back]) = &put
        && let Err(e) = give(back).await?
    {
        let message = format!(
            "the choice was not written: {error}. shoes did not go back to {before}: {e}. \
             {chosen} is in use until routing is disabled and enabled again, or the module is \
             restarted"
        );
        log::warn(&message);
        return Err(Fail::module(500, "shoes.choice_not_kept", message));
    }
    let message = format!("the choice was not written, {before} stays in use: {error}");
    Err(Fail::common(Code::Internal, message))
}
