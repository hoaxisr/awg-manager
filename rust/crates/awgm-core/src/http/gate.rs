//! Приём запросов, пока ядро стартует: удержание и передача в готовый маршрутизатор.

use super::*;

/// Полный API после старта (R001): до `open` отвечают `/api/health` и статика, `/api/events` и `/api/auth/status` ждут.
#[derive(Clone)]
pub struct Gate(pub(super) Arc<Start>);

pub(super) struct Start {
    /// `None` внутри — ядро остановили раньше, чем оно запустилось.
    full: SetOnce<Option<Full>>,
    /// Места ждущим `open`: вошёл ли клиент, до `open` не проверить.
    pub(super) held: Semaphore,
    ui: crate::ui::Ui,
}

/// Вкладке хватает одного места; сверх — 503, как прочим ручкам. Половина запаса роутера: ждут без входа и без
/// срока, а `/api/health` обязан отвечать и во время старта.
pub(super) const HELD_MAX: usize = crate::conn::LOCAL_MAX / 2;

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
    open_body::read(&mut req).await?;
    match tower_service::Service::call(&mut full.router.clone(), req).await {
        Ok(r) => Ok(r),
        Err(e) => match e {},
    }
}

/// Шина закрыта: ядро останавливается, новых потоков событий нет. Панели — `no_events`.
pub(crate) fn stopping() -> Response {
    ApiError::new(Code::Unavailable, "ядро останавливается").into_response()
}
