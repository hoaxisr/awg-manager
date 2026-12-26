//! Сервер `core.sock` для модулей (MODULES.md §1–2): опознание по `Awgm-Module` и pid
//! соединения (`SO_PEERCRED`), права из манифеста (`Granted`), ручки туннелей, событий и NDMS.

use std::collections::{HashSet, VecDeque};
use std::convert::Infallible;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use awgm_proto::error::Code;
use awgm_proto::events::{Blocked, CoreEvent, Publish, Ready};
use awgm_proto::exclusive::ExclusiveState;
use awgm_proto::manifest::Manifest;
use awgm_proto::name::ModuleName;
use awgm_proto::ndms::{AclSet, CreateIface, CreatedIface, IfaceOut, WriteReply, WriteReq};
use awgm_proto::ports::{PortState, PortView};
use awgm_proto::publications::{PublicationPut, PublicationView};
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
use crate::grant::{self, Cap, Granted, NdmsRead, NdmsWrite, TunnelsRead, TunnelsWrite};
use crate::http::{ApiError, Raw, body, id as tunnel_id, label, out, port_key, stopping, tunnel_json};
use crate::module::exclusive::{Exclusive, Refusal};
use crate::module::ports::{self, Ports};
use crate::module::publications::{self, Publications};
use crate::module::{Modules, ReadyError};
use crate::ndms::facade::{GuestError, Ndms, guest_rci};
use crate::store::StoreHandle;
use crate::tunnel::link;
use crate::tunnel::record::{RecordError, TunnelCreate, TunnelEdit};
use crate::tunnel::supervisor::{TunnelError, Tunnels};

/// Предел тела `POST /events`: событие — ключ и малые данные, оно копируется каждому
/// подписчику панели.
const EVENT_BODY_MAX: usize = 16 * 1024;

pub struct CoreSock {
    /// `None` — туннелей нет (`awgm-core cleanup`): `/tunnels*` — 503.
    pub tunnels: Option<Tunnels>,
    pub ndms: Ndms,
    pub store: StoreHandle<CoreData>,
    pub bus: Bus,
    pub modules: Modules,
    pub exclusive: Exclusive,
    pub ports: Ports,
    pub publications: Publications,
}

#[derive(Clone)]
struct St {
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
        .route("/tunnels", get(tunnels_list).post(tunnel_create))
        .route("/tunnels/{id}", get(tunnel_view).put(tunnel_edit))
        .route("/ndms/interfaces", get(ifaces_list).post(iface_create))
        .route("/ndms/interfaces/{id}", delete(iface_remove))
        .route("/ndms/interfaces/{id}/acl", put(iface_acl))
        .route("/ndms/rci/{*path}", get(rci_read))
        .route("/ndms/write", post(ndms_write))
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
            (Some(p), Some(m)) if p == m => Ok(Caller { name, manifest }),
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

/// Туннели для модуля; их нет — 503.
fn tunnels(st: &St) -> Result<&Tunnels, ApiError> {
    st.s.tunnels.as_ref().ok_or_else(|| ApiError::new(Code::Unavailable, "ядро удаляется, туннели не ведутся"))
}

/// Чтение туннелей модулем — только с правом.
fn tunnels_for<'a>(_: &Granted<TunnelsRead>, st: &'a St) -> Result<&'a Tunnels, ApiError> {
    tunnels(st)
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
        GuestError::Exists(id) => ApiError::new(Code::Conflict, format!("интерфейс с этим ownId уже есть: {id}"))
            .with_details(serde_json::json!({ "id": id })),
    }
}

/// Запись NDMS в своей задаче (П13): обрыв соединения бросает только ожидание итога, не
/// запись между POST и меткой.
async fn detached<T: Send + 'static>(f: impl Future<Output = Result<T, GuestError>> + Send + 'static) -> Result<T, ApiError> {
    match tokio::spawn(f).await {
        Ok(r) => r.map_err(guest_error),
        Err(e) => Err(ApiError::new(Code::Internal, format!("запись NDMS: {e}"))),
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

fn refused(e: Refusal) -> ApiError {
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
/// о самом модуле, и адресованные ему. Переполнение подписки — конец потока.
struct ModuleEvents {
    head: VecDeque<CoreEvent>,
    sub: Sub,
    me: ModuleName,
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
                Event::Core(c) => return Poll::Ready(frame(c)),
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
    Sse::new(ModuleEvents { head, sub, me: c.name }).into_response()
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
        publications::Refusal::Foreign => ApiError::new(Code::Conflict, "занято записью роутера"),
        publications::Refusal::Listening => ApiError::new(Code::Conflict, "порт слушает другой процесс"),
        publications::Refusal::Ndms(e) => guest_error(e),
        publications::Refusal::Internal(m) => ApiError::new(Code::Internal, m),
    }
}

async fn publications_list(State(st): State<St>, c: Caller, _g: Granted<grant::Publications>) -> Json<Vec<PublicationView>> {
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
    reason: Option<String>,
}

async fn ports_list(State(st): State<St>, c: Caller, _g: Granted<grant::Ports>) -> Json<Vec<PortView>> {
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

async fn tunnels_list(State(st): State<St>, g: Granted<TunnelsRead>) -> Result<Response, ApiError> {
    let views = tunnels_for(&g, &st)?.list().await;
    Ok(Json(views.iter().map(out).collect::<Vec<_>>()).into_response())
}

async fn tunnel_view(State(st): State<St>, g: Granted<TunnelsRead>, UrlPath(s): UrlPath<String>) -> Result<Response, ApiError> {
    let id = tunnel_id(&s)?;
    let v = tunnels_for(&g, &st)?.view(&id).await.ok_or(ApiError::from(TunnelError::Record(RecordError::NotFound(id))))?;
    Ok(Json(out(&v)).into_response())
}

/// Тело и проверки — как у `POST /api/tunnels`; создатель — опознанный модуль. Удаления и
/// вкл/выкл у модуля нет — это действия пользователя.
async fn tunnel_create(State(st): State<St>, c: Caller, g: Granted<TunnelsWrite>, Raw(b): Raw) -> Result<Response, ApiError> {
    let tc: TunnelCreate = tunnel_json(&b)?;
    let id = tunnels(&st)?.create_by(&g, &c.name, tc).await?;
    Ok((StatusCode::CREATED, Json(serde_json::json!({ "id": id }))).into_response())
}

async fn tunnel_edit(State(st): State<St>, c: Caller, g: Granted<TunnelsWrite>, UrlPath(s): UrlPath<String>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    let id = tunnel_id(&s)?;
    let e: TunnelEdit = tunnel_json(&b)?;
    tunnels(&st)?.edit_by(&g, &c.name, &id, e).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn ifaces_list(State(st): State<St>, _g: Granted<NdmsRead>) -> Result<Json<Vec<IfaceOut>>, ApiError> {
    let ifaces = st.s.ndms.ifaces();
    let map = ifaces.snapshot(Duration::MAX).await.map_err(|e| guest_error(guest_rci(e)))?;
    Ok(Json(
        map.values()
            .map(|i| IfaceOut {
                id: i.id.clone(),
                r#type: i.kind.clone(),
                description: i.description.clone(),
                state: i.state.clone(),
                link_up: i.link_up,
                conf: i.conf.clone(),
                address: i.address.clone(),
                kernel: ifaces.kernel_name(i),
            })
            .collect(),
    ))
}

async fn rci_read(State(st): State<St>, c: Caller, g: Granted<NdmsRead>, UrlPath(path): UrlPath<String>) -> Result<Json<serde_json::Value>, ApiError> {
    st.s.ndms.read_guest(&g, &c.name, &path).await.map(Json).map_err(guest_error)
}

async fn ndms_write(State(st): State<St>, c: Caller, g: Granted<NdmsWrite>, Raw(b): Raw) -> Result<Json<WriteReply>, ApiError> {
    let r: WriteReq = body(&b)?;
    let n = st.s.ndms.clone();
    let replies = detached(async move { n.write_guest(&g, &c.name, &r.cmds, &r.tolerate).await }).await?;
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
    let created = detached(async move {
        let _mark = mark;
        // Хранилище читается при каждом вызове — под замком создания, а не снимком до него.
        let taken = move |id: &str| link::taken_by_tunnels(&store.get().tunnels, id);
        n.create_guest(&g, &c.name, r.class, &r.own_id, &r.description, &taken).await
    })
    .await?;
    Ok((StatusCode::CREATED, Json(CreatedIface { id: created.id().to_owned(), kernel: created.kernel().to_owned() })).into_response())
}

async fn iface_remove(State(st): State<St>, c: Caller, g: Granted<NdmsWrite>, UrlPath(id): UrlPath<String>) -> Result<StatusCode, ApiError> {
    let n = st.s.ndms.clone();
    // `Gone` и `Absent` — оба 204: записи нет.
    detached(async move { n.remove_guest(&g, &c.name, &id).await }).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn iface_acl(State(st): State<St>, c: Caller, g: Granted<NdmsWrite>, UrlPath(id): UrlPath<String>, Raw(b): Raw) -> Result<Json<AclSet>, ApiError> {
    let set: AclSet = body(&b)?;
    let n = st.s.ndms.clone();
    Ok(Json(detached(async move { n.set_acl(&g, &c.name, &id, &set).await }).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_proto::SUN_PATH_MAX;
    use awgm_proto::core::{Core, CoreError, Events};
    use awgm_proto::events::ModuleState;
    use awgm_proto::ndms::{AclPair, IfaceClass};
    use awgm_proto::publications::{Label, PublicationState, Route};
    use awgm_proto::tunnel::TunnelId;
    use axum::body::Bytes;
    use http_body_util::{BodyExt, Full};
    use hyper_util::rt::TokioIo;
    use serde_json::{Value, json};
    use std::path::PathBuf;
    use tokio::io::AsyncWriteExt;
    use tokio::sync::mpsc;
    use tower::ServiceExt;

    use crate::bus::EVENTS_CAP;
    use crate::module::{Installed, Registry, Source};
    use crate::ndms::forms;
    use crate::ndms::hooks::{HOOKS_CAP, Hook};
    use crate::testutil::{FakeNdms, Reply, TmpDir};
    use crate::tunnel::record::{self, TunnelCreate};
    use crate::tunnel::supervisor;
    use crate::tunnel::world::{World, test_world};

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

    /// `hello` — все права; `other` — `tunnels.read` и `tunnels.write`; `ro` — только
    /// `tunnels.read`. Все «запущены» этим процессом.
    fn mods() -> Vec<(Installed, Option<i32>)> {
        vec![
            (installed("hello", &["tunnels.read", "tunnels.write", "ndms.read", "ndms.write"], &["hello.note"], &["hello.s"]), me()),
            (installed("other", &["tunnels.read", "tunnels.write"], &[], &[]), me()),
            (installed("ro", &["tunnels.read"], &["ro.x"], &[]), me()),
        ]
    }

    fn create_body(name: &str) -> Value {
        json!({
            "name": name, "backend": "kernel", "defaultRoute": false, "wan": "auto",
            "interface": {"privateKey": PRIV, "addresses": ["10.0.0.2/32"], "mtu": 1420, "dns": [],
                "awg": {"qlen": 0, "jc": 0, "jmin": 0, "jmax": 0, "s1": 0, "s2": 0, "s3": 0, "s4": 0,
                        "h1": "", "h2": "", "h3": "", "h4": ""}},
            "peer": {"publicKey": KEY, "endpoint": "192.0.2.1:51820", "allowedIps": ["0.0.0.0/0"]}
        })
    }

    struct Cx {
        f: FakeNdms,
        d: TmpDir,
        w: World,
        t: Tunnels,
        x: Exclusive,
        modules: Modules,
        ports: Ports,
        publications: Publications,
        sock: PathBuf,
        _hooks: mpsc::Sender<Hook>,
    }

    /// Мир на `FakeNdms`, туннели и сервер `core.sock` в `TmpDir`; `seed` — `core.json` до старта.
    async fn cx_on(f: FakeNdms, seed: Option<Value>, mods: Vec<(Installed, Option<i32>)>) -> Cx {
        let d = TmpDir::new("csock");
        if let Some(v) = seed {
            std::fs::write(d.join("core.json"), v.to_string()).unwrap();
        }
        let (w, _rec, _dns, _wg) = test_world(&f, &d).await;
        let (hooks, rx) = mpsc::channel(HOOKS_CAP);
        let t = supervisor::spawn(w.clone(), rx, Box::new(std::fs::File::open("/dev/urandom").unwrap()), || 1);
        let run = d.join("run");
        let l = bind(&run).unwrap();
        let reg = Registry::of(mods.iter().map(|(i, _)| i.clone()).collect());
        let exclusive = Exclusive::new(w.store.clone(), w.bus.clone(), d.join("root"), reg);
        exclusive.start().await;
        let modules = Modules::fixed(mods);
        let ports = crate::testutil::ports(&w, modules.clone());
        let publications = crate::testutil::publications(&w, modules.clone());
        let cs = CoreSock { tunnels: Some(t.clone()), ndms: w.ndms.clone(), store: w.store.clone(), bus: w.bus.clone(), modules: modules.clone(), exclusive: exclusive.clone(), ports: ports.clone(), publications: publications.clone() };
        tokio::spawn(serve(l, router(cs), std::future::pending()));
        Cx { f, d, w, t, x: exclusive, modules, ports, publications, sock: run.join(CORE_SOCK_FILE), _hooks: hooks }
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
            let status = resp.status().as_u16();
            let b = resp.into_body().collect().await.unwrap().to_bytes();
            (status, String::from_utf8(b.to_vec()).unwrap())
        }

        async fn call(&self, method: &str, path: &str, module: &str, body: Value) -> (u16, Value) {
            let b = if body.is_null() { String::new() } else { body.to_string() };
            let (s, text) = self.raw(method, path, Some(module), &b).await;
            (s, if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}")) })
        }

        /// Туннель через публичный API.
        async fn api(&self, method: &str, path: &str, body: Value) -> (u16, String) {
            let b = if body.is_null() { String::new() } else { body.to_string() };
            let req = axum::http::Request::builder().method(method).uri(path).body(axum::body::Body::from(b)).unwrap();
            let app = crate::http::App { system: Default::default(), stats: crate::sys::stats::Stats::idle(), tunnels: self.t.clone(), modules: self.modules.clone(), exclusive: self.x.clone(), ports: self.ports.clone(), publications: self.publications.clone(), bus: self.w.bus.clone(), installer: crate::module::install::Installer::idle(crate::module::disk::empty_catalog()), access: crate::testutil::access(&self.w, &self.d) };
            let resp = crate::http::router(app).oneshot(req).await.unwrap();
            let s = resp.status().as_u16();
            (s, String::from_utf8(resp.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap())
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

    /// POST записи без сохранения и резолвера.
    fn cmds(f: &FakeNdms) -> Vec<Value> {
        f.posts().into_iter().filter(|p| !p.to_string().contains("system-name") && !p.to_string().contains("configuration")).collect()
    }

    /// Ожидание с потолком (часы тестов создания приостановлены — потолок не настенный).
    async fn within<T>(f: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(120), f).await.expect("не дождались")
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

    // Отказ на тело туннеля значения не повторяет: модуль пишет ответ в свой журнал.
    #[tokio::test]
    async fn coresock_tunnel_refusal_carries_no_value() {
        let x = cx().await;
        let (s, v) = x.call("POST", "/tunnels", "hello", create_body("t")).await;
        assert_eq!(s, 201, "{v}");
        let path = format!("/tunnels/{}", v["id"].as_str().unwrap());
        let bad = json!({ "interface": format!("PrivateKey = {PRIV}") }).to_string();
        for (m, p) in [("POST", "/tunnels"), ("PUT", path.as_str())] {
            let (s, text) = x.raw(m, p, Some("hello"), &bad).await;
            assert_eq!(s, 400, "{text}");
            assert!(!text.contains(&PRIV[..20]), "{text}");
        }
    }

    // `awgm-core cleanup`: туннелей нет, остальное работает; право — раньше. Мутация: 404 или 200 на
    // `None` → красный.
    #[tokio::test]
    async fn coresock_tunnels_unavailable_without_supervisor() {
        let mut x = cx().await;
        let l = bind(&x.d.join("run2")).unwrap();
        let cs = CoreSock { tunnels: None, ndms: x.w.ndms.clone(), store: x.w.store.clone(), bus: x.w.bus.clone(), modules: Modules::fixed(mods()), exclusive: x.x.clone(), ports: crate::testutil::ports(&x.w, Modules::fixed(mods())), publications: crate::testutil::publications(&x.w, Modules::fixed(mods())) };
        tokio::spawn(serve(l, router(cs), std::future::pending()));
        x.sock = x.d.join("run2").join(CORE_SOCK_FILE);
        let mut edit = create_body("b");
        edit.as_object_mut().unwrap().remove("backend");
        for (method, path, body) in [
            ("GET", "/tunnels", Value::Null),
            ("GET", "/tunnels/t-aaaaaa", Value::Null),
            ("POST", "/tunnels", create_body("a")),
            ("PUT", "/tunnels/t-aaaaaa", edit),
        ] {
            let (s, v) = x.call(method, path, "hello", body.clone()).await;
            assert_eq!((s, err(&v)), (503, "unavailable"), "{method} {path}: {v}");
            if method != "GET" {
                assert_eq!(x.call(method, path, "ro", body).await.0, 403);
            }
        }
        assert_eq!(x.call("GET", "/ndms/interfaces", "hello", Value::Null).await.0, 200);
    }

    // Мутация: не трогать существующий каталог → 0755 остаётся, красный.
    #[tokio::test]
    async fn coresock_socket_and_dir_modes() {
        use std::os::unix::fs::FileTypeExt;
        let t = TmpDir::new("csmodes");
        let run = t.join("run");
        let l = bind(&run).unwrap();
        let sock = run.join(CORE_SOCK_FILE);
        assert_eq!((mode(&run), mode(&sock)), (0o700, 0o600));
        assert!(std::fs::metadata(&sock).unwrap().file_type().is_socket());
        drop(l);
        // Файл сокета остался (как после SIGKILL): повторный bind его снимает.
        assert!(sock.exists());
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _l = bind(&run).unwrap();
        assert_eq!((mode(&run), mode(&sock)), (0o700, 0o600));
    }

    // Review Focus 2. Мутация: без проверки длины → отказ `bind` без пути и предела, красный.
    #[tokio::test]
    async fn coresock_long_path_refused_at_start() {
        let t = TmpDir::new("cslong");
        let base = t.as_os_str().len() + 1 + CORE_SOCK_FILE.len() + 1;
        let run = t.join("d".repeat(SUN_PATH_MAX - base));
        let path = run.join(CORE_SOCK_FILE);
        assert_eq!(path.as_os_str().len(), SUN_PATH_MAX);
        let e = bind(&run).unwrap_err();
        assert!(e.contains(&path.display().to_string()) && e.contains("108"), "{e}");
        // На байт короче — привязывается.
        let ok = t.join("d".repeat(SUN_PATH_MAX - base - 1));
        bind(&ok).unwrap();
    }

    // R015. Мутации: перепутать `details`; `Undeclared` не 403; `Internal` не 500 → красный.
    #[tokio::test]
    async fn coresock_exclusive() {
        use crate::module::exclusive::tests::{member, service};
        let mods = vec![(member("firc", false), me()), (member("shoes", true), me()), (installed("ro", &[], &[], &[]), me())];
        let c = cx_on(FakeNdms::start(KN1810).await, None, mods).await;
        let (firc, shoes) = (c.core("firc"), c.core("shoes"));
        let refused = |r: Result<(), CoreError>| match r {
            Err(CoreError::Api { status, body }) => (status, body.code, body.details.unwrap_or_default()),
            r => panic!("{r:?}"),
        };
        let s = service(&c.d.join("root")).unwrap();
        assert_eq!(refused(shoes.exclusive_take().await), (409, "conflict".into(), json!({"lock": "FIRC"})));
        drop(s);
        shoes.exclusive_take().await.unwrap();
        assert_eq!(refused(firc.exclusive_take().await), (409, "conflict".into(), json!({"holder": "shoes"})));
        assert_eq!(firc.exclusive().await.unwrap().holder, Some("shoes".parse().unwrap()));
        assert_eq!(c.disk_json()["exclusive"], json!({"routing": "shoes"}));
        shoes.exclusive_free().await.unwrap();
        assert_eq!(c.call("GET", "/exclusive", "firc", Value::Null).await, (200, json!({"group": "routing"})));
        assert_eq!(c.disk_json().get("exclusive"), None);
        assert_eq!(refused(c.core("ro").exclusive_take().await).0, 403);
        std::fs::remove_dir_all(c.d.join("root")).unwrap();
        std::fs::write(c.d.join("root"), "").unwrap();
        assert_eq!(refused(shoes.exclusive_take().await).0, 500);
    }

    /// `hello` и `other` с правом `ports`.
    async fn cx_ports() -> Cx {
        let mods = ["hello", "other"].map(|n| (installed(n, &["ports"], &[], &[]), me()));
        cx_on(FakeNdms::start(KN1810).await, None, mods.into()).await
    }

    // MODULES.md §9. Мутации: чужой `DELETE` снимает или 404; негодный порт — 404; `holder` не в `details`;
    // список — всех модулей; отказ NDMS — 500 → красный.
    #[tokio::test]
    async fn coresock_ports() {
        let c = cx_ports().await;
        assert_eq!(c.call("PUT", "/ports/tcp/2053", "hello", Value::Null).await, (200, json!({"state": "applied"})));
        let (hello, other) = (c.core("hello"), c.core("other"));
        assert_eq!(serde_json::to_value(hello.ports().await.unwrap()).unwrap(), json!([{"proto": "tcp", "port": 2053, "state": "applied"}]));
        assert_eq!(other.ports().await.unwrap(), []);
        let (s, v) = c.call("PUT", "/ports/tcp/2053", "other", Value::Null).await;
        assert_eq!((s, err(&v), &v["details"]), (409, "conflict", &json!({"holder": "hello"})), "{v}");
        let sent = cmds(&c.f).len();
        for port in ["2053", "2054"] {
            assert_eq!(c.call("DELETE", &format!("/ports/tcp/{port}"), "other", Value::Null).await, (204, Value::Null));
        }
        for bad in ["tcp/0", "tcp/65536", "tcp/02053", "tcp/x", "icmp/1", "TCP/1"] {
            for method in ["PUT", "DELETE"] {
                let (s, v) = c.call(method, &format!("/ports/{bad}"), "hello", Value::Null).await;
                assert_eq!((s, err(&v)), (400, "invalid_body"), "{method} {bad}: {v}");
            }
        }
        assert_eq!((cmds(&c.f).len(), hello.ports().await.unwrap().len()), (sent, 1));
        crate::sys::listen::tests::socket(&c.w.proc, "udp", 443, "07", 200);
        crate::sys::listen::tests::process(&c.w.proc, 50, 50, &[200]);
        let (s, v) = c.call("PUT", "/ports/udp/443", "hello", Value::Null).await;
        assert_eq!((s, err(&v), v.get("details")), (409, "conflict", None), "{v}");
        c.f.rule("access-list", Reply::Status("boom"));
        let (s, v) = c.call("DELETE", "/ports/tcp/2053", "hello", Value::Null).await;
        assert_eq!((s, err(&v), v["message"].as_str()), (502, "ndms_rejected", Some("boom")), "{v}");
        let (s, v) = c.call("PUT", "/ports/tcp/2054", "hello", Value::Null).await;
        assert_eq!((s, &v["state"]), (200, &json!("not_applied")), "{v}");
        assert!(v["reason"].as_str().is_some_and(|r| r.contains("boom")), "{v}");
        c.f.clear_rules();
        for port in ["2053", "2054"] {
            assert_eq!(c.call("DELETE", &format!("/ports/tcp/{port}"), "hello", Value::Null).await, (204, Value::Null));
        }
        assert_eq!((hello.ports().await.unwrap(), c.f.acl(|l, _| l.len())), (vec![], 0));
    }

    // Занятый порт и событие — дело владельца. Мутации: без сверки `to`; событие модулю не отдаётся (срок) →
    // красный.
    #[tokio::test]
    async fn coresock_port_event_only_to_owner() {
        let c = cx_ports().await;
        let (mut mine, mut theirs) = (c.core("hello").events().await.unwrap(), c.core("other").events().await.unwrap());
        for ev in [&mut mine, &mut theirs] {
            assert!(matches!(next(ev).await, CoreEvent::Connected { .. }));
            assert!(matches!(next(ev).await, CoreEvent::Viewers { .. }));
        }
        c.core("hello").put_port(awgm_proto::ports::Proto::Tcp, 2053.try_into().unwrap()).await.unwrap();
        c.w.bus.publish(changed(1));
        let port = CoreEvent::PortChanged { proto: awgm_proto::ports::Proto::Tcp, port: 2053.try_into().unwrap(), state: PortState::Applied };
        assert_eq!((next(&mut mine).await, Event::Core(next(&mut mine).await)), (port, changed(1)));
        assert_eq!(Event::Core(next(&mut theirs).await), changed(1));
    }

    // Человек закрыл порт в панели, модуль попросил снова. Мутации: заявка стёрта; `title` — имя модуля; без
    // `module`; негодный порт — 404 → красный.
    #[tokio::test]
    async fn panel_ports_list_and_close() {
        let c = cx_ports().await;
        let api = async |method: &str, path: &str| {
            let (s, b) = c.api(method, path, Value::Null).await;
            (s, if b.is_empty() { Value::Null } else { serde_json::from_str::<Value>(&b).unwrap() })
        };
        let row = |state: &str| json!({"proto": "tcp", "port": 2053, "state": state, "module": "hello", "title": {"ru": "П", "en": "H"}});
        assert_eq!(api("GET", "/api/ports").await, (200, json!([])));
        let mut ev = c.core("hello").events().await.unwrap();
        assert_eq!(c.call("PUT", "/ports/tcp/2053", "hello", Value::Null).await.0, 200);
        assert_eq!(api("GET", "/api/ports").await, (200, json!([row("applied")])));
        assert_eq!(api("DELETE", "/api/ports/tcp/2053").await, (204, Value::Null));
        assert_eq!(c.f.acl(|l, _| l.len()), 0);
        let mut closed = row("removed");
        closed["reason"] = "порт закрыли в панели".into();
        assert_eq!(api("GET", "/api/ports").await, (200, json!([closed])));
        let mut states = Vec::new();
        while states.len() < 2 {
            if let CoreEvent::PortChanged { state, .. } = next(&mut ev).await {
                states.push(state);
            }
        }
        assert_eq!(states, [PortState::Applied, PortState::Removed]);
        assert_eq!(c.call("PUT", "/ports/tcp/2053", "hello", Value::Null).await, (200, json!({"state": "applied"})));
        for bad in ["tcp/0", "tcp/65536", "icmp/1"] {
            let (s, v) = api("DELETE", &format!("/api/ports/{bad}")).await;
            assert_eq!((s, err(&v)), (400, "invalid_body"), "{bad}");
        }
        assert_eq!(api("DELETE", "/api/ports/tcp/1").await.0, 204);
        c.f.rule("access-list", Reply::Status("boom"));
        let (s, v) = api("DELETE", "/api/ports/tcp/2053").await;
        assert_eq!((s, err(&v)), (502, "ndms_rejected"), "{v}");
    }

    /// `hello` и `other` с правом `publications`, `ro` — без; имя KeenDNS — `h.keenetic.pro`.
    async fn cx_publications() -> Cx {
        let f = FakeNdms::start(KN1810).await;
        f.ndns(Some(("h", "keenetic.pro")));
        let mods = [("hello", &["publications"][..]), ("other", &["publications"]), ("ro", &[])].map(|(n, c)| (installed(n, c, &[], &[]), me()));
        cx_on(f, None, mods.into()).await
    }

    fn route_body(path: &str) -> Value {
        json!({"routes": [{"pathPrefix": path, "target": {"port": 8080}}]})
    }

    // MODULES.md §9. Мутации: право не проверяется; негодное имя — 404; чужой `DELETE` снимает или 404; список —
    // всех модулей; `holder` не в `details`; событие всем модулям или никому → красный.
    #[tokio::test]
    async fn coresock_publications() {
        let c = cx_publications().await;
        for (m, p, b) in [("GET", "/publications", Value::Null), ("PUT", "/publications/cloud", route_body("/a")), ("DELETE", "/publications/cloud", Value::Null)] {
            let (s, v) = c.call(m, p, "ro", b).await;
            assert_eq!((s, err(&v), v["details"]["capability"].as_str()), (403, "capability_missing", Some("publications")), "{m} {p}: {v}");
        }
        let (hello, other) = (c.core("hello"), c.core("other"));
        let (mut mine, mut theirs) = (hello.events().await.unwrap(), other.events().await.unwrap());
        for ev in [&mut mine, &mut theirs] {
            assert!(matches!(next(ev).await, CoreEvent::Connected { .. }));
            assert!(matches!(next(ev).await, CoreEvent::Viewers { .. }));
        }
        let name: Label = "cloud".parse().unwrap();
        let routes: Vec<Route> = serde_json::from_value(route_body("/a")["routes"].clone()).unwrap();
        let v = hello.put_publication(&name, &routes).await.unwrap();
        assert_eq!((v.state, v.fqdn.as_deref(), &v.routes), (PublicationState::Applied, Some("cloud.h.keenetic.pro"), &routes));
        c.w.bus.publish(changed(1));
        let told = CoreEvent::PublicationChanged { name: name.clone(), state: PublicationState::Applied };
        assert_eq!((next(&mut mine).await, Event::Core(next(&mut mine).await)), (told, changed(1)));
        assert_eq!(Event::Core(next(&mut theirs).await), changed(1));

        let sent = cmds(&c.f).len();
        let (s, v) = c.call("PUT", "/publications/cloud", "other", route_body("/a/b")).await;
        assert_eq!((s, err(&v), &v["details"]), (409, "conflict", &json!({"holder": "hello"})), "{v}");
        for bad in ["Admin", "no", "a.b"] {
            for (method, body) in [("PUT", route_body("/")), ("DELETE", Value::Null)] {
                let (s, v) = c.call(method, &format!("/publications/{bad}"), "hello", body).await;
                assert_eq!((s, err(&v)), (400, "invalid_body"), "{method} {bad}: {v}");
            }
        }
        for target in [json!({"port": 0}), json!({"host": "1.2.3.4"}), json!({"unix": "../x"})] {
            let (s, v) = c.call("PUT", "/publications/nas", "hello", json!({"routes": [{"pathPrefix": "/", "target": target}]})).await;
            assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
        }
        other.delete_publication(&name).await.unwrap();
        assert_eq!(c.call("DELETE", "/publications/none", "hello", Value::Null).await, (204, Value::Null));
        assert_eq!((cmds(&c.f).len(), hello.publications().await.unwrap().len(), other.publications().await.unwrap()), (sent, 1, vec![]));
        hello.delete_publication(&name).await.unwrap();
        assert_eq!((hello.publications().await.unwrap(), c.f.proxies(|p| p.len())), (vec![], 0));
    }

    // B24, решения контроллера. Мутации: «Снять» ищет среди всех записей роутера; чужая не в `foreign` или своя в
    // нём; «Применить» — только показ; отказ роутера — 500 или заявка стёрта; `apply` не снять → красный.
    #[tokio::test]
    async fn panel_publications_list_apply_unpublish() {
        let c = cx_publications().await;
        let nas = json!({"upstream": {"proto": "http", "upstream": "192.168.0.1", "port": "2222"}});
        c.f.proxies(|p| drop(p.insert("nas".into(), nas.clone())));
        let api = async |method: &str, path: &str| {
            let (s, b) = c.api(method, path, Value::Null).await;
            (s, if b.is_empty() { Value::Null } else { serde_json::from_str::<Value>(&b).unwrap() })
        };
        assert_eq!(c.call("PUT", "/publications/cloud", "hello", route_body("/a")).await.0, 200);
        let route = json!({"pathPrefix": "/a", "module": "hello", "title": {"ru": "П", "en": "H"}, "running": false});
        let page = json!({
            "keendns": {"configured": true, "name": "h.keenetic.pro", "mode": "cloud", "ssl": false},
            "items": [{"name": "cloud", "fqdn": "cloud.h.keenetic.pro", "state": "applied", "routes": [route]}],
            "foreign": [{"name": "nas", "upstream": "http://192.168.0.1:2222"}],
        });
        assert_eq!(api("GET", "/api/publications").await, (200, page.clone()));
        c.f.proxies(|p| drop(p.remove("cloud")));
        assert_eq!(api("GET", "/api/publications").await.1["items"][0]["state"], "not_applied");
        assert_eq!(api("POST", "/api/publications/apply").await, (200, page));

        let sent = cmds(&c.f).len();
        let (s, v) = api("DELETE", "/api/publications/nas").await;
        assert_eq!((s, err(&v)), (404, "not_found"), "{v}");
        let (s, v) = api("DELETE", "/api/publications/Admin").await;
        assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
        assert_eq!((cmds(&c.f).len(), c.f.proxies(|p| p["nas"].clone())), (sent, nas));
        for (reply, status, code) in [(Reply::Status("boom"), 502, "ndms_rejected"), (Reply::Transport, 504, "ndms_timeout")] {
            c.f.rule("proxy", reply);
            let (s, v) = api("DELETE", "/api/publications/cloud").await;
            assert_eq!((s, err(&v)), (status, code), "{v}");
            assert_eq!(c.core("hello").publications().await.unwrap().len(), 1);
            c.f.clear_rules();
        }
        assert_eq!(api("DELETE", "/api/publications/cloud").await, (204, Value::Null));
        assert_eq!(c.core("hello").publications().await.unwrap(), []);
        assert_eq!(c.call("PUT", "/publications/apply", "hello", route_body("/")).await.0, 200);
        assert_eq!(api("DELETE", "/api/publications/apply").await, (204, Value::Null));
        assert_eq!(c.f.proxies(|p| p.keys().cloned().collect::<Vec<_>>()), ["nas"]);
    }

    // Мутация: не сравнивать pid → третий и четвёртый случаи 200, красный.
    #[tokio::test]
    async fn coresock_identity() {
        let pid = me().unwrap();
        let mods = vec![
            (installed("hello", &["tunnels.read"], &[], &[]), me()),
            (installed("other", &["tunnels.read"], &[], &[]), Some(pid + 1)),
            (installed("idle", &["tunnels.read"], &[], &[]), None),
        ];
        let c = cx_on(FakeNdms::start(KN1810).await, None, mods).await;
        for (module, want) in [(None, 403), (Some("nosuch"), 403), (Some("Bad!"), 403), (Some("other"), 403), (Some("idle"), 403), (Some("hello"), 200)] {
            let (s, b) = c.raw("GET", "/tunnels", module, "").await;
            assert_eq!(s, want, "{module:?}: {b}");
            if s == 403 {
                assert_eq!(err(&serde_json::from_str(&b).unwrap()), "forbidden", "{module:?}: {b}");
            }
        }
        // Без права ответ тот же: опознание раньше права.
        let (s, b) = c.raw("GET", "/ndms/interfaces", Some("other"), "").await;
        assert_eq!((s, err(&serde_json::from_str(&b).unwrap())), (403, "forbidden"));
    }

    // Мутация: `from_manifest` всегда `Some` → все случаи красные. Снять проверку с одной
    // ручки нельзя: без `Granted` метод фасада не вызвать — не компилируется.
    #[tokio::test]
    async fn coresock_capabilities() {
        let c = cx().await;
        c.f.set_iface("Wireguard5", json!({"description": "[awgm:ro/x]"}));
        let write = json!({"cmds": [{"interface": {"Wireguard5": {"up": true}}}]});
        let create = json!({"class": "Wireguard", "ownId": "srv-1", "description": "d"});
        for (m, p, b, cap) in [
            ("GET", "/ndms/interfaces", Value::Null, "ndms.read"),
            ("GET", "/ndms/rci/show/version", Value::Null, "ndms.read"),
            ("POST", "/ndms/write", write, "ndms.write"),
            ("POST", "/ndms/interfaces", create, "ndms.write"),
            ("DELETE", "/ndms/interfaces/Wireguard5", Value::Null, "ndms.write"),
            ("PUT", "/ndms/interfaces/Wireguard5/acl", json!({"permit": []}), "ndms.write"),
            ("GET", "/ports", Value::Null, "ports"),
            ("PUT", "/ports/tcp/2053", Value::Null, "ports"),
            ("DELETE", "/ports/tcp/2053", Value::Null, "ports"),
        ] {
            let (s, v) = c.call(m, p, "ro", b).await;
            assert_eq!((s, err(&v), v["details"]["capability"].as_str()), (403, "capability_missing", Some(cap)), "{m} {p}: {v}");
        }
        assert_eq!(c.f.posts(), Vec::<Value>::new());
        let (s, v) = c.call("GET", "/tunnels", "ro", Value::Null).await;
        assert_eq!(s, 200, "{v}");
    }

    // Мутация: отдельная сборка ответа для модулей (без `out`) → байты разошлись, красный.
    #[tokio::test]
    async fn coresock_tunnels_same_bytes_as_public_api() {
        let c = cx().await;
        let (s, created) = c.api("POST", "/api/tunnels", create_body("tun")).await;
        assert_eq!(s, 201, "{created}");
        let id = serde_json::from_str::<Value>(&created).unwrap()["id"].as_str().unwrap().to_owned();
        let (_, public) = c.api("GET", "/api/tunnels", Value::Null).await;
        let (s, mine) = c.raw("GET", "/tunnels", Some("ro"), "").await;
        assert_eq!(s, 200);
        assert_eq!(mine, public);
        assert!(mine.contains(&id), "{mine}");
        assert!(!mine.contains("privateKey") && !mine.contains(PRIV), "{mine}");
        let (_, public) = c.api("GET", &format!("/api/tunnels/{id}"), Value::Null).await;
        assert_eq!(c.raw("GET", &format!("/tunnels/{id}"), Some("ro"), "").await, (200, public));
        let tid: TunnelId = id.parse().unwrap();
        assert_eq!(c.core("ro").tunnel(&tid).await.unwrap().id, tid);
        for p in ["/tunnels/../x", "/tunnels/t-zzzzzz", "/tunnels/BAD"] {
            let (s, v) = c.call("GET", p, "ro", Value::Null).await;
            assert_eq!((s, err(&v)), (404, "not_found"), "{p}: {v}");
        }
    }

    async fn next(ev: &mut Events) -> CoreEvent {
        tokio::time::timeout(Duration::from_secs(10), ev.next()).await.expect("событие не пришло").expect("поток оборвался")
    }

    fn changed(n: u32) -> Event {
        Event::Core(CoreEvent::TunnelChanged { id: TunnelId::from_u30(n) })
    }

    // Мутация: убрать фильтр собственного имени → следующим придёт `module.changed` hello, красный.
    #[tokio::test(start_paused = true)]
    async fn coresock_events_connected_viewers_then_bus() {
        let c = cx().await;
        let mut ev = c.core("hello").events().await.unwrap();
        assert_eq!(next(&mut ev).await, CoreEvent::Connected { core_version: crate::VERSION.into(), instance_id: c.w.bus.instance_id().into() });
        assert_eq!(next(&mut ev).await, CoreEvent::Viewers { present: false });
        c.w.bus.publish(changed(1));
        assert_eq!(Event::Core(next(&mut ev).await), changed(1));
        c.w.bus.publish(Event::Invalidated { resource: Key::module("hello.note"), reason: "r".into() });
        c.w.bus.publish(Event::Core(CoreEvent::ModuleChanged { name: "hello".parse().unwrap(), state: ModuleState::Running }));
        let ro = CoreEvent::ModuleChanged { name: "ro".parse().unwrap(), state: ModuleState::Failed };
        c.w.bus.publish(Event::Core(ro.clone()));
        assert_eq!(next(&mut ev).await, ro);
    }

    // pingcheck B17. Мутация: без ветви `Notice::Check` в супервизоре — в `failed_event_after_repair`; здесь —
    // байты кадра. Мутации: другое имя события или поле в `CoreEvent` → красный.
    #[tokio::test]
    async fn module_gets_tunnel_check() {
        let c = cx().await;
        let s = tokio::net::UnixStream::connect(&c.sock).await.unwrap();
        let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s)).await.unwrap();
        tokio::spawn(conn);
        let req = hyper::Request::builder().uri("/events").header("host", "localhost").header(HEADER_MODULE, "ro");
        let mut body = tx.send_request(req.body(Full::new(Bytes::new())).unwrap()).await.unwrap().into_body();
        let mut text = String::new();
        let e = Event::Core(CoreEvent::TunnelCheck { id: "t-abcdef".parse().unwrap(), state: awgm_proto::check::CheckEvent::Failed });
        while !text.contains("tunnel.check") {
            let f = within(body.frame()).await.expect("поток оборвался").unwrap();
            text.push_str(std::str::from_utf8(&f.into_data().unwrap()).unwrap());
            // Подписка есть — первый кадр уже пришёл.
            c.w.bus.publish(e.clone());
        }
        let at = text.find("event: tunnel.check").unwrap();
        let want = "event: tunnel.check\ndata: {\"id\":\"t-abcdef\",\"state\":\"failed\"}\n\n";
        assert!(text[at..].starts_with(want), "{text:?}");
    }

    // Мутация: подписчик без закрытия при переполнении (отбрасывать событие) → после 64
    // событий поток ждёт, а не переподключается: срок, красный.
    #[tokio::test(start_paused = true)]
    async fn coresock_events_overflow_closes_stream() {
        let c = cx().await;
        let mut ev = c.core("hello").events().await.unwrap();
        assert!(matches!(next(&mut ev).await, CoreEvent::Connected { .. }));
        assert!(matches!(next(&mut ev).await, CoreEvent::Viewers { .. }));
        // Без `await` между публикациями: сервер не вычитывает подписку, буфер переполняется.
        for n in 0..=EVENTS_CAP as u32 {
            c.w.bus.publish(changed(n));
        }
        for n in 0..EVENTS_CAP as u32 {
            assert_eq!(Event::Core(next(&mut ev).await), changed(n));
        }
        // Конец потока → одно переподключение: новый `connected`.
        assert!(matches!(next(&mut ev).await, CoreEvent::Connected { .. }));
    }

    // Мутация: не сверять ключ с манифестом → `hello.other` 204, красный.
    #[tokio::test]
    async fn coresock_post_events_checks_manifest() {
        let c = cx().await;
        let mut tap = c.w.bus.tap();
        let hello = c.core("hello");
        hello.publish(&Publish::Invalidate { resource: "hello.note".into(), reason: "added".into() }).await.unwrap();
        assert_eq!(*tap.recv().await.unwrap(), Event::Invalidated { resource: Key::module("hello.note"), reason: "added".into() });
        let (s, v) = c.call("POST", "/events", "hello", json!({"stream": "hello.s", "data": {"step": 2}})).await;
        assert_eq!(s, 204, "{v}");
        assert_eq!(*tap.recv().await.unwrap(), Event::Stream { name: "hello.s".into(), data: json!({"step": 2}) });
        for (who, b) in [
            ("hello", json!({"stream": "hello.note", "data": {}})),
            ("hello", json!({"resource": "hello.s", "reason": "r"})),
            ("hello", json!({"resource": "hello.other", "reason": "r"})),
            ("hello", json!({"resource": "ro.x", "reason": "r"})),
            ("hello", json!({"resource": "tunnels", "reason": "r"})),
        ] {
            let (s, v) = c.call("POST", "/events", who, b.clone()).await;
            assert_eq!((s, err(&v)), (400, "unknown_resource"), "{b}: {v}");
        }
        let (s, v) = c.call("POST", "/events", "hello", json!({"resource": "hello.note"})).await;
        assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
        assert!(tap.try_recv().is_err());
    }

    // Мутации: `Raw` без своего предела у `/events` → 204; вернуть экстрактор `Bytes` →
    // тело 413 — текст — красный.
    #[tokio::test]
    async fn coresock_post_events_body_limited() {
        let c = cx().await;
        let mut tap = c.w.bus.tap();
        // Хвост из пробелов: JSON годен при любой длине.
        let sized = |n: usize| format!("{:<n$}", json!({"resource": "hello.note", "reason": "r"}).to_string());
        assert_eq!(c.raw("POST", "/events", Some("hello"), &sized(EVENT_BODY_MAX)).await, (204, String::new()));
        assert!(tap.try_recv().is_ok());
        let (s, b) = c.raw("POST", "/events", Some("hello"), &sized(EVENT_BODY_MAX + 1)).await;
        assert_eq!((s, serde_json::from_str(&b).as_ref().map(err).unwrap()), (413, "body_too_large"), "{b}");
        assert!(b.contains("16384 байт"), "{b}");
        assert!(tap.try_recv().is_err());
        // Предел — только у событий.
        let (s, v) = c.call("POST", "/ndms/write", "hello", json!({"cmds": [], "tolerate": ["x".repeat(EVENT_BODY_MAX)]})).await;
        assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
    }

    // Мутация: `Rejected` → 500 / без `details.errors` → красный.
    #[tokio::test]
    async fn coresock_ndms_error_codes() {
        let c = cx().await;
        c.f.set_iface("Wireguard5", json!({"description": "srv [awgm:hello/srv-1]"}));
        c.f.set_iface("Wireguard6", json!({"description": "[awgm:hello/x]"}));
        c.f.rule("Wireguard5", Reply::Status("Boom"));
        c.f.rule("Wireguard6", Reply::Transport);
        let w = |id: &str| json!({"cmds": [{"interface": {id: {"up": true}}}]});
        let (s, v) = c.call("POST", "/ndms/write", "hello", w("Wireguard5")).await;
        assert_eq!((s, err(&v)), (502, "ndms_rejected"), "{v}");
        assert_eq!((v["details"]["errors"][0]["index"].as_u64(), v["details"]["errors"][0]["message"].as_str()), (Some(0), Some("Boom")), "{v}");
        let (s, v) = c.call("POST", "/ndms/write", "hello", w("Wireguard6")).await;
        assert_eq!((s, err(&v)), (504, "ndms_timeout"), "{v}");
        c.f.clear();
        let (s, v) = c.call("POST", "/ndms/write", "hello", json!({"cmds": [{"interface": {"Wireguard6": {"no": true}}}]})).await;
        assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
        let (s, v) = c.call("DELETE", "/ndms/interfaces/OpkgTun10", "hello", Value::Null).await;
        assert_eq!((s, err(&v)), (403, "not_owned"), "{v}");
        assert_eq!(cmds(&c.f), Vec::<Value>::new());
        let (s, v) = c.call("DELETE", "/ndms/interfaces/Wireguard9", "hello", Value::Null).await;
        assert_eq!(s, 204, "{v}");
        // Свой — снимается; ответ ndms_write — `replies`.
        c.f.clear_rules();
        let replies = c.core("hello").ndms_write(&WriteReq { cmds: vec![json!({"interface": {"Wireguard5": {"up": true}}})], tolerate: vec![] }).await.unwrap();
        assert_eq!(replies.replies.len(), 1);
        c.core("hello").ndms_delete_iface("Wireguard6").await.unwrap();
        assert!(cmds(&c.f).contains(&forms::remove("Wireguard6")), "{:?}", cmds(&c.f));
    }

    // В3. Мутация: `taken` всегда `false` → POST создания OpkgTun0, красный.
    #[tokio::test]
    async fn coresock_create_skips_tunnel_reserved_id() {
        let mut d = CoreData::default();
        let id: TunnelId = "t-aaaaaa".parse().unwrap();
        record::create(&mut d, id.clone(), serde_json::from_value::<TunnelCreate>(create_body("tun")).unwrap(), None, 1).unwrap();
        let mut seed = serde_json::to_value(&d).unwrap();
        seed["tunnels"]["t-aaaaaa"]["owned"] = json!({"creating": "OpkgTun0"});
        let c = cx_on(FakeNdms::start(KN1810).await, Some(seed), mods()).await;
        assert_eq!(c.w.store.get().tunnels.get(&id).unwrap().creating(), Some("OpkgTun0"));
        c.f.rule(&forms::create("OpkgTun1").to_string(), Reply::Status("boom"));
        let (s, v) = c.call("POST", "/ndms/interfaces", "hello", json!({"class": "OpkgTun", "ownId": "srv-1", "description": ""})).await;
        assert_eq!((s, err(&v)), (502, "ndms_rejected"), "{v}");
        assert_eq!(cmds(&c.f), vec![forms::create("OpkgTun1")]);
    }

    // C2, Review Focus 5. Мутация: звать `create_guest`/`remove_guest`/`write_guest` прямо в
    // обработчике → обрыв бросает операцию (нет метки, сноса, записи), красный.
    #[tokio::test(start_paused = true)]
    async fn coresock_create_survives_client_drop() {
        let c = cx().await;
        c.f.rule(&forms::create("Wireguard1").to_string(), Reply::Delay(Duration::from_secs(1), Box::new(Reply::Created("Wireguard1"))));
        c.f.rule(r#""name":"Wireguard1""#, Reply::Raw(r#"{"show":{"interface":{"system-name":"nwg1"}}}"#));
        c.sysfs("nwg1");
        let body = json!({"class": "Wireguard", "ownId": "srv-1", "description": "srv"}).to_string();
        let mut s = tokio::net::UnixStream::connect(&c.sock).await.unwrap();
        let req = format!("POST /ndms/interfaces HTTP/1.1\r\nhost: x\r\nawgm-module: hello\r\ncontent-length: {}\r\n\r\n{body}", body.len());
        s.write_all(req.as_bytes()).await.unwrap();
        let f = &c.f;
        within(f.wait_post(&forms::create("Wireguard1"))).await;
        drop(s);
        let label = forms::describe("Wireguard1", "srv [awgm:hello/srv-1]");
        within(f.wait_post(&label)).await;
        // Снятие: обрыв во время свежего списка, до удержания и POST `no`.
        f.list_delay(Duration::from_secs(1));
        let gets = f.gets("/rci/show/interface");
        let mut s = tokio::net::UnixStream::connect(&c.sock).await.unwrap();
        s.write_all(b"DELETE /ndms/interfaces/Wireguard1 HTTP/1.1\r\nhost: x\r\nawgm-module: hello\r\n\r\n").await.unwrap();
        lists_over(f, gets).await;
        drop(s);
        within(f.wait_post(&forms::remove("Wireguard1"))).await;
        // Запись: обрыв во время свежего списка (метки нет в карте — own-only идёт в список).
        f.set_iface("Wireguard7", json!({"description": "[awgm:hello/w]"}));
        let up = json!({"interface": {"Wireguard7": {"up": true}}});
        let body = json!({"cmds": [up]}).to_string();
        let gets = f.gets("/rci/show/interface");
        let mut s = tokio::net::UnixStream::connect(&c.sock).await.unwrap();
        let req = format!("POST /ndms/write HTTP/1.1\r\nhost: x\r\nawgm-module: hello\r\ncontent-length: {}\r\n\r\n{body}", body.len());
        s.write_all(req.as_bytes()).await.unwrap();
        lists_over(f, gets).await;
        drop(s);
        within(f.wait_post(&up)).await;
    }

    // Одно создание на модуль: второе параллельное — 409, без POST; после конца первого —
    // снова можно. Мутация: без отметки «создание в полёте» → второй POST создания, красный.
    #[tokio::test(start_paused = true)]
    async fn coresock_create_one_per_module() {
        let c = cx().await;
        c.f.rule(&forms::create("Wireguard1").to_string(), Reply::Delay(Duration::from_secs(1), Box::new(Reply::Status("boom"))));
        let core = c.core("hello");
        let req = CreateIface { class: IfaceClass::Wireguard, own_id: "srv-1".parse().unwrap(), description: String::new() };
        let first = tokio::spawn({
            let (core, req) = (core.clone(), req.clone());
            async move { core.ndms_create_iface(&req).await }
        });
        let f = &c.f;
        within(f.wait_post(&forms::create("Wireguard1"))).await;
        match core.ndms_create_iface(&req).await {
            Err(CoreError::Api { status: 409, body }) => assert_eq!(body.code, "conflict"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(first.await.unwrap(), Err(CoreError::Api { status: 502, .. })));
        assert_eq!(cmds(f), vec![forms::create("Wireguard1")]);
        c.f.clear_rules();
        c.f.rule(&forms::create("Wireguard1").to_string(), Reply::Status("boom"));
        assert!(matches!(core.ndms_create_iface(&req).await, Err(CoreError::Api { status: 502, .. })));
    }

    // Повтор создания после обрыва: интерфейс с меткой модуля и тем же `ownId` уже есть —
    // 409 с его id, POST нет; тот же `ownId` у другого модуля не мешает. Мутация: без
    // проверки метки в свежем списке → POST создания, красный.
    #[tokio::test]
    async fn coresock_create_retry_same_own_id_conflict() {
        let c = cx().await;
        c.f.set_iface("Wireguard3", json!({"description": "srv [awgm:hello/srv-1]"}));
        c.f.set_iface("Wireguard4", json!({"description": "[awgm:other/srv-2]"}));
        let (s, v) = c.call("POST", "/ndms/interfaces", "hello", json!({"class": "Wireguard", "ownId": "srv-1", "description": "srv"})).await;
        assert_eq!((s, err(&v), v["details"]["id"].as_str()), (409, "conflict", Some("Wireguard3")), "{v}");
        assert_eq!(cmds(&c.f), Vec::<Value>::new());
        c.f.rule(&forms::create("Wireguard1").to_string(), Reply::Status("boom"));
        let (s, v) = c.call("POST", "/ndms/interfaces", "hello", json!({"class": "Wireguard", "ownId": "srv-2", "description": ""})).await;
        assert_eq!((s, err(&v)), (502, "ndms_rejected"), "{v}");
        assert_eq!(cmds(&c.f), vec![forms::create("Wireguard1")]);
    }

    // Мутация: `Created` без метки / 200 вместо 201 → красный.
    #[tokio::test(start_paused = true)]
    async fn coresock_create_iface_201() {
        let c = cx().await;
        c.f.rule(&forms::create("Wireguard1").to_string(), Reply::Created("Wireguard1"));
        c.f.rule(r#""name":"Wireguard1""#, Reply::Raw(r#"{"show":{"interface":{"system-name":"nwg1"}}}"#));
        c.sysfs("nwg1");
        let (s, v) = c.call("POST", "/ndms/interfaces", "hello", json!({"class": "Wireguard", "ownId": "srv-1", "description": "srv"})).await;
        assert_eq!((s, v), (201, json!({"id": "Wireguard1", "kernel": "nwg1"})));
        assert!(cmds(&c.f).contains(&forms::describe("Wireguard1", "srv [awgm:hello/srv-1]")));
        c.f.clear();
        for b in [json!({"class": "Bridge", "ownId": "srv-1", "description": ""}), json!({"class": "Wireguard", "ownId": "SRV", "description": ""})] {
            let (s, v) = c.call("POST", "/ndms/interfaces", "hello", b.clone()).await;
            assert_eq!((s, err(&v)), (400, "invalid_body"), "{b}: {v}");
        }
        assert_eq!(cmds(&c.f), Vec::<Value>::new());
        c.f.rule(&forms::create("Wireguard2").to_string(), Reply::Status("Network::Interface::Repository: index 2 is too large."));
        let (s, v) = c.call("POST", "/ndms/interfaces", "hello", json!({"class": "Wireguard", "ownId": "srv-2", "description": ""})).await;
        assert_eq!((s, err(&v)), (503, "unavailable"), "{v}");
        assert!(v["message"].as_str().unwrap().contains("нет свободного номера"), "{v}");
    }

    fn ssh() -> Value {
        json!({"acl": "USER", "index": "b1", "action": "permit", "protocol": "tcp", "source": "203.0.113.5", "source-mask": "255.255.255.255",
            "destination": "0.0.0.0", "destination-mask": "0.0.0.0", "dst-port-operator": "eq", "destination-port": "22", "description": "ssh"})
    }

    /// Свой интерфейс `Wireguard5` с привязанным списком `USER`, в нём правило SSH владельца и порт модуля.
    async fn acl_cx() -> Cx {
        let c = cx().await;
        c.f.set_iface("Wireguard5", json!({"description": "srv [awgm:hello/srv-1]"}));
        c.f.acl(|l, b| {
            l.extend([ssh(), awgm_devkit::port_line("USER", "hello", 2053)]);
            b.push(("Wireguard5".into(), "USER".into()));
        });
        c
    }

    fn put_acl(pairs: &[(&str, &str)]) -> Value {
        json!({"permit": pairs.iter().map(|(f, t)| json!({"from": f, "to": t})).collect::<Vec<_>>()})
    }

    /// Команды списков доступа по порядку: (снятие, источник, назначение, описание, `index` есть).
    fn acl_cmds(f: &FakeNdms) -> Vec<(bool, String, String, String, bool)> {
        let net = |o: &Value, a: &str, m: &str| format!("{}/{}", o[a].as_str().unwrap(), o[m].as_str().unwrap().parse::<std::net::Ipv4Addr>().unwrap().to_bits().count_ones());
        f.posts()
            .iter()
            .filter_map(|p| p["access-list"].get(0))
            .map(|o| (o["no"] == true, net(o, "source", "source-mask"), net(o, "destination", "destination-mask"), o["description"].as_str().unwrap_or_default().to_owned(), o.get("index").is_some()))
            .collect()
    }

    fn pair(no: bool, s: &str, d: &str) -> (bool, String, String) {
        (no, s.to_owned(), d.to_owned())
    }

    fn short(v: Vec<(bool, String, String, String, bool)>) -> Vec<(bool, String, String)> {
        v.into_iter().map(|(n, s, d, _, _)| (n, s, d)).collect()
    }

    // Review Focus 1: правило SSH владельца и порт модуля целы. Мутация: снятие раньше добавления
    // → красный (порядок команд).
    #[tokio::test]
    async fn coresock_acl_put_diff_order_and_repeat() {
        let c = acl_cx().await;
        let (a, b, d, home) = ("10.8.0.0/24", "10.9.0.0/16", "10.10.0.0/20", "192.168.1.0/24");
        let (s, v) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[(a, home), (b, home)])).await;
        assert_eq!((s, &v), (200, &put_acl(&[(a, home), (b, home)])), "{v}");
        let sent = acl_cmds(&c.f);
        assert_eq!(short(sent.clone()), [pair(false, a, home), pair(false, b, home)]);
        assert!(sent.iter().all(|(.., desc, idx)| desc.starts_with("hello: доступ [awgm:hello/acl-") && desc.ends_with(']') && desc.len() < 256 && !idx), "{sent:?}");
        c.f.clear();
        // Набор меняется: добавление раньше снятия, строки SSH и порта на месте.
        let (s, _) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[(b, home), (d, home)])).await;
        assert_eq!(s, 200);
        assert_eq!(short(acl_cmds(&c.f)), [pair(false, d, home), pair(true, a, home)]);
        assert!(acl_cmds(&c.f).iter().all(|x| !x.4));
        // Повтор: ни одной команды записи.
        c.f.clear();
        let (s, _) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[(d, home), (b, home)])).await;
        assert_eq!((s, cmds(&c.f)), (200, Vec::<Value>::new()));
        // Пустой набор снимает всё своё и только своё.
        let (s, v) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[])).await;
        assert_eq!((s, v), (200, put_acl(&[])));
        c.f.acl(|l, _| assert_eq!(*l, [ssh(), awgm_devkit::port_line("USER", "hello", 2053)]));
        assert!(acl_cmds(&c.f).iter().all(|x| x.0 && !x.4), "{:?}", acl_cmds(&c.f));
    }

    // Человек удалил строку — повторный PUT ставит; поправил описание — строка его: ни второй, ни
    // снятия, W в журнал; переписал адреса при нашей метке — остаётся, ставится верная. Мутации:
    // `acl_own` без сверки метки с адресами строки (любая метка модуля) → снята переписанная человеком;
    // `Added::Foreign` без W → красный.
    #[tokio::test]
    async fn coresock_acl_human_edits_are_not_ours() {
        let c = acl_cx().await;
        let (a, b, home) = ("10.8.0.0/24", "10.9.0.0/16", "192.168.1.0/24");
        let put = async |p: &[(&str, &str)]| c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(p)).await.0;
        assert_eq!(put(&[(a, home), (b, home)]).await, 200);
        // Удалили `a`.
        c.f.acl(|l, _| drop(l.remove(2)));
        c.f.clear();
        assert_eq!(put(&[(a, home), (b, home)]).await, 200);
        assert_eq!(short(acl_cmds(&c.f)), [pair(false, a, home)]);
        // Поправили описание `b` (оно стоит где-то в списке): строка человека.
        let at = c.f.acl(|l, _| l.iter().position(|x| x["source"] == "10.9.0.0").unwrap());
        c.f.acl(|l, _| l[at]["description"] = json!("мой vpn"));
        c.f.clear();
        crate::log::take_lines();
        assert_eq!(put(&[(a, home), (b, home)]).await, 200);
        assert_eq!(acl_cmds(&c.f), []);
        assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("10.9.0.0/16")));
        assert_eq!(put(&[(a, home)]).await, 200);
        assert_eq!(acl_cmds(&c.f), [], "строка человека не снимается");
        // Переписали маску `a` при нашей метке: это правка человека — вторую не ставим, W, в ответ не входит.
        let at = c.f.acl(|l, _| l.iter().position(|x| x["source"] == "10.8.0.0").unwrap());
        c.f.acl(|l, _| l[at]["source-mask"] = json!("255.255.0.0"));
        crate::log::take_lines();
        let (s, v) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[(a, home), ("10.7.0.0/16", home)])).await;
        assert_eq!((s, &v), (200, &put_acl(&[("10.7.0.0/16", home)])), "{v}");
        assert_eq!(short(acl_cmds(&c.f)), [pair(false, "10.7.0.0/16", home)], "остальные пары — как обычно");
        assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains(crate::ndms::acl::EDITED)));
        // Пару убрали из набора, а её строку человек правил: остаётся, W.
        c.f.clear();
        assert_eq!(put(&[]).await, 200);
        assert_eq!(c.f.acl(|l, _| l.iter().filter(|x| x["description"] != json!("мой vpn")).count()), 3, "ssh, порт, переписанная");
        assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains(crate::ndms::acl::EDITED)));
    }

    // I2. Удаление модуля снимает целые строки, а исправленную человеком оставляет; то же при снятии
    // интерфейса. Мутации: ветка `acl_edited` в `purge` убрана / `acl_intact` всегда истинно → красный.
    #[tokio::test]
    async fn coresock_acl_purge_and_removal_keep_edited() {
        let c = acl_cx().await;
        let (a, b, home) = ("10.8.0.0/24", "10.9.0.0/16", "192.168.1.0/24");
        let (s, _) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[(a, home), (b, home)])).await;
        assert_eq!(s, 200);
        let at = c.f.acl(|l, _| l.iter().position(|x| x["source"] == "10.8.0.0").unwrap());
        c.f.acl(|l, _| l[at]["source-mask"] = json!("255.255.255.255"));
        c.f.clear();
        crate::log::take_lines();
        c.ports.purge(Some(&"hello".parse().unwrap())).await.unwrap();
        // Порт модуля уходит тоже (`0.0.0.0/0`); исправленная строка — нет.
        assert_eq!(short(acl_cmds(&c.f)), [pair(true, "0.0.0.0/0", "0.0.0.0/0"), pair(true, b, home)]);
        assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains(crate::ndms::acl::EDITED)));
        c.f.clear();
        let (s, _) = c.call("DELETE", "/ndms/interfaces/Wireguard5", "hello", Value::Null).await;
        assert_eq!((s, acl_cmds(&c.f)), (204, vec![]));
        assert!(c.f.acl(|l, _| l.iter().any(|x| x["source"] == "10.8.0.0" && x["description"].as_str().unwrap_or("").contains("acl-"))));
    }

    // I3. Замок создания держится, пока интерфейсы модуля снимаются, а `PUT`, вставший за ним, видит
    // интерфейс снятым: 404 и ни одной команды записи. Мутация: замок в `remove_labeled` отпущен
    // после чтения списка → замок берётся посреди снятия, красный.
    #[tokio::test]
    async fn coresock_acl_put_behind_module_removal() {
        let c = acl_cx().await;
        c.f.rule(&forms::remove("Wireguard5").to_string(), Reply::Delay(Duration::from_millis(500), Box::new(Reply::Ok)));
        let n = c.w.ndms.clone();
        let rm = tokio::spawn(async move { n.remove_labeled(Some(&"hello".parse().unwrap())).await });
        within(c.f.wait_post(&forms::remove("Wireguard5"))).await;
        assert!(tokio::time::timeout(Duration::from_millis(100), c.w.ndms.creation_flight()).await.is_err(), "замок свободен посреди снятия");
        let core = c.core("hello");
        let put = tokio::spawn(async move { core.set_acl("Wireguard5", &AclSet { permit: vec![AclPair { from: "10.8.0.0/24".into(), to: "192.168.1.0/24".into() }] }).await });
        assert_eq!(within(rm).await.unwrap(), Ok(vec!["Wireguard5".to_owned()]));
        let e = within(put).await.unwrap().unwrap_err();
        assert!(matches!(e, CoreError::Api { status: 404, .. }), "{e:?}");
        assert_eq!(acl_cmds(&c.f), vec![]);
    }

    // I4. Список привязан ещё и к чужому интерфейсу — отказ без команд; к своему же — можно.
    // Мутация: проверка убрана → 200 и строка в чужом списке, красный.
    #[tokio::test]
    async fn coresock_acl_shared_list_with_foreign_iface() {
        let c = acl_cx().await;
        let p = "/ndms/interfaces/Wireguard5/acl";
        c.f.set_iface("Wireguard7", json!({"description": "plain"}));
        c.f.acl(|_, b| b.push(("Wireguard7".into(), "USER".into())));
        let (s, v) = c.call("PUT", p, "hello", put_acl(&[("10.8.0.0/24", "192.168.1.0/24")])).await;
        assert_eq!((s, err(&v)), (403, "not_owned"), "{v}");
        assert!(v["message"].as_str().unwrap().contains("USER") && v["message"].as_str().unwrap().contains("Wireguard7"), "{v}");
        assert_eq!(acl_cmds(&c.f), vec![]);
        c.f.set_iface("Wireguard7", json!({"description": "x [awgm:hello/srv-2]"}));
        let (s, v) = c.call("PUT", p, "hello", put_acl(&[("10.8.0.0/24", "192.168.1.0/24")])).await;
        assert_eq!(s, 200, "{v}");
    }

    // R1. Список стал общим с чужим интерфейсом, а модуль отзывает разрешения: пустой набор проходит,
    // своя строка снята, чужие целы; постановка по-прежнему отказ. Мутация: проверка `SharedList` вне
    // `if writes` → 403 на пустой набор, красный.
    #[tokio::test]
    async fn coresock_acl_revoke_in_shared_list() {
        let c = acl_cx().await;
        let p = "/ndms/interfaces/Wireguard5/acl";
        let (a, home) = ("10.8.0.0/24", "192.168.1.0/24");
        assert_eq!(c.call("PUT", p, "hello", put_acl(&[(a, home)])).await.0, 200);
        c.f.set_iface("Wireguard7", json!({"description": "plain"}));
        c.f.acl(|_, b| b.push(("Wireguard7".into(), "USER".into())));
        c.f.clear();
        let (s, v) = c.call("PUT", p, "hello", put_acl(&[])).await;
        assert_eq!((s, &v), (200, &put_acl(&[])), "{v}");
        assert_eq!(short(acl_cmds(&c.f)), [pair(true, a, home)]);
        c.f.acl(|l, _| assert_eq!(*l, [ssh(), awgm_devkit::port_line("USER", "hello", 2053)]));
        c.f.clear();
        let (s, v) = c.call("PUT", p, "hello", put_acl(&[(a, home)])).await;
        assert_eq!((s, err(&v)), (403, "not_owned"), "{v}");
        assert_eq!(acl_cmds(&c.f), vec![]);
    }

    // R1. Непривязанный список с правилом человека: пустой набор проходит. Мутация: проверка вне
    // `if writes` → 502 на пустой набор, красный.
    #[tokio::test]
    async fn coresock_acl_empty_set_in_unbound_foreign_list() {
        let c = cx().await;
        c.f.set_iface("Wireguard9", json!({"description": "[awgm:hello/srv-9]"}));
        c.f.acl(|l, _| l.push(awgm_devkit::port_line("_WEBADMIN_Wireguard9", "other", 80)));
        let (s, v) = c.call("PUT", "/ndms/interfaces/Wireguard9/acl", "hello", put_acl(&[])).await;
        assert_eq!((s, &v), (200, &put_acl(&[])), "{v}");
        assert_eq!(cmds(&c.f), Vec::<Value>::new());
    }

    // R4. Привязка чужого интерфейса на выход тоже делает список общим; неразобранная привязка — отказ,
    // а не «не общий». Мутации: `bound_groups` без `out` / ошибка чужого интерфейса пропущена → красный.
    #[tokio::test]
    async fn coresock_acl_shared_out_and_unparsed_foreign_binding() {
        let c = acl_cx().await;
        let p = "/ndms/interfaces/Wireguard5/acl";
        let one = put_acl(&[("10.8.0.0/24", "192.168.1.0/24")]);
        for (other, code, status) in [(r#"[{"acl":"USER","direction":"out"}]"#, "not_owned", 403), (r#"{"acl":"X"}"#, "", 0)] {
            let rc: &'static str = format!(r#"{{"Wireguard5":{{"ip":{{"access-group":[{{"acl":"USER","direction":"in"}}]}}}},"Wireguard7":{{"ip":{{"access-group":{other}}}}}}}"#).leak();
            c.f.clear_rules();
            c.f.get_rule("/rci/show/rc/interface/", Reply::Raw(rc));
            c.f.clear();
            let (s, v) = c.call("PUT", p, "hello", one.clone()).await;
            assert!(s != 200 && (status == 0 || s == status) && (code.is_empty() || err(&v) == code), "{other}: {s} {v}");
            assert!(v["message"].as_str().unwrap().contains("Wireguard7"), "{v}");
            assert_eq!(acl_cmds(&c.f), vec![], "{other}");
        }
    }

    // R3. Исправленная человеком строка в списке, не привязанном к интерфейсу, пару не блокирует.
    // Мутация: поиск правки по всем спискам → пара пропущена, красный.
    #[tokio::test]
    async fn coresock_acl_edited_line_in_foreign_list_is_ignored() {
        let c = acl_cx().await;
        let p = "/ndms/interfaces/Wireguard5/acl";
        let (a, home) = ("10.8.0.0/24", "192.168.1.0/24");
        assert_eq!(c.call("PUT", p, "hello", put_acl(&[(a, home)])).await.0, 200);
        let at = c.f.acl(|l, _| l.iter().position(|x| x["source"] == "10.8.0.0").unwrap());
        c.f.acl(|l, _| {
            l[at]["acl"] = json!("OTHER");
            l[at]["source-mask"] = json!("255.255.0.0");
        });
        c.f.clear();
        let (s, v) = c.call("PUT", p, "hello", put_acl(&[(a, home)])).await;
        assert_eq!((s, &v), (200, &put_acl(&[(a, home)])), "{v}");
        assert_eq!(short(acl_cmds(&c.f)), [pair(false, a, home)]);
    }

    // M2. Свежий непривязанный список с правилом другого модуля — чужой: отказ без команд.
    // Мутация: `is_none_or(m != module)` → `is_none()` → красный.
    #[tokio::test]
    async fn coresock_acl_unbound_list_with_other_module_rules() {
        let c = cx().await;
        c.f.set_iface("Wireguard9", json!({"description": "[awgm:hello/srv-9]"}));
        c.f.acl(|l, _| l.push(awgm_devkit::port_line("_WEBADMIN_Wireguard9", "other", 80)));
        let (s, v) = c.call("PUT", "/ndms/interfaces/Wireguard9/acl", "hello", put_acl(&[("10.8.0.0/24", "192.168.1.0/24")])).await;
        assert_eq!((s, err(&v)), (502, "ndms_rejected"), "{v}");
        assert_eq!(acl_cmds(&c.f), vec![]);
        assert_eq!(cmds(&c.f), Vec::<Value>::new());
    }

    // M5. Интерфейс без списка: строка в `_WEBADMIN_<id>`, затем привязка; повтор — ни команды.
    // Мутации: привязка не шлётся; строка после привязки → красный.
    #[tokio::test]
    async fn coresock_acl_fresh_iface_gets_default_list() {
        let c = cx().await;
        c.f.set_iface("Wireguard9", json!({"description": "[awgm:hello/srv-9]"}));
        let (s, v) = c.call("PUT", "/ndms/interfaces/Wireguard9/acl", "hello", put_acl(&[("10.8.0.0/24", "192.168.1.0/24")])).await;
        assert_eq!(s, 200, "{v}");
        let sent = cmds(&c.f);
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert_eq!(sent[0]["access-list"][0]["acl"], "_WEBADMIN_Wireguard9");
        assert_eq!(sent[1], json!({"parse": "interface Wireguard9 ip access-group _WEBADMIN_Wireguard9 in"}));
        c.f.clear();
        let (s, _) = c.call("PUT", "/ndms/interfaces/Wireguard9/acl", "hello", put_acl(&[("10.8.0.0/24", "192.168.1.0/24")])).await;
        assert_eq!((s, cmds(&c.f)), (200, vec![]));
    }

    // M4. Отказ NDMS на третьей паре: 502, поставленное остаётся, лишнее не снято; повтор доводит
    // и только потом снимает. Мутации: снятие при отказе; повтор без чтения строк → красный.
    #[tokio::test]
    async fn coresock_acl_partial_failure_then_retry() {
        let c = acl_cx().await;
        let (x, a, b, d, home) = ("10.1.0.0/16", "10.8.0.0/24", "10.9.0.0/16", "10.10.0.0/20", "192.168.1.0/24");
        let p = "/ndms/interfaces/Wireguard5/acl";
        assert_eq!(c.call("PUT", p, "hello", put_acl(&[(x, home)])).await.0, 200);
        c.f.clear();
        c.f.rule(r#""source":"10.10.0.0""#, Reply::Status("boom"));
        let (s, v) = c.call("PUT", p, "hello", put_acl(&[(a, home), (b, home), (d, home)])).await;
        assert_eq!((s, err(&v)), (502, "ndms_rejected"), "{v}");
        assert_eq!(short(acl_cmds(&c.f)), [pair(false, a, home), pair(false, b, home), pair(false, d, home)], "x не снят");
        c.f.clear_rules();
        c.f.clear();
        let (s, v) = c.call("PUT", p, "hello", put_acl(&[(a, home), (b, home), (d, home)])).await;
        assert_eq!((s, v), (200, put_acl(&[(a, home), (b, home), (d, home)])));
        assert_eq!(short(acl_cmds(&c.f)), [pair(false, d, home), pair(true, x, home)]);
    }

    // M3. Человек привязал свой список раньше прежнего: строка ставится в него, старая снимается.
    // Мутация: `acl_drop` сравнивает правило без имени списка → старая остаётся, красный.
    #[tokio::test]
    async fn coresock_acl_list_rebound_by_human() {
        let c = acl_cx().await;
        let p = "/ndms/interfaces/Wireguard5/acl";
        let (a, home) = ("10.8.0.0/24", "192.168.1.0/24");
        assert_eq!(c.call("PUT", p, "hello", put_acl(&[(a, home)])).await.0, 200);
        c.f.acl(|_, b| b.insert(0, ("Wireguard5".into(), "MINE".into())));
        c.f.clear();
        assert_eq!(c.call("PUT", p, "hello", put_acl(&[(a, home)])).await.0, 200);
        assert_eq!(short(acl_cmds(&c.f)), [pair(false, a, home), pair(true, a, home)]);
        let lists = c.f.acl(|l, _| l.iter().filter(|x| x["source"] == "10.8.0.0").map(|x| x["acl"].as_str().unwrap().to_owned()).collect::<Vec<_>>());
        assert_eq!(lists, ["MINE"]);
    }

    // Мутации: без `from_cidr` (адрес с битами узла принят); `+24`, `024`; IPv6; `> ACL_MAX` → `>=`; повторы не
    // сворачиваются → красный. До NDMS ничего не доходит.
    #[tokio::test]
    async fn coresock_acl_validation() {
        let c = acl_cx().await;
        let home = "192.168.1.0/24";
        let many: Vec<(String, String)> = (0..65).map(|i| (format!("10.{i}.0.0/16"), home.to_owned())).collect();
        let many: Vec<(&str, &str)> = many.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        for bad in [
            put_acl(&[("10.8.0.1/24", home)]),
            put_acl(&[(home, "10.8.0.1/24")]),
            put_acl(&[("10.8.0.0", home)]),
            put_acl(&[("10.8.0.0/33", home)]),
            put_acl(&[("fd00::/64", home)]),
            put_acl(&[("10.8.0.0/+24", home)]),
            put_acl(&[("10.8.0.0/024", home)]),
            put_acl(&[("10.8.0.0/", home)]),
            put_acl(&[("10.8.0.0/24", "fd00::/64")]),
            put_acl(&many),
            json!({"permit": [{"from": "10.8.0.0/24"}]}),
            json!({"permit": [], "x": 1}),
        ] {
            let (s, v) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", bad.clone()).await;
            assert_eq!((s, err(&v)), (400, "invalid_body"), "{bad}: {v}");
            assert_eq!(cmds(&c.f), Vec::<Value>::new());
        }
        let (_, v) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[("10.8.0.1/24", home)])).await;
        assert!(v["message"].as_str().unwrap().contains("10.8.0.0/24"), "{v}");
        let (s, v) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&many[..64])).await;
        assert_eq!(s, 200, "{v}");
        c.f.clear();
        let dup = put_acl(&[("10.8.0.0/24", home), ("10.8.0.0/24", home), ("0.0.0.0/0", "0.0.0.0/0")]);
        let (s, v) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", dup).await;
        assert_eq!((s, &v), (200, &put_acl(&[("10.8.0.0/24", home), ("0.0.0.0/0", "0.0.0.0/0")])));
        assert_eq!(short(acl_cmds(&c.f))[..2], [pair(false, "10.8.0.0/24", home), pair(false, "0.0.0.0/0", "0.0.0.0/0")]);
    }

    // Мутации: интерфейса нет → 400/200; чужой или без метки пропущен; `NotOpen` не отказ → красный.
    // NDMS не знает интерфейс — ничего не уходит.
    #[tokio::test]
    async fn coresock_acl_refusals() {
        let c = acl_cx().await;
        c.f.set_iface("Wireguard6", json!({"description": "x [awgm:other/s]"}));
        c.f.set_iface("Wireguard7", json!({"description": "plain"}));
        let p = |id: &str| format!("/ndms/interfaces/{id}/acl");
        let (s, v) = c.call("PUT", &p("Wireguard9"), "hello", put_acl(&[])).await;
        assert_eq!((s, err(&v)), (404, "not_found"), "{v}");
        assert!(v["message"].as_str().unwrap().contains("интерфейс не известен роутеру: список доступа на него не поставить"), "{v}");
        for id in ["Wireguard6", "Wireguard7"] {
            let (s, v) = c.call("PUT", &p(id), "hello", put_acl(&[("10.8.0.0/24", "192.168.1.0/24")])).await;
            assert_eq!((s, err(&v)), (403, "not_owned"), "{id}: {v}");
        }
        assert_eq!(cmds(&c.f), Vec::<Value>::new());
        // Список без привязки с чужим правилом: оно начало бы действовать — отказ, ничего не снято.
        c.f.set_iface("Wireguard8", json!({"description": "[awgm:hello/srv-2]"}));
        c.f.acl(|l, _| l.push(json!({"acl": "_WEBADMIN_Wireguard8", "action": "permit", "protocol": "ip", "source": "0.0.0.0", "source-mask": "0.0.0.0", "destination": "0.0.0.0", "destination-mask": "0.0.0.0", "description": "mine"})));
        let (s, v) = c.call("PUT", &p("Wireguard8"), "hello", put_acl(&[("10.8.0.0/24", "192.168.1.0/24")])).await;
        assert_eq!((s, err(&v)), (502, "ndms_rejected"), "{v}");
        assert_eq!(cmds(&c.f), Vec::<Value>::new());
        let (s, v) = c.call("PUT", &p("Wireguard5"), "other", put_acl(&[])).await;
        assert_eq!((s, err(&v)), (403, "capability_missing"), "{v}");
    }

    // Мутации: убрать `creation_flight` из `set_acl` или из `remove_guest` → ручка отвечает при удержанном замке, красный.
    #[tokio::test]
    async fn coresock_acl_waits_creation_flight() {
        let c = acl_cx().await;
        let flight = c.w.ndms.creation_flight().await;
        let core = c.core("hello");
        let set = AclSet { permit: vec![AclPair { from: "10.8.0.0/24".into(), to: "192.168.1.0/24".into() }] };
        let task = tokio::spawn(async move { core.set_acl("Wireguard5", &set).await });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!((task.is_finished(), acl_cmds(&c.f)), (false, vec![]));
        drop(flight);
        within(task).await.unwrap().unwrap();
        assert_eq!(acl_cmds(&c.f).len(), 1);
        // Снятие интерфейса — под тем же замком.
        let flight = c.w.ndms.creation_flight().await;
        let core = c.core("hello");
        let task = tokio::spawn(async move { core.ndms_delete_iface("Wireguard5").await });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!task.is_finished());
        drop(flight);
        within(task).await.unwrap().unwrap();
    }

    // Снятие интерфейса: остатки строк снимаются по одной, ни `index`, ни списка целиком; повтор по
    // уже снятому интерфейсу доводит. Мутации: `acl_leftovers` не зовётся → строки остались;
    // снятие по `index` → правило SSH исчезло; без ветки `Absent` → остаток после повтора.
    #[tokio::test]
    async fn coresock_acl_leftovers_removed_with_iface() {
        let c = acl_cx().await;
        let (a, b, home) = ("10.8.0.0/24", "10.9.0.0/16", "192.168.1.0/24");
        let (s, _) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[(a, home), (b, home)])).await;
        assert_eq!(s, 200);
        c.f.clear();
        let (s, _) = c.call("DELETE", "/ndms/interfaces/Wireguard5", "hello", Value::Null).await;
        assert_eq!(s, 204);
        let sent = acl_cmds(&c.f);
        assert_eq!(sent.len(), 2);
        assert!(sent.iter().all(|x| x.0 && !x.4), "{sent:?}");
        assert!(!cmds(&c.f).iter().any(|p| p.to_string().contains("\"index\"")));
        c.f.acl(|l, _| assert_eq!(*l, [ssh(), awgm_devkit::port_line("USER", "hello", 2053)]));
        // Интерфейса уже нет, а строка осталась от оборванного снятия: повторный DELETE её снимает.
        let (s, _) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[])).await;
        assert_eq!(s, 404);
        c.f.set_iface("Wireguard5", json!({"description": "srv [awgm:hello/srv-1]"}));
        let (s, _) = c.call("PUT", "/ndms/interfaces/Wireguard5/acl", "hello", put_acl(&[(a, home)])).await;
        assert_eq!(s, 200);
        c.f.drop_iface("Wireguard5");
        c.f.clear();
        let (s, _) = c.call("DELETE", "/ndms/interfaces/Wireguard5", "hello", Value::Null).await;
        assert_eq!((s, acl_cmds(&c.f).len()), (204, 1));
        c.f.acl(|l, _| assert_eq!(*l, [ssh(), awgm_devkit::port_line("USER", "hello", 2053)]));
        // Чужой интерфейс — отказ, строки целы.
        c.f.set_iface("Wireguard6", json!({"description": "[awgm:other/s]"}));
        c.f.clear();
        let (s, _) = c.call("DELETE", "/ndms/interfaces/Wireguard6", "hello", Value::Null).await;
        assert_eq!((s, acl_cmds(&c.f)), (403, vec![]));
    }

    // Мутация: `Internal` → 502 → красный.
    #[tokio::test]
    async fn coresock_ndms_internal_500() {
        let c = cx().await;
        c.f.set_iface("Wireguard5", json!({"description": "[awgm:hello/x]"}));
        c.f.rule("Wireguard5", Reply::Body("not json"));
        let (s, v) = c.call("POST", "/ndms/write", "hello", json!({"cmds": [{"interface": {"Wireguard5": {"up": true}}}]})).await;
        assert_eq!((s, err(&v)), (500, "internal"), "{v}");
    }

    #[tokio::test]
    async fn coresock_ndms_reads() {
        let c = cx().await;
        let list = c.core("hello").ndms_interfaces().await.unwrap();
        let wg = list.iter().find(|i| i.id == "Wireguard0").expect("Wireguard0 в карте");
        assert_eq!(wg.r#type, "Wireguard");
        c.f.get_rule("/rci/show/version", Reply::Raw(r#"{"release":"5.02"}"#));
        assert_eq!(c.core("hello").ndms_rci("show/version").await.unwrap(), json!({"release": "5.02"}));
        let (s, v) = c.call("GET", "/ndms/rci/show/interface", "hello", Value::Null).await;
        assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
    }

    // Мутация: без `method_not_allowed_fallback` → пустое тело 405, красный.
    #[tokio::test]
    async fn coresock_unknown_path_and_method() {
        let c = cx().await;
        for (m, p, want, code) in [("GET", "/nope", 404, "not_found"), ("PUT", "/ready", 405, "method_not_allowed"), ("GET", "/settings", 404, "not_found")] {
            let (s, v) = c.call(m, p, "hello", Value::Null).await;
            assert_eq!((s, err(&v)), (want, code), "{m} {p}: {v}");
        }
    }

    // Мутация: `ready` без сверки версии → 204, красный.
    #[tokio::test]
    async fn coresock_ready_version_mismatch_409() {
        let c = cx().await;
        let (s, v) = c.call("POST", "/ready", "hello", json!({"version": "0.0.0", "contract": 1})).await;
        assert_eq!((s, err(&v)), (409, "version_mismatch"), "{v}");
        let (s, v) = c.call("POST", "/ready", "hello", json!({"version": crate::VERSION, "contract": 1, "x": 1})).await;
        assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
        c.core("hello").ready().await.unwrap();
        c.core("hello").blocked(awgm_proto::events::Dep { kind: awgm_proto::events::DepKind::Iface, id: "Wireguard9".into() }).await.unwrap();
    }

    // Q11. Мутация: сверять версию у всех → 409 на первом запросе, красный.
    #[tokio::test]
    async fn coresock_third_party_ready_by_contract() {
        let mut x = installed("x-foo", &[], &["x-foo.list"], &[]);
        let m = Arc::make_mut(&mut x.manifest);
        (m.version, m.contract, m.author) = ("0.4.1".into(), Some(1), Some("a".into()));
        let c = cx_on(FakeNdms::start(KN1810).await, None, vec![(x, me())]).await;
        assert_eq!(c.call("POST", "/ready", "x-foo", json!({"version": "0.0.0", "contract": 1})).await, (204, Value::Null));
        let (s, v) = c.call("POST", "/ready", "x-foo", json!({"version": "0.4.1", "contract": 2})).await;
        assert_eq!((s, err(&v), v["message"].as_str()), (409, "version_mismatch", Some("контракт модуля 2, ядра 1")), "{v}");
        assert_eq!(c.call("POST", "/events", "x-foo", json!({"resource": "x-foo.list", "reason": "r"})).await.0, 204);
    }

    // --- tunnels.write (задача 8а) ---

    const MINE: &str = "t-aaaaaa";
    const THEIRS: &str = "t-bbbbbb";
    const USERS: &str = "t-cccccc";

    /// `core.json` до старта: туннель `hello`, туннель `other`, туннель пользователя — все
    /// выключены.
    async fn cx_owned() -> Cx {
        let mut d = CoreData::default();
        for (i, by) in [(MINE, Some("hello")), (THEIRS, Some("other")), (USERS, None)] {
            let c = serde_json::from_value::<TunnelCreate>(create_body(i)).unwrap();
            record::create(&mut d, i.parse().unwrap(), c, by.map(|m| m.parse().unwrap()), 1).unwrap();
        }
        cx_on(FakeNdms::start(KN1810).await, Some(serde_json::to_value(&d).unwrap()), mods()).await
    }

    fn endpoint_edit(ep: &str) -> Value {
        json!({"peer": {"publicKey": KEY, "endpoint": ep, "allowedIps": ["0.0.0.0/0"]}})
    }

    /// id из `tunnel.changed`, уже лежащих на шине.
    fn changed_ids(tap: &mut mpsc::UnboundedReceiver<Arc<Event>>) -> Vec<String> {
        std::iter::from_fn(|| tap.try_recv().ok())
            .filter_map(|e| match &*e {
                Event::Core(CoreEvent::TunnelChanged { id }) => Some(id.to_string()),
                _ => None,
            })
            .collect()
    }

    // Мутация: писать создателя всегда (`Some` и для панели) → контроль красный; не писать
    // → первый случай красный.
    #[tokio::test]
    async fn coresock_tunnel_create_records_creator() {
        let c = cx().await;
        let (s, v) = c.call("POST", "/tunnels", "hello", create_body("mod")).await;
        assert_eq!(s, 201, "{v}");
        let id = v["id"].as_str().unwrap().to_owned();
        let (s, u) = c.api("POST", "/api/tunnels", create_body("usr")).await;
        assert_eq!(s, 201, "{u}");
        let uid = serde_json::from_str::<Value>(&u).unwrap()["id"].as_str().unwrap().to_owned();
        let disk = c.disk_json();
        assert_eq!((&disk["tunnels"][&id]["createdBy"], &disk["tunnels"][&id]["enabled"]), (&json!("hello"), &json!(false)), "{disk}");
        assert!(disk["tunnels"][&uid].get("createdBy").is_none(), "{disk}");
        // Ответ один и тот же у `core.sock` и публичного API.
        let (_, list) = c.call("GET", "/tunnels", "ro", Value::Null).await;
        let (_, public) = c.api("GET", "/api/tunnels", Value::Null).await;
        assert_eq!(list, serde_json::from_str::<Value>(&public).unwrap());
        let by = |i: &str| list.as_array().unwrap().iter().find(|t| t["id"] == i).unwrap().get("createdBy").cloned();
        assert_eq!((by(&id), by(&uid)), (Some(json!("hello")), None), "{list}");
        let key = "fE/wdxzl0klVp/IR8UcaoGUMjqaWi3jAd7KzHKFS6Ds=";
        assert!(list.as_array().unwrap().iter().all(|t| t["publicKey"] == key), "{list}");
        // R038: включить можно только при создании — в правке поля нет.
        let mut on = create_body("on");
        on["enabled"] = json!(true);
        let (s, v) = c.call("POST", "/tunnels", "hello", on).await;
        assert_eq!(s, 201, "{v}");
        let on = v["id"].as_str().unwrap();
        assert_eq!(c.disk_json()["tunnels"][on]["enabled"], true);
        let (s, v) = c.call("PUT", &format!("/tunnels/{on}"), "hello", json!({"enabled": false})).await;
        assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
        // Клиент модуля — тот же путь.
        let tid = c.core("other").create_tunnel(&create_body("via-client")).await.unwrap();
        assert_eq!(c.core("ro").tunnel(&tid).await.unwrap().created_by.map(|m| m.to_string()).as_deref(), Some("other"));
    }

    // Мутация: не слать задаче `Edited` → после разбора очередей `tunnel.changed` нет, красный.
    #[tokio::test]
    async fn coresock_tunnel_edit_own_204() {
        let c = cx_owned().await;
        // Старт задач разобран и опубликован: дальше на шине — только от правки.
        c.t.sync().await;
        let mut tap = c.w.bus.tap();
        let (s, v) = c.call("PUT", &format!("/tunnels/{MINE}"), "hello", endpoint_edit("198.51.100.7:443")).await;
        assert_eq!(s, 204, "{v}");
        let disk = c.disk_json();
        assert_eq!(disk["tunnels"][MINE]["peer"]["endpoint"], "198.51.100.7:443");
        assert_eq!(disk["tunnels"][MINE]["createdBy"], "hello");
        c.t.sync().await;
        let ids = changed_ids(&mut tap);
        assert!(!ids.is_empty() && ids.iter().all(|i| i == MINE), "{ids:?}");
        c.core("hello").edit_tunnel(&MINE.parse().unwrap(), &json!({"name": "via-client"})).await.unwrap();
        assert_eq!(c.disk_json()["tunnels"][MINE]["name"], "via-client");
    }

    // Мутация: снять проверку владения в `record::edit` → 204, красный. Проверка вне
    // мутатора невозможна без `by` у `record::edit` — держит сигнатура (F12).
    #[tokio::test]
    async fn coresock_tunnel_edit_foreign_403() {
        let c = cx_owned().await;
        c.t.sync().await;
        let mut tap = c.w.bus.tap();
        let before = c.disk();
        for foreign in [USERS, THEIRS] {
            let (s, v) = c.call("PUT", &format!("/tunnels/{foreign}"), "hello", endpoint_edit("198.51.100.7:443")).await;
            assert_eq!((s, err(&v)), (403, "not_owned"), "{foreign}: {v}");
            assert_eq!(c.disk(), before, "{foreign}");
        }
        let (s, v) = c.call("PUT", "/tunnels/t-zzzzzz", "hello", endpoint_edit("198.51.100.7:443")).await;
        assert_eq!((s, err(&v)), (404, "not_found"), "{v}");
        // Через чужой туннель — ни создать, ни перевесить свой.
        let mut via = create_body("via");
        via["wan"] = json!({"tunnel": THEIRS});
        let (s, v) = c.call("POST", "/tunnels", "hello", via).await;
        assert_eq!((s, err(&v)), (403, "not_owned"), "{v}");
        let (s, v) = c.call("PUT", &format!("/tunnels/{MINE}"), "hello", json!({"wan": {"tunnel": USERS}})).await;
        assert_eq!((s, err(&v)), (403, "not_owned"), "{v}");
        assert_eq!(c.disk(), before);
        // Задачам событий не было: после разбора очередей `tunnel.changed` нет.
        c.t.sync().await;
        assert_eq!(changed_ids(&mut tap), Vec::<String>::new());
    }

    // Мутация: `from_manifest` всегда `Some` → 201/204, красный.
    #[tokio::test]
    async fn coresock_tunnel_write_needs_capability() {
        let c = cx_owned().await;
        let before = c.disk();
        for (m, p, b) in [("POST", "/tunnels".to_owned(), create_body("ro")), ("PUT", format!("/tunnels/{MINE}"), json!({"name": "x"}))] {
            let (s, v) = c.call(m, &p, "ro", b).await;
            assert_eq!((s, err(&v), v["details"]["capability"].as_str()), (403, "capability_missing", Some("tunnels.write")), "{m} {p}: {v}");
        }
        assert_eq!(c.disk(), before);
    }

    // Мутация: снять `deny_unknown_fields` у `TunnelCreate` → 201, красный.
    #[tokio::test]
    async fn coresock_tunnel_creator_not_from_body() {
        let c = cx_owned().await;
        let before = c.disk();
        let mut b = create_body("x");
        b["createdBy"] = json!("other");
        let (s, v) = c.call("POST", "/tunnels", "hello", b).await;
        assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
        assert!(v["message"].as_str().unwrap().contains("createdBy"), "{v}");
        let (s, v) = c.call("PUT", &format!("/tunnels/{MINE}"), "hello", json!({"createdBy": "other"})).await;
        assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
        assert!(v["message"].as_str().unwrap().contains("createdBy"), "{v}");
        assert_eq!(c.disk(), before);
        assert_eq!(c.w.store.get().tunnels.len(), 3);
    }

    // Мутация: смонтировать публичный роутер туннелей на `core.sock` → 204, красный.
    #[tokio::test]
    async fn coresock_tunnel_no_delete_no_toggle() {
        let c = cx_owned().await;
        for (m, p, want) in [
            ("DELETE", format!("/tunnels/{MINE}"), 405),
            ("POST", format!("/tunnels/{MINE}/start"), 404),
            ("POST", format!("/tunnels/{MINE}/stop"), 404),
        ] {
            let (s, v) = c.call(m, &p, "hello", Value::Null).await;
            assert_eq!(s, want, "{m} {p}: {v}");
        }
        let disk = c.disk_json();
        assert_eq!(disk["tunnels"][MINE]["enabled"], false, "{disk}");
    }
}
