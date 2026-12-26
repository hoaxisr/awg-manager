//! HTTP API ядра (ADR-0008): успех — голое тело, ошибка — `{"code","message"}`. Туннели —
//! только через `Tunnels`; секретов (`privateKey`, `presharedKey`) в ответах нет (Р2):
//! структуры ответа их полей не имеют. Модули — список и действия (В9), события панели (В7)
//! и прокси `/api/m/<имя>/*`.

use std::borrow::Cow;
use std::convert::Infallible;
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use awgm_proto::catalog::Catalog;
use awgm_proto::check::TunnelCheck;
use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::events::{CoreEvent, Dep, ModuleState};
use awgm_proto::exclusive::ExclusiveState;
use awgm_proto::manifest::{Capability, Exclusive as Group, L10n, MenuItem, Requires, ShellSection, Ui};
use awgm_proto::name::ModuleName;
use awgm_proto::ports::PortView;
use awgm_proto::publications::Label;
use awgm_proto::tunnel as proto;
use axum::body::Bytes;
use axum::extract::connect_info::Connected;
use axum::extract::rejection::PathRejection;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Extension, FromRef, FromRequest, Path, Request, State};
use axum::http::{Method, StatusCode, Uri};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderMap, RETRY_AFTER, SET_COOKIE};
use axum::response::sse::{self, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete as del, get, post, put};
use axum::serve::IncomingStream;
use axum::{Json, Router};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Semaphore, SetOnce};

use crate::auth::Auth;
use crate::auth::access::{Access, AuthEdit, Credentials};
use crate::auth::limit::Peer;
use crate::auth::session::COOKIE;
use crate::bus::{Bus, Event, Key, Resource, Sub, SubKind};
use crate::coresock::{port_refused, publication_refused};
use crate::guard::{self, Entry};
use crate::module::disk::{self, ARCH};
use crate::module::exclusive::Exclusive;
use crate::module::install::{self, Installer, OpError, Pending, Refused, Removal, Settings};
use crate::module::ports::{PortKey, Ports};
use crate::module::publications::{Overview, Publications};
use crate::ndms::firmware::Release;
use crate::module::{ActionError, ModuleInfo, Modules, Source, proxy};
use crate::tunnel::observe::State as TunnelState;
use crate::tunnel::checks::LogEntry;
use crate::tunnel::parse;
use crate::tunnel::record::{self, RecordError, TunnelCreate, TunnelEdit, TunnelId};
use crate::tunnel::supervisor::{TunnelError, TunnelView, Tunnels};

/// Неизменное за жизнь процесса — для `GET /api/system` (system B15).
#[derive(Default)]
pub struct System {
    pub release: Option<Release>,
    /// Старт ядра, секунды Unix.
    pub started: u64,
}

#[derive(Clone)]
pub struct App {
    pub system: Arc<System>,
    pub tunnels: Tunnels,
    pub modules: Modules,
    pub exclusive: Exclusive,
    pub ports: Ports,
    pub publications: Publications,
    pub bus: Bus,
    pub installer: Installer,
    pub access: Access,
}

impl FromRef<App> for Tunnels {
    fn from_ref(a: &App) -> Tunnels {
        a.tunnels.clone()
    }
}

impl FromRef<App> for Access {
    fn from_ref(a: &App) -> Access {
        a.access.clone()
    }
}

impl Connected<IncomingStream<'_, proxy::Clients>> for Peer {
    fn connect_info(s: IncomingStream<'_, proxy::Clients>) -> Peer {
        // Свой адрес принятого соединения известен всегда; иначе — не «за прокси»: у прямых правила строже.
        let local = s.io().local_addr().unwrap_or(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)));
        Peer { remote: *s.remote_addr(), local }
    }
}

fn health(ready: bool) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "version": crate::VERSION, "ready": ready }))
}

/// Полный API: ядро готово.
pub fn router(app: App) -> Router {
    Router::new()
        .route("/api/health", get(|| async { health(true) }))
        .route("/api/tunnels", get(list).post(create))
        .route("/api/tunnels/{id}", get(view).put(edit).delete(delete))
        .route("/api/tunnels/{id}/start", post(start))
        .route("/api/tunnels/{id}/stop", post(stop))
        .route("/api/tunnels/{id}/test/connectivity", post(connectivity))
        .route("/api/pingcheck", get(checks))
        .route("/api/pingcheck/log", get(check_log).delete(check_log_clear))
        .route("/api/pingcheck/run", post(check_run))
        .route("/api/kmod", get(|State(t): State<Tunnels>| async move { Json(t.kmod()) }))
        .route("/api/kmod/reload", post(kmod_reload))
        .route("/api/system", get(system))
        .route("/api/wan", get(|State(t): State<Tunnels>| async move { Json(t.wan_list().await) }))
        .route("/api/modules", get(modules_list))
        .route("/api/modules/catalog", get(modules_catalog))
        .route("/api/modules/update", post(modules_update))
        .route("/api/modules/apply", post(modules_apply))
        .route("/api/modules/probe", post(module_probe))
        .route("/api/modules/confirm", post(module_confirm))
        .route("/api/modules/pending", del(module_cancel))
        .route("/api/modules/probe-error", del(module_dismiss))
        .route("/api/modules/operation/{id}", del(modules_abort))
        .route("/api/modules/{name}/install", post(module_install))
        .route("/api/modules/{name}/uninstall", post(module_uninstall))
        .route("/api/modules/{name}/start", post(module_start))
        .route("/api/modules/{name}/stop", post(module_stop))
        .route("/api/modules/{name}/reset", post(module_reset))
        .route("/api/ports", get(ports_list))
        .route("/api/ports/{proto}/{port}", del(port_close))
        .route("/api/publications", get(publications_list))
        // `apply` — годное имя: его «Снять» не должно упереться в ручку «Применить».
        .route("/api/publications/apply", post(publications_apply).delete(|a: State<App>| publication_close(a, Path("apply".to_owned()))))
        .route("/api/publications/{name}", del(publication_close))
        .route("/api/auth/status", get(auth_status))
        .route("/api/auth/login", post(login))
        .route("/api/auth/logout", post(logout))
        .route("/api/auth/key", post(key_issue).delete(key_revoke))
        .route("/api/auth/ticket", post(ticket))
        .route("/api/settings", get(settings))
        .route("/api/settings/auth", put(settings_auth))
        .route("/api/events", get(events))
        .route("/api/m/{name}", any(module_proxy))
        .route("/api/m/{name}/{*rest}", any(module_proxy))
        .fallback(|| async { ApiError::new(Code::NotFound, "нет такого пути") })
        .method_not_allowed_fallback(|| async {
            ApiError::new(Code::MethodNotAllowed, "метод не поддерживается")
        })
        .with_state(app)
}

/// Полный API после старта (R001): до `open` отвечают `/api/health` и статика, `/api/events` и `/api/auth/status` ждут.
#[derive(Clone)]
pub struct Gate(Arc<Start>);

struct Start {
    /// `None` внутри — ядро остановили раньше, чем оно запустилось.
    full: SetOnce<Option<Full>>,
    /// Места ждущим `open`: вошёл ли клиент, до `open` не проверить.
    held: Semaphore,
    ui: crate::ui::Ui,
}

/// Вкладке хватает одного места; сверх — 503, как прочим ручкам.
const HELD_MAX: usize = 32;

struct Full {
    router: Router,
    auth: Auth,
    modules: Modules,
}

impl Gate {
    pub fn open(&self, router: Router, auth: Auth, modules: Modules) {
        // Открывается один раз — в `serve_with`.
        let _ = self.0.full.set(Some(Full { router, auth, modules }));
    }

    /// Сервер останавливается: ждущих `open` отпустить. Открытому — ничего: его потоки кончает шина.
    pub fn close(&self) {
        let _ = self.0.full.set(None);
    }
}

/// HTTP с первой секунды: `GET /api/health` с `ready` — всем; остальное — через `pass`.
pub fn gated(ui: crate::ui::Ui) -> (Router, Gate) {
    let gate = Gate(Arc::new(Start { full: SetOnce::new(), held: Semaphore::new(HELD_MAX), ui }));
    let r = Router::new()
        .route("/api/health", get(|State(g): State<Gate>| async move { health(matches!(g.0.full.get(), Some(Some(_)))) }))
        .fallback(pass)
        .method_not_allowed_fallback(pass)
        .with_state(gate.clone());
    (r, gate)
}

/// `/mcp` и `/.well-known/*` — JSON 404 при любом методе (B2, api B13). Прочее не `/api` — статика: без входа, при любом `Host` и до `open` (panel B3, B9). Дальше: правило `Host` → 503
/// «ядро запускается» до `open`, а `/api/events` (B31) и `/api/auth/status` (с него панель начинает) его ждут → допуск → полный API.
async fn pass(State(g): State<Gate>, ConnectInfo(peer): ConnectInfo<Peer>, mut req: Request) -> Result<Response, ApiError> {
    let (start, path) = (&*g.0, req.uri().path());
    // Их ищут программы, а не человек: `index.html` с кодом 200 сбил бы клиента MCP.
    if path == "/mcp" || path.starts_with("/mcp/") || path.starts_with("/.well-known/") {
        return Err(ApiError::new(Code::NotFound, "нет такого пути"));
    }
    if path != "/api" && !path.starts_with("/api/") {
        // До `open` модулей ещё нет.
        let live = start.full.get().and_then(Option::as_ref).map(|f| f.modules.live_ui()).unwrap_or_default();
        return Ok(start.ui.serve(req.method(), path, req.headers(), &live).await);
    }
    let events = *req.method() == Method::GET && path == "/api/events";
    let waits = events || *req.method() == Method::GET && path == "/api/auth/status";
    let starting = || ApiError::new(Code::Unavailable, "ядро запускается");
    let ready = match start.full.get() {
        Some(ready) => ready,
        None => {
            guard::host(&req, &peer)?;
            let _place = waits.then(|| start.held.try_acquire().ok()).flatten().ok_or_else(starting)?;
            start.full.wait().await
        }
    };
    let Some(full) = ready else { return if events { Ok(no_events()) } else { Err(starting()) } };
    guard::admit(&full.auth, &full.modules.public_paths(), &peer, &mut req)?;
    match tower_service::Service::call(&mut full.router.clone(), req).await {
        Ok(r) => Ok(r),
        Err(e) => match e {},
    }
}

/// Шина закрыта: ядро останавливается, новых потоков событий нет. Панели — `no_events`.
pub(crate) fn stopping() -> Response {
    ApiError::new(Code::Unavailable, "ядро останавливается").into_response()
}

/// Ошибка API (ADR-0008): статус выводится из кода контракта.
#[derive(Debug)]
pub(crate) struct ApiError {
    code: Code,
    message: String,
    details: Option<serde_json::Value>,
}

impl ApiError {
    pub(crate) fn new(code: Code, message: impl Into<String>) -> ApiError {
        ApiError { code, message: message.into(), details: None }
    }

    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    pub(crate) fn with_details(mut self, details: serde_json::Value) -> ApiError {
        self.details = Some(details);
        self
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        // Статусы таблицы `Code::status` — все из стандартного диапазона 100..=999.
        let status = StatusCode::from_u16(self.code.status()).expect("status of Code is valid");
        // Срок повтора — и заголовком: его понимают клиенты, которые тела ошибки не читают.
        let retry = self.details.as_ref().filter(|_| self.code == Code::TooManyAttempts).and_then(|d| d["retryAfter"].as_u64());
        let mut body = ErrorBody::new(self.code, self.message);
        body.details = self.details;
        let mut r = (status, Json(body)).into_response();
        if let Some(secs) = retry {
            r.headers_mut().insert(RETRY_AFTER, secs.into());
        }
        r
    }
}

impl From<TunnelError> for ApiError {
    fn from(e: TunnelError) -> ApiError {
        let code = match &e {
            TunnelError::Record(RecordError::NotFound(_)) => Code::NotFound,
            TunnelError::Record(RecordError::NotOwned(_)) => Code::NotOwned,
            TunnelError::Record(RecordError::Exists(_) | RecordError::HasChildren { .. }) => Code::Conflict,
            TunnelError::Record(RecordError::UnknownParent(_) | RecordError::Cycle(_) | RecordError::Invalid(_)) => Code::InvalidBody,
            TunnelError::Store(_) => Code::Internal,
            TunnelError::Failed(_) | TunnelError::Closed => Code::Unavailable,
        };
        ApiError::new(code, e.to_string())
    }
}

impl From<ApiError> for OpError {
    fn from(e: ApiError) -> OpError {
        OpError { code: e.code, message: e.message, details: e.details, forcible: false }
    }
}

/// Предел тела запроса, если у ручки нет своего.
const BODY_MAX: usize = 2 * 1024 * 1024;

/// Тело запроса целиком, не длиннее `MAX` байт. Отказ экстрактора axum — текстом, здесь — в
/// форме контракта: длиннее — 413 `body_too_large` с пределом.
pub(crate) struct Raw<const MAX: usize = BODY_MAX>(pub Bytes);

impl<S: Send + Sync, const MAX: usize> FromRequest<S> for Raw<MAX> {
    type Rejection = ApiError;

    async fn from_request(mut req: Request, s: &S) -> Result<Self, ApiError> {
        DefaultBodyLimit::max(MAX).apply(&mut req);
        Bytes::from_request(req, s).await.map(Raw).map_err(|e| match e.status() {
            StatusCode::PAYLOAD_TOO_LARGE => ApiError::new(Code::BodyTooLarge, format!("тело запроса длиннее {MAX} байт")),
            _ => ApiError::new(Code::InvalidBody, e.body_text()),
        })
    }
}

/// Тело разбирается здесь, а не экстрактором `Json`: отказ — в формате ADR-0008, с текстом
/// serde (у неизвестного поля — его имя), и без требования `Content-Type`.
pub(crate) fn body<T: DeserializeOwned>(b: &Bytes) -> Result<T, ApiError> {
    serde_json::from_slice(b).map_err(|e| ApiError::new(Code::InvalidBody, e.to_string()))
}

/// Негодный id — такого туннеля нет.
pub(crate) fn id(s: &str) -> Result<TunnelId, ApiError> {
    s.parse().map_err(|_| ApiError::new(Code::NotFound, format!("туннеля {s} нет")))
}

pub(crate) fn out(v: &TunnelView) -> proto::Tunnel {
    let (t, o) = (&v.tunnel, &v.observed);
    let (i, p) = (t.interface(), t.peer());
    let (state, reason) = match &o.state {
        TunnelState::Stopped => (proto::TunnelState::Stopped, None),
        TunnelState::Starting => (proto::TunnelState::Starting, None),
        TunnelState::Running => (proto::TunnelState::Running, None),
        TunnelState::External => (proto::TunnelState::External, None),
        TunnelState::Error(r) => (proto::TunnelState::Error, Some(r.to_string())),
    };
    proto::Tunnel {
        id: v.id.clone(),
        name: t.name().to_owned(),
        enabled: t.enabled(),
        backend: t.backend(),
        default_route: t.default_route(),
        wan: t.wan().clone(),
        public_key: record::public_key(i),
        interface: proto::TunnelInterface {
            addresses: i.addresses.clone(),
            mtu: i.mtu,
            dns: i.dns.clone(),
            awg: i.awg.clone(),
        },
        peer: proto::TunnelPeer {
            public_key: p.public_key.clone(),
            endpoint: p.endpoint.clone(),
            allowed_ips: p.allowed_ips.clone(),
            persistent_keepalive: p.persistent_keepalive.clone(),
        },
        link: t.link().map(|l| proto::TunnelLink { ndms: l.ndms().to_owned(), kernel: l.kernel().to_owned() }),
        state,
        reason,
        active_wan: o.active_wan.clone(),
        endpoint: o.endpoint,
        handshake: o.handshake,
        rx: o.rx,
        tx: o.tx,
        stale: o.stale,
        check: v.check.clone(),
        created_by: t.created_by().cloned(),
    }
}

async fn list(State(t): State<Tunnels>) -> Response {
    let views = t.list().await;
    Json(views.iter().map(out).collect::<Vec<_>>()).into_response()
}

async fn view(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<Response, ApiError> {
    let id = id(&s)?;
    let v = t.view(&id).await.ok_or(ApiError::from(TunnelError::Record(RecordError::NotFound(id))))?;
    Ok(Json(out(&v)).into_response())
}

/// Тело туннеля; вместо `interface` и `peer` может быть `conf` — текст `.conf` (panel В2). Ни
/// текст, ни ключи из него в отказ не попадают.
fn tunnel_body<T: DeserializeOwned>(b: &Bytes, edit: bool) -> Result<T, ApiError> {
    let mut v: Value = tunnel_json(b)?;
    let Some(o) = v.as_object_mut() else { return tunnel_json(b) };
    let Some(conf) = o.remove("conf") else { return tunnel_json(b) };
    let bad = |m: String| ApiError::new(Code::InvalidBody, m);
    if o.contains_key("interface") || o.contains_key("peer") {
        return Err(bad("conf — вместо interface и peer, а не вместе с ними".to_owned()));
    }
    let Value::String(text) = conf else { return Err(bad("conf: ожидается текст .conf".to_owned())) };
    let (interface, mut peer) = parse::conf(&text).map_err(|e| bad(format!("conf: {e}")))?;
    // Правка заменяет пира целиком: без PresharedKey в файле прежний снимается.
    if edit {
        peer.preshared_key.get_or_insert_default();
    }
    o.insert("interface".to_owned(), serde_json::json!(interface));
    o.insert("peer".to_owned(), serde_json::json!(peer));
    // Через текст: `from_value` — второй разбор всех типов туннеля, ~40 КиБ в бинаре под mipsel.
    let b = serde_json::to_vec(&v).map_err(|e| tunnel_error(e, false))?;
    serde_json::from_slice(&b).map_err(|e| tunnel_error(e, false))
}

/// [`body`] для тела туннеля.
pub(crate) fn tunnel_json<T: DeserializeOwned>(b: &Bytes) -> Result<T, ApiError> {
    serde_json::from_slice(b).map_err(|e| tunnel_error(e, true))
}

/// В теле туннеля бывают ключи, а serde повторяет значение: наружу — имя поля или место.
/// `placed` — разбирался текст вызывающего, место ему понятно.
fn tunnel_error(e: serde_json::Error, placed: bool) -> ApiError {
    let m = e.to_string();
    // Незнакомое имя поля — тоже ввод вызывающего: длинное не повторяется.
    let unknown = m.strip_prefix("unknown field `").and_then(|r| r.split_once('`')).is_some_and(|(n, _)| n.len() <= 40);
    let m = if unknown || m.starts_with("missing field `") {
        m
    } else if placed {
        format!("неверное значение в теле: строка {}, столбец {}", e.line(), e.column())
    } else {
        "неверное значение в теле".to_owned()
    };
    ApiError::new(Code::InvalidBody, m)
}

async fn create(State(t): State<Tunnels>, Raw(b): Raw) -> Result<Response, ApiError> {
    let c: TunnelCreate = tunnel_body(&b, false)?;
    let id = t.create(c).await?;
    Ok((StatusCode::CREATED, Json(serde_json::json!({ "id": id }))).into_response())
}

async fn edit(State(t): State<Tunnels>, Path(s): Path<String>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    let id = id(&s)?;
    let e: TunnelEdit = tunnel_body(&b, true)?;
    t.edit(&id, e).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<StatusCode, ApiError> {
    t.delete(&id(&s)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Намерение — только через `set_enabled` (единственный писатель `intent_rev`).
async fn start(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<StatusCode, ApiError> {
    t.set_enabled(&id(&s)?, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn stop(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<StatusCode, ApiError> {
    t.set_enabled(&id(&s)?, false).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Пояс — справочное: занятый NDMS не должен держать весь ответ `/api/system`, его ждёт «Добавить туннель».
const OFFSET_TIMEOUT: Duration = Duration::from_secs(3);

/// system B15: что за роутер и сборка. Флагов «какая прошивка» нет — только возможности.
async fn system(State(a): State<App>) -> Json<serde_json::Value> {
    let offset = tokio::time::timeout(OFFSET_TIMEOUT, a.tunnels.utc_offset()).await.ok().flatten();
    let r = a.system.release.as_ref();
    Json(serde_json::json!({
        "version": crate::VERSION,
        "arch": ARCH,
        "model": r.map(|r| &r.model),
        "firmware": r.map(|r| format!("{}.{:02}.{}.{}", r.fw.major, r.fw.minor, r.stage, r.build)),
        "time": SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        "offset": offset,
        "startedAt": a.system.started,
        "backends": { "nativewg": r.is_some_and(Release::supports_nativewg), "kernel": a.tunnels.kmod() },
    }))
}

/// Проверки туннелей (pingcheck B18–B21).
async fn checks(State(t): State<Tunnels>) -> Response {
    #[derive(Serialize)]
    struct Out {
        id: TunnelId,
        check: TunnelCheck,
    }
    Json(t.checks().into_iter().map(|(id, check)| Out { id, check }).collect::<Vec<_>>()).into_response()
}

/// `?id=&after=`. Журнал — не о туннеле, а о пробах: неизвестный id — пустой ответ, а не 404.
async fn check_log(State(t): State<Tunnels>, uri: Uri) -> Result<Response, ApiError> {
    #[derive(Serialize)]
    struct Out {
        entries: Vec<LogEntry>,
        next: u64,
    }
    let param = |name| uri.query()?.split('&').find_map(|p: &str| p.strip_prefix(name)?.strip_prefix('='));
    let after = param("after").unwrap_or("0");
    let after = after.parse().map_err(|_| ApiError::new(Code::InvalidBody, format!("after: {after} — не номер записи")))?;
    let id = param("id").map(str::parse::<TunnelId>).transpose();
    let (mut entries, next) = t.check_log(id.as_ref().ok().and_then(Option::as_ref), after);
    if id.is_err() {
        entries.clear();
    }
    Ok(Json(Out { entries, next }).into_response())
}

async fn check_log_clear(State(t): State<Tunnels>) -> StatusCode {
    t.clear_check_log();
    StatusCode::NO_CONTENT
}

async fn check_run(State(t): State<Tunnels>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Run {
        id: Option<TunnelId>,
    }
    t.check_now(body::<Run>(&b)?.id.as_ref())?;
    Ok(StatusCode::ACCEPTED)
}

async fn connectivity(State(t): State<Tunnels>, Path(s): Path<String>) -> Result<Response, ApiError> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Out {
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        latency_ms: Option<u32>,
        #[serde(skip_serializing_if = "String::is_empty")]
        reason: String,
    }
    let o = t.connectivity(&id(&s)?).await?.ok_or_else(|| ApiError::new(Code::TunnelNotRunning, "туннель не работает"))?;
    Ok(Json(Out { ok: o.ok, latency_ms: o.latency_ms, reason: o.error }).into_response())
}

async fn kmod_reload(State(t): State<Tunnels>) -> Result<StatusCode, ApiError> {
    t.kmod_reload().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Строка `GET /api/modules` (В9): `reason` и `stderrTail` — только у `failed`,
/// `waitingFor` — только у `waiting`, исключение — `outdated` вне каталога выпуска (B20) и сторонний
/// (Q11): причина есть и у него. У повреждённого модуля манифеста нет: название — из каталога выпуска, нет
/// там — имя; без `version`, `menu` и `ui` пусты. Так же у манифеста чужого контракта, но `version` —
/// если прочитана.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModuleOut<'a> {
    name: &'a ModuleName,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<&'a str>,
    source: &'static str,
    title: Cow<'a, L10n>,
    description: &'a L10n,
    state: ModuleState,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting_for: Option<&'a Dep>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stderr_tail: Option<&'a [String]>,
    actions: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exclusive: Option<ExclusiveState>,
    /// Хук удаления запустить нечем: удаление его пропустит. Обычно ключа нет.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    hookless: bool,
    menu: &'a [MenuItem],
    ui: &'a Ui,
    /// Вход страницы стороннего модуля; у прочих ключа нет (panel B26).
    #[serde(skip_serializing_if = "Option::is_none")]
    entry: Option<String>,
}

/// B25: вход есть, пока есть файл, — читается на каждый ответ. Тот же отказ модуля подряд — одной строкой журнала.
async fn entry(i: &ModuleInfo) -> Option<String> {
    let dir = i.pages.clone()?;
    match tokio::task::spawn_blocking(move || crate::ui::has_entry(&dir)).await.unwrap_or_else(|e| Err(e.into())) {
        Ok(found) => found.then(|| Some(format!("/_x/{}/{}/index.js", i.name, i.version.as_deref()?)))?,
        Err(e) => {
            static SAID: std::sync::Mutex<std::collections::BTreeMap<ModuleName, String>> = std::sync::Mutex::new(std::collections::BTreeMap::new());
            let e = e.to_string();
            let mut said = SAID.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if said.get(&i.name) != Some(&e) {
                crate::log::warn(format_args!("модуль {}: вход страницы не читается: {e}", i.name));
                said.insert(i.name.clone(), e);
            }
            None
        }
    }
}

/// B20: прежняя версия модуля, которого в этом выпуске нет (или нет под это ядро), — только удалить.
const NOT_IN_RELEASE: &str = "в этом выпуске компонента нет";
/// Каталог выпуска пуст — не прочитан (нет файла, битый, чужая версия, П10): «модуля нет» было
/// бы ложью и подсказкой удалить живой модуль. Годный каталог без модулей не бывает.
const CATALOG_UNREAD: &str = "каталог выпуска не прочитан";

/// `busy` — над модулем идёт операция: действий у него нет (В1).
fn module_out<'a>(i: &'a ModuleInfo, busy: bool, exclusive: Option<ExclusiveState>, catalog: &'a Catalog, entry: Option<String>) -> ModuleOut<'a> {
    use ModuleState::*;
    static NO_TEXT: L10n = L10n { ru: String::new(), en: String::new() };
    static NO_UI: Ui = Ui { routes: Vec::new() };
    let m = i.manifest.as_deref();
    let failed = i.state == Failed;
    // «Запустить» решает владелец модуля (F3: ожидание `requires.modules` — нет).
    let mut actions = Vec::new();
    if i.startable {
        actions.push("start");
    }
    if matches!(i.state, Starting | Running | Waiting) {
        actions.push("stop");
    }
    if m.is_some() && matches!(i.state, Stopped | Failed | Waiting | Outdated) {
        actions.push("reset");
    }
    let in_release = catalog.get(i.name.as_str()).is_some_and(|e| e.archives.contains_key(ARCH));
    if i.source == Source::Disk {
        // Сторонний обновляется по своей ссылке (Q15); у повреждённого её не прочитать.
        if in_release || i.name.is_third_party() && !i.broken() {
            actions.push("install");
        }
        actions.push("uninstall");
    }
    if busy {
        actions.clear();
    }
    ModuleOut {
        name: &i.name,
        version: i.version.as_deref(),
        source: match i.source {
            Source::Disk if i.name.is_third_party() => "thirdParty",
            Source::Disk => "catalog",
            #[cfg(feature = "dev")]
            Source::Flag => "flag",
        },
        title: match (m, catalog.get(i.name.as_str())) {
            (Some(m), _) => Cow::Borrowed(&m.title),
            (None, Some(e)) => Cow::Borrowed(&e.title),
            (None, None) => Cow::Owned(L10n { ru: i.name.to_string(), en: i.name.to_string() }),
        },
        description: m.map_or(&NO_TEXT, |m| &m.description),
        state: i.state,
        reason: i.reason.as_deref().filter(|_| failed || i.state == Outdated).or((i.state == Outdated && !in_release)
            .then_some(if catalog.modules.is_empty() { CATALOG_UNREAD } else { NOT_IN_RELEASE })),
        waiting_for: i.waiting_for.as_ref().filter(|_| i.state == Waiting),
        stderr_tail: failed.then_some(i.stderr_tail.as_slice()),
        actions,
        exclusive,
        hookless: i.hookless,
        menu: m.map_or(&[], |m| &m.menu),
        ui: m.map_or(&NO_UI, |m| &m.ui),
        entry,
    }
}

async fn modules_list(State(a): State<App>) -> Response {
    let list = a.modules.list();
    let op = a.installer.view().operation;
    let mut out = Vec::with_capacity(list.len());
    for i in &list {
        let busy = op.as_ref().is_some_and(|(n, _)| n.as_ref() == Some(&i.name));
        out.push(module_out(i, busy, a.exclusive.view(&i.name).await, a.installer.catalog(), entry(i).await));
    }
    Json(out).into_response()
}

#[derive(Serialize)]
struct ExternalOut<'a> {
    name: &'a ModuleName,
    title: &'a L10n,
    description: &'a L10n,
    group: ShellSection,
    author: &'a str,
    url: &'a str,
    installed: bool,
}

/// Строка `GET /api/modules/catalog` (В1): модуль, у которого есть архив под это ядро.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EntryOut<'a> {
    name: &'a ModuleName,
    title: &'a L10n,
    description: &'a L10n,
    group: ShellSection,
    requires: &'a [ModuleName],
    size: u64,
    unpacked_size: u64,
    /// Сколько займёт на этом накопителе.
    disk_bytes: u64,
    installed: bool,
}

/// Что показать до подтверждения стороннего модуля (Q13). `source` — ссылка без строки запроса (В4).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PendingOut<'a> {
    name: &'a ModuleName,
    author: Option<&'a str>,
    version: &'a str,
    title: &'a L10n,
    source: &'a str,
    sha256: &'a str,
    capabilities: &'a [Capability],
    public: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    exclusive: Option<&'a Group>,
    requires: &'a Requires,
    /// Чего из `requires.modules` нет сейчас: установку не держит, но модуль без него не встанет.
    missing: Vec<&'a ModuleName>,
    size: u64,
    unpacked_size: u64,
    /// Сколько занимает на этом накопителе, пока ждёт.
    disk_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    installed: Option<&'a str>,
    /// Откуда взят установленный — тоже без строки запроса.
    #[serde(skip_serializing_if = "Option::is_none")]
    installed_source: Option<&'a str>,
    same: bool,
}

fn pending_out<'a>(p: &'a Pending, mods: &Modules, ubifs: bool) -> PendingOut<'a> {
    let m = &*p.manifest;
    PendingOut {
        name: &m.name,
        author: m.author.as_deref(),
        version: &m.version,
        title: &m.title,
        source: install::shown(&p.url),
        sha256: &p.sha256,
        capabilities: &m.capabilities,
        public: &m.public,
        exclusive: m.exclusive.as_ref(),
        requires: &m.requires,
        missing: m.requires.modules.iter().filter(|n| mods.state(n.as_str()).is_none()).collect(),
        size: p.size,
        unpacked_size: p.unpacked_size,
        disk_bytes: disk::packed(p.unpacked_size, ubifs),
        installed: p.installed.as_deref(),
        installed_source: p.from.as_deref().map(install::shown),
        same: p.same,
    }
}

async fn modules_catalog(State(a): State<App>) -> Response {
    // Раньше остального: диск читается долго, а реестр и `view` должны быть об одном и том же.
    let usage = a.installer.usage().await;
    let modules: Vec<EntryOut> = a.installer.catalog().modules.iter().filter_map(|e| {
        let ar = e.archives.get(ARCH)?;
        Some(EntryOut {
            name: &e.name,
            title: &e.title,
            description: &e.description,
            group: e.group,
            requires: &e.requires,
            size: ar.size,
            unpacked_size: ar.unpacked_size,
            disk_bytes: disk::packed(ar.unpacked_size, usage.ubifs),
            installed: a.modules.state(e.name.as_str()).is_some(),
        })
    }).collect();
    // Сторонние из нашего списка (B29): только с архивом под это ядро. Ссылка — из репозитория, целиком.
    let external: Vec<ExternalOut> = a.installer.catalog().external.iter().filter_map(|e| {
        Some(ExternalOut {
            url: e.archives.get(ARCH)?,
            name: &e.name,
            title: &e.title,
            description: &e.description,
            group: e.group,
            author: &e.author,
            installed: a.modules.state(e.name.as_str()).is_some(),
        })
    }).collect();
    let v = a.installer.view();
    let operation = v.operation.map(|(name, kind)| {
        let mut op = serde_json::json!({ "id": v.id, "name": name, "kind": kind, "cancellable": v.cancellable, "steps": v.steps });
        if let Some(t) = &v.title {
            op["title"] = serde_json::json!(t);
        }
        op
    });
    let pending = v.pending.as_ref().map(|p| pending_out(p, &a.modules, usage.ubifs));
    let installed: serde_json::Map<_, _> = usage.installed.iter().map(|(n, (all, replaced))| (n.to_string(), serde_json::json!({ "diskBytes": all, "replacedBytes": replaced }))).collect();
    Json(serde_json::json!({
        "modules": modules, "external": external, "operation": operation, "errors": v.errors, "pending": pending, "probeError": v.probe_error,
        "freeBytes": usage.free, "reserveBytes": disk::SPACE_RESERVE, "installed": installed,
    })).into_response()
}

/// Тело `POST /api/modules/{name}/uninstall`; `force` — «Удалить всё равно» (Q3).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Uninstall {
    settings: Settings,
    #[serde(default)]
    force: bool,
}

/// Кнопка «Обновить» (B18).
async fn modules_update(State(a): State<App>) -> StatusCode {
    a.installer.update();
    StatusCode::ACCEPTED
}

/// Тело `POST /api/modules/apply`; обязательны оба списка.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Apply {
    install: Vec<String>,
    uninstall: Vec<Removal>,
}

/// «Применить» набор компонентов (П2); ответ — номер операции, по нему её прерывают.
async fn modules_apply(State(a): State<App>, Raw(b): Raw) -> Result<Response, ApiError> {
    let s: Apply = body(&b)?;
    let id = a.installer.apply(&s.install, &s.uninstall).await.map_err(|e| match e {
        Refused::Dependents(v) => dependents("снимаемое нужно", &v),
        e => refused("", e),
    })?;
    Ok((StatusCode::ACCEPTED, Json(serde_json::json!({ "id": id }))).into_response())
}

/// Прервать набор (П6) с этим номером.
async fn modules_abort(State(a): State<App>, id: Result<Path<u64>, PathRejection>) -> Result<StatusCode, ApiError> {
    let Path(id) = id.map_err(|_| ApiError::new(Code::InvalidBody, "номер операции — целое число"))?;
    a.installer.abort(id).map_err(|e| match e {
        Refused::NotFound => ApiError::new(Code::NotFound, "операции над компонентами сейчас нет"),
        e => refused("", e),
    })?;
    Ok(StatusCode::NO_CONTENT)
}

async fn module_install(State(a): State<App>, Path(name): Path<String>) -> Result<StatusCode, ApiError> {
    a.installer.install(&name).await.map_err(|e| refused(&name, e))?;
    Ok(StatusCode::ACCEPTED)
}

async fn module_uninstall(State(a): State<App>, Path(name): Path<String>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    let u: Uninstall = body(&b)?;
    a.installer.uninstall(&name, u.settings, u.force).await.map_err(|e| refused(&name, e))?;
    Ok(StatusCode::ACCEPTED)
}

/// Тело `POST /api/modules/probe`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Probe {
    url: String,
}

/// Скачать и показать сторонний модуль (Q13).
async fn module_probe(State(a): State<App>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    // Текст serde повторил бы присланное, а в ссылке бывает ключ.
    let p: Probe = body(&b).map_err(|_| ApiError::new(Code::InvalidBody, "нужно тело {\"url\": \"https://…\"}"))?;
    a.installer.probe(&p.url).await.map_err(|e| refused("", e))?;
    Ok(StatusCode::ACCEPTED)
}

/// Тело `POST /api/modules/confirm`: sha256 показанного архива.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirm {
    sha256: String,
}

async fn module_confirm(State(a): State<App>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    let c: Confirm = body(&b)?;
    a.installer.confirm(&c.sha256).await.map_err(|e| match e {
        Refused::NotFound => ApiError::new(Code::NotFound, "нет скачанного компонента, который ждёт подтверждения"),
        e => refused("", e),
    })?;
    Ok(StatusCode::ACCEPTED)
}

async fn module_cancel(State(a): State<App>) -> StatusCode {
    a.installer.cancel().await;
    StatusCode::NO_CONTENT
}

async fn module_dismiss(State(a): State<App>) -> StatusCode {
    a.installer.dismiss();
    StatusCode::NO_CONTENT
}

fn refused(name: &str, e: Refused) -> ApiError {
    match e {
        Refused::NotFound => action_error(name, ActionError::NotFound),
        Refused::Busy => ApiError::new(Code::Conflict, "идёт другая операция над компонентами"),
        Refused::BadUrl => ApiError::new(Code::InvalidBody, "ссылка на архив: нужен адрес https:// без имени и пароля, латиницей, до 2048 символов"),
        Refused::NoOrigin => ApiError::new(Code::Conflict, "ссылка на архив компонента не прочитана: поставьте его заново по ссылке").with_details(serde_json::json!({ "relink": true })),
        Refused::Conflict(why) => ApiError::new(Code::Conflict, why),
        Refused::Invalid(why) => ApiError::new(Code::InvalidBody, why),
        Refused::Unknown(n) => action_error(&n, ActionError::NotFound).with_details(serde_json::json!({ "name": n })),
        Refused::Installed(n) => ApiError::new(Code::Conflict, format!("компонент {n} уже установлен")).with_details(serde_json::json!({ "name": n })),
        Refused::Needed { name: n, by } => ApiError::new(Code::Conflict, format!("компонент {n} нужен компоненту {by}: снять его нельзя")).with_details(serde_json::json!({ "name": n })),
        Refused::Dependents(v) => dependents(&format!("компонент {name} нужен"), &v),
        Refused::NoSpace { need, have } => no_space(need, have),
        Refused::Closed => action_error(name, ActionError::Closed),
    }
}

/// Модуль нужен этим (Q6); `what` — что именно нужно.
pub(crate) fn dependents(what: &str, v: &[ModuleName]) -> ApiError {
    let list = v.iter().map(ModuleName::as_str).collect::<Vec<_>>().join(", ");
    ApiError::new(Code::Conflict, format!("{what} компонентам: {list}")).with_details(serde_json::json!({ "dependents": v }))
}

/// Место (B9), байт.
pub(crate) fn no_space(need: u64, have: u64) -> ApiError {
    ApiError::new(Code::NoSpace, format!("не хватает места: нужно {need} байт, есть {have}")).with_details(serde_json::json!({ "need": need, "have": have }))
}

pub(crate) fn action_error(name: &str, e: ActionError) -> ApiError {
    match e {
        ActionError::NotFound => ApiError::new(Code::NotFound, format!("компонента {name} нет")),
        ActionError::Conflict(state) => ApiError::new(Code::Conflict, format!("компонент {name}: действие не применимо в этом состоянии"))
            .with_details(serde_json::json!({ "state": state })),
        ActionError::Prior(state, why) => ApiError::new(Code::Conflict, why).with_details(serde_json::json!({ "state": state })),
        ActionError::Closed => ApiError::new(Code::Unavailable, "компоненты остановлены"),
        ActionError::Io(m) => ApiError::new(Code::Internal, m),
    }
}

async fn module_start(State(a): State<App>, Path(name): Path<String>) -> Result<StatusCode, ApiError> {
    a.modules.start(&name).await.map_err(|e| action_error(&name, e))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn module_stop(State(a): State<App>, Path(name): Path<String>) -> Result<StatusCode, ApiError> {
    a.modules.stop(&name).await.map_err(|e| action_error(&name, e))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn module_reset(State(a): State<App>, Path(name): Path<String>) -> Result<StatusCode, ApiError> {
    // Раньше настроек: отказ роутера сброс останавливает.
    if let Ok(n) = name.parse() {
        a.ports.forget(&n).await.map_err(port_refused)?;
        a.publications.forget(&n).await.map_err(publication_refused)?;
    }
    a.modules.reset(&name).await.map_err(|e| action_error(&name, e))?;
    Ok(StatusCode::NO_CONTENT)
}

/// Порт из пути `…/{proto}/{port}`.
pub(crate) fn port_key((proto, port): &(String, String)) -> Result<PortKey, ApiError> {
    format!("{proto}/{port}").parse().map_err(|e: String| ApiError::new(Code::InvalidBody, e))
}

/// Элемент `GET /api/ports`.
#[derive(Serialize)]
struct PortOut {
    #[serde(flatten)]
    port: PortView,
    module: ModuleName,
    title: L10n,
}

async fn ports_list(State(a): State<App>) -> Json<Vec<PortOut>> {
    let out = |(module, port): (ModuleName, PortView)| {
        let title = title_of(&a.modules, &module);
        PortOut { port, module, title }
    };
    Json(a.ports.list(None).await.into_iter().map(out).collect())
}

async fn port_close(State(a): State<App>, Path(p): Path<(String, String)>) -> Result<StatusCode, ApiError> {
    a.ports.close(port_key(&p)?).await.map_err(port_refused)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Подпись модуля; манифеста нет — имя.
fn title_of(modules: &Modules, module: &ModuleName) -> L10n {
    modules.manifest(module.as_str()).map_or_else(|| L10n { ru: module.to_string(), en: module.to_string() }, |m| m.title.clone())
}

/// Имя из пути `…/publications/{name}`.
pub(crate) fn label(s: &str) -> Result<Label, ApiError> {
    s.parse().map_err(|e: String| ApiError::new(Code::InvalidBody, e))
}

/// Страница «Публикации» (B24). `error` — роутер не прочитан: имя и чужие записи пусты поэтому.
fn publications_out(modules: &Modules, o: Overview) -> Json<serde_json::Value> {
    let keendns = match o.keendns {
        Some(k) => serde_json::json!({ "configured": true, "name": k.name, "mode": if k.direct { "direct" } else { "cloud" }, "ssl": o.ssl }),
        None => serde_json::json!({ "configured": false }),
    };
    let items = o.items.into_iter().map(|i| {
        let routes = i.claims.into_iter().flat_map(|(module, routes)| {
            let title = title_of(modules, &module);
            let running = modules.state(module.as_str()) == Some(ModuleState::Running);
            routes.into_iter().map(move |r| serde_json::json!({ "pathPrefix": r.path_prefix, "module": &module, "title": &title, "running": running }))
        });
        let mut v = serde_json::json!({ "name": i.name, "state": i.state, "routes": routes.collect::<Vec<_>>() });
        if let Some(f) = i.fqdn {
            v["fqdn"] = f.into();
        }
        if let Some(r) = i.reason {
            v["reason"] = r.into();
        }
        v
    });
    let foreign = o.foreign.into_iter().map(|f| serde_json::json!({ "name": f.name, "upstream": f.upstream }));
    let mut v = serde_json::json!({ "keendns": keendns, "items": items.collect::<Vec<_>>(), "foreign": foreign.collect::<Vec<_>>() });
    if let Some(e) = o.error {
        v["error"] = e.into();
    }
    Json(v)
}

async fn publications_list(State(a): State<App>) -> Json<serde_json::Value> {
    publications_out(&a.modules, a.publications.overview().await)
}

async fn publications_apply(State(a): State<App>) -> Json<serde_json::Value> {
    publications_out(&a.modules, a.publications.apply().await)
}

async fn publication_close(State(a): State<App>, Path(name): Path<String>) -> Result<StatusCode, ApiError> {
    let name = label(&name)?;
    if !a.publications.unpublish(&name).await.map_err(publication_refused)? {
        return Err(ApiError::new(Code::NotFound, format!("публикации {name} нет")));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Предел тела входа.
const LOGIN_BODY_MAX: usize = 4 * 1024;

/// Срок cookie — от входа, с запасом на самый долгий срок сессии: кончает сессию ядро, а не браузер.
const COOKIE_MAX_AGE: u32 = 720 * 3600;

/// Без `Secure`: панель открывают и по HTTP.
fn session_cookie(token: &str, max_age: u32) -> [(axum::http::HeaderName, String); 1] {
    [(SET_COOKIE, format!("{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}"))]
}

/// Токены сессии, предъявленные запросом; лишние — от соседних сервисов на том же имени узла.
fn presented(h: &HeaderMap) -> Vec<&str> {
    guard::tokens(h).collect()
}

async fn auth_status(State(x): State<Access>, h: HeaderMap) -> Response {
    Json(x.status(&presented(&h))).into_response()
}

async fn login(State(x): State<Access>, ConnectInfo(peer): ConnectInfo<Peer>, h: HeaderMap, b: Result<Raw<LOGIN_BODY_MAX>, ApiError>) -> Result<Response, ApiError> {
    // Не прочитанное целиком — такое же негодное тело, как пустое: у входа один отказ на все.
    let c = Credentials::parse(&b.map(|Raw(b)| b).unwrap_or_default())?;
    let (who, token) = x.login(&peer, c, &presented(&h)).await?;
    Ok((session_cookie(&token, COOKIE_MAX_AGE), Json(who)).into_response())
}

async fn logout(State(x): State<Access>, h: HeaderMap) -> Response {
    x.logout(&presented(&h));
    (StatusCode::NO_CONTENT, session_cookie("", 0)).into_response()
}

/// Ключ виден один раз — в этом ответе.
async fn key_issue(State(x): State<Access>) -> Result<Response, ApiError> {
    let key = x.issue_key().await?;
    Ok((StatusCode::CREATED, [(CACHE_CONTROL, "no-store")], Json(serde_json::json!({ "key": key }))).into_response())
}

async fn key_revoke(State(x): State<Access>) -> Result<StatusCode, ApiError> {
    x.revoke_key().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Билет на рукопожатие WebSocket. Вошедшему по ключу он не нужен: ключ идёт в самом рукопожатии.
async fn ticket(State(x): State<Access>, entry: Option<Extension<Entry>>, h: HeaderMap) -> Result<Response, ApiError> {
    if matches!(entry, Some(Extension(Entry::Key(_)))) {
        return Err(ApiError::new(Code::InvalidBody, "билет выдаётся только сессии: по ключу подключайтесь с заголовком Authorization"));
    }
    let ticket = x.ticket(&presented(&h)).ok_or_else(|| ApiError::new(Code::SessionExpired, "сессия закончилась, войдите снова"))?;
    Ok(Json(serde_json::json!({ "ticket": ticket })).into_response())
}

/// Все разделы без секретов.
async fn settings(State(x): State<Access>) -> Response {
    Json(serde_json::json!({ "auth": x.settings() })).into_response()
}

async fn settings_auth(State(x): State<Access>, Raw(b): Raw) -> Result<Response, ApiError> {
    let e: AuthEdit = body(&b)?;
    Ok(Json(x.set_ttl(e).await?).into_response())
}

/// Поток панели (В7): `retry`, `connected`, затем инвалидации и потоки модулей; из событий ядра —
/// только туннели и модули, как инвалидация. Конец подписки или входа — конец потока.
struct PanelEvents {
    /// `retry` и `connected`.
    head: std::array::IntoIter<sse::Event, 2>,
    sub: Sub,
    ended: Pin<Box<dyn Future<Output = ()> + Send>>,
}

/// Комментарий после молчания: nginx KeenDNS рвёт молчащее соединение через 60 с.
pub const SSE_PING: Duration = Duration::from_secs(25);

/// Через сколько браузер сам открывает прерванный поток заново (panel Q2).
const SSE_RETRY: Duration = Duration::from_secs(2);

/// Ядро останавливается: пустой поток, а не отказ — после отказа браузер сам уже не вернётся (panel Q2).
fn no_events() -> Response {
    ([(CONTENT_TYPE, "text/event-stream"), (CACHE_CONTROL, "no-cache")], format!("retry: {}\n\n", SSE_RETRY.as_millis())).into_response()
}

fn invalidated(resource: &Key, reason: impl Serialize) -> sse::Event {
    let data = serde_json::json!({ "resource": resource.as_str(), "reason": reason });
    sse::Event::default().event("resource:invalidated").data(data.to_string())
}

/// Кадр панели; `None` — событие ей не показывается. `tunnel.changed` после `tunnel.deleted`
/// и о неизвестном id — та же инвалидация списка.
fn panel_frame(e: &Event) -> Option<sse::Event> {
    Some(match e {
        Event::Invalidated { resource, reason } => invalidated(resource, reason),
        Event::Stream { name, data } => sse::Event::default().event(name).data(data.to_string()),
        Event::Core(CoreEvent::TunnelChanged { .. }) => invalidated(&Resource::Tunnels.into(), "changed"),
        Event::Core(CoreEvent::TunnelDeleted { .. }) => invalidated(&Resource::Tunnels.into(), "deleted"),
        Event::Core(CoreEvent::ModuleChanged { state, .. }) => invalidated(&Resource::Modules.into(), state),
        Event::Module { event: CoreEvent::PortChanged { state, .. }, .. } => invalidated(&Resource::Ports.into(), state),
        Event::Core(_) | Event::Module { .. } => return None,
    })
}

impl futures_core::Stream for PanelEvents {
    type Item = Result<sse::Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.ended.as_mut().poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        if let Some(h) = self.head.next() {
            return Poll::Ready(Some(Ok(h)));
        }
        loop {
            let Some(e) = ready!(Pin::new(&mut self.sub).poll_next(cx)) else { return Poll::Ready(None) };
            if let Some(f) = panel_frame(&e) {
                return Poll::Ready(Some(Ok(f)));
            }
        }
    }
}

async fn events(State(a): State<App>, Extension(entry): Extension<Entry>) -> Response {
    let Some(sub) = a.bus.subscribe(SubKind::Panel) else { return no_events() };
    let connected = serde_json::json!({ "instanceId": a.bus.instance_id(), "version": crate::VERSION });
    let head = [sse::Event::default().retry(SSE_RETRY), sse::Event::default().event("connected").data(connected.to_string())];
    let events = PanelEvents { head: head.into_iter(), sub, ended: Box::pin(entry.ended()) };
    Sse::new(events).keep_alive(KeepAlive::new().interval(SSE_PING)).into_response()
}

async fn module_proxy(State(a): State<App>, Extension(entry): Extension<Entry>, req: Request) -> Response {
    // Маршрут `/api/m/{name}…` — префикс есть.
    let rest = req.uri().path().strip_prefix("/api/m/").unwrap_or_default();
    let name = rest.split('/').next().unwrap_or_default().to_owned();
    proxy::forward(&a.modules, &name, entry, req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tokio::sync::mpsc;
    use tokio::time::{Instant, sleep, timeout};
    use tower::ServiceExt;

    use crate::auth::session::{Method, Who};
    use crate::module::{Boot, Broken, Found, Installed, Paths, Registry, test_module};
    use crate::ndms::hooks::{HOOKS_CAP, Hook};
    use crate::testutil::{FakeNdms, TmpDir, access, guarded};
    use crate::tunnel::observe::{Observed, State as St};
    use crate::bus::Event;
    use crate::tunnel::world::{World, test_world};
    use crate::tunnel::{conf, supervisor};
    use awgm_proto::manifest::{Foreign, Manifest};
    use std::sync::Arc;

    const KN1810: &str = include_str!("ndms/testdata/show_interface_kn1810.json");
    const PRIV: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
    const PSK: &str = "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCA=";
    const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

    struct Hx {
        _f: FakeNdms,
        d: TmpDir,
        w: World,
        t: Tunnels,
        access: Access,
        app: Router,
        catalog: Catalog,
        system: Arc<System>,
        _hooks: mpsc::Sender<Hook>,
    }

    async fn hx() -> Hx {
        hx_with(None).await
    }

    /// `up` — поднятый туннель `UP`, пробы — эти.
    async fn hx_with(up: Option<&Arc<FakeProbe>>) -> Hx {
        hx_prep(up, |_, _| {}).await
    }

    /// `prep` — до старта супервизора.
    async fn hx_prep(up: Option<&Arc<FakeProbe>>, prep: impl FnOnce(&FakeNdms, &World)) -> Hx {
        let f = FakeNdms::start(KN1810).await;
        let d = TmpDir::new("http");
        let (mut w, _rec, _dns, _wg) = test_world(&f, &d).await;
        if let Some(p) = up {
            w.probe = p.clone();
            crate::tunnel::world::test_up(&w, &f, UP).await;
        }
        prep(&f, &w);
        let (hooks, rx) = mpsc::channel(HOOKS_CAP);
        let rand = Box::new(std::fs::File::open("/dev/urandom").unwrap());
        let t = supervisor::spawn(w.clone(), rx, rand, || 1);
        let exclusive = Exclusive::new(w.store.clone(), w.bus.clone(), d.join("root"), Registry::of(Vec::new()));
        let access = access(&w, &d);
        let ports = crate::testutil::ports(&w, Modules::fixed(Vec::new()));
        let publications = crate::testutil::publications(&w, Modules::fixed(Vec::new()));
        let system = Arc::new(System { release: None, started: 1 });
        let app = router(App { system: system.clone(), tunnels: t.clone(), modules: Modules::fixed(Vec::new()), exclusive, ports, publications, bus: w.bus.clone(), installer: Installer::idle(crate::module::disk::empty_catalog()), access: access.clone() });
        Hx { _f: f, d, w, t, access, app, catalog: crate::module::disk::empty_catalog(), system, _hooks: hooks }
    }

    fn create_body(name: &str, wan: Value) -> Value {
        json!({
            "name": name, "backend": "kernel", "defaultRoute": false, "wan": wan,
            "interface": {"privateKey": PRIV, "addresses": ["10.0.0.2/32"], "mtu": 1420, "dns": [],
                "awg": {"qlen": 0, "jc": 0, "jmin": 0, "jmax": 0, "s1": 0, "s2": 0, "s3": 0, "s4": 0,
                        "h1": "", "h2": "", "h3": "", "h4": ""}},
            "peer": {"publicKey": KEY, "presharedKey": PSK, "endpoint": "192.0.2.1:51820", "allowedIps": ["0.0.0.0/0"]}
        })
    }

    impl Hx {
        /// Статус и тело как текст. Мимо допуска: здесь — то, что за ним.
        async fn raw(&self, method: &str, path: &str, body: &str) -> (StatusCode, String) {
            let req = Request::builder().method(method).uri(path).extension(Entry::Public).body(Body::from(body.to_owned())).unwrap();
            let resp = self.app.clone().oneshot(req).await.unwrap();
            let status = resp.status();
            let b = resp.into_body().collect().await.unwrap().to_bytes();
            (status, String::from_utf8(b.to_vec()).unwrap())
        }

        async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
            let (s, text) = self.raw(method, path, &body.map(|b| b.to_string()).unwrap_or_default()).await;
            (s, if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap() })
        }

        async fn create(&self, name: &str, wan: Value) -> String {
            let (s, v) = self.call("POST", "/api/tunnels", Some(create_body(name, wan))).await;
            assert_eq!(s, StatusCode::CREATED, "{v}");
            v["id"].as_str().unwrap().to_owned()
        }

        fn disk(&self) -> Value {
            serde_json::from_slice(&std::fs::read(self.d.join("core.json")).unwrap()).unwrap()
        }

        /// Модули-скрипты (задача 9) в каталоге теста; `app` — с ними.
        fn modules(&mut self, mods: Vec<Installed>) -> Modules {
            self.registry(Registry::of(mods))
        }

        fn registry(&mut self, reg: Registry) -> Modules {
            let p = Paths { run: self.d.join("run"), data: self.d.join("data"), fetch: self.d.join("awgm-fetch") };
            let exclusive = Exclusive::new(self.w.store.clone(), self.w.bus.clone(), self.d.join("root"), reg.clone());
            let m = crate::module::spawn(reg, p, self.w.bus.clone(), Some(self.t.clone()), Boot::Run);
            let ports = crate::testutil::ports(&self.w, m.clone());
            let publications = crate::testutil::publications(&self.w, m.clone());
            self.app = router(App { system: self.system.clone(), tunnels: self.t.clone(), modules: m.clone(), exclusive, ports, publications, bus: self.w.bus.clone(), installer: Installer::idle(self.catalog.clone()), access: self.access.clone() });
            m
        }

        /// Запрос со страницы панели через допуск; `who` — заголовок входа.
        async fn admitted(&self, method: &str, path: &str, who: (&str, &str)) -> Response {
            let stack = guarded(self.app.clone(), self.access.auth.clone(), Modules::fixed(Vec::new()));
            let peer = Peer { remote: "192.168.1.5:40000".parse().unwrap(), local: "192.168.1.1:80".parse().unwrap() };
            let r = Request::builder().method(method).uri(path).header("host", "192.168.1.1").header("origin", "http://192.168.1.1");
            stack.oneshot(r.header(who.0, who.1).extension(ConnectInfo(peer)).body(Body::empty()).unwrap()).await.unwrap()
        }

        /// `Cookie` новой сессии.
        fn login(&self) -> String {
            let who = Who { login: "admin".into(), method: Method::Router };
            format!("{COOKIE}={}", self.access.auth.sessions.create(who, None))
        }

        /// Ядро до `open` с файлами панели: `index.html`, значок и куски в `/_app` — оболочки и модуля `aa`.
        fn gate(&self) -> (Router, Gate) {
            let root = self.d.join("panel");
            let aa = root.join("opt/lib/awg-manager/modules/aa");
            for (p, data) in [
                (root.join("opt/share/awg-manager/ui/index.html"), "INDEX"),
                (root.join("opt/share/awg-manager/ui/favicon.svg"), "ICON"),
                (root.join("opt/share/awg-manager/ui/_app/x"), "X"),
                (aa.join("1.0/ui/_app/aa.js"), "AA"),
            ] {
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, data).unwrap();
            }
            std::os::unix::fs::symlink("1.0", aa.join("current")).unwrap();
            gated(crate::ui::Ui::new(&root))
        }

        /// `GET /api/events`: тело потока, `connected` из него прочитан.
        async fn events_by(&self, who: (&str, &str)) -> Body {
            let mut body = self.events_from(who).await;
            assert_eq!(frame(&mut body, &mut Vec::new()).await.0, "connected");
            body
        }

        async fn events_from(&self, who: (&str, &str)) -> Body {
            let r = self.admitted("GET", "/api/events", who).await;
            assert_eq!(r.status(), StatusCode::OK);
            let mut body = r.into_body();
            assert_eq!(body.frame().await.unwrap().unwrap().into_data().unwrap(), "retry: 2000\n\n");
            body
        }

        async fn events(&self) -> Body {
            self.events_from(("cookie", &self.login())).await
        }
    }

    /// Запрос из локальной сети к `host`, как от браузера.
    fn lan(method: &str, host: &str, path: &str, cookie: &str) -> Request<Body> {
        let peer = Peer { remote: "192.168.1.5:40000".parse().unwrap(), local: "192.168.1.1:80".parse().unwrap() };
        let r = Request::builder().method(method).uri(path).header("host", host).extension(ConnectInfo(peer));
        let r = if cookie.is_empty() { r } else { r.header("cookie", cookie) };
        r.body(Body::empty()).unwrap()
    }

    /// Статус и тело; у отказа — его код.
    async fn said(r: Response) -> (u16, String) {
        let s = r.status().as_u16();
        let text = String::from_utf8(r.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
        let code = serde_json::from_str::<Value>(&text).ok().and_then(|v| Some(v["code"].as_str()?.to_owned()));
        (s, code.unwrap_or(text))
    }

    /// Ждать состояние модуля по `module.changed`.
    async fn until(tap: &mut mpsc::UnboundedReceiver<Arc<Event>>, m: &Modules, name: &str, state: ModuleState) {
        while m.state(name) != Some(state) {
            tap.recv().await.unwrap();
        }
    }

    /// Следующий кадр SSE (разделитель `\n\n`): имя события и данные.
    async fn frame(body: &mut Body, buf: &mut Vec<u8>) -> (String, Value) {
        loop {
            if let Some(i) = buf.windows(2).position(|w| w == b"\n\n") {
                let f: Vec<u8> = buf.drain(..i + 2).collect();
                let f = String::from_utf8(f).unwrap();
                let (mut name, mut data) = (String::new(), Value::Null);
                for l in f.lines() {
                    if let Some(v) = l.strip_prefix("event: ") {
                        name = v.to_owned();
                    } else if let Some(v) = l.strip_prefix("data: ") {
                        data = serde_json::from_str(v).unwrap();
                    }
                }
                return (name, data);
            }
            let f = body.frame().await.expect("поток кончился").unwrap();
            buf.extend_from_slice(f.data_ref().unwrap());
        }
    }

    #[tokio::test]
    async fn health_returns_version() {
        let x = hx().await;
        let (s, v) = x.call("GET", "/api/health", None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["version"], crate::VERSION);
        assert_eq!(v["ready"], true);
    }

    // Мутация: экстрактор `Bytes` вместо `Raw` → 413 текстом, не JSON, красный.
    #[tokio::test]
    async fn http_body_over_limit_is_contract_413() {
        let x = hx().await;
        let big = " ".repeat(BODY_MAX + 1);
        for (m, p) in [("POST", "/api/tunnels"), ("PUT", "/api/tunnels/t-aaaaaa")] {
            let (s, text) = x.raw(m, p, &big).await;
            let v: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{m} {p}: {e}: {text}"));
            assert_eq!((s, v["code"].as_str()), (StatusCode::PAYLOAD_TOO_LARGE, Some("body_too_large")), "{m} {p}");
            assert!(v["message"].as_str().unwrap().contains("2097152 байт"), "{v}");
        }
    }

    // R001. Мутации: `ready` всегда `true` или полный API без шлюза; правило `Host` — после 503 или и на `health`;
    // допуска нет → красный.
    #[tokio::test]
    async fn http_gate_health_during_start() {
        let x = hx().await;
        let (gated, gate) = gated(Default::default());
        let peer = Peer { remote: "192.168.1.5:40000".parse().unwrap(), local: "192.168.1.1:80".parse().unwrap() };
        let auth = access(&x.w, &x.d).auth;
        let who = Who { login: "admin".into(), method: Method::Router };
        let cookie = format!("{COOKIE}={}", auth.sessions.create(who, None));
        let from = |host: &'static str, path: &'static str, cookie: &str| {
            let r = gated.clone();
            let q = Request::builder().uri(path).header("host", host).header("cookie", cookie).extension(ConnectInfo(peer));
            let q = q.body(Body::empty()).unwrap();
            async move {
                let resp = r.oneshot(q).await.unwrap();
                let s = resp.status();
                let b = resp.into_body().collect().await.unwrap().to_bytes();
                (s, serde_json::from_slice::<Value>(&b).unwrap())
            }
        };
        let call = |path| from("192.168.1.1", path, &cookie);
        let (s, v) = call("/api/health").await;
        assert_eq!((s, &v["ready"], &v["version"]), (StatusCode::OK, &json!(false), &json!(crate::VERSION)));
        // Правилу `Host` не подчиняется.
        assert_eq!(from("evil.example", "/api/health", "").await, (StatusCode::OK, json!({"version": crate::VERSION, "ready": false})));
        let (s, v) = call("/api/tunnels").await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("unavailable")), "{v}");
        let (s, v) = from("evil.example", "/api/tunnels", &cookie).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::FORBIDDEN, Some("forbidden")), "{v}");
        gate.open(x.app.clone(), auth, Modules::fixed(Vec::new()));
        assert_eq!(call("/api/health").await.1["ready"], true);
        let (s, v) = call("/api/tunnels").await;
        assert_eq!((s, v), (StatusCode::OK, json!([])));
        for path in ["/api/tunnels", "/api/nope"] {
            let (s, v) = from("192.168.1.1", path, "").await;
            assert_eq!((s, v["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("auth_required")), "{path}: {v}");
        }
    }

    // B3, B9, В7. Мутации: статика — за шлюзом или под правилом `Host`; модули — не из реестра после `open` → красный.
    #[tokio::test]
    async fn gate_serves_ui_before_open() {
        let x = hx().await;
        let (app, gate) = x.gate();
        let ask = async |host, path| said(app.clone().oneshot(lan("GET", host, path, "")).await.unwrap()).await;
        let is = |s: u16, t: &str| (s, t.to_owned());
        for host in ["192.168.1.1", "evil.example"] {
            assert_eq!(ask(host, "/").await, is(200, "INDEX"), "{host}");
            assert_eq!(ask(host, "/tunnels").await, is(200, "INDEX"), "{host}");
        }
        assert_eq!(ask("192.168.1.1", "/api/tunnels").await, is(503, "unavailable"));
        assert_eq!(ask("192.168.1.1", "/_app/aa.js").await, is(404, "not_found"));
        let aa = test_module(&x.d.join("mods"), "aa", "exit 0");
        gate.open(x.app.clone(), x.access.auth.clone(), Modules::fixed(vec![(aa, None)]));
        assert_eq!(ask("evil.example", "/").await, is(200, "INDEX"));
        assert_eq!(ask("evil.example", "/api/tunnels").await, is(403, "forbidden"));
        assert_eq!(ask("192.168.1.1", "/_app/aa.js").await, is(200, "AA"));
    }

    // B2, api B13. Мутации: без проверки (GET — 200 `index.html`, POST — 405); только GET; `starts_with("/mcp")`
    // без границы сегмента → красный.
    #[tokio::test]
    async fn mcp_and_well_known_are_json_404() {
        let x = hx().await;
        let (app, gate) = x.gate();
        let ask = async |method, path| said(app.clone().oneshot(lan(method, "evil.example", path, "")).await.unwrap()).await;
        for open in [false, true] {
            if open {
                gate.open(x.app.clone(), x.access.auth.clone(), Modules::fixed(Vec::new()));
            }
            for path in ["/mcp", "/mcp/", "/mcp/x", "/.well-known/x"] {
                for method in ["GET", "POST", "DELETE"] {
                    assert_eq!(ask(method, path).await, (404, "not_found".to_owned()), "{method} {path} {open}");
                }
            }
            assert_eq!(ask("GET", "/mcpx").await, (200, "INDEX".to_owned()));
        }
    }

    // B31. Мутации: 503 до `open` (и `/api/auth/status`); пропуск без `admit`; правило `Host` — только после `open`; ждать и прочим
    // ручкам или методам → красный.
    #[tokio::test(start_paused = true)]
    async fn gate_holds_events_until_open() {
        let x = hx().await;
        let (app, gate) = x.gate();
        let ask = |method, host, path, cookie: &str| app.clone().oneshot(lan(method, host, path, cookie));
        let at = "192.168.1.1";
        let mut inside = std::pin::pin!(ask("GET", at, "/api/events", &x.login()));
        let mut outside = std::pin::pin!(ask("GET", at, "/api/events", ""));
        assert!(timeout(HOUR, &mut inside).await.is_err());
        assert!(timeout(HOUR, &mut outside).await.is_err());
        let mut status = std::pin::pin!(ask("GET", at, "/api/auth/status", ""));
        assert!(timeout(HOUR, &mut status).await.is_err());
        for (method, host, path, want) in [
            ("GET", "evil.example", "/api/events", (403, "forbidden")),
            ("POST", at, "/api/events", (503, "unavailable")),
            ("GET", at, "/api/events/", (503, "unavailable")),
            ("GET", "evil.example", "/api/auth/status", (403, "forbidden")),
            ("POST", at, "/api/auth/status", (503, "unavailable")),
        ] {
            let r = timeout(HOUR, ask(method, host, path, "")).await.unwrap_or_else(|_| panic!("{method} {path} ждёт"));
            assert_eq!(said(r.unwrap()).await, (want.0, want.1.to_owned()), "{method} {host} {path}");
        }
        gate.open(x.app.clone(), x.access.auth.clone(), Modules::fixed(Vec::new()));
        assert_eq!(said(outside.await.unwrap()).await, (401, "auth_required".to_owned()));
        assert_eq!(status.await.unwrap().status(), 200);
        let (mut body, mut buf) = (inside.await.unwrap().into_body(), Vec::new());
        frame(&mut body, &mut buf).await;
        assert_eq!(frame(&mut body, &mut buf).await.0, "connected");
    }

    // Мест ждущим — `HELD_MAX`; ушедший клиент своё отдаёт. Мутации: без предела; ожидание — в отдельной задаче,
    // которую уход клиента не снимает → красный.
    #[tokio::test]
    async fn gate_held_events_are_bounded_and_freed() {
        use tokio::io::AsyncWriteExt;
        let x = hx().await;
        let (app, gate) = x.gate();
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(axum::serve(crate::module::proxy::Clients(l), app.clone().into_make_service_with_connect_info::<Peer>()).into_future());
        let held = &gate.0.held;
        let mut clients = Vec::new();
        for _ in 0..HELD_MAX {
            let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
            c.write_all(format!("GET /api/events HTTP/1.1\r\nhost: {addr}\r\n\r\n").as_bytes()).await.unwrap();
            clients.push(c);
        }
        let full = async {
            while held.available_permits() > 0 {
                tokio::task::yield_now().await;
            }
        };
        timeout(Duration::from_secs(60), full).await.expect("места не заняты");
        let more = timeout(Duration::from_secs(60), app.oneshot(lan("GET", "192.168.1.1", "/api/events", ""))).await.expect("ждёт сверх предела");
        assert_eq!(said(more.unwrap()).await, (503, "unavailable".to_owned()));
        drop(clients);
        let _all = timeout(Duration::from_secs(60), held.acquire_many(HELD_MAX as u32)).await.expect("места не вернулись");
    }

    // Мутации: без `retry`; `retry` после `connected`; без `version` → красный.
    #[tokio::test]
    async fn events_first_frames_retry_and_version() {
        let x = hx().await;
        let mut body = x.admitted("GET", "/api/events", ("cookie", &x.login())).await.into_body();
        let mut next = async || String::from_utf8(body.frame().await.unwrap().unwrap().into_data().unwrap().to_vec()).unwrap();
        assert_eq!(next().await, "retry: 2000\n\n");
        let connected = next().await;
        let data = connected.strip_prefix("event: connected\ndata: ").unwrap_or_else(|| panic!("{connected}"));
        assert_eq!(serde_json::from_str::<Value>(data).unwrap(), json!({"instanceId": x.w.bus.instance_id(), "version": crate::VERSION}));
    }

    // Q2: ядро останавливается — браузер переподключится сам. Мутация: 503 → красный.
    #[tokio::test]
    async fn events_after_bus_close_is_empty_200() {
        let x = hx().await;
        x.w.bus.close();
        let r = x.admitted("GET", "/api/events", ("cookie", &x.login())).await;
        assert_eq!(r.headers()["content-type"], "text/event-stream");
        assert_eq!(said(r).await, (200, "retry: 2000\n\n".to_owned()));
    }

    // B3. Каждая ручка — из текста `router`. Мутации: `admit` не вызван; ручка мимо `/api/` (сравнение по
    // `/api/m/`) → красный; у похожих путей — регистр или `%2f` приведены до сравнения → красный.
    #[tokio::test]
    async fn ui_open_api_closed() {
        let x = hx().await;
        let (app, gate) = x.gate();
        gate.open(x.app.clone(), x.access.auth.clone(), Modules::fixed(Vec::new()));
        let ask = async |method, path, cookie| said(app.clone().oneshot(lan(method, "192.168.1.1", path, cookie)).await.unwrap()).await;
        let is = |s: u16, t: &str| (s, t.to_owned());
        for (path, text) in [("/", "INDEX"), ("/_app/x", "X"), ("/favicon.svg", "ICON")] {
            assert_eq!(ask("GET", path, "").await, is(200, text), "{path}");
        }
        let src = crate::testutil::prod_sources().into_iter().find(|(f, _)| f == "http.rs").unwrap().1;
        let routes: Vec<&str> = src.split("pub fn router(").nth(1).unwrap().split(".with_state").next().unwrap()
            .split(".route(\"").skip(1).map(|r| r.split('"').next().unwrap()).collect();
        assert!(routes.len() > 30 && routes.contains(&"/api/m/{name}/{*rest}"), "{routes:?}");
        let open = [("GET", "/api/health"), ("HEAD", "/api/health"), ("GET", "/api/auth/status"), ("POST", "/api/auth/login"), ("POST", "/api/auth/logout")];
        for path in routes.into_iter().chain(["/api", "/api/", "/api/%74unnels", "/api//tunnels"]) {
            for method in ["GET", "HEAD", "POST", "PUT", "DELETE"] {
                if !open.contains(&(method, path)) {
                    assert_eq!(ask(method, path, "").await.0, 401, "{method} {path}");
                }
            }
        }
        // Похожий путь — не ручка и для вошедшего.
        let cookie = x.login();
        assert_eq!(ask("GET", "/api/tunnels", &cookie).await, is(200, "[]"));
        for (path, want) in [
            ("/api%2ftunnels", is(200, "INDEX")),
            ("/%61pi/tunnels", is(200, "INDEX")),
            ("/API/tunnels", is(200, "INDEX")),
            ("/apis/tunnels", is(200, "INDEX")),
            ("//api/tunnels", is(404, "not_found")),
            ("/./api/tunnels", is(404, "not_found")),
        ] {
            assert_eq!(ask("GET", path, &cookie).await, want, "{path}");
            assert_eq!(ask("POST", path, &cookie).await, is(405, "method_not_allowed"), "{path}");
        }
    }

    // В9 + F3. Мутация: `reason`/`stderrTail` без проверки состояния или `start` у ждущего
    // `requires.modules` → красный.
    #[tokio::test]
    async fn http_modules_list_shape() {
        let mut x = hx().await;
        let mut tap = x.w.bus.tap();
        let d = x.d.join("mods");
        let bad = test_module(&d, "aa", "echo 'E boom' >&2; exit 1");
        let waits = test_module(&d, "bb", "exit 0");
        let mut wm = Manifest::clone(&waits.manifest);
        wm.requires.modules = vec!["aa".parse().unwrap()];
        let waits = Installed { manifest: Arc::new(wm), ..waits };
        let cc = test_module(&d, "cc", "exec sleep 1000");
        let mut cm = Manifest::clone(&cc.manifest);
        cm.exclusive = Some(awgm_proto::manifest::Exclusive { group: "routing".into(), locks: vec![] });
        let cc = Installed { manifest: Arc::new(cm), ..cc };
        x.w.store.update(|c| {
            c.exclusive.insert("routing".into(), "cc".parse().unwrap());
            Ok::<(), ()>(())
        }).await.unwrap();
        let m = x.modules(vec![bad, waits, cc, test_module(&d, "dd", "exec sleep 1000")]);
        m.ready(&"cc".parse().unwrap(), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
        until(&mut tap, &m, "aa", ModuleState::Failed).await;
        let (s, v) = x.call("GET", "/api/modules", None).await;
        assert_eq!(s, StatusCode::OK);
        let names: Vec<&str> = v.as_array().unwrap().iter().map(|i| i["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["aa", "bb", "cc", "dd"], "{v}");
        let (aa, bb, cc) = (&v[0], &v[1], &v[2]);
        assert_eq!((aa["state"].as_str(), aa["reason"].as_str()), (Some("failed"), Some("код 1")), "{aa}");
        assert_eq!(aa["stderrTail"], json!(["E boom"]), "{aa}");
        assert_eq!(aa["actions"], json!(["start", "reset", "uninstall"]));
        assert!(aa.get("waitingFor").is_none(), "{aa}");
        assert_eq!(bb["state"], "waiting", "{bb}");
        assert_eq!(bb["waitingFor"], json!({"kind": "module", "id": "aa"}));
        assert_eq!(bb["actions"], json!(["stop", "reset", "uninstall"]));
        assert_eq!(cc["state"], "running", "{cc}");
        assert_eq!(cc["actions"], json!(["stop", "uninstall"]));
        assert_eq!((&v[3]["state"], &v[3]["actions"]), (&json!("starting"), &json!(["stop", "uninstall"])));
        assert_eq!(cc["exclusive"], json!({"group": "routing", "holder": "cc"}));
        assert!(bb.get("exclusive").is_none(), "{bb}");
        for i in [bb, cc] {
            assert!(i.get("reason").is_none() && i.get("stderrTail").is_none(), "{i}");
        }
        assert!(cc.get("waitingFor").is_none(), "{cc}");
        for k in ["version", "title", "description", "menu", "ui"] {
            assert!(cc.get(k).is_some(), "{k}: {cc}");
        }
        assert_eq!((cc["version"].as_str(), &cc["title"], &cc["ui"]), (Some(crate::VERSION), &json!({"ru": "П", "en": "H"}), &json!({"routes": []})));
        m.shutdown().await;
    }

    // B14, В1. Мутация: `reset` у повреждённого (ручка ответила бы 409); `version` пустой строкой
    // → красный.
    #[tokio::test]
    async fn http_modules_broken_row() {
        let mut x = hx().await;
        let cc = test_module(&x.d.join("mods"), "cc", "exec sleep 1000");
        let aa = Broken { name: "aa".parse().unwrap(), version: None, reason: "файлы компонента повреждены: x".into() };
        let m = x.registry(Registry::new(vec![Found::Ok(cc), Found::Broken(aa)]).unwrap());
        let (s, v) = x.call("GET", "/api/modules", None).await;
        assert_eq!(s, StatusCode::OK);
        let none = json!({"ru": "", "en": ""});
        let want = json!({
            "name": "aa", "source": "catalog", "title": {"ru": "aa", "en": "aa"}, "description": none, "state": "failed",
            "reason": "файлы компонента повреждены: x", "stderrTail": [], "actions": ["uninstall"], "hookless": true, "menu": [], "ui": {"routes": []}
        });
        assert_eq!((&v[0], v[1].get("hookless")), (&want, None));
        assert_eq!((v[1]["name"].as_str(), v[1]["source"].as_str(), v[1]["version"].as_str()), (Some("cc"), Some("catalog"), Some(crate::VERSION)));
        let (s, v) = x.call("GET", "/api/m/aa/x", None).await;
        assert_eq!((s, v["details"]["state"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("failed")), "{v}");
        m.shutdown().await;
    }

    // Экран зовёт их компонентами. Мутация: «модуль» в любом из текстов → красный.
    #[test]
    fn module_refusals_say_component() {
        let n = || "aa".parse::<ModuleName>().unwrap();
        let of = |e| refused("aa", e).message;
        let (state, by) = (ModuleState::Running, "bb".parse().unwrap());
        for (got, want) in [
            (of(Refused::NotFound), "компонента aa нет"),
            (of(Refused::Busy), "идёт другая операция над компонентами"),
            (of(Refused::Installed(n())), "компонент aa уже установлен"),
            (of(Refused::Needed { name: n(), by }), "компонент aa нужен компоненту bb: снять его нельзя"),
            (of(Refused::Dependents(vec![n()])), "компонент aa нужен компонентам: aa"),
            (of(Refused::Closed), "компоненты остановлены"),
            (action_error("aa", ActionError::Conflict(state)).message, "компонент aa: действие не применимо в этом состоянии"),
        ] {
            assert_eq!(got, want);
        }
    }

    // B14, B20. Повреждённый модуль — название из каталога выпуска, нет там — имя; `outdated`
    // вне каталога или без архива под это ядро — «в этом выпуске компонента нет» и без «Обновить», с
    // архивом — без причины. Мутации: название всегда имя; причина всем `outdated`; причина никому;
    // причина только по имени в каталоге → красный.
    #[tokio::test]
    async fn modules_list_broken_and_outdated_rows() {
        let mut x = hx().await;
        let h = "0".repeat(64);
        let other = if ARCH == "mipsel" { "mips" } else { "mipsel" };
        let entry = |n: &str, ru: &str, arch: &str| {
            json!({"name": n, "title": {"ru": ru, "en": n}, "description": {"ru": "", "en": ""}, "group": "system", "requires": [],
                "archives": {arch: {"url": "https://h/a", "size": 1, "unpackedSize": 1, "sha256": h}}})
        };
        let c = json!({"version": crate::VERSION, "modules": [entry("aa", "Альфа", ARCH), entry("pp", "Пэ", ARCH), entry("qq", "Ку", other)]});
        x.catalog = awgm_proto::catalog::Catalog::parse(c.to_string().as_bytes()).unwrap();
        let d = x.d.join("mods");
        let old = |name: &str| {
            let mut i = test_module(&d, name, "exec sleep 1000");
            Arc::make_mut(&mut i.manifest).version = "0.0.1".into();
            i
        };
        let broken = |n: &str| Found::Broken(Broken { name: n.parse().unwrap(), version: None, reason: "файлы компонента повреждены: x".into() });
        let mut tap = x.w.bus.tap();
        let reg = Registry::new(vec![broken("aa"), broken("zz"), Found::Ok(old("oo")), Found::Ok(old("pp")), Found::Ok(old("qq"))]).unwrap();
        let m = x.registry(reg);
        // Чужая версия не отдаётся и до того, как владелец поставил `outdated`. Мутация: отбирать по состоянию → красный.
        assert_eq!(m.live_ui(), [("aa".parse().unwrap(), None), ("zz".parse().unwrap(), None)]);
        until(&mut tap, &m, "oo", ModuleState::Outdated).await;
        until(&mut tap, &m, "pp", ModuleState::Outdated).await;
        until(&mut tap, &m, "qq", ModuleState::Outdated).await;
        let (s, v) = x.call("GET", "/api/modules", None).await;
        assert_eq!(s, StatusCode::OK);
        let row = |n: &str| v.as_array().unwrap().iter().find(|r| r["name"] == n).unwrap().clone();
        let (aa, zz, pp) = (row("aa"), row("zz"), row("pp"));
        assert_eq!((&aa["title"], &aa["state"], aa.get("version")), (&json!({"ru": "Альфа", "en": "aa"}), &json!("failed"), None), "{aa}");
        assert_eq!(&zz["title"], &json!({"ru": "zz", "en": "zz"}), "{zz}");
        for r in [row("oo"), row("qq")] {
            assert_eq!((&r["state"], &r["reason"], &r["actions"]), (&json!("outdated"), &json!("в этом выпуске компонента нет"), &json!(["reset", "uninstall"])), "{r}");
        }
        assert_eq!((&pp["state"], pp.get("reason"), &pp["actions"]), (&json!("outdated"), None, &json!(["reset", "install", "uninstall"])), "{pp}");
        // Файлы страниц — всех, кроме `outdated` (panel B2). Мутация: отдавать и их → красный.
        assert_eq!(m.live_ui(), [("aa".parse().unwrap(), None), ("zz".parse().unwrap(), None)]);
        m.shutdown().await;
    }

    // B29. Мутации: архив не под `ARCH` не отсеян; `url` чужой архитектуры; `installed` всегда
    // false или true → красный.
    #[tokio::test]
    async fn modules_catalog_lists_external_b29() {
        let mut x = hx().await;
        let other = if ARCH == "mipsel" { "mips" } else { "mipsel" };
        let ext = |name: &str, archs: Value| {
            json!({"name": name, "title": {"ru": "Т", "en": "T"}, "description": {"ru": "р", "en": "d"}, "group": "servers", "author": "Автор", "archives": archs})
        };
        let c = json!({"version": crate::VERSION, "modules": [], "external": [
            ext("x-aa", json!({ARCH: "https://h/aa?v=1", other: "https://h/other"})),
            ext("x-bb", json!({ARCH: "https://h/bb"})),
            ext("x-cc", json!({other: "https://h/cc"})),
        ]});
        x.catalog = Catalog::parse(c.to_string().as_bytes()).unwrap();
        let broken = Found::Broken(Broken { name: "x-aa".parse().unwrap(), version: None, reason: "x".into() });
        let m = x.registry(Registry::new(vec![broken]).unwrap());
        let (s, v) = x.call("GET", "/api/modules/catalog", None).await;
        assert_eq!(s, StatusCode::OK);
        let row = |name: &str, url: &str, installed: bool| {
            json!({"name": name, "title": {"ru": "Т", "en": "T"}, "description": {"ru": "р", "en": "d"}, "group": "servers", "author": "Автор", "url": url, "installed": installed})
        };
        assert_eq!(v["external"], json!([row("x-aa", "https://h/aa?v=1", true), row("x-bb", "https://h/bb", false)]));
        m.shutdown().await;
    }

    // Q11, Q14. Мутации: `source` всем с диска `catalog`; причина `outdated` стороннего — от каталога
    // выпуска → красный.
    #[tokio::test]
    async fn modules_list_third_party_rows() {
        let mut x = hx().await;
        let third = |name: &str, contract| {
            let mut i = test_module(&x.d.join("mods"), name, "exec sleep 1000");
            let m = Arc::make_mut(&mut i.manifest);
            (m.version, m.contract, m.author) = ("0.4.1".into(), Some(contract), Some("a".into()));
            Found::Ok(i)
        };
        let bad = Found::Broken(Broken { name: "x-bad".parse().unwrap(), version: None, reason: "файлы компонента повреждены: x".into() });
        let foreign = |n: &str, v: Option<&str>| Found::Foreign(Foreign { name: n.parse().unwrap(), version: v.map(str::to_owned) });
        let reg = Registry::new(vec![third("x-foo", 1), third("x-new", 2), bad, foreign("x-too", Some("2.0")), foreign("x-two", None)]).unwrap();
        let m = x.registry(reg);
        m.sync().await;
        let (_, v) = x.call("GET", "/api/modules", None).await;
        let rows: Vec<Value> = v.as_array().unwrap().iter().map(|r| json!([r["name"], r["source"], r["state"], r["version"], r["reason"]])).collect();
        let want = [
            json!(["x-bad", "thirdParty", "failed", null, "файлы компонента повреждены: x"]),
            json!(["x-foo", "thirdParty", "starting", "0.4.1", null]),
            json!(["x-new", "thirdParty", "outdated", "0.4.1", "нужна версия компонента для контракта 1"]),
            json!(["x-too", "thirdParty", "outdated", "2.0", "нужна версия компонента для контракта 1"]),
            json!(["x-two", "thirdParty", "outdated", null, "нужна версия компонента для контракта 1"]),
        ];
        assert_eq!(rows, want);
        // Мутации: версия не отдаётся; `x-bad` без версии — как модуль каталога → красный.
        assert_eq!(m.live_ui(), [("x-foo".parse().unwrap(), Some("0.4.1".to_owned()))]);
        // Что не прочитано, не выдумано: название — имя, версии нет.
        let bare = json!({
            "name": "x-two", "source": "thirdParty", "title": {"ru": "x-two", "en": "x-two"}, "description": {"ru": "", "en": ""},
            "state": "outdated", "reason": "нужна версия компонента для контракта 1", "actions": ["install", "uninstall"], "hookless": true, "menu": [], "ui": {"routes": []}
        });
        assert_eq!(v[4], bare);
        m.shutdown().await;
    }

    // B25, B26. Мутации: поле всегда; без `.gz`; вход модулю каталога или чужого контракта; наличие не с диска
    // на каждый ответ → красный.
    #[tokio::test]
    async fn modules_list_entry_only_with_index_js() {
        let mut x = hx().await;
        // Каталог модулей — тот, из которого раздаёт `gate`.
        let d = x.d.join("panel/opt/lib/awg-manager/modules");
        let at = |name: &str, contract: Option<u32>| {
            let mut i = test_module(&d, name, "exec sleep 1000");
            let m = Arc::make_mut(&mut i.manifest);
            if let Some(c) = contract {
                (m.version, m.contract, m.author) = ("0.4.1".into(), Some(c), Some("a".into()));
            }
            let version = d.join(name).join(&m.version);
            std::fs::create_dir_all(version.join("ui")).unwrap();
            // Как на роутере: `dir` — ссылка `current` рядом с каталогом версии.
            std::os::unix::fs::symlink(".", i.dir.join("current")).unwrap();
            i.dir = i.dir.join("current");
            (Found::Ok(i), version.join("ui"))
        };
        let (own, own_ui) = at("hello", None);
        let (old, old_ui) = at("x-old", Some(2));
        let (foo, ui) = at("x-foo", Some(1));
        for p in [&own_ui, &old_ui] {
            std::fs::write(p.join("index.js"), "").unwrap();
        }
        #[allow(unused_mut, reason = "без `dev` добавлять нечего")]
        let mut all = vec![own, old, foo];
        // `serve --module` dev-ядра: каталога версии раздача не видит — адреса нет.
        #[cfg(feature = "dev")]
        {
            let (mut flag, ui) = at("x-dev", Some(1));
            std::fs::write(ui.join("index.js"), "").unwrap();
            if let Found::Ok(i) = &mut flag {
                i.source = Source::Flag;
            }
            all.push(flag);
        }
        let m = x.registry(Registry::new(all).unwrap());
        let (panel, gate) = x.gate();
        gate.open(x.app.clone(), x.access.auth.clone(), m.clone());
        let entries = async || {
            let (_, v) = x.call("GET", "/api/modules", None).await;
            v.as_array().unwrap().iter().filter_map(|r| Some(json!([r["name"], r.get("entry")?]))).collect::<Vec<_>>()
        };
        assert_eq!(entries().await, Vec::<Value>::new());
        let want = [json!(["x-foo", "/_x/x-foo/0.4.1/index.js"])];
        for file in ["index.js", "index.js.gz"] {
            std::fs::write(ui.join(file), "").unwrap();
            assert_eq!(entries().await, want, "{file}");
            // По названному адресу вход отдаётся.
            let peer = Peer { remote: "192.168.1.5:40000".parse().unwrap(), local: "192.168.1.1:80".parse().unwrap() };
            let mut r = Request::builder().uri("/_x/x-foo/0.4.1/index.js").header("accept-encoding", "gzip").extension(ConnectInfo(peer));
            r = r.header("host", "192.168.1.1");
            assert_eq!(panel.clone().oneshot(r.body(Body::empty()).unwrap()).await.unwrap().status(), StatusCode::OK, "{file}");
            std::fs::remove_file(ui.join(file)).unwrap();
            assert_eq!(entries().await, Vec::<Value>::new(), "без {file}");
        }
        m.shutdown().await;
    }

    // M5: каталог не прочитан — `outdated` получает «каталог выпуска не прочитан», а не «модуля
    // нет». Мутация: причина всегда «в этом выпуске компонента нет» → красный.
    #[tokio::test]
    async fn modules_list_outdated_with_unread_catalog() {
        let mut x = hx().await;
        let mut old = test_module(&x.d.join("mods"), "oo", "exec sleep 1000");
        Arc::make_mut(&mut old.manifest).version = "0.0.1".into();
        let mut tap = x.w.bus.tap();
        let m = x.modules(vec![old]);
        until(&mut tap, &m, "oo", ModuleState::Outdated).await;
        let (_, v) = x.call("GET", "/api/modules", None).await;
        assert_eq!((&v[0]["state"], &v[0]["reason"]), (&json!("outdated"), &json!("каталог выпуска не прочитан")), "{v}");
        m.shutdown().await;
    }

    #[tokio::test]
    async fn http_module_actions_status_codes() {
        let mut x = hx().await;
        let mut tap = x.w.bus.tap();
        let d = x.d.join("mods");
        let m = x.modules(vec![test_module(&d, "aa", "exit 1"), test_module(&d, "cc", "exec sleep 1000")]);
        m.ready(&"cc".parse().unwrap(), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
        until(&mut tap, &m, "aa", ModuleState::Failed).await;
        let data = x.d.join("data/aa.json");
        std::fs::write(&data, "{}").unwrap();
        let (s, v) = x.call("POST", "/api/modules/aa/reset", None).await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        assert!(!data.exists());
        let (s, v) = x.call("POST", "/api/modules/aa/start", None).await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        let (s, v) = x.call("POST", "/api/modules/cc/start", None).await;
        assert_eq!((s, v["code"].as_str(), v["details"]["state"].as_str()), (StatusCode::CONFLICT, Some("conflict"), Some("running")), "{v}");
        let (s, v) = x.call("POST", "/api/modules/cc/stop", None).await;
        assert_eq!((s, m.state("cc")), (StatusCode::NO_CONTENT, Some(ModuleState::Stopped)), "{v}");
        let (s, v) = x.call("POST", "/api/modules/cc/stop", None).await;
        assert_eq!((s, v["details"]["state"].as_str()), (StatusCode::CONFLICT, Some("stopped")), "{v}");
        let (s, v) = x.call("POST", "/api/modules/zz/reset", None).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")), "{v}");
        m.shutdown().await;
    }

    // Мутации: сброс не снимает порты; снимает и у работающего; отказ роутера не останавливает → красный.
    #[tokio::test]
    async fn http_module_reset_closes_ports() {
        use crate::module::ports::{PortClaim, PortKey};
        let mut x = hx().await;
        let mut tap = x.w.bus.tap();
        let m = x.modules(vec![test_module(&x.d.join("mods"), "aa", "exec sleep 1000")]);
        let aa: ModuleName = "aa".parse().unwrap();
        m.ready(&aa, crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
        until(&mut tap, &m, "aa", ModuleState::Running).await;
        let key: PortKey = "tcp/2053".parse().unwrap();
        let claim = PortClaim { module: aa.clone(), on: ["PPPoE0".to_owned()].into(), closed: Default::default(), off: false };
        x.w.store.update(move |c| { c.ports.insert(key, claim); Ok::<(), ()>(()) }).await.unwrap();
        x._f.acl(|l, _| l.push(awgm_devkit::port_line("USER", "aa", 2053)));
        let data = x.d.join("data/aa.json");
        std::fs::write(&data, "{}").unwrap();
        let left = |x: &Hx| (x._f.acl(|l, _| l.len()), x.w.store.get().ports.len(), data.exists());
        let (s, v) = x.call("POST", "/api/modules/aa/reset", None).await;
        assert_eq!((s, v["details"]["state"].as_str(), left(&x)), (StatusCode::CONFLICT, Some("running"), (1, 1, true)), "{v}");
        m.stop("aa").await.unwrap();
        x._f.rule("access-list", crate::testutil::Reply::Status("boom"));
        let (s, v) = x.call("POST", "/api/modules/aa/reset", None).await;
        assert_eq!((s, v["code"].as_str(), left(&x)), (StatusCode::BAD_GATEWAY, Some("ndms_rejected"), (1, 1, true)), "{v}");
        x._f.clear_rules();
        let (s, v) = x.call("POST", "/api/modules/aa/reset", None).await;
        assert_eq!((s, left(&x)), (StatusCode::NO_CONTENT, (0, 0, false)), "{v}");
        m.shutdown().await;
    }

    // B9. Мутации: сброс не снимает публикации; снимает и у работающего; отказ роутера не останавливает → красный.
    #[tokio::test]
    async fn http_module_reset_removes_publications() {
        let mut x = hx().await;
        let mut tap = x.w.bus.tap();
        let m = x.modules(vec![test_module(&x.d.join("mods"), "aa", "exec sleep 1000")]);
        let aa: ModuleName = "aa".parse().unwrap();
        m.ready(&aa, crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
        until(&mut tap, &m, "aa", ModuleState::Running).await;
        let p = json!({"owned": ["cloud"], "claims": {"cloud": {"aa": [{"pathPrefix": "/", "target": {"port": 8080}}]}}});
        let p: crate::module::publications::Published = serde_json::from_value(p).unwrap();
        x.w.store.update(move |c| { c.publications = p; Ok::<(), ()>(()) }).await.unwrap();
        x._f.proxies(|p| drop(p.insert("cloud".into(), json!({}))));
        let data = x.d.join("data/aa.json");
        std::fs::write(&data, "{}").unwrap();
        let left = |x: &Hx| (x._f.proxies(|p| p.len()), x.w.store.get().publications.claims.len(), data.exists());
        let (s, v) = x.call("POST", "/api/modules/aa/reset", None).await;
        assert_eq!((s, v["details"]["state"].as_str(), left(&x)), (StatusCode::CONFLICT, Some("running"), (1, 1, true)), "{v}");
        m.stop("aa").await.unwrap();
        x._f.rule("proxy", crate::testutil::Reply::Status("boom"));
        let (s, v) = x.call("POST", "/api/modules/aa/reset", None).await;
        assert_eq!((s, v["code"].as_str(), left(&x)), (StatusCode::BAD_GATEWAY, Some("ndms_rejected"), (1, 1, true)), "{v}");
        x._f.clear_rules();
        let (s, v) = x.call("POST", "/api/modules/aa/reset", None).await;
        assert_eq!((s, left(&x)), (StatusCode::NO_CONTENT, (0, 0, false)), "{v}");
        m.shutdown().await;
    }

    #[tokio::test]
    async fn http_module_action_closed_503() {
        let mut x = hx().await;
        let d = x.d.join("mods");
        let m = x.modules(vec![test_module(&d, "aa", "exit 0")]);
        m.shutdown().await;
        let (s, v) = x.call("POST", "/api/modules/aa/start", None).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("unavailable")), "{v}");
    }

    // В7. Мутация: слать в поток все события ядра → после `IfaceChanged` кадр не тот, красный.
    #[tokio::test]
    async fn http_events_connected_then_invalidated() {
        let x = hx().await;
        let (mut body, mut buf) = (x.events().await, Vec::new());
        let (n, v) = frame(&mut body, &mut buf).await;
        assert_eq!((n.as_str(), v), ("connected", json!({"instanceId": x.w.bus.instance_id(), "version": crate::VERSION})));
        x.w.bus.publish(Event::Invalidated { resource: Key::module("hello.note"), reason: "saved".into() });
        assert_eq!(frame(&mut body, &mut buf).await, ("resource:invalidated".into(), json!({"resource": "hello.note", "reason": "saved"})));
        let id: TunnelId = "t-abcdef".parse().unwrap();
        x.w.bus.publish(Event::Core(CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: awgm_proto::events::HookName::IfCreated }));
        x.w.bus.publish(Event::Core(CoreEvent::Viewers { present: true }));
        x.w.bus.publish(Event::Core(CoreEvent::TunnelCheck { id: id.clone(), state: awgm_proto::check::CheckEvent::Failed }));
        x.w.bus.publish(Event::Core(CoreEvent::TunnelDeleted { id: id.clone() }));
        assert_eq!(frame(&mut body, &mut buf).await, ("resource:invalidated".into(), json!({"resource": "tunnels", "reason": "deleted"})));
        // После удаления и о неизвестном id — та же инвалидация.
        x.w.bus.publish(Event::Core(CoreEvent::TunnelChanged { id }));
        assert_eq!(frame(&mut body, &mut buf).await, ("resource:invalidated".into(), json!({"resource": "tunnels", "reason": "changed"})));
        // Событие одного модуля: панели — инвалидация.
        let port = CoreEvent::PortChanged { proto: awgm_proto::ports::Proto::Tcp, port: 2053.try_into().unwrap(), state: awgm_proto::ports::PortState::NotApplied };
        x.w.bus.publish(Event::Module { to: "hello".parse().unwrap(), event: port });
        assert_eq!(frame(&mut body, &mut buf).await, ("resource:invalidated".into(), json!({"resource": "ports", "reason": "not_applied"})));
        x.w.bus.publish(Event::Core(CoreEvent::ModuleChanged { name: "hello".parse().unwrap(), state: ModuleState::Failed }));
        assert_eq!(frame(&mut body, &mut buf).await, ("resource:invalidated".into(), json!({"resource": "modules", "reason": "failed"})));
        x.w.bus.publish(Event::Invalidated { resource: Resource::Publications.into(), reason: "changed".into() });
        assert_eq!(frame(&mut body, &mut buf).await, ("resource:invalidated".into(), json!({"resource": "publications", "reason": "changed"})));
    }

    // Мутация: потоки модулей как `resource:invalidated` → красный.
    #[tokio::test]
    async fn http_events_stream_event_passes() {
        let x = hx().await;
        let (mut body, mut buf) = (x.events().await, Vec::new());
        frame(&mut body, &mut buf).await;
        x.w.bus.publish(Event::Stream { name: "hello.s".into(), data: json!({"step": 2}) });
        assert_eq!(frame(&mut body, &mut buf).await, ("hello.s".into(), json!({"step": 2})));
    }

    // Мутация: подписка `SubKind::Module` → `viewers` не меняется, красный.
    #[tokio::test]
    async fn http_events_subscriber_counts_as_viewer() {
        let x = hx().await;
        let mut tap = x.w.bus.tap();
        let viewers = |tap: &mut mpsc::UnboundedReceiver<Arc<Event>>| {
            let mut out = Vec::new();
            while let Ok(e) = tap.try_recv() {
                if let Event::Core(CoreEvent::Viewers { present }) = &*e {
                    out.push(*present);
                }
            }
            out
        };
        let body = x.events().await;
        assert_eq!(viewers(&mut tap), [true]);
        drop(body);
        assert_eq!(viewers(&mut tap), [false]);
    }

    const HOUR: Duration = Duration::from_secs(3600);

    /// Как сервер: читает тело до конца и бросает его. Сколько это длилось и что пришло.
    async fn drained(body: Body) -> (Duration, Bytes) {
        let t = Instant::now();
        let b = timeout(24 * HOUR, body.collect()).await.expect("поток не кончился").unwrap().to_bytes();
        (t.elapsed(), b)
    }

    // ADR-0014. Мутации: поток без аренды; сперва события, потом конец входа → красный.
    #[tokio::test(start_paused = true)]
    async fn events_end_on_logout() {
        let x = hx().await;
        let (c, other) = (x.login(), x.login());
        let (body, mut lives) = (x.events_by(("cookie", &c)).await, x.events_by(("cookie", &other)).await);
        assert_eq!(x.admitted("POST", "/api/auth/logout", ("cookie", &c)).await.status(), StatusCode::NO_CONTENT);
        // Что случилось после выхода, вышедшему не идёт; прочим — идёт.
        x.w.bus.publish(Event::Stream { name: "hello.s".into(), data: json!(1) });
        assert_eq!(drained(body).await, (Duration::ZERO, Bytes::new()));
        assert_eq!(frame(&mut lives, &mut Vec::new()).await, ("hello.s".into(), json!(1)));
        assert!(x.w.bus.viewers());
        x.admitted("POST", "/api/auth/logout", ("cookie", &other)).await;
        drained(lives).await;
        assert!(!x.w.bus.viewers());
    }

    // Мутация: продлевать сессию на отправке события → красный.
    #[tokio::test(start_paused = true)]
    async fn events_end_at_session_expiry() {
        let x = hx().await;
        x.access.auth.sessions.set_ttl(HOUR);
        let mut body = x.events_by(("cookie", &x.login())).await;
        sleep(HOUR / 2).await;
        x.w.bus.publish(Event::Stream { name: "hello.s".into(), data: json!(1) });
        assert_eq!(frame(&mut body, &mut Vec::new()).await.0, "hello.s");
        let (t, _) = drained(body).await;
        // Таймер tokio округляет до миллисекунды вверх.
        assert!(t >= HOUR / 2 && t < HOUR / 2 + Duration::from_millis(10), "{t:?}");
    }

    // Мутация: аренда только у сессии → поток по ключу жив, красный.
    #[tokio::test(start_paused = true)]
    async fn events_end_on_key_rotation() {
        let x = hx().await;
        let c = x.login();
        let r = x.admitted("POST", "/api/auth/key", ("cookie", &c)).await;
        let v: Value = serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap();
        let key = format!("Bearer {}", v["key"].as_str().unwrap());
        let (by_key, mut by_session) = (x.events_by(("authorization", &key)).await, x.events_by(("cookie", &c)).await);
        assert_eq!(x.admitted("POST", "/api/auth/key", ("cookie", &c)).await.status(), StatusCode::CREATED);
        assert_eq!(drained(by_key).await, (Duration::ZERO, Bytes::new()));
        assert_eq!(frame(&mut by_session, &mut Vec::new()).await.1["resource"], "settings");
    }

    // П14. Мутации: без пинга; интервал от открытия, а не от последнего кадра → красный.
    #[tokio::test(start_paused = true)]
    async fn events_ping_every_25s_of_silence() {
        let x = hx().await;
        let mut body = x.events_by(("cookie", &x.login())).await;
        let t = Instant::now();
        let ping = async |body: &mut Body| {
            let f = timeout(HOUR, body.frame()).await.expect("пинга нет");
            assert_eq!(f.unwrap().unwrap().into_data().unwrap(), ":\n\n");
            t.elapsed().as_secs()
        };
        assert_eq!(ping(&mut body).await, 25);
        sleep(Duration::from_secs(20)).await;
        x.w.bus.publish(Event::Stream { name: "hello.s".into(), data: json!(1) });
        assert_eq!(frame(&mut body, &mut Vec::new()).await.0, "hello.s");
        assert_eq!(ping(&mut body).await, 70);
        assert_eq!(ping(&mut body).await, 95);
    }

    #[tokio::test]
    async fn http_tunnels_crud_roundtrip() {
        let x = hx().await;
        let id = x.create("tun", json!("auto")).await;
        let path = format!("/api/tunnels/{id}");
        let (s, v) = x.call("GET", &path, None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!((v["id"].as_str(), v["state"].as_str(), v["enabled"].as_bool()), (Some(&*id), Some("stopped"), Some(false)));
        assert_eq!(v["link"], Value::Null);
        let (s, list) = x.call("GET", "/api/tunnels", None).await;
        assert_eq!((s, list.as_array().map(Vec::len)), (StatusCode::OK, Some(1)));
        let (s, _) = x.call("PUT", &path, Some(json!({"name": "renamed"}))).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        assert_eq!(x.call("GET", &path, None).await.1["name"], "renamed");
        let (s, _) = x.call("DELETE", &path, None).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        let (s, v) = x.call("GET", &path, None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert_eq!(v["code"], "not_found");
        assert!(v["message"].as_str().is_some_and(|m| !m.is_empty()), "{v}");
    }

    // pingcheck B6, B19: блок задаётся при создании, правится по полям, виден в ответе. Мутация: в ответе —
    // умолчания вместо записи → красный.
    #[tokio::test]
    async fn http_tunnel_check_settings_roundtrip() {
        let x = hx().await;
        let mut c = create_body("tun", json!("auto"));
        c["check"] = json!({"method": "warp", "excludeColos": ["DME"]});
        let (s, v) = x.call("POST", "/api/tunnels", Some(c)).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        let path = format!("/api/tunnels/{}", v["id"].as_str().unwrap());
        let (s, v) = x.call("PUT", &path, Some(json!({"check": {"intervalSec": 30}}))).await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        let want = json!({
            "settings": {"enabled": true, "method": "warp", "target": "", "intervalSec": 30, "failThreshold": 3, "excludeColos": ["DME"]},
            "state": "paused",
            "fails": 0,
            "target": "http://cp.cloudflare.com/cdn-cgi/trace",
        });
        assert_eq!(x.call("GET", &path, None).await.1["check"], want);
        let (s, v) = x.call("PUT", &path, Some(json!({"check": {"target": "https://example.com/"}}))).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_body")), "{v}");
        x.call("PUT", &path, Some(json!({"check": {"enabled": false}}))).await;
        assert_eq!(x.call("GET", &path, None).await.1["check"]["state"], "off");
    }

    // Р2. Мутация: поле `privateKey` в `proto::TunnelInterface` (или `presharedKey` в `TunnelPeer`) →
    // ключ в теле, красный.
    #[tokio::test]
    async fn http_tunnels_secrets_never_returned() {
        let x = hx().await;
        let id = x.create("tun", json!("auto")).await;
        for path in ["/api/tunnels".to_owned(), format!("/api/tunnels/{id}")] {
            let (s, text) = x.raw("GET", &path, "").await;
            assert_eq!(s, StatusCode::OK);
            assert!(text.contains(KEY), "публичный ключ должен быть в ответе: {text}");
            for secret in [PRIV, PSK, "privateKey", "presharedKey"] {
                assert!(!text.contains(secret), "{secret} в ответе {path}: {text}");
            }
        }
    }

    // Р21. Мутация: `private_key` правки без поля → пустая строка (а не `None`) — отказ
    // проверки или пустой ключ в старте; `preshared_key` без поля → снятие. Красный.
    #[tokio::test]
    async fn http_r21_put_without_secrets_accepted() {
        let x = hx().await;
        let id = x.create("tun", json!("auto")).await;
        let path = format!("/api/tunnels/{id}");
        let v = x.call("GET", &path, None).await.1;
        let mut put = json!({});
        for k in ["name", "defaultRoute", "wan", "interface", "peer"] {
            put[k] = v[k].clone();
        }
        put["interface"]["mtu"] = json!(1380);
        let (s, e) = x.call("PUT", &path, Some(put)).await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{e}");
        let tid: TunnelId = id.parse().unwrap();
        let t = x.w.store.get().tunnels.get(&tid).unwrap().clone();
        assert_eq!(t.interface().mtu, 1380);
        assert_eq!(t.peer().preshared_key.as_deref(), Some(PSK));
        // Следующий запуск шлёт в ядро ровно этот текст (`awg setconf`, задача 10).
        let sent = conf::setconf(&t, None);
        assert!(sent.contains(&format!("PrivateKey = {PRIV}")), "{sent}");
        assert!(sent.contains(&format!("PresharedKey = {PSK}")), "{sent}");
    }

    #[tokio::test]
    async fn http_tunnels_error_shape_and_status() {
        let x = hx().await;
        let (s, v) = x.raw("POST", "/api/tunnels", "{oops").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let v: Value = serde_json::from_str(&v).unwrap();
        assert_eq!(v["code"], "invalid_body");
        let mut bad = create_body("tun", json!("auto"));
        bad["color"] = json!("red");
        let (s, v) = x.call("POST", "/api/tunnels", Some(bad)).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_body")));
        assert!(v["message"].as_str().unwrap().contains("color"), "{v}");
        // Значение негодно (mtu) — тот же код.
        let mut bad = create_body("tun", json!("auto"));
        bad["interface"]["mtu"] = json!(100);
        let (s, v) = x.call("POST", "/api/tunnels", Some(bad)).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_body")), "{v}");
        // Неизвестное поле правки — тоже с именем.
        let parent = x.create("parent", json!("auto")).await;
        let (s, v) = x.call("PUT", &format!("/api/tunnels/{parent}"), Some(json!({"nmae": "x"}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(v["message"].as_str().unwrap().contains("nmae"), "{v}");
        x.create("child", json!({"tunnel": parent})).await;
        let (s, v) = x.call("DELETE", &format!("/api/tunnels/{parent}"), None).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::CONFLICT, Some("conflict")), "{v}");
        // Негодный id — 404, как отсутствующий.
        let (s, v) = x.call("POST", "/api/tunnels/../start", None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
        let (s, v) = x.call("POST", "/api/tunnels/t-zzzzzz/start", None).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")));
    }

    // Задача 8а: пользователь правит и удаляет и модульный туннель; правка создателя не
    // трогает. Мутация: правка пересобирает запись без `created_by` → красный.
    #[tokio::test]
    async fn http_user_edit_keeps_creator() {
        let x = hx().await;
        let c: TunnelCreate = serde_json::from_value(create_body("mod", json!("auto"))).unwrap();
        let hello = "hello".parse().unwrap();
        let id = x.t.create_by(&crate::grant::granted(), &hello, c).await.unwrap().to_string();
        let path = format!("/api/tunnels/{id}");
        let (s, v) = x.call("PUT", &path, Some(json!({"name": "renamed"}))).await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        let disk = x.disk();
        assert_eq!(disk["tunnels"][&id]["name"], "renamed");
        assert_eq!(disk["tunnels"][&id]["createdBy"], "hello");
        let (s, v) = x.call("DELETE", &path, None).await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        assert!(x.disk()["tunnels"].get(&id).is_none());
    }

    #[tokio::test]
    async fn http_tunnels_start_writes_intent() {
        let x = hx().await;
        let id = x.create("tun", json!("auto")).await;
        assert_eq!(x.disk()["tunnels"][&id]["enabled"], false);
        let (s, _) = x.call("POST", &format!("/api/tunnels/{id}/start"), None).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        assert_eq!(x.disk()["tunnels"][&id]["enabled"], true);
        let (s, _) = x.call("POST", &format!("/api/tunnels/{id}/stop"), None).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        assert_eq!(x.disk()["tunnels"][&id]["enabled"], false);
    }

    #[tokio::test]
    async fn http_state_external_serialized() {
        let x = hx().await;
        let id: TunnelId = x.create("tun", json!("auto")).await.parse().unwrap();
        let tunnel = x.w.store.get().tunnels.get(&id).unwrap().clone();
        let observed =
            Observed { state: St::External, active_wan: None, endpoint: None, handshake: None, rx: 0, tx: 0, stale: true };
        let check = x.t.view(&id).await.unwrap().check;
        let v = serde_json::to_value(out(&TunnelView { id, tunnel, observed, check })).unwrap();
        assert_eq!((v["state"].as_str(), v["stale"].as_bool()), (Some("external"), Some(true)));
        assert!(v.get("reason").is_none(), "{v}");
    }

    #[tokio::test]
    async fn http_unknown_api_path_is_json_404() {
        let x = hx().await;
        let (s, v) = x.call("GET", "/api/nope", None).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")));
    }

    // ADR-0008: и 405 — в едином формате. Мутация: без `method_not_allowed_fallback` →
    // пустое тело, красный.
    #[tokio::test]
    async fn http_wrong_method_is_json_405() {
        let x = hx().await;
        let (s, text) = x.raw("PATCH", "/api/tunnels", "").await;
        assert_eq!(s, StatusCode::METHOD_NOT_ALLOWED);
        let v: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text:?}"));
        assert_eq!(v["code"], "method_not_allowed");
    }

    #[tokio::test]
    async fn http_kmod_status() {
        let x = hx().await;
        let (s, v) = x.call("GET", "/api/kmod", None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["loaded"], true, "{v}");
        assert_eq!(v["restartNeeded"], false, "{v}");
    }

    // --- Проверка туннелей (pingcheck B18–B21) ---

    use crate::tunnel::probe::{DEFAULT_URL, FakeProbe};
    use awgm_proto::check::CheckCause;

    const UP: &str = "t-aaaaaa";

    /// Поднятый туннель `UP`: первая проба закончилась этим итогом.
    async fn probed(cause: Option<CheckCause>) -> (Hx, Arc<FakeProbe>) {
        let p = Arc::new(FakeProbe::default());
        p.answer(Duration::ZERO, cause);
        let x = hx_with(Some(&p)).await;
        x.logged(1).await;
        (x, p)
    }

    impl Hx {
        /// Записей журнала стало `n`; ответ — журнал.
        async fn logged(&self, n: usize) -> Value {
            let all = async {
                loop {
                    let v = self.log("").await;
                    if v["entries"].as_array().unwrap().len() >= n {
                        return v;
                    }
                    tokio::task::yield_now().await;
                }
            };
            let v = tokio::time::timeout(Duration::from_secs(60), all).await.expect("записи нет");
            assert_eq!(v["entries"].as_array().unwrap().len(), n, "{v}");
            v
        }

        async fn log(&self, query: &str) -> Value {
            let (s, v) = self.call("GET", &format!("/api/pingcheck/log{query}"), None).await;
            assert_eq!(s, StatusCode::OK, "{v}");
            v
        }

        async fn run_check(&self, body: Value) {
            assert_eq!(self.call("POST", "/api/pingcheck/run", Some(body)).await, (StatusCode::ACCEPTED, Value::Null));
        }

        async fn check_of(&self) -> Value {
            let (s, v) = self.call("GET", "/api/pingcheck", None).await;
            assert_eq!((s, v.as_array().unwrap().len(), v[0]["id"].as_str()), (StatusCode::OK, 1, Some(UP)), "{v}");
            v[0]["check"].clone()
        }
    }

    // Мутация: `after` не учтён, либо `next` — номер последней отданной записи (у пустого ответа — 0) → красный.
    #[tokio::test]
    async fn log_after_returns_newer_only() {
        let (x, _p) = probed(None).await;
        let first = x.log("").await;
        let next = first["next"].as_u64().unwrap();
        assert_eq!((first["entries"][0]["n"].as_u64(), &first["entries"][0]["ok"]), (Some(next), &json!(true)));
        x.run_check(json!({"id": UP})).await;
        x.logged(2).await;
        for q in [format!("?after={next}"), format!("?id={UP}&after={next}")] {
            let v = x.log(&q).await;
            assert_eq!((v["entries"].as_array().unwrap().len(), v["entries"][0]["n"].as_u64()), (1, Some(next + 1)), "{q}: {v}");
            assert_eq!(v["next"], next + 1, "{q}");
        }
        assert_eq!(x.log(&format!("?after={}", next + 1)).await, json!({"entries": [], "next": next + 1}));
        // Номер прошлого запуска ядра — журнал целиком, а `next` — уже этого.
        let v = x.log(&format!("?after={}", next + 100)).await;
        assert_eq!((v["entries"].as_array().unwrap().len(), v["next"].as_u64()), (2, Some(next + 1)));
        let (s, v) = x.call("GET", "/api/pingcheck/log?after=x", None).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_body")));
        // Очистка нумерации не сбрасывает.
        assert_eq!(x.call("DELETE", "/api/pingcheck/log", None).await, (StatusCode::NO_CONTENT, Value::Null));
        assert_eq!(x.log("").await, json!({"entries": [], "next": next + 1}));
    }

    // Мутация: негодный id — как без id → красный.
    #[tokio::test]
    async fn log_of_unknown_id_is_empty() {
        let (x, _p) = probed(None).await;
        let next = x.log("").await["next"].clone();
        for id in ["t-bbbbbb", "BAD", ""] {
            assert_eq!(x.log(&format!("?id={id}")).await, json!({"entries": [], "next": next}), "{id}");
        }
    }

    // B20. Мутация: итог внеочередной пробы не засчитан → порога нет, красный.
    #[tokio::test]
    async fn run_is_202_and_counts_as_regular() {
        let (x, p) = probed(Some(CheckCause::SkippedPlace)).await;
        let c = x.check_of().await;
        assert_eq!((c["state"].as_str(), c["fails"].as_u64()), (Some("waiting"), Some(1)), "{c}");
        let mut tap = x.w.bus.tap();
        for (n, body) in [(2, json!({"id": UP})), (3, json!({}))] {
            x.run_check(body).await;
            x.logged(n).await;
        }
        let c = x.check_of().await;
        assert_eq!((c["state"].as_str(), c["fails"].as_u64(), p.count()), (Some("down"), Some(3), 3), "{c}");
        let failed = CoreEvent::TunnelCheck { id: UP.parse().unwrap(), state: awgm_proto::check::CheckEvent::Failed };
        let seen = async { while *tap.recv().await.unwrap() != Event::Core(failed.clone()) {} };
        tokio::time::timeout(Duration::from_secs(60), seen).await.expect("события нет");
    }

    // Мутация: `check_now` без поиска записи → 202, красный.
    #[tokio::test]
    async fn run_unknown_tunnel_404() {
        let x = hx().await;
        let run = |b: Value| x.call("POST", "/api/pingcheck/run", Some(b));
        let (s, v) = run(json!({"id": "t-bbbbbb"})).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")));
        let (s, v) = run(json!({"tunnel": "t-bbbbbb"})).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_body")));
        assert_eq!(run(json!({})).await.0, StatusCode::ACCEPTED);
    }

    fn streams(tap: &mut mpsc::UnboundedReceiver<Arc<Event>>) -> usize {
        std::iter::from_fn(|| tap.try_recv().ok()).filter(|e| matches!(**e, Event::Stream { .. })).count()
    }

    // B18. Мутация: публиковать всегда → красный.
    #[tokio::test]
    async fn stream_only_with_viewer() {
        let (x, _p) = probed(None).await;
        let mut tap = x.w.bus.tap();
        x.run_check(json!({})).await;
        x.logged(2).await;
        assert_eq!(streams(&mut tap), 0);
        let (mut body, mut buf) = (x.events().await, Vec::new());
        assert_eq!(frame(&mut body, &mut buf).await.0, "connected");
        x.run_check(json!({})).await;
        let (name, v) = frame(&mut body, &mut buf).await;
        let log = x.logged(3).await;
        assert_eq!((name.as_str(), &v["entry"], &v["check"]), ("pingcheck", &log["entries"][2], &x.check_of().await));
        assert_eq!(v["check"]["last"]["latencyMs"], 40);
        drop(body);
        streams(&mut tap);
        x.run_check(json!({})).await;
        x.logged(4).await;
        assert_eq!(streams(&mut tap), 0);
    }

    // B18: рядовая проба — кадр потока и только он. Мутация: инвалидация на каждую → красный.
    #[tokio::test]
    async fn stream_does_not_invalidate() {
        let (x, _p) = probed(None).await;
        let (mut body, mut buf) = (x.events().await, Vec::new());
        assert_eq!(frame(&mut body, &mut buf).await.0, "connected");
        for n in 2..5 {
            x.run_check(json!({})).await;
            x.logged(n).await;
        }
        x.t.sync().await;
        x.w.bus.publish(Event::Invalidated { resource: Key::module("end"), reason: "r".into() });
        for want in ["pingcheck", "pingcheck", "pingcheck", "resource:invalidated"] {
            let (name, v) = frame(&mut body, &mut buf).await;
            assert_eq!(name, want, "{v}");
            assert!(name == "pingcheck" || v["resource"] == "end", "{v}");
        }
    }

    // B21. Мутации: проба с настройками туннеля → адрес не общий; итог — в счёт → красный.
    #[tokio::test]
    async fn connectivity_leaves_counters() {
        let (x, p) = probed(Some(CheckCause::SkippedPlace)).await;
        let (log, check) = (x.log("").await, x.check_of().await);
        let path = format!("/api/tunnels/{UP}/test/connectivity");
        p.answer(Duration::ZERO, None);
        assert_eq!(x.call("POST", &path, None).await, (StatusCode::OK, json!({"ok": true, "latencyMs": 40})));
        assert_eq!(p.runs().iter().map(|(_, s)| s.url.clone()).collect::<Vec<_>>(), ["http://a.example", DEFAULT_URL]);
        p.answer(Duration::ZERO, Some(CheckCause::NoLink));
        assert_eq!(x.call("POST", &path, None).await, (StatusCode::OK, json!({"ok": false, "reason": "NoLink"})));
        x.t.sync().await;
        assert_eq!((x.log("").await, x.check_of().await), (log, check));
        // Проверка выключена — связность проверить можно.
        x.call("PUT", &format!("/api/tunnels/{UP}"), Some(json!({"check": {"enabled": false}}))).await;
        assert_eq!(x.call("POST", &path, None).await.0, StatusCode::OK);
    }

    // B21. Мутация: без проверки `is_up` → 200, красный.
    #[tokio::test]
    async fn connectivity_needs_running_tunnel() {
        let (x, p) = probed(None).await;
        let stopped = x.create("tun", json!("auto")).await;
        let post = async |id: &str| x.call("POST", &format!("/api/tunnels/{id}/test/connectivity"), None).await;
        let (s, v) = post(&stopped).await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::CONFLICT, Some("tunnel_not_running")), "{v}");
        let (s, v) = post("t-bbbbbb").await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")), "{v}");
        // Включён, но интерфейс опустили.
        let iface = |state: &str, conf: &str| json!({"state": state, "summary": {"layer": {"conf": conf}}, "conf-layer": conf});
        x._f.set_iface("Wireguard2", iface("down", "disabled"));
        x.w.ndms.ifaces().mark_dirty();
        assert_eq!(post(UP).await.0, StatusCode::CONFLICT);
        assert_eq!(p.count(), 1);
    }

    // Мутация: пути проверки — `Open` в `guard::class` → 200, красный.
    #[tokio::test]
    async fn pingcheck_routes_guarded() {
        let (x, p) = probed(None).await;
        let test = format!("/api/tunnels/{UP}/test/connectivity");
        for (m, path) in [
            ("GET", "/api/pingcheck"),
            ("GET", "/api/pingcheck/log"),
            ("DELETE", "/api/pingcheck/log"),
            ("POST", "/api/pingcheck/run"),
            ("POST", test.as_str()),
        ] {
            assert_eq!(x.admitted(m, path, ("x-none", "1")).await.status(), StatusCode::UNAUTHORIZED, "{m} {path}");
        }
        assert_eq!((x.logged(1).await["entries"][0]["ok"].clone(), p.count()), (json!(true), 1));
        assert_eq!(x.admitted("GET", "/api/pingcheck", ("cookie", &x.login())).await.status(), StatusCode::OK);
    }

    // --- Сведения о системе, список WAN, `.conf` (panel В1, В2) ---

    const CONF: &str = "[Interface]\nPrivateKey = BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=\nAddress = 10.0.0.7/32\n\
        [Peer]\nPublicKey = AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\nPresharedKey = CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCA=\n\
        Endpoint = 192.0.2.7:51820\n";

    fn conf_body(name: &str, conf: Value) -> Value {
        json!({"name": name, "backend": "kernel", "defaultRoute": false, "wan": "auto", "conf": conf})
    }

    /// Ни приватного, ни общего ключа (открытый ключ пира в ответах есть).
    fn no_key(text: &str) {
        for k in [PRIV, PSK] {
            assert!(!text.contains(&k[..20]), "{text}");
        }
    }

    // Мутация: поле `isOS5`/`supports*` в ответе.
    #[tokio::test]
    async fn system_has_no_firmware_flags() {
        let mut x = hx().await;
        let (s, v) = x.call("GET", "/api/system", None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys(&v), ["arch", "backends", "firmware", "model", "offset", "startedAt", "time", "version"]);
        assert_eq!(keys(&v["backends"]), ["kernel", "nativewg"]);
        assert_eq!((&v["model"], &v["firmware"], &v["offset"], &v["backends"]["nativewg"]), (&Value::Null, &Value::Null, &Value::Null, &json!(false)));
        assert_eq!(v["backends"]["kernel"], x.call("GET", "/api/kmod", None).await.1);
        assert_eq!((&v["version"], &v["arch"], &v["startedAt"]), (&json!(crate::VERSION), &json!(ARCH), &json!(1)));
        assert!(v["time"].as_u64().unwrap() > 1_700_000_000, "{v}");

        let fw = crate::ndms::Firmware { major: 5, minor: 2 };
        x.system = Arc::new(System { release: Some(Release { fw, stage: 'C', build: 2, model: "KN-1810".into() }), started: 7 });
        x.modules(Vec::new());
        let v = x.call("GET", "/api/system", None).await.1;
        assert_eq!((&v["model"], &v["firmware"], &v["backends"]["nativewg"]), (&json!("KN-1810"), &json!("5.02.C.2"), &json!(true)), "{v}");
    }

    // Мутация: без `dstoffset` / он же при `inactive` / 0 вместо `null`.
    #[tokio::test]
    async fn system_offset_comes_from_router_clock() {
        for (body, want) in [
            (r#"{"dst":"inactive","tz":[{"locality":"Europe/Moscow","stdoffset":10800,"dstoffset":3600,"usesdst":false,"rule":"MSK-3"}]}"#, json!(10800)),
            (r#"{"dst":"active","tz":[{"stdoffset":-18000,"dstoffset":3600}]}"#, json!(-14400)),
            (r#"{"dst":"active","tz":[{"stdoffset":0}]}"#, Value::Null),
            (r#"{"tz":[{"stdoffset":10800,"dstoffset":0}]}"#, Value::Null),
            (r#"{"dst":"inactive","tz":[]}"#, Value::Null),
            ("not json", Value::Null),
        ] {
            let x = hx().await;
            x._f.get_rule("/rci/show/clock/date", crate::testutil::Reply::Raw(body));
            let v = x.call("GET", "/api/system", None).await.1;
            assert_eq!(v["offset"], want, "{body}: {v}");
        }
    }

    // Мутация: пояс без срока → красный.
    #[tokio::test(start_paused = true)]
    async fn system_does_not_wait_for_busy_router() {
        use crate::testutil::Reply;
        let x = hx().await;
        x._f.get_rule("/rci/show/clock/date", Reply::Delay(HOUR, Box::new(Reply::Ok)));
        let t = tokio::time::Instant::now();
        let (s, v) = x.call("GET", "/api/system", None).await;
        assert_eq!((s, &v["offset"]), (StatusCode::OK, &Value::Null), "{v}");
        assert!(t.elapsed() < 2 * OFFSET_TIMEOUT, "{:?}", t.elapsed());
    }

    // Мутация: `label` из id при непустом описании / пустой список.
    #[tokio::test]
    async fn http_wan_lists_router_exits() {
        let x = hx_prep(None, |f, w| {
            f.rule("\"name\":\"PPPoE0\"", crate::testutil::Reply::Raw(r#"{"show":{"interface":{"system-name":"ppp0"}}}"#));
            std::fs::create_dir_all(w.sysfs.join("ppp0")).unwrap();
            w.ndms.ifaces().apply(Hook {
                kind: crate::ndms::hooks::HookKind::IfLayerChanged,
                id: "PPPoE0".into(),
                system_name: "ppp0".into(),
                layer: "ipv4".into(),
                level: "running".into(),
                address: String::new(),
            });
        })
        .await;
        x.t.sync().await;
        let (s, v) = x.call("GET", "/api/wan", None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let desc = serde_json::from_str::<Value>(KN1810).unwrap()["PPPoE0"]["description"].as_str().unwrap_or_default().to_owned();
        assert!(!desc.is_empty());
        assert_eq!(v, json!([{"id": "PPPoE0", "label": desc, "up": true}]));
    }

    // Мутация: `conf` не подставляется вместо `interface`/`peer`; правка оставляет прежний PSK.
    #[tokio::test]
    async fn create_and_edit_from_conf() {
        let x = hx().await;
        let (s, text) = x.raw("POST", "/api/tunnels", &conf_body("c", json!(CONF)).to_string()).await;
        assert_eq!(s, StatusCode::CREATED, "{text}");
        no_key(&text);
        let id = serde_json::from_str::<Value>(&text).unwrap()["id"].as_str().unwrap().to_owned();
        let t = x.disk()["tunnels"][&id].clone();
        assert_eq!((&t["interface"]["privateKey"], &t["interface"]["addresses"], &t["peer"]["presharedKey"]), (&json!(PRIV), &json!(["10.0.0.7/32"]), &json!(PSK)), "{t}");
        no_key(&x.raw("GET", &format!("/api/tunnels/{id}"), "").await.1);

        let next = CONF.replace("10.0.0.7", "10.0.0.8").replace(&format!("PresharedKey = {PSK}\n"), "");
        let (s, text) = x.raw("PUT", &format!("/api/tunnels/{id}"), &json!({ "conf": next }).to_string()).await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{text}");
        let t = x.disk()["tunnels"][&id].clone();
        assert_eq!((&t["name"], &t["interface"]["addresses"]), (&json!("c"), &json!(["10.0.0.8/32"])), "{t}");
        assert!(t["peer"].get("presharedKey").is_none(), "{t}");
    }

    // Мутация: при обоих берётся одно из двух.
    #[tokio::test]
    async fn create_refuses_conf_with_interface() {
        let x = hx().await;
        for extra in ["interface", "peer"] {
            let mut b = conf_body("c", json!(CONF));
            b[extra] = create_body("c", json!("auto"))[extra].clone();
            let (s, text) = x.raw("POST", "/api/tunnels", &b.to_string()).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{extra}: {text}");
            assert!(text.contains("conf"), "{text}");
            no_key(&text);
        }
        assert_eq!(x.call("GET", "/api/tunnels", None).await.1, json!([]));
    }

    // Мутация: значение поля или сам `conf` в тексте отказа.
    #[tokio::test]
    async fn http_conf_refusal_carries_no_key() {
        let x = hx().await;
        let interface = |line: String| json!(CONF.replace("[Peer]", &format!("{line}\n[Peer]")));
        let bad = [
            (json!(CONF.replace("192.0.2.7:51820", PSK)), "conf"),
            (json!(CONF.replace(PRIV, &PRIV[..40])), "conf"),
            (json!([CONF]), "conf"),
            (json!({ CONF: 1 }), "conf"),
            (interface(format!("H1 = {PRIV}")), "H1"),
            (interface(format!("RekeyAfterTime = {PSK}")), "RekeyAfterTime"),
            (interface(format!("I1 = <r {PRIV}>")), "I1"),
        ];
        for (conf, word) in bad {
            let (s, text) = x.raw("POST", "/api/tunnels", &conf_body("c", conf).to_string()).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{text}");
            assert!(text.contains(word), "{text}");
            no_key(&text);
        }
    }

    // Отказ на тело туннеля называет поле или место, но не значение; длинное имя поля тоже.
    #[tokio::test]
    async fn http_body_refusal_carries_no_value() {
        let x = hx().await;
        let id = x.create("t", json!("auto")).await;
        let with = |k: &str, v: Value| {
            let mut b = create_body("c", json!("auto"));
            b[k] = v;
            b.to_string()
        };
        let bad = [
            with("interface", json!(CONF)),
            with("wan", json!({ "tunnel": PRIV })),
            with("backend", json!(PRIV)),
            with(PRIV, json!(1)),
            json!(CONF).to_string(),
        ];
        for b in &bad {
            for (m, path) in [("POST", "/api/tunnels".to_owned()), ("PUT", format!("/api/tunnels/{id}"))] {
                let (s, text) = x.raw(m, &path, b).await;
                assert_eq!(s, StatusCode::BAD_REQUEST, "{b}: {text}");
                no_key(&text);
            }
        }
        // С `conf` разбирается уже не присланный текст: места в отказе нет.
        for (b, placed) in [(with("backend", json!(1)), true), ({ let mut b = conf_body("c", json!(CONF)); b["backend"] = json!(1); b.to_string() }, false)] {
            let (s, text) = x.raw("POST", "/api/tunnels", &b).await;
            assert_eq!((s, text.contains("неверное значение в теле"), text.contains("столбец")), (StatusCode::BAD_REQUEST, true, placed), "{text}");
        }
        // Короткое незнакомое имя поля остаётся в тексте.
        let (_, text) = x.raw("POST", "/api/tunnels", &with("colour", json!(1))).await;
        assert!(text.contains("colour"), "{text}");
    }
}
