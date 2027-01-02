//! Сервер `core.sock` для модулей (MODULES.md §1–2): опознание по `Awgm-Module` и pid
//! соединения (`SO_PEERCRED`), права из манифеста (`Granted`), ручки туннелей, событий и NDMS.

mod adopt;
mod backup;
mod describe;
mod egress;
mod ifaces;
mod policies;
mod shared;
mod tunnel_adopt;
mod tunnels;
mod wireguard;

use std::collections::{HashSet, VecDeque};
use std::convert::Infallible;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, ready};

use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::events::{Blocked, CoreEvent, Publish, Ready};
use awgm_proto::exclusive::ExclusiveState;
use awgm_proto::manifest::Manifest;
use awgm_proto::name::ModuleName;
use awgm_proto::ndms::{AclSet, CreateIface, CreatedIface, WriteReply, WriteReq};
use awgm_proto::ports::{PortState, PortView};
use awgm_proto::publications::{PublicationPut, PublicationView};
use awgm_proto::whole::whole;
use awgm_proto::{CORE_SOCK_FILE, HEADER_MODULE, check_sock_len};
use axum::Router;
use axum::extract::connect_info::{ConnectInfo, Connected};
use axum::extract::{FromRequestParts, Path as UrlPath, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::sse::{self, Sse};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{delete, get, post, put};
use axum::serve::IncomingStream;
use tokio::net::UnixListener;

use crate::bus::{Bus, Event, Key, ModuleKey, Sub, SubKind};
use crate::data::CoreData;
use crate::grant::{self, Cap, Granted, NdmsRead, NdmsWrite};
use crate::http::{ApiError, App, Raw, body, label, port_key, stopping};
use crate::module::exclusive::{Exclusive, Refusal};
use crate::module::ports::{self, Ports};
use crate::module::publications::{self, Publications};
use crate::module::{Modules, ReadyError};
use crate::ndms::facade::{GuestError, Ndms};
use crate::store::StoreHandle;
use crate::tunnel::link;

/// Предел тела `POST /events`: событие — ключ и малые данные, оно копируется каждому
/// подписчику панели.
const EVENT_BODY_MAX: usize = 16 * 1024;

pub struct CoreSock {
    /// `None` — ядро удаляется (`awgm-core cleanup`): `/tunnels*`, `/policies*` и `/backup*` — 503.
    pub app: Option<App>,
    pub ndms: Ndms,
    pub store: StoreHandle<CoreData>,
    pub bus: Bus,
    pub modules: Modules,
    pub exclusive: Exclusive,
    pub ports: Ports,
    pub publications: Publications,
}

#[derive(Clone)]
pub(super) struct St {
    s: Arc<CoreSock>,
    /// Модули с созданием интерфейса в полёте: не больше одного на модуль. Иначе параллельные
    /// создания одного модуля встают в очередь замка создания впереди старта туннеля ядра.
    creating: Arc<Mutex<HashSet<ModuleName>>>,
}

/// Сокет `run_dir/core.sock`: каталог 0700 (и существующий — его раньше создаёт читатель
/// spool с другими правами), старый файл снимается, сокет 0600 (MODULES.md §8).
pub fn bind(run_dir: &Path) -> Result<UnixListener, String> {
    let path = run_dir.join(CORE_SOCK_FILE);
    check_sock_len(&path)?;
    let err = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(run_dir).map_err(|e| err(run_dir, e))?;
    // `mode` у `DirBuilder` режется umask и не касается существующего каталога.
    std::fs::set_permissions(run_dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| err(run_dir, e))?;
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(err(&path, e)),
        _ => {}
    }
    let l = UnixListener::bind(&path).map_err(|e| err(&path, e))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).map_err(|e| err(&path, e))?;
    Ok(l)
}

pub fn router(s: CoreSock) -> Router {
    let st = St { s: Arc::new(s), creating: Arc::default() };
    Router::new()
        .route("/ready", post(ready_h))
        .route("/blocked", post(blocked_h))
        .route("/exclusive", get(exclusive_get).post(exclusive_take).delete(exclusive_free))
        .route("/ports", get(ports_list))
        .route("/ports/{proto}/{port}", put(port_put).delete(port_delete))
        .route("/publications", get(publications_list))
        .route("/publications/{name}", put(publication_put).delete(publication_delete))
        .route("/events", get(events_get).post(events_post))
        .route("/tunnels", get(tunnels::list).post(tunnels::create))
        .route("/tunnels/{id}", get(tunnels::view).put(tunnels::edit))
        .route("/tunnels/{id}/adopt", post(tunnel_adopt::post).delete(tunnel_adopt::delete))
        .route("/tunnels/{id}/check", get(tunnels::check))
        .route("/ndms/interfaces", get(ifaces::list).post(iface_create))
        .route("/ndms/interfaces/{id}", delete(iface_remove))
        .route("/ndms/interfaces/{id}/adopt", post(adopt::post).delete(adopt::delete))
        .route("/ndms/interfaces/{id}/acl", put(iface_acl))
        .route("/ndms/interfaces/{id}/description", put(describe::put))
        .route("/ndms/interfaces/{id}/egress", get(egress::get))
        .route("/ndms/wireguard", get(wireguard::list))
        .route("/ndms/rci/{*path}", get(rci_read))
        .route("/ndms/write", post(ndms_write))
        .route("/shared/{key}", get(shared::get))
        .merge(policies::routes())
        .merge(backup::routes())
        .fallback(|| async { ApiError::new(Code::NotFound, "нет такого пути") })
        .method_not_allowed_fallback(|| async { ApiError::new(Code::MethodNotAllowed, "метод не поддерживается") })
        .with_state(st)
}

pub async fn serve(l: UnixListener, r: Router, stop: impl Future<Output = ()> + Send + 'static) -> std::io::Result<()> {
    axum::serve(l, r.into_make_service_with_connect_info::<Peer>()).with_graceful_shutdown(stop).await
}

/// pid процесса на другом конце соединения (`SO_PEERCRED`); `None` — ядро ОС не сказало.
#[derive(Clone, Copy)]
struct Peer(Option<i32>);

impl Connected<IncomingStream<'_, UnixListener>> for Peer {
    fn connect_info(s: IncomingStream<'_, UnixListener>) -> Peer {
        Peer(s.io().peer_cred().ok().and_then(|c| c.pid()))
    }
}

/// Опознанный модуль: имя из заголовка, модуль установлен, pid соединения — pid процесса,
/// запущенного ядром.
pub struct Caller {
    pub name: ModuleName,
    pub pid: i32,
    pub manifest: Arc<Manifest>,
}

impl FromRequestParts<St> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, st: &St) -> Result<Caller, ApiError> {
        let deny = |why: &str| ApiError::new(Code::Forbidden, why);
        let name: ModuleName = parts
            .headers
            .get(HEADER_MODULE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| deny("нет или негоден заголовок Awgm-Module"))?;
        let manifest = st.s.modules.manifest(name.as_str()).ok_or_else(|| deny("модуль не установлен"))?;
        let peer = parts.extensions.get::<ConnectInfo<Peer>>().and_then(|c| c.0.0);
        match (peer, st.s.modules.pid(name.as_str())) {
            (Some(p), Some(m)) if p == m => Ok(Caller { name, pid: p, manifest }),
            _ => Err(deny("запрос не от процесса модуля")),
        }
    }
}

/// Право из манифеста опознанного модуля (П14): без него обработчик не получит `Granted` и
/// не позовёт метод фасада.
impl<C: Cap> FromRequestParts<St> for Granted<C> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, st: &St) -> Result<Granted<C>, ApiError> {
        let caller = Caller::from_request_parts(parts, st).await?;
        Granted::from_manifest(&caller.manifest).ok_or_else(|| {
            ApiError::new(Code::CapabilityMissing, format!("нет права {}", C::CAP.as_str()))
                .with_details(serde_json::json!({ "capability": C::CAP.as_str() }))
        })
    }
}

pub(crate) fn guest_error(e: GuestError) -> ApiError {
    match e {
        GuestError::Invalid(m) => ApiError::new(Code::InvalidBody, m),
        GuestError::NotOwned => ApiError::new(Code::NotOwned, "интерфейс не принадлежит модулю"),
        GuestError::Rejected(errs) => {
            let message = errs.iter().map(|(_, m)| m.as_str()).collect::<Vec<_>>().join("; ");
            let errors: Vec<_> = errs.iter().map(|(i, m)| serde_json::json!({ "index": i, "message": m })).collect();
            ApiError::new(Code::NdmsRejected, message).with_details(serde_json::json!({ "errors": errors }))
        }
        GuestError::Timeout => ApiError::new(Code::NdmsTimeout, "NDMS не ответил: запись могла примениться"),
        GuestError::Unavailable(m) => ApiError::new(Code::Unavailable, m),
        GuestError::Internal(m) => ApiError::new(Code::Internal, m),
        GuestError::SharedList(m) => ApiError::new(Code::NotOwned, m),
        GuestError::Unknown(m) => ApiError::new(Code::NotFound, m),
        GuestError::Taken(m) => ApiError::new(Code::Conflict, m),
        GuestError::Exists(id) => ApiError::new(Code::Conflict, format!("интерфейс с этим ownId уже есть: {id}"))
            .with_details(serde_json::json!({ "id": id })),
    }
}

async fn ready_h(State(st): State<St>, c: Caller, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    let r: Ready = body(&b)?;
    match st.s.modules.ready(&c.name, &r.version, r.contract).await {
        Ok(()) => Ok(StatusCode::NO_CONTENT),
        Err(ReadyError::VersionMismatch) => {
            let why = if c.name.is_third_party() {
                format!("контракт модуля {}, ядра {}", r.contract, awgm_proto::CONTRACT)
            } else {
                format!("версия модуля {}, ядра {}", r.version, crate::VERSION)
            };
            Err(ApiError::new(Code::VersionMismatch, why))
        }
    }
}

async fn blocked_h(State(st): State<St>, c: Caller, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    let r: Blocked = body(&b)?;
    st.s.modules.blocked(&c.name, r.dep).await;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) fn refused(e: Refusal) -> ApiError {
    let (code, details) = match &e {
        Refusal::Undeclared => (Code::Forbidden, None),
        Refusal::Held(m) => (Code::Conflict, Some(serde_json::json!({ "holder": m }))),
        Refusal::Busy(t) => (Code::Conflict, Some(serde_json::json!({ "lock": t }))),
        Refusal::Internal(_) => (Code::Internal, None),
    };
    let a = ApiError::new(code, e.text());
    match details {
        Some(d) => a.with_details(d),
        None => a,
    }
}

async fn exclusive_get(State(st): State<St>, c: Caller) -> Result<Json<ExclusiveState>, ApiError> {
    st.s.exclusive.get(&c.name).await.map(Json).map_err(refused)
}

async fn exclusive_take(State(st): State<St>, c: Caller) -> Result<StatusCode, ApiError> {
    st.s.exclusive.take(&c.name).await.map_err(refused)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn exclusive_free(State(st): State<St>, c: Caller) -> Result<StatusCode, ApiError> {
    st.s.exclusive.free(&c.name).await.map_err(refused)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Поток модуля: `connected`, текущее `viewers`, затем события ядра, кроме `module.changed`
/// о самом модуле и `shared.changed` не из его `reads`, и адресованные ему. Переполнение подписки — конец потока.
struct ModuleEvents {
    head: VecDeque<CoreEvent>,
    sub: Sub,
    me: ModuleName,
    manifest: Arc<Manifest>,
}

impl futures_core::Stream for ModuleEvents {
    type Item = Result<sse::Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let frame = |e: &CoreEvent| Some(Ok(sse::Event::default().event(e.name()).data(e.data().to_string())));
        if let Some(e) = self.head.pop_front() {
            return Poll::Ready(frame(&e));
        }
        loop {
            let Some(e) = ready!(Pin::new(&mut self.sub).poll_next(cx)) else { return Poll::Ready(None) };
            match &*e {
                Event::Core(CoreEvent::ModuleChanged { name, .. }) if *name == self.me => {}
                Event::Core(CoreEvent::SharedChanged { key }) if !self.manifest.reads.contains(key) => {}
                Event::Core(c) => {
                    if let CoreEvent::ModuleChanged { name, .. } = c {
                        let this = &mut *self;
                        this.head.extend(shared::of(&this.manifest, name));
                    }
                    return Poll::Ready(frame(c));
                }
                Event::Module { to, event } if *to == self.me => return Poll::Ready(frame(event)),
                Event::Module { .. } | Event::Invalidated { .. } | Event::Stream { .. } => {}
            }
        }
    }
}

async fn events_get(State(st): State<St>, c: Caller) -> Response {
    let bus = &st.s.bus;
    // Подписка до чтения `viewers`: смена между ними придёт событием.
    let Some(sub) = bus.subscribe(SubKind::Module) else { return stopping() };
    let head = VecDeque::from([
        CoreEvent::Connected { core_version: crate::VERSION.to_owned(), instance_id: bus.instance_id().to_owned() },
        CoreEvent::Viewers { present: bus.viewers() },
    ]);
    Sse::new(ModuleEvents { head, sub, me: c.name, manifest: c.manifest }).into_response()
}

async fn events_post(State(st): State<St>, c: Caller, Raw(b): Raw<EVENT_BODY_MAX>) -> Result<StatusCode, ApiError> {
    let unknown = |k: &str| ApiError::new(Code::UnknownResource, format!("{k} нет в манифесте модуля {}", c.name));
    let e = match body::<Publish>(&b)? {
        Publish::Invalidate { resource, reason } => {
            let key = ModuleKey::declared(&c.manifest, &resource).ok_or_else(|| unknown(&resource))?;
            Event::Invalidated { resource: Key::Module(key), reason }
        }
        Publish::Stream { stream, data } if c.manifest.streams.contains(&stream) => Event::Stream { name: stream, data },
        Publish::Stream { stream, .. } => return Err(unknown(&stream)),
        Publish::Shared { shared } if c.manifest.shares.contains(&shared) => Event::Core(CoreEvent::SharedChanged { key: shared }),
        Publish::Shared { shared } => return Err(unknown(&shared)),
    };
    st.s.bus.publish(e);
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) fn port_refused(e: ports::Refusal) -> ApiError {
    match e {
        ports::Refusal::Held(m) => ApiError::new(Code::Conflict, format!("порт занят модулем {m}")).with_details(serde_json::json!({ "holder": m })),
        ports::Refusal::Listening => ApiError::new(Code::Conflict, "порт слушает другой процесс"),
        ports::Refusal::Ndms(e) => guest_error(e),
        ports::Refusal::Internal(m) => ApiError::new(Code::Internal, m),
    }
}

pub(crate) fn publication_refused(e: publications::Refusal) -> ApiError {
    match e {
        publications::Refusal::Held(m) => ApiError::new(Code::Conflict, format!("путь занят модулем {m}")).with_details(serde_json::json!({ "holder": m })),
        publications::Refusal::Foreign => ApiError::new(Code::Conflict, "занято записью роутера").with_details(serde_json::json!({ "reason": "foreign" })),
        publications::Refusal::Panel(name) => ApiError::new(Code::Conflict, format!("через домен {name} открыта панель")).with_details(serde_json::json!({ "reason": "panel" })),
        publications::Refusal::Listening => ApiError::new(Code::Conflict, "порт слушает другой процесс"),
        publications::Refusal::Ndms(e) => guest_error(e),
        publications::Refusal::Internal(m) => ApiError::new(Code::Internal, m),
    }
}

pub(super) async fn publications_list(State(st): State<St>, c: Caller, _g: Granted<grant::Publications>) -> Json<Vec<PublicationView>> {
    Json(st.s.publications.list(Some(&c.name)).await.into_iter().map(|(_, v)| v).collect())
}

async fn publication_put(State(st): State<St>, c: Caller, g: Granted<grant::Publications>, UrlPath(name): UrlPath<String>, Raw(b): Raw) -> Result<Json<PublicationView>, ApiError> {
    let (name, put) = (label(&name)?, body::<PublicationPut>(&b)?);
    st.s.publications.claim(&g, &c.name, name, put.routes).await.map(Json).map_err(publication_refused)
}

async fn publication_delete(State(st): State<St>, c: Caller, g: Granted<grant::Publications>, UrlPath(name): UrlPath<String>) -> Result<StatusCode, ApiError> {
    st.s.publications.release(&g, &c.name, &label(&name)?).await.map_err(publication_refused)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Ответ `PUT /ports/{proto}/{port}`.
#[derive(serde::Serialize)]
struct PortPut {
    state: PortState,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<ErrorBody>,
}

pub(super) async fn ports_list(State(st): State<St>, c: Caller, _g: Granted<grant::Ports>) -> Json<Vec<PortView>> {
    Json(st.s.ports.list(Some(&c.name)).await.into_iter().map(|(_, v)| v).collect())
}

async fn port_put(State(st): State<St>, c: Caller, g: Granted<grant::Ports>, UrlPath(p): UrlPath<(String, String)>) -> Result<Json<PortPut>, ApiError> {
    let v = st.s.ports.claim(&g, &c.name, port_key(&p)?).await.map_err(port_refused)?;
    Ok(Json(PortPut { state: v.state, reason: v.reason }))
}

async fn port_delete(State(st): State<St>, c: Caller, g: Granted<grant::Ports>, UrlPath(p): UrlPath<(String, String)>) -> Result<StatusCode, ApiError> {
    st.s.ports.release(&g, &c.name, port_key(&p)?).await.map_err(port_refused)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn rci_read(State(st): State<St>, c: Caller, g: Granted<NdmsRead>, UrlPath(path): UrlPath<String>) -> Result<Json<serde_json::Value>, ApiError> {
    st.s.ndms.read_guest(&g, &c.name, &path).await.map(Json).map_err(guest_error)
}

async fn ndms_write(State(st): State<St>, c: Caller, g: Granted<NdmsWrite>, Raw(b): Raw) -> Result<Json<WriteReply>, ApiError> {
    let r: WriteReq = body(&b)?;
    let n = st.s.ndms.clone();
    let replies = whole(async move { n.write_guest(&g, &c.name, &r.cmds, &r.tolerate).await }).await.map_err(guest_error)?;
    Ok(Json(WriteReply { replies }))
}

/// Создание интерфейса модулем в полёте; `Drop` снимает отметку — вместе с задачей
/// создания, а не с соединением.
struct Creating {
    set: Arc<Mutex<HashSet<ModuleName>>>,
    name: ModuleName,
}

impl Drop for Creating {
    fn drop(&mut self) {
        self.set.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.name);
    }
}

async fn iface_create(State(st): State<St>, c: Caller, g: Granted<NdmsWrite>, Raw(b): Raw) -> Result<Response, ApiError> {
    let r: CreateIface = body(&b)?;
    if !st.creating.lock().unwrap_or_else(PoisonError::into_inner).insert(c.name.clone()) {
        return Err(ApiError::new(Code::Conflict, "создание интерфейса этим модулем уже идёт"));
    }
    let mark = Creating { set: st.creating.clone(), name: c.name.clone() };
    let (n, store) = (st.s.ndms.clone(), st.s.store.clone());
    let created = whole(async move {
        let _mark = mark;
        // Хранилище читается при каждом вызове — под замком создания, а не снимком до него.
        let taken = move |id: &str| link::taken_by_tunnels(&store.get().tunnels, id);
        n.create_guest(&g, &c.name, r.class, &r.own_id, &r.description, &taken).await
    })
    .await
    .map_err(guest_error)?;
    Ok((StatusCode::CREATED, Json(CreatedIface { id: created.id().to_owned(), kernel: created.kernel().to_owned() })).into_response())
}

async fn iface_remove(State(st): State<St>, c: Caller, g: Granted<NdmsWrite>, UrlPath(id): UrlPath<String>) -> Result<StatusCode, ApiError> {
    let n = st.s.ndms.clone();
    // `Gone` и `Absent` — оба 204: записи нет.
    whole(async move { n.remove_guest(&g, &c.name, &id).await }).await.map_err(guest_error)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn iface_acl(State(st): State<St>, c: Caller, g: Granted<NdmsWrite>, UrlPath(id): UrlPath<String>, Raw(b): Raw) -> Result<Json<AclSet>, ApiError> {
    let set: AclSet = body(&b)?;
    let n = st.s.ndms.clone();
    Ok(Json(whole(async move { n.set_acl(&g, &c.name, &id, &set).await }).await.map_err(guest_error)?))
}

#[cfg(test)]
mod tests {
    mod adopt;
    mod backup;
    mod basics;
    mod ports;
    mod events;
    mod ndms;
    mod policies;
    mod policies_write;
    mod wireguard;
    mod acl;
    mod tunnel_adopt;
    mod tunnels;
    use events::*;
    use super::*;
    use crate::testutil::{status_text, tunnel_interface, tunnels_on};
    use awgm_devkit::soon as within;
    use awgm_proto::SUN_PATH_MAX;
    use awgm_proto::core::{Core, CoreError, Events};
    use awgm_proto::events::ModuleState;
    use awgm_proto::ndms::{AclPair, DESCRIPTION_MAX, IfaceClass};
    use awgm_proto::publications::{Label, PublicationState, Route};
    use awgm_proto::tunnel::TunnelId;
    use axum::body::{Body, Bytes};
    use axum::http::Request;
    use http_body_util::{BodyExt, Full};
    use hyper_util::rt::TokioIo;
    use serde_json::{Value, json};
    use std::path::PathBuf;
    use std::time::Duration;
    use tokio::io::AsyncWriteExt;
    use tokio::sync::mpsc;
    use tower::ServiceExt;

    use crate::bus::EVENTS_CAP;
    use crate::module::{Installed, Registry, Source};
    use crate::ndms::forms;
    use crate::ndms::hooks::Hook;
    use crate::testutil::{FakeNdms, Reply, TmpDir};
    use crate::tunnel::record::{self, TunnelCreate};
    use crate::tunnel::supervisor::Tunnels;
    use crate::tunnel::world::World;

    const KN1810: &str = include_str!("ndms/testdata/show_interface_kn1810.json");
    const PRIV: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
    const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

    fn me() -> Option<i32> {
        Some(std::process::id() as i32)
    }

    fn installed(name: &str, caps: &[&str], resources: &[&str], streams: &[&str]) -> Installed {
        let mut m = crate::grant::manifest(caps);
        m.name = name.parse().unwrap();
        m.resources = resources.iter().map(|s| s.to_string()).collect();
        m.streams = streams.iter().map(|s| s.to_string()).collect();
        Installed { manifest: Arc::new(m), dir: PathBuf::new(), source: Source::Disk, bare: false }
    }

    /// `hello` — все права; `other` и сторонний `x-vpn` — `tunnels.read` и `tunnels.write`; `ro` — только
    /// `tunnels.read`. Все «запущены» этим процессом.
    fn mods() -> Vec<(Installed, Option<i32>)> {
        vec![
            (installed("hello", &["tunnels.read", "tunnels.write", "ndms.read", "ndms.write"], &["hello.note"], &["hello.s"]), me()),
            (installed("other", &["tunnels.read", "tunnels.write"], &[], &[]), me()),
            (installed("ro", &["tunnels.read"], &["ro.x"], &[]), me()),
            (installed("x-vpn", &["tunnels.read", "tunnels.write"], &[], &[]), me()),
        ]
    }

    fn create_body(name: &str) -> Value {
        json!({
            "name": name, "backend": "kernel", "defaultRoute": false, "wan": "auto",
            "interface": tunnel_interface(PRIV),
            "peer": {"publicKey": KEY, "endpoint": "192.0.2.1:51820", "allowedIps": ["0.0.0.0/0"]}
        })
    }

    struct Cx {
        f: FakeNdms,
        d: TmpDir,
        w: World,
        t: Tunnels,
        x: Exclusive,
        ports: Ports,
        app: App,
        sock: PathBuf,
        _hooks: mpsc::Sender<Hook>,
    }

    /// Мир на `FakeNdms`, туннели и сервер `core.sock` в `TmpDir`; `seed` — `core.json` до старта.
    async fn cx_on(f: FakeNdms, seed: Option<Value>, mods: Vec<(Installed, Option<i32>)>) -> Cx {
        cx_app(f, seed, mods, |a, _, _| a).await
    }

    /// То же; `set` ставит своё поверх `App`.
    async fn cx_app(f: FakeNdms, seed: Option<Value>, mods: Vec<(Installed, Option<i32>)>, set: impl FnOnce(App, &World, &Path) -> App) -> Cx {
        let d = TmpDir::new("csock");
        let (w, hooks, t) = tunnels_on(&f, &d, seed).await;
        let run = d.join("run");
        let l = bind(&run).unwrap();
        let reg = Registry::of(mods.iter().map(|(i, _)| i.clone()).collect());
        let exclusive = Exclusive::new(w.store.clone(), w.bus.clone(), d.join("root"), reg);
        exclusive.start().await;
        let modules = Modules::fixed(mods);
        let app = crate::testutil::app(&w, &d, t.clone(), modules, crate::testutil::access(&w, &d));
        let app = set(App { exclusive: exclusive.clone(), ..app }, &w, &d);
        let ports = app.ports.clone();
        tokio::spawn(serve(l, router(served(&app, &w)), std::future::pending()));
        Cx { f, d, w, t, x: exclusive, ports, app, sock: run.join(CORE_SOCK_FILE), _hooks: hooks }
    }

    /// Сервер частей `a`.
    fn served(a: &App, w: &World) -> CoreSock {
        CoreSock { app: Some(a.clone()), ndms: w.ndms.clone(), store: w.store.clone(), bus: w.bus.clone(), modules: a.modules.clone(), exclusive: a.exclusive.clone(), ports: a.ports.clone(), publications: a.publications.clone() }
    }

    async fn cx() -> Cx {
        cx_on(FakeNdms::start(KN1810).await, None, mods()).await
    }

    impl Cx {
        fn core(&self, name: &str) -> Core {
            Core::new(self.sock.clone(), name.parse().unwrap())
        }

        /// Запрос мимо клиента: свой заголовок модуля (или без него), статус и тело.
        async fn raw(&self, method: &str, path: &str, module: Option<&str>, body: &str) -> (u16, String) {
            let s = tokio::net::UnixStream::connect(&self.sock).await.unwrap();
            let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s)).await.unwrap();
            tokio::spawn(conn);
            let mut req = hyper::Request::builder().method(method).uri(path).header("host", "localhost");
            if let Some(m) = module {
                req = req.header(HEADER_MODULE, m);
            }
            let resp = tx.send_request(req.body(Full::new(Bytes::from(body.to_owned()))).unwrap()).await.unwrap();
            let (status, text) = status_text(resp).await;
            (status.as_u16(), text)
        }

        async fn call(&self, method: &str, path: &str, module: &str, body: Value) -> (u16, Value) {
            let b = if body.is_null() { String::new() } else { body.to_string() };
            let (s, text) = self.raw(method, path, Some(module), &b).await;
            (s, if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}")) })
        }

        /// Туннель через публичный API.
        async fn api(&self, method: &str, path: &str, body: Value) -> (u16, String) {
            let b = if body.is_null() { String::new() } else { body.to_string() };
            asked(crate::http::router(self.app.clone()), Request::builder().method(method).uri(path), b).await
        }

        /// Ручка панели: тело — разобранный JSON.
        async fn panel(&self, method: &str, path: &str) -> (u16, Value) {
            let (s, b) = self.api(method, path, Value::Null).await;
            (s, if b.is_empty() { Value::Null } else { serde_json::from_str::<Value>(&b).unwrap() })
        }

        fn disk(&self) -> Vec<u8> {
            std::fs::read(self.d.join("core.json")).unwrap()
        }

        fn disk_json(&self) -> Value {
            serde_json::from_slice(&self.disk()).unwrap()
        }

        fn sysfs(&self, dev: &str) {
            std::fs::create_dir_all(self.d.join("sysfs").join(dev)).unwrap();
        }
    }

    /// Запрос мимо сокета: статус и тело.
    async fn asked(r: Router, req: axum::http::request::Builder, body: String) -> (u16, String) {
        let (s, text) = status_text(r.oneshot(req.body(Body::from(body)).unwrap()).await.unwrap()).await;
        (s.as_u16(), text)
    }

    /// POST записи без сохранения и резолвера.
    fn cmds(f: &FakeNdms) -> Vec<Value> {
        f.posts().into_iter().filter(|p| !p.to_string().contains("system-name") && !p.to_string().contains("configuration")).collect()
    }

    /// Списков интерфейсов принято больше `n`.
    async fn lists_over(f: &FakeNdms, n: usize) {
        within(f.wait_reqs(|r| r.iter().filter(|q| q.method == "GET" && q.path.starts_with("/rci/show/interface")).count() > n)).await;
    }

    fn err(v: &Value) -> &str {
        v["code"].as_str().unwrap_or_default()
    }

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o7777
    }
}
