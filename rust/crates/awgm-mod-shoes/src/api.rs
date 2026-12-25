//! The API of the module behind the core's proxy, `/api/m/shoes/*`
//! (BEHAVIOR.md, "API and events").

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use awgm_proto::core::{Core, CoreError};
use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::tunnel::TunnelId;
use awgm_proto::{HEADER_CORE_VERSION, VERSION};
use awgm_store::{Changed, StoreHandle, UpdateError};
use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{RwLock, oneshot};

use crate::config::{GROUP_CHECK_URL, GROUP_PREFIX, Secret, render};
use crate::controller::{Client, ControllerError, Delay, latency};
use crate::data::{Data, GroupKindModel, LIST_ROUTE_LIMIT, Model};
use crate::engine::{Engine, EngineInfo, Feature, missing_features};
use crate::firc::{self, Firc};
use crate::log;
use crate::manager::{self, Msg, Shared, Snapshot, lock};
use crate::process::{CheckError, ConfigFile, LaunchSpec};
use crate::tun;

/// The time one delay test may take, as the group checks of shoes have it.
const DELAY_TIMEOUT: Duration = Duration::from_secs(5);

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
    Router::new()
        .route("/api/m/shoes/state", get(state))
        .route("/api/m/shoes/enable", post(enable))
        .route("/api/m/shoes/disable", post(disable))
        .route("/api/m/shoes/model", get(model_get).put(model_put))
        .route("/api/m/shoes/nodes", get(nodes))
        .route("/api/m/shoes/delay", post(delay))
        .route("/api/m/shoes/select", post(select))
        .fallback(|| async { Fail::common(Code::NotFound, "no such path") })
        .method_not_allowed_fallback(|| async {
            Fail::common(Code::MethodNotAllowed, "the method is not supported")
        })
        .layer(middleware::from_fn(same_version))
        .with_state(st)
}

/// An error body of the contract (`MODULES.md` §0) with its status.
#[derive(Debug, Clone)]
pub struct Fail(StatusCode, ErrorBody);

impl Fail {
    pub fn common(code: Code, message: impl Into<String>) -> Fail {
        let status = StatusCode::from_u16(code.status()).expect("a status of Code");
        Fail(status, ErrorBody::new(code, message))
    }

    /// A code of this module, `shoes.…`.
    pub fn module(status: u16, code: &str, message: impl Into<String>) -> Fail {
        let body = ErrorBody {
            code: code.to_owned(),
            message: message.into(),
            details: None,
        };
        Fail(StatusCode::from_u16(status).expect("a valid status"), body)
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
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}

/// B54: only a request of the module's own core version.
async fn same_version(req: Request, next: Next) -> Response {
    let got = req
        .headers()
        .get(HEADER_CORE_VERSION)
        .and_then(|v| v.to_str().ok());
    if got != Some(VERSION) {
        let msg = format!(
            "the core has version {}, the module {VERSION}",
            got.unwrap_or("none")
        );
        return Fail::common(Code::VersionMismatch, msg).into_response();
    }
    next.run(req).await
}

fn body<T: DeserializeOwned>(body: Result<Bytes, BytesRejection>) -> Result<T, Fail> {
    let raw = body.map_err(|e| match e.status() {
        StatusCode::PAYLOAD_TOO_LARGE => {
            Fail::common(Code::BodyTooLarge, "the body is longer than 2 MiB")
        }
        _ => Fail::common(Code::InvalidBody, e.body_text()),
    })?;
    serde_json::from_slice(&raw).map_err(|e| Fail::common(Code::InvalidBody, e.to_string()))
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
    choices: BTreeMap<String, TunnelId>,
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

#[derive(Serialize, Default)]
struct RightOut {
    held: bool,
    holder: Option<String>,
    /// The service outside AWGM that has its lock: with the right shoes is not
    /// started, without it an enable is refused.
    lock: Option<String>,
    error: Option<String>,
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
    let right = match st.core.exclusive().await {
        // The core looks at the locks for a holder only.
        Ok(state) if state.holder.is_none() => {
            let firc = st.firc.clone();
            let locked = blocking(move || firc.locked()).await?;
            // Asked after the lock was read: it is the module's own command
            // that holds it (B55). Its end is published.
            if lock(&st.shared).releasing {
                RightOut::default()
            } else {
                RightOut {
                    lock: matches!(locked, Ok(true)).then(|| firc::TITLE.to_owned()),
                    error: locked
                        .err()
                        .map(|e| format!("the lock of FIRC was not read: {e}")),
                    ..RightOut::default()
                }
            }
        }
        Ok(state) => {
            let holder = state.holder.map(|h| h.to_string());
            RightOut {
                held: holder.as_deref() == Some("shoes"),
                holder,
                ..RightOut::default()
            }
        }
        // Only the holder is answered with an error about the locks.
        Err(CoreError::Api { status, body }) => {
            let lock = body.details.as_ref().and_then(|d| d["lock"].as_str());
            RightOut {
                held: true,
                holder: Some("shoes".to_owned()),
                lock: lock.map(str::to_owned),
                error: (status != 409).then_some(body.message),
            }
        }
        Err(e) => return Err(Fail::from_core(e)),
    };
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

async fn model_get(State(st): State<St>) -> Json<Model> {
    Json(st.store.get().model.clone())
}

/// B42: checked whole, then written.
async fn model_put(
    State(st): State<St>,
    raw: Result<Bytes, BytesRejection>,
) -> Result<StatusCode, Fail> {
    let model = body(raw)?;
    whole(&st.clone(), set_model(st, model)).await
}

async fn set_model(st: St, model: Model) -> Result<StatusCode, Fail> {
    validate(&st, &model).await?;
    let set = move |data: &mut Data| {
        data.model = model;
        Ok::<(), std::convert::Infallible>(())
    };
    match st.store.update(set).await {
        Ok(Changed::Written) => {
            manager::publish_async(&st.core, manager::MODEL).await;
            // Without a manager the module is stopping: the next start converges.
            let _ = st.tx.send(Msg::Converge);
        }
        Ok(Changed::Unchanged) => {}
        Err(UpdateError::Rejected(never)) => match never {},
        Err(UpdateError::Io(e)) => return Err(Fail::common(Code::Internal, e.to_string())),
        Err(UpdateError::Closed) => return Err(manager::gone()),
    }
    Ok(StatusCode::NO_CONTENT)
}

fn invalid(message: String, details: Option<serde_json::Value>) -> Fail {
    let mut fail = Fail::module(400, "shoes.invalid_model", message);
    fail.1.details = details;
    fail
}

async fn validate(st: &St, model: &Model) -> Result<(), Fail> {
    let known = st.core.tunnels().await.map_err(Fail::from_core)?;
    let stored = st.store.get().model.tunnels();
    for (field, id) in model.named_tunnels() {
        if !stored.contains(id) && !known.iter().any(|t| t.id == *id) {
            let message = format!("{field}: there is no tunnel {id}");
            return Err(invalid(message, Some(json!({ "field": field }))));
        }
    }
    let _turn = st.validating.lock().await;
    let dir = st.run_dir.join("validate");
    let config = model
        .engine_config(
            &BTreeMap::new(),
            "opkgtun0",
            &dir,
            &st.data_dir,
            &Secret::new("check"),
        )
        .map_err(|e| {
            let message = e.to_string();
            invalid(message, e.field.map(|field| json!({ "field": field })))
        })?;
    let Ok(engine @ EngineInfo::Ready { .. }) = engine(st).await? else {
        return Ok(());
    };
    let executable = st.engine.executable().to_path_buf();
    let checked = blocking(move || {
        std::fs::create_dir_all(&dir).map_err(CheckError::Io)?;
        let file = ConfigFile::in_dir(&dir);
        file.stage(&render(&config).expect("it has just rendered"))
            .map_err(CheckError::Io)?;
        LaunchSpec::authorize(executable, file, &engine)
            .expect("the engine is ready")
            .check(&config.controller.secret)
    })
    .await?;
    match checked {
        Ok(()) => Ok(()),
        // shoes names no place in the model.
        Err(e @ CheckError::Rejected { .. }) => {
            Err(invalid(e.to_string(), Some(json!({ "stage": "check" }))))
        }
        Err(e) => Err(Fail::common(Code::Internal, e.to_string())),
    }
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

/// The id behind a name of the controller; the `via.` names stay inside.
fn tunnel_of(name: &str) -> &str {
    name.strip_prefix(GROUP_PREFIX).unwrap_or(name)
}

#[derive(Serialize)]
struct NodesOut {
    tunnels: Vec<TunnelNode>,
    groups: Vec<GroupNode>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TunnelNode {
    id: TunnelId,
    name: Option<String>,
    delay_ms: Option<u16>,
}

#[derive(Serialize)]
struct GroupNode {
    tag: String,
    kind: GroupKindModel,
    now: Option<String>,
    members: Vec<TunnelId>,
}

/// B53.
async fn nodes(State(st): State<St>) -> Result<Json<NodesOut>, Fail> {
    let client = client(&st)?;
    let nodes = blocking(move || client.nodes())
        .await?
        .map_err(engine_error)?;
    let known = st.core.tunnels().await.map_err(Fail::from_core)?;
    let model = st.store.get().model.clone();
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
                .map(|now| tunnel_of(now).to_owned()),
            tag: group.tag,
            kind: group.kind,
            members: group.members,
        })
        .collect();
    Ok(Json(NodesOut { tunnels, groups }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DelayIn {
    tunnel: Option<TunnelId>,
    group: Option<String>,
    url: Option<String>,
}

async fn delay(
    State(st): State<St>,
    raw: Result<Bytes, BytesRejection>,
) -> Result<Json<serde_json::Value>, Fail> {
    let DelayIn { tunnel, group, url } = body(raw)?;
    let url = url.unwrap_or_else(|| GROUP_CHECK_URL.to_owned());
    let model = st.store.get().model.clone();
    let unknown = || Fail::common(Code::NotFound, "the model has no such tunnel or group");
    match (tunnel, group) {
        (Some(id), None) => {
            if !model.tunnels().contains(&id) {
                return Err(unknown());
            }
            let client = client(&st)?;
            let result = blocking(move || client.delay(&id.to_string(), &url, DELAY_TIMEOUT))
                .await?
                .map_err(engine_error)?;
            Ok(Json(match result {
                Delay::Millis(ms) => json!({ "outcome": "ok", "delayMs": ms }),
                Delay::TimedOut => json!({ "outcome": "timeout" }),
                Delay::Failed => json!({ "outcome": "failed" }),
            }))
        }
        (None, Some(tag)) => {
            if !model.groups.iter().any(|g| g.tag == tag) {
                return Err(unknown());
            }
            let client = client(&st)?;
            let result = blocking(move || client.group_delay(&tag, &url, DELAY_TIMEOUT))
                .await?
                .map_err(engine_error)?;
            let members: BTreeMap<&str, u16> = result
                .iter()
                .map(|(name, ms)| (tunnel_of(name), *ms))
                .collect();
            Ok(Json(json!({ "members": members })))
        }
        _ => Err(Fail::common(
            Code::InvalidBody,
            "give either tunnel or group",
        )),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectIn {
    group: String,
    tunnel: TunnelId,
}

async fn select(
    State(st): State<St>,
    raw: Result<Bytes, BytesRejection>,
) -> Result<StatusCode, Fail> {
    let choice = body(raw)?;
    whole(&st.clone(), choose(st, choice)).await
}

async fn choose(st: St, SelectIn { group, tunnel }: SelectIn) -> Result<StatusCode, Fail> {
    let _turn = st.selecting.lock().await;
    let data = st.store.get();
    let Some(found) = data.model.groups.iter().find(|g| g.tag == group) else {
        return Err(Fail::common(Code::NotFound, "there is no such group"));
    };
    if found.kind != GroupKindModel::Selector {
        return Err(Fail::module(
            400,
            "shoes.not_selectable",
            "the group chooses its member itself",
        ));
    }
    if !found.members.contains(&tunnel) {
        return Err(Fail::common(Code::NotFound, "the group has no such member"));
    }
    let client = client(&st)?;
    let put = async |member: &TunnelId| {
        let (client, group) = (Arc::clone(&client), group.clone());
        let member = format!("{GROUP_PREFIX}{member}");
        blocking(move || client.select(&group, &member)).await
    };
    put(&tunnel).await?.map_err(engine_error)?;
    // What shoes keeps of it is gone with the next start of the module.
    let (of, to) = (group.clone(), tunnel.clone());
    let kept = st.store.update(move |data| {
        data.choices.insert(of, to);
        Ok::<(), std::convert::Infallible>(())
    });
    let error = match kept.await {
        Ok(_) => {
            manager::publish_async(&st.core, manager::STATE).await;
            return Ok(StatusCode::NO_CONTENT);
        }
        Err(UpdateError::Rejected(never)) => match never {},
        Err(UpdateError::Io(e)) => e,
        // The module stops, and shoes with it.
        Err(UpdateError::Closed) => return Err(manager::gone()),
    };
    // The state gives the choice of the file, so shoes goes back to it.
    let choices = data.model.choices(&data.choices);
    let before = choices.get(&group).expect("the group has a member");
    let Err(e) = put(before).await? else {
        let message = format!("the choice was not written, {before} stays in use: {error}");
        return Err(Fail::common(Code::Internal, message));
    };
    let message = format!(
        "the choice was not written: {error}. shoes did not go back to {before}: {e}. {tunnel} is \
         in use until routing is disabled and enabled again, or the module is restarted"
    );
    log::warn(&message);
    Err(Fail::module(500, "shoes.choice_not_kept", message))
}
