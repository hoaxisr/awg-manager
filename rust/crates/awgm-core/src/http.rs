//! HTTP API ядра (ADR-0008): успех — голое тело, ошибка — `{"code","message"}`. Туннели —
//! только через `Tunnels`; секретов (`privateKey`, `presharedKey`) в ответах нет (Р2):
//! структуры ответа их полей не имеют. Модули — список и действия (В9), события панели (В7)
//! и прокси `/api/m/<имя>/*`.

mod gate;
mod reply;
mod tunnels;
mod convert;
mod catalog;
mod publish;
mod events;

#[cfg(test)]
use gate::*;
#[cfg(test)]
use reply::*;
use tunnels::*;
use catalog::*;
use publish::*;
use events::*;

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::events::{CoreEvent, ModuleState};
use awgm_proto::manifest::{Capability, Exclusive as Group, L10n, Requires, ShellSection};
use awgm_proto::name::ModuleName;
use awgm_proto::ports::PortView;
use awgm_proto::publications::{Label, PublicationState};
use awgm_proto::tunnel as proto;
use axum::body::Bytes;
use axum::extract::rejection::PathRejection;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Extension, FromRef, FromRequest, Path, Request, State};
use axum::http::{Method, StatusCode, Uri};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, RETRY_AFTER};
use axum::response::sse::{self, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete as del, get, post, put};
use axum::{Json, Router};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Semaphore, SetOnce};

mod access;
mod backup;
mod diagnostics;
mod listen;
mod logs;
mod module_tunnels;
mod modules;
mod open_body;
mod pingcheck;
mod probe_file;
mod restart;
mod router_save;
mod router_tunnels;
mod settings;
mod speed;
mod system;
mod update;

use modules::modules_list;
pub use system::System;
pub use gate::gated;
pub use restart::Restart;
pub use router_save::stream as save_stream;
pub(crate) use router_save::body as save_body;
pub(crate) use system::body as system_body;
pub(crate) use gate::stopping;
pub(crate) use reply::{ApiError, Raw, body, param, id};
pub(crate) use tunnels::{out, tunnel_body};
pub(crate) use catalog::{dependents, no_space, action_error, refused};
pub(crate) use publish::{label, port_key, title_of};

#[cfg(test)]
use system::OFFSET_TIMEOUT;
#[cfg(test)]
pub(crate) use probe_file::UPLOAD_IDLE_BOUND;

use crate::auth::Auth;
use crate::auth::access::Access;
use crate::auth::limit::Peer;
use crate::backup::Backup;
use crate::bus::{Bus, Event, Key, Resource, Sub, SubKind};
use crate::diag::Diag;
use crate::coresock::{port_refused, publication_refused};
use crate::guard::{self, Entry};
use crate::journal::Journal;
use crate::module::disk::{self, ARCH};
use crate::module::exclusive::Exclusive;
use crate::module::install::{self, Installer, OpError, Pending, Refused, Removal, Settings};
use crate::module::ports::{PortKey, Ports};
use crate::module::publications::{Overview, Publications};
#[cfg(test)]
use crate::ndms::firmware::Release;
use crate::module::{ActionError, Modules, proxy};
use crate::ndms::save::Saver;
use crate::tunnel::guest::Guests;
use crate::tunnel::observe::State as TunnelState;
use crate::sys::stats::{self, Stats};
use crate::tunnel::parse;
use crate::tunnel::record::{self, RecordError, TunnelCreate, TunnelEdit};
use crate::tunnel::supervisor::{TunnelError, TunnelView, Tunnels};
use crate::tunnel::traffic::{self, Traffic};

#[derive(Clone)]
pub struct App {
    pub system: Arc<System>,
    pub stats: Stats,
    pub traffic: Traffic,
    pub journal: &'static Journal,
    pub saver: Saver,
    pub diag: Diag,
    pub backup: Backup,
    pub tunnels: Tunnels,
    pub guests: Guests,
    pub modules: Modules,
    pub exclusive: Exclusive,
    pub ports: Ports,
    pub publications: Publications,
    pub bus: Bus,
    pub installer: Installer,
    pub access: Access,
    pub listen: crate::listen::Listen,
    pub restart: Restart,
    pub updates: crate::update::Updates,
    /// `RUN_DIR`.
    pub run: Arc<std::path::Path>,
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
        .route("/api/tunnels/{id}/restart", post(tunnels::restart))
        .route("/api/tunnels/{id}/convert", get(convert::plan).post(convert::convert))
        .route("/api/tunnels/{id}/conf", post(tunnels::export))
        .route("/api/tunnels/{id}/test/connectivity", post(pingcheck::connectivity))
        .route("/api/tunnels/{id}/test/speed", post(speed::start))
        .route("/api/router-tunnels", get(router_tunnels::list))
        .route("/api/router-tunnels/{id}", get(router_tunnels::view))
        .route("/api/router-tunnels/{id}/asc", put(router_tunnels::asc))
        .route("/api/router-tunnels/{id}/test/connectivity", post(router_tunnels::connectivity))
        .route("/api/router-tunnels/{id}/test/speed", post(router_tunnels::speed))
        .route("/api/module-tunnels", get(module_tunnels::list))
        .route("/api/module-tunnels/{id}/enabled", post(module_tunnels::enabled))
        .route("/api/module-tunnels/{id}/check", put(module_tunnels::check))
        .route("/api/speedtest", get(speed::view).delete(speed::cancel))
        .route("/api/pingcheck", get(pingcheck::checks))
        .route("/api/pingcheck/log", get(pingcheck::check_log).delete(pingcheck::check_log_clear))
        .route("/api/pingcheck/run", post(pingcheck::check_run))
        .route("/api/kmod", get(|State(t): State<Tunnels>| async move { Json(t.kmod()) }))
        .route("/api/kmod/reload", post(kmod_reload))
        .route("/api/system", get(system::system))
        .route("/api/system/stats", get(stats::get_view))
        .route("/api/system/restart", post(restart::restart))
        .route("/api/router/save", get(router_save::view).post(router_save::save))
        .route("/api/diagnostics", get(diagnostics::view))
        .route("/api/diagnostics/run", post(diagnostics::run))
        .route("/api/diagnostics/report", get(diagnostics::report))
        .merge(backup::routes())
        .merge(update::routes())
        .route("/api/traffic", get(traffic::get_view))
        .route("/api/logs", get(logs::read).delete(logs::clear))
        .route("/api/wan", get(|State(t): State<Tunnels>| async move { Json(t.wan_list().await) }))
        .route("/api/modules", get(modules_list))
        .route("/api/modules/catalog", get(modules_catalog))
        .route("/api/modules/update", post(modules_update))
        .route("/api/modules/apply", post(modules_apply))
        .route("/api/modules/probe", post(module_probe))
        .route("/api/modules/probe-file", post(probe_file::probe_file))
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
        .route("/api/publications/apply", post(publications_apply).put(|a: State<App>| publication_open(a, Path("apply".to_owned()))).delete(|a: State<App>| publication_close(a, Path("apply".to_owned()))))
        .route("/api/publications/{name}", put(publication_open).delete(publication_close))
        .route("/api/auth/status", get(access::auth_status))
        .route("/api/auth/login", post(access::login))
        .route("/api/auth/logout", post(access::logout))
        .route("/api/auth/key", post(access::key_issue).delete(access::key_revoke))
        .route("/api/auth/ticket", post(access::ticket))
        .route("/api/settings", get(settings::all))
        .route("/api/settings/auth", put(settings::auth))
        .route("/api/settings/checks", put(settings::checks))
        .route("/api/events", get(events))
        .route("/api/listen", get(listen::view).put(listen::put))
        .route("/api/listen/confirm", post(listen::confirm))
        .route("/api/m/{name}", any(module_proxy))
        .route("/api/m/{name}/{*rest}", any(module_proxy))
        .fallback(|| async { ApiError::new(Code::NotFound, "нет такого пути") })
        .method_not_allowed_fallback(|| async {
            ApiError::new(Code::MethodNotAllowed, "метод не поддерживается")
        })
        .with_state(app)
}

async fn module_proxy(State(a): State<App>, Extension(entry): Extension<Entry>, req: Request) -> Response {
    // Маршрут `/api/m/{name}…` — префикс есть.
    let rest = req.uri().path().strip_prefix("/api/m/").unwrap_or_default();
    let name = rest.split('/').next().unwrap_or_default().to_owned();
    proxy::forward(&a.modules, &name, entry, req).await
}

#[cfg(test)]
mod tests {
    mod gate;
    mod events;
    mod modules_api;
    mod tunnels;
    mod diagnostics;
    mod backup;
    mod probe;
    mod system;
    mod settings;
    use events::*;
    use probe::*;
    mod held;
    mod listen;
    mod logs;
    mod module_tunnels;
    mod modules;
    mod router_save;
    mod router_tunnels;
    mod speed;
    mod update;

    use super::*;
    use crate::tunnel::record::TunnelId;
    use crate::testutil::{status_text, tunnel_interface};
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tokio::sync::mpsc;
    use tokio::time::{Instant, sleep, timeout};
    use tower::ServiceExt;

    use crate::auth::session::{COOKIE, Method, Who};
    use crate::module::{Boot, Broken, Found, Installed, Paths, Registry, test_module};
    use crate::ndms::hooks::{HOOKS_CAP, Hook};
    use crate::testutil::{self, FakeNdms, TmpDir, access, app as test_app, guarded};
    use crate::tunnel::observe::{Observed, State as St};
    use crate::bus::Event;
    use crate::tunnel::world::{World, test_world};
    use crate::tunnel::{conf, supervisor};
    use awgm_proto::catalog::Catalog;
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
    async fn hx_prep(up: Option<&Arc<FakeProbe>>, prep: impl FnOnce(&FakeNdms, &mut World)) -> Hx {
        let f = FakeNdms::start(KN1810).await;
        let d = TmpDir::new("http");
        let (mut w, _rec, _dns, _wg) = test_world(&f, &d).await;
        if let Some(p) = up {
            w.probe = p.clone();
            w.release = Some(Release::kn1810());
            crate::tunnel::world::test_up(&w, &f, UP).await;
        }
        prep(&f, &mut w);
        let (hooks, rx) = mpsc::channel(HOOKS_CAP);
        let rand = Box::new(std::fs::File::open("/dev/urandom").unwrap());
        let t = supervisor::spawn(w.clone(), rx, rand, || 1);
        let access = access(&w, &d);
        let system = Arc::new(System { release: None, started: 1, crash: None });
        let app = router(App { system: system.clone(), ..test_app(&w, &d, t.clone(), Modules::fixed(Vec::new()), access.clone()) });
        Hx { _f: f, d, w, t, access, app, catalog: crate::module::disk::empty_catalog(), system, _hooks: hooks }
    }

    fn create_body(name: &str, wan: Value) -> Value {
        json!({
            "name": name, "backend": "kernel", "defaultRoute": false, "wan": wan,
            "interface": tunnel_interface(PRIV),
            "peer": {"publicKey": KEY, "presharedKey": PSK, "endpoint": "192.0.2.1:51820", "allowedIps": ["0.0.0.0/0"]}
        })
    }

    impl Hx {
        /// Статус и тело как текст. Мимо допуска: здесь — то, что за ним.
        async fn raw(&self, method: &str, path: &str, body: &str) -> (StatusCode, String) {
            let req = Request::builder().method(method).uri(path).extension(Entry::Public).body(Body::from(body.to_owned())).unwrap();
            let resp = self.app.clone().oneshot(req).await.unwrap();
            status_text(resp).await
        }

        async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
            let (s, text) = self.raw(method, path, &body.map(|b| b.to_string()).unwrap_or_default()).await;
            (s, if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap() })
        }

        pub(super) async fn create(&self, name: &str, wan: Value) -> String {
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
            let a = self.core(reg);
            self.app = router(a.clone());
            a.modules
        }

        /// Ядро с модулями `reg`; установщик стоит.
        fn core(&self, reg: Registry) -> App {
            let p = Paths { run: self.d.join("run"), data: self.d.join("data"), fetch: self.d.join("awgm-fetch") };
            let exclusive = Exclusive::new(self.w.store.clone(), self.w.bus.clone(), self.d.join("root"), reg.clone());
            let m = crate::module::spawn(reg, p, self.w.bus.clone(), Some(self.t.clone()), Boot::Run);
            let app = test_app(&self.w, &self.d, self.t.clone(), m, self.access.clone());
            App { system: self.system.clone(), exclusive, installer: Installer::idle(self.catalog.clone()), ..app }
        }

        /// Запрос со страницы панели через допуск; `who` — заголовок входа.
        async fn admitted(&self, method: &str, path: &str, who: (&str, &str)) -> Response {
            let stack = guarded(self.app.clone(), self.access.auth.clone(), Modules::fixed(Vec::new()));
            testutil::from_page(stack, method, path, who).await
        }

        /// `Cookie` новой сессии.
        fn login(&self) -> String {
            let who = Who { login: "admin".into(), method: Method::Router };
            format!("{COOKIE}={}", self.access.auth.sessions.create(who, None))
        }

        /// Ядро до `open` с файлами панели: `index.html`, значок и куски в `/_app` — оболочки и модуля `aa`.
        fn gate(&self) -> (Router, Gate) {
            let root = self.d.join("panel");
            let aa = root.join("opt/lib/awgm/modules/aa");
            for (p, data) in [
                (root.join("opt/share/awgm/ui/index.html"), "INDEX"),
                (root.join("opt/share/awgm/ui/favicon.svg"), "ICON"),
                (root.join("opt/share/awgm/ui/_app/x"), "X"),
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

        pub(super) async fn events(&self) -> Body {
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

    // --- Проверка туннелей (pingcheck B18–B21) ---

    use crate::tunnel::probe::{DEFAULT_URL, FakeProbe};
    use awgm_proto::check::CheckCause;

    // --- Сведения о системе, список WAN, `.conf` (panel В1, В2) ---
}
