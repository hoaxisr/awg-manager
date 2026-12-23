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
use tokio::sync::oneshot;

use crate::config::{GROUP_CHECK_URL, Secret, render};
use crate::controller::{Client, ControllerError, Delay};
use crate::data::{Data, GroupKindModel, Model};
use crate::engine::{EngineInfo, Feature, MINIMUM_VERSION, detect, missing_features};
use crate::manager::{self, Msg, Shared, Snapshot, lock};
use crate::process::{CheckError, ConfigFile, LaunchSpec};

/// The time one delay test may take, as the group checks of shoes have it.
const DELAY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct St {
    pub core: Core,
    pub store: StoreHandle<Data>,
    pub tx: Sender<Msg>,
    pub shared: Arc<Mutex<Shared>>,
    pub executable: PathBuf,
    pub run_dir: PathBuf,
    /// The directory of the data file.
    pub data_dir: PathBuf,
    /// One validation at a time: they share a file.
    pub validating: Arc<tokio::sync::Mutex<()>>,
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

async fn engine(st: &St) -> Result<Result<EngineInfo, String>, Fail> {
    let executable = st.executable.clone();
    blocking(move || detect(&executable, MINIMUM_VERSION).map_err(|e| e.to_string())).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StateOut {
    engine: EngineOut,
    missing: Vec<&'static str>,
    right: RightOut,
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
    Ok(Json(StateOut {
        engine,
        missing,
        right,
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
    let model: Model = body(raw)?;
    validate(&st, &model).await?;
    let set = move |data: &mut Data| {
        data.model = model;
        Ok::<(), std::convert::Infallible>(())
    };
    match st.store.update(set).await {
        Ok(Changed::Written) => {
            manager::publish_async(&st.core, manager::MODEL).await;
            st.tx.send(Msg::Converge).map_err(|_| manager::gone())?;
        }
        Ok(Changed::Unchanged) => {}
        Err(UpdateError::Rejected(never)) => match never {},
        Err(UpdateError::Io(e)) => return Err(Fail::common(Code::Internal, e.to_string())),
        Err(UpdateError::Closed) => return Err(manager::gone()),
    }
    Ok(StatusCode::NO_CONTENT)
}

fn invalid(message: String, field: Option<String>) -> Fail {
    let mut fail = Fail::module(400, "shoes.invalid_model", message);
    fail.1.details = field.map(|field| json!({ "field": field }));
    fail
}

async fn validate(st: &St, model: &Model) -> Result<(), Fail> {
    let known = st.core.tunnels().await.map_err(Fail::from_core)?;
    let stored = st.store.get().model.tunnels();
    for id in model.tunnels() {
        if !stored.contains(&id) && !known.iter().any(|t| t.id == id) {
            return Err(invalid(format!("there is no tunnel {id}"), None));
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
        .map_err(|e| invalid(e.to_string(), e.field))?;
    let Ok(engine @ EngineInfo::Ready { .. }) = engine(st).await? else {
        return Ok(());
    };
    let executable = st.executable.clone();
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
        Err(e @ CheckError::Rejected { .. }) => Err(invalid(e.to_string(), None)),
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
    name.strip_prefix(crate::config::GROUP_PREFIX)
        .unwrap_or(name)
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
        .map(|id| TunnelNode {
            name: known.iter().find(|t| t.id == id).map(|t| t.name.clone()),
            delay_ms: nodes.get(&id.to_string()).and_then(|n| n.latency()),
            id,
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
    let SelectIn { group, tunnel } = body(raw)?;
    let model = st.store.get().model.clone();
    let Some(found) = model.groups.iter().find(|g| g.tag == group) else {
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
    let member = format!("{}{tunnel}", crate::config::GROUP_PREFIX);
    let selector = group.clone();
    blocking(move || client.select(&selector, &member))
        .await?
        .map_err(engine_error)?;
    // What shoes keeps of it is gone with the next start of the module.
    let kept = st.store.update(move |data| {
        data.choices.insert(group, tunnel);
        Ok::<(), std::convert::Infallible>(())
    });
    match kept.await {
        Ok(_) => Ok(StatusCode::NO_CONTENT),
        Err(UpdateError::Rejected(never)) => match never {},
        Err(UpdateError::Io(e)) => Err(Fail::common(Code::Internal, e.to_string())),
        Err(UpdateError::Closed) => Err(manager::gone()),
    }
}
